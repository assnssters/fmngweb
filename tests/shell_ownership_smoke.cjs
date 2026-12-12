// Two clients share one terminal safely while separate terminals stay usable.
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
                    this.send('\x02ack:' + payload.length);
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
        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=ownership-smoke-password'
        });
        assert.ok([302, 303].includes(login.status), 'authenticated fixture');
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function api(route, body, method = body === undefined ? 'GET' : 'POST') {
            return fetch(base + route, {
                method, headers: { cookie, 'content-type': 'application/json' },
                body: body === undefined ? undefined : JSON.stringify(body)
            });
        }
        const created = await api('/api/shell/sessions', { type: 'user' });
        assert.equal(created.status, 200);
        const { id } = await created.json();
        const socketUrl = sid => base.replace(/^http/, 'ws') + '/ws/shell?sid=' + encodeURIComponent(sid) + '&output_ack=true&control=true';
        async function connect(sid = id) {
            const socket = new ShellSocket(socketUrl(sid), cookie);
            sockets.push(socket);
            await until(() => socket.state && socket.negotiated, 'terminal control negotiation');
            assert.deepEqual(socket.errors, []);
            return socket;
        }
        const exists = file => fs.stat(path.join(temporary, file)).then(() => true, () => false);
        const read = file => fs.readFile(path.join(temporary, file), 'utf8').catch(() => '');
        const first = await connect();
        assert.equal(first.state.controlled, true, 'first client owns input');
        const originalKey = first.state.controller_key;
        assert.ok(typeof originalKey === 'string' && originalKey.length >= 16, 'server-generated owner key');
        const second = await connect();
        assert.equal(second.state.controlled, false, 'second machine starts read-only');
        assert.equal(second.state.controller_key, null, 'viewers never receive owner key');
        assert.equal(second.state.available, false);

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
        assert.equal(second.state.controlled, false, 'another terminal does not change viewer permissions');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(independentKey), undefined, 'DELETE')).status, 409, 'a controller key cannot authorize a different terminal');

        first.send('\x01111;33');
        await until(() => first.state.cols === 111 && second.state.cols === 111 && second.state.rows === 33, 'shared owner terminal grid');
        second.send('printf bad > forbidden-text\r');
        second.send('printf bad > forbidden-binary\r', 2);
        second.send('\x0157;17');
        first.send("stty size > grid; printf owner > first-owner; printf '\\163hared-output-marker\\n'\r");
        independent.send('stty size > independent-grid; printf independent > independent-owner\r');
        await until(() => exists('first-owner'), 'owner input executes');
        await until(() => exists('independent-owner'), 'two terminal owners can execute concurrently');
        await until(() => second.output.includes('shared-output-marker'), 'read-only client receives live output');
        assert.equal((await read('grid')).trim(), '33 111', 'viewer cannot resize owner terminal');
        assert.equal((await read('independent-grid')).trim(), '29 97', 'each terminal keeps its own grid');
        assert.equal(await exists('forbidden-text'), false, 'viewer text cannot reach PTY');
        assert.equal(await exists('forbidden-binary'), false, 'viewer binary cannot bypass ownership');
        assert.equal((await api('/api/shell/sessions/' + id, undefined, 'DELETE')).status, 409, 'plain HTTP cannot delete an attached terminal');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=wrong', undefined, 'DELETE')).status, 409);

        second.send('\x02control:take');
        await until(() => second.state.controlled && !first.state.controlled, 'explicit takeover reaches both machines');
        assert.equal(independent.state.controlled, true, 'taking one terminal leaves other controllers active');
        const secondKey = second.state.controller_key;
        assert.notEqual(secondKey, originalKey, 'takeover rotates capability');
        assert.equal(first.state.controller_key, null, 'old client loses owner capability');
        first.send('printf bad > forbidden-after-takeover\r');
        second.send('printf second > second-owner\r');
        await until(() => exists('second-owner'), 'new owner input executes');
        await pause(100);
        assert.equal(await exists('forbidden-after-takeover'), false, 'old owner becomes read-only');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(originalKey), undefined, 'DELETE')).status, 409, 'old owner key cannot delete after takeover');

        const legacyWrite = await api('/api/shell/write', { tab_id: id, input: 'printf bad > forbidden-legacy\r' });
        assert.equal(legacyWrite.status, 404, 'legacy write cannot address a modern terminal');
        assert.equal((await api('/api/shell/close', { tab_id: id })).status, 200);
        assert.ok((await (await api('/api/shell/sessions')).json()).some(session => session.id === id), 'legacy close cannot remove a modern terminal');
        assert.equal(await exists('forbidden-legacy'), false);
        assert.equal((await api('/api/shell/init', { tab_id: 'ownership-polling' })).status, 200);
        assert.equal((await api('/api/shell/init', { tab_id: 'ownership-polling' })).status, 409, 'duplicate legacy init cannot replace another process');
        const polling = new ShellSocket(socketUrl('legacy:ownership-polling'), cookie);
        sockets.push(polling);
        await until(() => polling.httpStatus, 'polling session websocket rejected');
        assert.ok([400, 409].includes(polling.httpStatus), 'polling and WebSocket ownership cannot mix');
        await api('/api/shell/close', { tab_id: 'ownership-polling' });

        second.send('\x02control:release');
        await until(() => first.state.available && second.state.available && !second.state.controlled, 'explicit release advertises vacant ownership');
        assert.equal(second.state.controller_key, null);
        first.send('\x02control:take');
        await until(() => first.state.controlled && !second.state.available, 'viewer can acquire a released terminal');
        // A capability belongs to a live WebSocket and remains stable while
        // that connection retakes control. The later reconnect below gets a
        // different key, so a released key cannot authorize it.
        assert.equal(first.state.controller_key, originalKey, 'reacquiring restores the live connection capability');
        first.close();
        await until(() => second.state.available, 'disconnect releases controller ownership');
        independent.send('printf still-running > independent-after-disconnect\r');
        await until(() => exists('independent-after-disconnect'), 'disconnecting another terminal does not stop input');
        const third = await connect();
        assert.equal(third.state.controlled, true, 'new connection acquires a vacant terminal');
        await until(() => !second.state.available, 'remaining viewer learns reconnect ownership');
        assert.equal((await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(secondKey), undefined, 'DELETE')).status, 409, 'disconnected/released key stays invalid');
        third.send('printf third > third-owner\r');
        await until(() => exists('third-owner'), 'reconnected controller executes input');
        const removed = await api('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(third.state.controller_key), undefined, 'DELETE');
        assert.equal(removed.status, 200, 'current controller can close its process');
        assert.ok(!(await (await api('/api/shell/sessions')).json()).some(session => session.id === id));
        independent.send('stty size > independent-final-grid; printf alive > independent-after-delete\r');
        await until(() => exists('independent-after-delete'), 'closing one terminal preserves another live process');
        assert.equal((await read('independent-final-grid')).trim(), '29 97', 'other terminal keeps its grid through takeover and close');
        assert.equal((await api('/api/shell/sessions/' + independentId + '?controller_key=' + encodeURIComponent(independentKey), undefined, 'DELETE')).status, 200);
        for (const socket of sockets) assert.deepEqual(socket.errors, [], 'no transport failure during arbitration');
        console.log('Terminal ownership passed: concurrent independent terminals, two viewers, input/resize isolation, takeover/release/reconnect, owner-only deletion and legacy isolation.');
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
