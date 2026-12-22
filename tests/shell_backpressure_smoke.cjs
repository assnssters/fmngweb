// Native Linux/macOS PTY output flow control; uses only temporary state.
// node tests/shell_backpressure_smoke.cjs ./target/release/winmng
// SHELL_FLOW_RELAY=1 also carries the PTY stream over the outbound relay.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const { once, EventEmitter } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 15000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        if (await check()) return;
        await pause(15);
    }
    throw new Error('Timed out: ' + label);
}

// Cookie-bearing WebSocket using Node core only; the server emits complete,
// unfragmented terminal messages, each bounded by its replay/output windows.
class ShellSocket extends EventEmitter {
    readyState = 0;
    constructor(address, cookie) {
        super();
        const url = new URL(address);
        this.socket = net.connect(Number(url.port), url.hostname);
        const key = crypto.randomBytes(16).toString('base64');
        let buffer = Buffer.alloc(0);
        this.socket.on('error', error => this.emit('error', error));
        this.socket.on('close', () => { this.readyState = 3; this.emit('close'); });
        this.socket.on('connect', () => this.socket.write(`GET ${url.pathname}${url.search} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\nCookie: ${cookie}\r\n\r\n`));
        this.socket.on('data', bytes => {
            buffer = Buffer.concat([buffer, bytes]);
            if (!this.readyState) {
                const end = buffer.indexOf('\r\n\r\n');
                if (end < 0) return;
                const headers = buffer.subarray(0, end).toString();
                assert.match(headers, /^HTTP\/1\.1 101\b/);
                const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
                assert.ok(headers.toLowerCase().includes('sec-websocket-accept: ' + accept.toLowerCase()));
                buffer = buffer.subarray(end + 4);
                this.readyState = 1;
                this.emit('open');
            }
            while (buffer.length >= 2) {
                const opcode = buffer[0] & 15;
                let length = buffer[1] & 127, start = 2;
                if (length === 126) { if (buffer.length < 4) return; length = buffer.readUInt16BE(2); start = 4; }
                if (length === 127) { if (buffer.length < 10) return; length = Number(buffer.readBigUInt64BE(2)); start = 10; }
                assert.ok(length <= 128 * 1024, 'bounded server frame');
                if (buffer.length < start + length) return;
                const payload = Buffer.from(buffer.subarray(start, start + length));
                buffer = buffer.subarray(start + length);
                if (opcode === 8) { this.socket.end(); return; }
                if (opcode === 9) { this.send(payload, 10); continue; }
                if (opcode === 1) this.emit('message', { data: payload.toString() });
                if (opcode === 2) this.emit('message', { data: payload.buffer.slice(payload.byteOffset, payload.byteOffset + payload.byteLength) });
            }
        });
    }
    addEventListener(name, callback) { this.on(name, callback); }
    send(value, opcode = 1) {
        const payload = Buffer.from(value), mask = crypto.randomBytes(4);
        assert.ok(payload.length < 65536 * 16);
        const header = Buffer.alloc(payload.length < 126 ? 6 : 8);
        header[0] = 0x80 | opcode;
        if (payload.length < 126) header[1] = 0x80 | payload.length;
        else if (payload.length < 65536) { header[1] = 0x80 | 126; header.writeUInt16BE(payload.length, 2); }
        else { header[1] = 0x80 | 127; header.writeBigUInt64BE(BigInt(payload.length), 2); }
        mask.copy(header, header.length - 4);
        for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i % 4];
        this.socket.write(Buffer.concat([header, payload]));
    }
    close() { this.socket.destroy(); }
}
async function main() {
    if (process.platform === 'win32') throw new Error('This smoke requires a POSIX shell and head/tr');
    const binary = path.resolve(process.argv[2] || './target/release/winmng');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-shell-flow-'));
    const viaRelay = process.env.SHELL_FLOW_RELAY === '1';
    let server, relay, socket, stalled;
    try {
        const env = { ...process.env, HOME: temporary, USERPROFILE: temporary, SHELL: '/bin/sh',
            WINMNG_RELAY_TOKEN: crypto.randomBytes(24).toString('hex') };
        const setup = spawn(binary, ['--root', temporary, '--setpass', 'temporary-smoke-password'], { env, stdio: 'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0);
        let relayBase;
        if (viaRelay) {
            relay = spawn(binary, ['--root', path.join(temporary, 'relay'), '--relay', '--host', '127.0.0.1', '--port', '0'], { env, stdio: 'pipe' });
            let relayLogs = '';
            relay.stdout.on('data', bytes => { relayLogs += bytes; });
            relay.stderr.on('data', bytes => { relayLogs += bytes; });
            await until(() => /listening on (http:\/\/\S+)/.test(relayLogs), 'relay listen');
            relayBase = relayLogs.match(/listening on (http:\/\/\S+)/)[1];
        }
        server = spawn(binary, ['--root', temporary, '--host', '127.0.0.1', '--port', '0',
            ...(viaRelay ? ['--server', relayBase] : [])], { env, stdio: 'pipe' });
        let logs = '';
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        await until(() => /listening on (http:\/\/\S+)/.test(logs), 'listen');
        let base = logs.match(/listening on (http:\/\/\S+)/)[1];
        let wsBase = base.replace(/^http/, 'ws') + '/ws/shell';
        if (viaRelay) {
            let clientId;
            await until(async () => {
                try { clientId = (await fs.readFile(path.join(temporary, 'winmng_client_id.txt'), 'utf8')).trim(); }
                catch (error) { if (error.code === 'ENOENT') return false; throw error; }
                return !!clientId;
            }, 'relay client identity');
            await until(async () => {
                const result = await fetch(relayBase + '/api/clients').then(response => response.json());
                return result.clients.some(client => client.id === clientId && client.online);
            }, 'outbound manager online');
            base = relayBase + '/winmng/' + clientId + '/web';
            wsBase = relayBase.replace(/^http/, 'ws') + '/winmng/' + clientId + '/wsp/ws/shell';
        }
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'password=temporary-smoke-password' });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        const create = await fetch(base + '/api/shell/sessions', { method: 'POST',
            headers: { cookie, 'content-type': 'application/json' }, body: '{"type":"user"}' });
        assert.equal(create.status, 200);
        const { id } = await create.json();
        socket = new ShellSocket(wsBase + '?sid=' + id + '&output_ack=true', cookie);
        let negotiated = false, paused = false, output = '', received = 0, closes = 0;
        const pending = [];
        socket.addEventListener('close', () => { closes++; });
        socket.addEventListener('message', event => {
            if (event.data instanceof ArrayBuffer) {
                assert.equal(Buffer.from(event.data).toString(), 'WMS1');
                negotiated = true;
                return;
            }
            output += event.data;
            const bytes = Buffer.byteLength(event.data);
            received += bytes;
            if (paused) pending.push(bytes);
            else if (socket.readyState === 1) socket.send('\x02ack:' + bytes);
        });
        await once(socket, 'open');
        await until(() => negotiated && output.length > 0, 'flow-control negotiation');
        socket.send("stty -echo; printf '\\162eady-flow\\n'\r");
        await until(() => output.includes('ready-flow'), 'shell ready');
        await pause(50);
        paused = true;
        output = '';
        const initial = received;
        socket.send("printf '\\142urst-start\\n'; head -c 2097152 /dev/zero | tr '\\000' x; printf '\\nburst-end\\n'\r");
        await until(() => output.includes('burst-start'), 'burst begins');
        await pause(500);
        const heldBytes = received - initial;
        assert.ok(heldBytes <= 512 * 1024 + 8192, `unparsed output is bounded, received ${heldBytes}`);
        assert.ok(heldBytes >= 64 * 1024, 'output keeps flowing before the window fills');
        assert.equal(closes, 0, 'slow rendering does not reconnect/replay');
        paused = false;
        while (pending.length) socket.send('\x02ack:' + pending.shift());
        await until(() => output.includes('burst-end'), 'lossless output after renderer resumes');
        const data = output.slice(output.indexOf('burst-start\r\n') + 'burst-start\r\n'.length, output.indexOf('\r\nburst-end'));
        assert.equal(data.length, 2097152, 'all command output survives backpressure');
        assert.equal(data, 'x'.repeat(2097152));
        paused = true;
        output = '';
        socket.send('yes stalled-flow\r');
        await until(() => pending.reduce((sum, bytes) => sum + bytes, 0) >= 65536, 'continuous output stalls');
        socket.send('\x03');
        await pause(100);
        paused = false;
        while (pending.length) socket.send('\x02ack:' + pending.shift());
        socket.send("printf '\\162esponsive-flow\\n'\r");
        await until(() => output.includes('responsive-flow'), 'Ctrl+C remains responsive while output is stalled');
        assert.equal(closes, 0);
        // A second device that stops acknowledging output must not freeze the
        // foreground reader or delay the next interactive command for everyone.
        stalled = new ShellSocket(wsBase + '?sid=' + id + '&output_ack=true&control=true', cookie);
        let stalledBytes = 0, catchingUp = false, finalReplay = '';
        const starts = [];
        stalled.on('message', ({ data }) => {
            if (typeof data === 'string') {
                if (!catchingUp) stalledBytes += Buffer.byteLength(data);
                else {
                    finalReplay += data;
                    stalled.send('\x02ack:' + Buffer.byteLength(data));
                }
            } else if (Buffer.from(data).subarray(0, 4).toString() === 'WMC1') {
                const state = JSON.parse(Buffer.from(data).subarray(4).toString());
                if (state.output_start != null) starts.push(state.output_start);
            }
        });
        await until(() => stalledBytes >= 65536, 'second viewer fills its output window');
        output = '';
        const began = performance.now();
        socket.send("head -c 1048576 /dev/zero | tr '\\000' z; printf '\\nshared-done\\n'\r");
        await until(() => output.includes('shared-done'), 'foreground reader during a stalled peer', 3000);
        assert.ok(output.includes('z'.repeat(1048576)), 'the active reader sees the entire burst');
        assert.ok(stalledBytes <= 512 * 1024 + 8192, `stalled peer bounded to one window, got ${stalledBytes}`);
        assert.equal(closes, 0, 'healthy socket remains connected');
        console.log(`Active reader received 1 MiB in ${Math.round(performance.now() - began)} ms with another viewer stalled.`);
        output = '';
        socket.send("printf '\\145xit-flow\\n'; exit\r");
        await until(() => closes === 1, 'session exit after final output');
        assert.ok(output.includes('exit-flow'), 'final PTY output reaches the renderer before close');
        catchingUp = true;
        stalled.send('\x02ack:' + stalledBytes);
        // The backlog left in the session ring is replayed in full; ack it too
        // so the lagging viewer can reach the end of the session.
        const drainReplay = setInterval(() => { if (stalled.readyState === 1 && finalReplay) stalled.send('\x02ack:' + Buffer.byteLength(finalReplay)); }, 20);
        await until(() => stalled.readyState === 3, 'lagging renderer receives final replay and closes');
        clearInterval(drainReplay);
        assert.ok(finalReplay.includes('exit-flow'), 'a slow participant still receives the end of the session');
        assert.ok(starts.length === 2 && starts[1] > starts[0] + stalledBytes, 'gap is explicitly signalled before replay');
        assert.equal(Buffer.byteLength(finalReplay), 80000, 'bounded final replay');
        const legacyCreate = await fetch(base + '/api/shell/sessions', { method: 'POST',
            headers: { cookie, 'content-type': 'application/json' }, body: '{}' });
        const legacy = await legacyCreate.json();
        socket = new ShellSocket(wsBase + '?sid=' + legacy.id, cookie);
        let legacyOutput = '';
        socket.addEventListener('message', event => {
            assert.equal(typeof event.data, 'string', 'legacy clients keep the original terminal text stream');
            legacyOutput += event.data;
        });
        await once(socket, 'open');
        socket.send("printf '\\154egacy-flow\\n'\r");
        await until(() => legacyOutput.includes('legacy-flow'), 'legacy clients work without output ACK');
        console.log(`Terminal flow control passed${viaRelay ? ' through outbound relay' : ''}: ${heldBytes} bytes queued during a 500 ms parser stall; 2 MiB replayed losslessly; Ctrl+C stayed responsive.`);
    } finally {
        stalled?.close();
        socket?.close();
        if (server && server.exitCode === null) {
            server.kill('SIGTERM');
            await Promise.race([once(server, 'exit'), pause(5000)]);
            if (server.exitCode === null && server.signalCode === null) server.kill('SIGKILL');
        }
        if (relay && relay.exitCode === null && relay.signalCode === null) {
            relay.kill('SIGTERM');
            await Promise.race([once(relay, 'exit'), pause(5000)]);
            if (relay.exitCode === null && relay.signalCode === null) relay.kill('SIGKILL');
        }
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
