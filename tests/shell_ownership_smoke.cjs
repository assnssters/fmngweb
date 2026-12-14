// Many clients share input and output on one terminal while control stays per-session.
// All server data, shell commands and files stay inside a temporary directory.
// node tests/shell_ownership_smoke.cjs ./target/release/winmng
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 15000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(20);
    }
    throw new Error('Timed out: ' + label);
}

// Native WebSocket is deliberately not used: Node's implementation cannot send
// the Cookie header that the actual authenticated terminal endpoint requires.
class ShellSocket {
    readyState = 0;
    output = '';
    states = [];
    errors = [];
    negotiated = false;
    constructor(address, cookie) {
        const url = new URL(address);
        this.socket = net.connect(Number(url.port), url.hostname);
        const key = crypto.randomBytes(16).toString('base64');
        let buffer = Buffer.alloc(0);
        this.socket.on('error', error => this.errors.push(error));
        this.socket.on('close', () => { this.readyState = 3; });
        this.socket.on('connect', () => this.socket.write(
            `GET ${url.pathname}${url.search} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\nCookie: ${cookie}\r\n\r\n`));
        this.socket.on('data', bytes => {
            buffer = Buffer.concat([buffer, bytes]);
            if (this.readyState === 0) {
                const end = buffer.indexOf('\r\n\r\n');
                if (end < 0) return;
                const headers = buffer.subarray(0, end).toString();
                this.httpStatus = Number(headers.match(/^HTTP\/1\.1 (\d+)/)?.[1]);
                if (this.httpStatus !== 101) { this.socket.destroy(); return; }
                const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
                assert.ok(headers.toLowerCase().includes('sec-websocket-accept: ' + accept.toLowerCase()));
                buffer = buffer.subarray(end + 4);
                this.readyState = 1;
            }
            while (buffer.length >= 2) {
                const opcode = buffer[0] & 15;
                let length = buffer[1] & 127, start = 2;
                if (length === 126) { if (buffer.length < 4) return; length = buffer.readUInt16BE(2); start = 4; }
                if (length === 127) { if (buffer.length < 10) return; length = Number(buffer.readBigUInt64BE(2)); start = 10; }
                assert.ok(length <= 128 * 1024, 'bounded terminal frame');
                if (buffer.length < start + length) return;
                const payload = Buffer.from(buffer.subarray(start, start + length));
                buffer = buffer.subarray(start + length);
                if (opcode === 8) { this.socket.end(); return; }
                if (opcode === 9) { this.send(payload, 10); continue; }
                if (opcode === 1) {
                    this.output = (this.output + payload.toString()).slice(-128 * 1024);
                    if (this.negotiated) this.send('\x02ack:' + payload.length);
                    this.onOutput?.(payload.toString());
                } else if (opcode === 2) {
                    const prefix = payload.subarray(0, 4).toString();
                    if (prefix === 'WMS1') this.negotiated = true;
                    else {
                        assert.equal(prefix, 'WMC1', 'control status stays separate from PTY text');
                        this.states.push(JSON.parse(payload.subarray(4).toString()));
                        if (this.states.length > 256) this.states.shift();
                    }
                }
            }
        });
    }
    get state() { return this.states.at(-1); }
    send(value, opcode = 1) {
        assert.equal(this.readyState, 1, 'WebSocket is open');
        const payload = Buffer.from(value), mask = crypto.randomBytes(4);
        assert.ok(payload.length < 65536);
        const header = Buffer.alloc(payload.length < 126 ? 6 : 8);
        header[0] = 0x80 | opcode;
        if (payload.length < 126) header[1] = 0x80 | payload.length;
        else { header[1] = 0x80 | 126; header.writeUInt16BE(payload.length, 2); }
        mask.copy(header, header.length - 4);
        for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i % 4];
        this.socket.write(Buffer.concat([header, payload]));
    }
    close() { this.socket.destroy(); }
}

async function main() {
    assert.notEqual(process.platform, 'win32', 'this smoke uses a POSIX shell and stty');
    assert.ok(process.argv[2], 'provide a freshly built binary path');
    const binary = path.resolve(process.argv[2]);
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-shell-ownership-'));
    const sockets = [];
    let server;
    try {
        const env = { ...process.env, HOME: temporary, USERPROFILE: temporary, SHELL: '/bin/sh' };
        delete env.HOST; delete env.PORT;
        const setup = spawn(binary, ['--root', temporary, '--setpass', 'ownership-smoke-password'], { env, stdio: 'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0, 'isolated password setup');
        await fs.writeFile(path.join(temporary, 'config.json'), JSON.stringify({ terminal_home: temporary }));
        server = spawn(binary, ['--root', temporary, '--host', '127.0.0.1', '--port', '0'], { env, stdio: 'pipe' });
        let logs = '';
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        const base = await until(() => logs.match(/listening on (http:\/\/\S+)/)?.[1], 'server listener');
        async function loginCookie() {
            const response = await fetch(base + '/login', {
                method: 'POST', redirect: 'manual',
                headers: { 'content-type': 'application/x-www-form-urlencoded' },
                body: 'password=ownership-smoke-password'
            });
            assert.ok([302, 303].includes(response.status), 'independent authenticated client');
            return response.headers.get('set-cookie').split(';')[0];
        }
        const cookies = [];
        for (let index = 0; index < 12; index++) cookies.push(await loginCookie());
        assert.equal(new Set(cookies).size, cookies.length, 'every writer has an independent login');
        const [cookie, secondCookie] = cookies;
        async function api(route, body, method = body === undefined ? 'GET' : 'POST') {
            return fetch(base + route, {
                method, headers: { cookie, 'content-type': 'application/json' },
                body: body === undefined ? undefined : JSON.stringify(body)
            });
        }
        const created = await api('/api/shell/sessions', { type: 'user' });
        assert.equal(created.status, 200);
        const { id } = await created.json();
        async function open(sid, sessionCookie, options = '&output_ack=true&control=true') {
            const url = base.replace(/^http/, 'ws') + '/ws/shell?sid=' + encodeURIComponent(sid) + options;
            const socket = new ShellSocket(url, sessionCookie);
            sockets.push(socket);
            await until(() => socket.httpStatus || socket.readyState === 3, 'WebSocket upgrade response');
            return socket;
        }
        async function connect(sid = id, sessionCookie = cookie) {
            const socket = await open(sid, sessionCookie);
            assert.equal(socket.httpStatus, 101, 'authenticated WebSocket upgrade');
            await until(() => socket.state && socket.negotiated, 'terminal control negotiation');
            assert.deepEqual(socket.errors, []);
            return socket;
        }
        const exists = file => fs.stat(path.join(temporary, file)).then(() => true, () => false);
        const read = file => fs.readFile(path.join(temporary, file), 'utf8').catch(() => '');
        assert.equal((await open(id, '')).httpStatus, 401, 'shared input still requires login');
        const first = await connect();
        assert.equal(first.state.controlled, true, 'first client controls resize and deletion');
        assert.equal(first.state.shared_input, true, 'input sharing is advertised');
        assert.equal(first.state.participants, 1);
        const originalKey = first.state.controller_key;
        assert.ok(typeof originalKey === 'string' && originalKey.length >= 16, 'server-generated owner key');
        const second = await connect(id, secondCookie);
        const closeIfAlone = (sid, key) => api(`/api/shell/sessions/${sid}?controller_key=${encodeURIComponent(key)}&if_alone=true`, undefined, 'DELETE');
        const racedClose = await closeIfAlone(id, originalKey);
        assert.equal(racedClose.status, 200);
        assert.equal((await racedClose.json()).ended, false, 'a new participant prevents an ordinary close from killing the shared process');
        const others = await Promise.all(cookies.slice(2).map(login => connect(id, login)));
        const sharedClients = [first, second, ...others];
        await until(() => sharedClients.every(client => client.state.participants === sharedClients.length), 'all twelve participants see the shared count');
        for (const client of sharedClients.slice(1)) {
            assert.equal(client.state.controlled, false, 'joining does not take resize/delete control');
            assert.equal(client.state.controller_key, null, 'only the controller receives its key');
            assert.equal(client.state.available, false);
            assert.equal(client.state.shared_input, true);
        }

        // Large messages exceed a typical single PTY write. Capture the raw
        // stream so line editing, input echo and canonical line limits cannot
        // hide dropped or interleaved bytes. Arrival order may vary by socket.
        const blockSize = 24 * 1024;
        const blocks = sharedClients.map((_, i) => String.fromCharCode(65 + i).repeat(blockSize));
        second.send(`mode=$(stty -g); stty raw -echo; printf '\\162eady-blocks'; head -c ${blocks.length * blockSize} > blocks; stty "$mode"; printf '\\144one-blocks\\n'\r`);
        await until(() => first.output.includes('ready-blocks'), 'raw PTY reader ready');
        sharedClients.forEach((client, i) => client.send(blocks[i], i % 2 ? 2 : 1));
        await until(() => sharedClients.every(client => client.output.includes('done-blocks')), 'text and binary input complete for all writers');
        const recorded = await read('blocks');
        assert.equal(recorded.length, blocks.length * blockSize);
        const received = blocks.map((_, i) => recorded.slice(i * blockSize, (i + 1) * blockSize));
        assert.deepEqual(received.map(block => blocks.indexOf(block)).sort((a, b) => a - b), blocks.map((_, i) => i), 'each message arrives intact exactly once');

        // Fill the PTY input buffer while the foreground process is writing
        // instead of reading. The paste must not block ACKs, output or Leave.
        const pasting = await connect(id, secondCookie);
        first.send(`mode=$(stty -g); stty raw -echo; printf '\\160aste-ready'; sleep 0.2; printf '\\160aste-progress'; sleep 2; head -c 49152 > pasted; stty "$mode"; printf '\\160aste-done\\n'\r`);
        await until(() => pasting.output.includes('paste-ready'), 'pasting device ready');
        pasting.send('v'.repeat(49152));
        await until(() => pasting.output.includes('paste-progress'), 'pasting device receives output while its write is blocked', 1500);
        pasting.close();
        await until(() => first.state.participants === 12, 'blocked paste does not retain the viewer', 1200);
        await until(() => first.output.includes('paste-done'), 'accepted paste drains after Leave');
        assert.equal(await read('pasted'), 'v'.repeat(49152));

        const independentCreated = await api('/api/shell/sessions', { type: 'user' });
        assert.equal(independentCreated.status, 200);
        const { id: independentId } = await independentCreated.json();
        assert.notEqual(independentId, id);
        const independent = await connect(independentId);
        assert.equal(independent.state.controlled, true, 'another terminal has its own controller');
        const independentKey = independent.state.controller_key;
        assert.notEqual(independentKey, originalKey);
        independent.send('\x0197;29');
        await until(() => independent.state.cols === 97 && independent.state.rows === 29, 'independent terminal grid');
        assert.equal(first.state.controlled, true, 'opening another terminal preserves the first controller');
        assert.equal(second.state.controlled, false, 'another terminal does not change control');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(independentKey), undefined, 'DELETE')).status, 409, 'a controller key cannot authorize a different terminal');

        first.send('\x01111;33');
        await until(() => sharedClients.every(client => client.state.cols === 111 && client.state.rows === 33), 'all participants receive the same grid');
        second.send('\x0157;17');
        second.send("stty size > grid; printf '\\163hared-output-marker\\n'\r", 2);
        independent.send('stty size > independent-grid; printf independent > independent-owner\r');
        await until(() => exists('independent-owner'), 'two terminals can execute concurrently');
        await until(() => sharedClients.every(client => client.output.includes('shared-output-marker')), 'every participant receives live output');
        assert.equal((await read('grid')).trim(), '33 111', 'only the controller can resize');
        assert.equal((await read('independent-grid')).trim(), '29 97', 'each terminal keeps its own grid');
        assert.equal((await api('/api/shell/sessions/' + id, undefined, 'DELETE')).status, 409, 'plain HTTP cannot delete an attached terminal');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=wrong', undefined, 'DELETE')).status, 409);

        second.send('\x02control:take');
        await until(() => second.state.controlled && !first.state.controlled, 'explicit takeover reaches both machines');
        assert.equal(independent.state.controlled, true, 'taking one terminal leaves other controllers active');
        const secondKey = second.state.controller_key;
        assert.notEqual(secondKey, originalKey, 'takeover rotates capability');
        assert.equal(first.state.controller_key, null, 'old client loses owner capability');
        second.send('\x01120;40');
        await until(() => first.state.cols === 120 && first.state.rows === 40, 'new controller resizes');
        first.send('\x0157;17');
        first.send('stty size > grid-after-takeover\r');
        await until(async () => (await read('grid-after-takeover')).trim() === '40 120', 'former controller can type but cannot resize');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(originalKey), undefined, 'DELETE')).status, 409, 'old owner key cannot delete after takeover');

        const legacyWrite = await api('/api/shell/write', { tab_id: id, input: 'printf bad > forbidden-legacy\r' });
        assert.equal(legacyWrite.status, 404, 'legacy write cannot address a modern terminal');
        assert.equal((await api('/api/shell/close', { tab_id: id })).status, 200);
        assert.ok((await (await api('/api/shell/sessions')).json()).some(session => session.id === id), 'legacy close cannot remove a modern terminal');
        assert.equal(await exists('forbidden-legacy'), false);
        assert.equal((await api('/api/shell/init', { tab_id: 'ownership-polling' })).status, 200);
        assert.equal((await api('/api/shell/init', { tab_id: 'ownership-polling' })).status, 409, 'duplicate legacy init cannot replace another process');
        const polling = await open('legacy:ownership-polling', cookie);
        assert.ok([400, 409].includes(polling.httpStatus), 'polling and WebSocket ownership cannot mix');
        assert.equal((await api('/api/shell/write', { tab_id: 'ownership-polling', input: 'printf legacy > legacy-result\r' })).status, 200);
        await until(async () => await read('legacy-result') === 'legacy', 'legacy polling still accepts input');
        await api('/api/shell/close', { tab_id: 'ownership-polling' });

        const legacy = await open(id, secondCookie, '');
        assert.equal(legacy.httpStatus, 101);
        legacy.send("printf '\\154egacy-joined\\n'\r");
        await until(() => legacy.output.includes('legacy-joined') && first.state.participants === 13, 'legacy WebSocket joins the same PTY');
        assert.equal(legacy.state, undefined, 'plain WebSockets keep the original text-only stream');
        assert.equal(legacy.negotiated, false);
        legacy.close();
        await until(() => first.state.participants === 12, 'legacy disconnect updates participant count');

        second.send('\x02control:release');
        await until(() => first.state.available && second.state.available && !second.state.controlled, 'explicit release advertises vacant ownership');
        assert.equal(second.state.controller_key, null);
        second.send('printf shared > while-released\r');
        await until(async () => await read('while-released') === 'shared', 'release keeps input enabled');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(secondKey), undefined, 'DELETE')).status, 409, 'released key cannot delete');
        first.send('\x02control:take');
        await until(() => first.state.controlled && !second.state.available, 'participant can acquire a released terminal');
        // A capability belongs to a live WebSocket and remains stable while
        // that connection retakes control. The later reconnect below gets a
        // different key, so a released key cannot authorize it.
        assert.equal(first.state.controller_key, originalKey, 'reacquiring restores the live connection capability');
        first.close();
        await until(() => second.state.controlled && second.state.participants === 11 && !second.state.available, 'disconnect promotes the earliest remaining connection');
        assert.equal(second.state.controller_key, secondKey);
        second.send('\x01101;32');
        await until(() => others.every(client => client.state.rows === 32 && client.state.cols === 101 && !client.state.controlled), 'promoted controller resizes for remaining participants');
        independent.send('printf still-running > independent-after-disconnect\r');
        await until(() => exists('independent-after-disconnect'), 'disconnecting another terminal does not stop input');
        const third = await connect();
        assert.equal(third.state.controlled, false, 'reconnect joins shared input without silently taking control');
        assert.equal(third.state.participants, 12);
        await until(() => third.output.includes('shared-output-marker'), 'reconnected client receives history');
        third.send('printf reconnected > after-reconnect\r');
        await until(async () => await read('after-reconnect') === 'reconnected', 'reconnect accepts input before takeover');
        third.send('\x02control:take');
        await until(() => third.state.controlled && !second.state.controlled, 'reconnected client can take resize/delete control');
        assert.notEqual(third.state.controller_key, originalKey, 'reconnect gets a new capability');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(originalKey), undefined, 'DELETE')).status, 409, 'disconnected key stays invalid');

        // Fill the shared budget across both tabs. Plain WebSockets also count
        // but do not receive a control packet for every join and departure.
        const extra = await Promise.all(Array.from({ length: 128 - 12 - 1 }, () => open(id, cookie, '')));
        assert.ok(extra.every(client => client.httpStatus === 101));
        await until(() => third.state.participants === 127, 'one tab can use all spare Shell connections');
        assert.equal((await open(independentId, cookie)).httpStatus, 429, 'budget applies across tabs');
        extra[0].close();
        await until(() => third.state.participants === 126, 'disconnect frees a connection slot');
        const replacement = await connect(independentId);
        assert.equal(replacement.state.participants, 2, 'another tab can reuse the slot');
        const removed = await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(third.state.controller_key), undefined, 'DELETE');
        assert.equal(removed.status, 200, 'current controller can close its process');
        await until(() => [...sharedClients, third, ...extra].every(client => client.readyState === 3), 'delete closes every attached socket');
        const afterDelete = await connect(independentId);
        assert.equal(afterDelete.state.participants, 3, 'deletion returns connection slots');
        assert.ok(!(await (await api('/api/shell/sessions')).json()).some(session => session.id === id));
        independent.send('stty size > independent-final-grid; printf alive > independent-after-delete\r');
        await until(() => exists('independent-after-delete'), 'closing one terminal preserves another live process');
        assert.equal((await read('independent-final-grid')).trim(), '29 97', 'other terminal keeps its grid through takeover and close');
        replacement.close();
        afterDelete.close();
        await until(() => independent.state.participants === 1, 'only the independent owner remains');
        const soloClose = await closeIfAlone(independentId, independentKey);
        assert.equal(soloClose.status, 200);
        assert.equal((await soloClose.json()).ended, true, 'a sole owner can close normally');
        await until(() => sockets.every(socket => socket.readyState === 3), 'all test transports closed');
        assert.deepEqual(await (await api('/api/shell/sessions')).json(), [], 'test sessions cleaned up');
        for (const socket of sockets) assert.deepEqual(socket.errors, [], 'no transport failure during arbitration');
        console.log('Terminal sharing passed: twelve logins, atomic text/binary input, resize/delete control, promotion, reconnect, legacy compatibility and 128 shared slots with cleanup.');
    } finally {
        for (const socket of sockets) socket.close();
        if (server && server.exitCode === null && server.signalCode === null) {
            server.kill('SIGTERM');
            await Promise.race([once(server, 'exit'), pause(5000)]);
            if (server.exitCode === null && server.signalCode === null) server.kill('SIGKILL');
        }
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
module.exports = { ShellSocket };
if (require.main === module) main().catch(error => { console.error(error); process.exitCode = 1; });
