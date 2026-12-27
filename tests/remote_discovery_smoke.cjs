// Linux end-to-end discovery against a freshly built binary. Requires Xvfb,
// Node and a C compiler with Xlib headers; xauth enables authenticated Xvfb.
// node tests/remote_discovery_smoke.cjs ./target/release/winmng
// X11 uses real isolated servers. Wayland uses Unix sockets + a grim fixture,
// not a real compositor. No requests control any display outside this fixture.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const { constants } = require('node:fs');
const path = require('node:path');
const net = require('node:net');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 10000) {
    const deadline = performance.now() + timeout;
    let last;
    while (performance.now() < deadline) {
        try { const value = await check(); if (value) return value; }
        catch (error) { if (error instanceof assert.AssertionError) throw error; last = error; }
        await pause(20);
    }
    throw new Error(`Timed out: ${label}${last ? ` (${last.message})` : ''}`);
}
async function timed(promise, label, timeout = 10000) {
    let timer;
    return Promise.race([promise, new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`Timed out: ${label}`)), timeout);
    })]).finally(() => clearTimeout(timer));
}
function start(children, program, args, options = {}) {
    const child = spawn(program, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
    children.push(child);
    child.output = '';
    for (const stream of [child.stdout, child.stderr]) {
        stream?.on('data', bytes => { child.output = (child.output + bytes).slice(-65536); });
    }
    child.finished = new Promise(resolve => {
        child.once('exit', (code, signal) => resolve({ code, signal }));
        child.once('error', error => { child.spawnError = error; resolve({ error }); });
    });
    return child;
}
async function stop(child) {
    if (!child || !child.pid || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    try { await timed(child.finished, 'process shutdown', 3000); }
    catch {
        child.kill('SIGKILL');
        await timed(child.finished, 'killed process reaped', 3000);
    }
    assert.ok(child.exitCode !== null || child.signalCode !== null, 'child has been reaped');
}
async function run(children, program, args, options = {}, expectedExit = 0) {
    const child = start(children, program, args, options);
    let result;
    try { result = await timed(child.finished, program, 15000); }
    finally { await stop(child); }
    if (result.error) throw result.error;
    assert.equal(result.code, expectedExit, `${program}: ${child.output}`);
    return child.output;
}
async function available(program) {
    for (const directory of (process.env.PATH || '').split(path.delimiter)) {
        try { await fs.access(path.join(directory, program), constants.X_OK); return true; }
        catch (error) { if (!['ENOENT', 'EACCES', 'ENOTDIR'].includes(error.code)) throw error; }
    }
    return false;
}

// Independent Xlib clients verify pointer position and actual selections on each
// X server. Small clipboard payloads keep this focused on source routing.
const fixtureSource = String.raw`
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <unistd.h>

static void hex(const unsigned char *bytes, unsigned long n) {
    for (unsigned long i = 0; i < n; ++i) printf("%02x", bytes[i]);
}
int main(int argc, char **argv) {
    Display *d = XOpenDisplay(NULL); if (!d) return 2;
    if (argc > 1 && !strcmp(argv[1], "probe")) { XCloseDisplay(d); return 0; }
    setvbuf(stdout, NULL, _IOLBF, 0); setvbuf(stdin, NULL, _IONBF, 0);
    Window root = DefaultRootWindow(d);
    int width = DisplayWidth(d, DefaultScreen(d)), height = DisplayHeight(d, DefaultScreen(d));
    Window window = XCreateSimpleWindow(d, root, 0, 0, width, height, 0, 0, 0x336699);
    XSelectInput(d, window, PropertyChangeMask);
    XStoreName(d, window, "WinMNG isolated discovery smoke");
    XMapRaised(d, window); XSetInputFocus(d, window, RevertToParent, CurrentTime);
    Atom clipboard = XInternAtom(d, "CLIPBOARD", False), utf8 = XInternAtom(d, "UTF8_STRING", False);
    Atom targets = XInternAtom(d, "TARGETS", False), property = XInternAtom(d, "WINMNG_DISCOVERY_CLIP", False);
    unsigned char owned[8192]; unsigned long owned_length = 0;
    XSync(d, False); printf("{\"kind\":\"ready\",\"width\":%d,\"height\":%d}\n", width, height);
    for (;;) {
        while (XPending(d)) {
            XEvent event; XNextEvent(d, &event);
            if (event.type == SelectionRequest) {
                XSelectionRequestEvent *request = &event.xselectionrequest;
                XEvent reply; memset(&reply, 0, sizeof(reply));
                reply.xselection.type = SelectionNotify; reply.xselection.display = d;
                reply.xselection.requestor = request->requestor; reply.xselection.selection = request->selection;
                reply.xselection.target = request->target; reply.xselection.time = request->time;
                Atom p = request->property == None ? request->target : request->property;
                if (request->target == targets) {
                    Atom types[] = { targets, utf8, XA_STRING };
                    XChangeProperty(d, request->requestor, p, XA_ATOM, 32, PropModeReplace, (unsigned char *)types, 3);
                    reply.xselection.property = p;
                } else if (request->target == utf8 || request->target == XA_STRING) {
                    XChangeProperty(d, request->requestor, p, request->target, 8, PropModeReplace, owned, owned_length);
                    reply.xselection.property = p;
                } else reply.xselection.property = None;
                XSendEvent(d, request->requestor, False, 0, &reply); XFlush(d);
            } else if (event.type == SelectionNotify) {
                if (event.xselection.property == None) puts("{\"kind\":\"read\",\"missing\":true}");
                else {
                    Atom type; int format; unsigned long length, remaining; unsigned char *bytes = NULL;
                    XGetWindowProperty(d, window, property, 0, 8192, True, AnyPropertyType, &type, &format, &length, &remaining, &bytes);
                    printf("{\"kind\":\"read\",\"hex\":\"");
                    if (bytes && format == 8) hex(bytes, length);
                    puts("\"}"); if (bytes) XFree(bytes);
                }
            }
        }
        fd_set fds; FD_ZERO(&fds); FD_SET(ConnectionNumber(d), &fds); FD_SET(0, &fds);
        int maximum = ConnectionNumber(d) > 0 ? ConnectionNumber(d) : 0;
        if (select(maximum + 1, &fds, NULL, NULL, NULL) < 0) return 3;
        if (FD_ISSET(0, &fds)) {
            char line[16416]; if (!fgets(line, sizeof(line), stdin)) break;
            if (!strncmp(line, "OWN ", 4)) {
                owned_length = 0;
                for (char *p = line + 4; p[0] && p[1] && p[0] != '\n' && owned_length < sizeof(owned); p += 2) {
                    unsigned int byte; if (sscanf(p, "%2x", &byte) != 1) return 4;
                    owned[owned_length++] = (unsigned char)byte;
                }
                XSetSelectionOwner(d, clipboard, window, CurrentTime); XSync(d, False);
                puts("{\"kind\":\"owned\"}");
            } else if (!strncmp(line, "READ", 4)) {
                XConvertSelection(d, clipboard, utf8, property, window, CurrentTime); XFlush(d);
            } else if (!strncmp(line, "POINTER", 7)) {
                Window returned_root, child; int x, y, wx, wy; unsigned int mask;
                if (!XQueryPointer(d, root, &returned_root, &child, &x, &y, &wx, &wy, &mask)) return 5;
                printf("{\"kind\":\"pointer\",\"x\":%d,\"y\":%d}\n", x, y);
            } else if (!strncmp(line, "QUIT", 4)) break;
        }
    }
    XCloseDisplay(d); return 0;
}
`;

// This executable replaces only grim in the manager's isolated PATH. Every
// invocation records its PID; a hung invocation also starts a child so failed
// probes must clean up the entire helper process group.
const grimSource = `#!${process.execPath}
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const display = process.env.WAYLAND_DISPLAY || '';
const runtime = process.env.XDG_RUNTIME_DIR || '';
const trace = process.env.WINMNG_DISCOVERY_TRACE;
const record = value => fs.appendFileSync(trace, JSON.stringify({ display, runtime, at: Date.now(), ...value }) + '\\n');
record({ kind: 'start', pid: process.pid });
if (runtime !== process.env.WINMNG_DISCOVERY_RUNTIME || process.env.DISPLAY || !fs.statSync(path.join(runtime, display)).isSocket()) process.exit(91);
if (display === 'wayland-hang') {
    const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', 'winmng-discovery-helper=' + trace], { stdio: 'ignore' });
    record({ kind: 'child', pid: child.pid });
    setInterval(() => {}, 1000);
} else if (display === 'wayland-good' || display === 'wayland-late') {
    const [width, height] = display === 'wayland-good' ? [83, 47] : [97, 59];
    const pixels = Buffer.alloc(width * height * 3);
    for (let i = 0; i < pixels.length; i += 3) pixels[i + 1] = 255;
    process.stdout.write(Buffer.concat([Buffer.from('P6\\n' + width + ' ' + height + '\\n255\\n'), pixels]));
    record({ kind: 'end', pid: process.pid });
} else { record({ kind: 'end', pid: process.pid }); process.exit(77); }
`;

// Cookie-bearing WebSocket, adapted from native_remote_smoke.cjs, with no JS
// dependency and a bounded receive buffer. All sent messages fit in 64 KiB.
async function desktopSocket(base, cookie, config, sockets, endpoint = '/ws/rdp') {
    const url = new URL(base), socket = net.connect(Number(url.port), url.hostname);
    sockets.add(socket);
    const messages = [], errors = [];
    socket.on('error', error => errors.push(error));
    await timed(once(socket, 'connect'), 'WebSocket TCP connect', 3000);
    const key = crypto.randomBytes(16).toString('base64');
    let buffer = Buffer.alloc(0), upgraded = false;
    function send(opcode, payload) {
        payload = Buffer.isBuffer(payload) ? payload : Buffer.from(payload);
        assert.ok(payload.length <= 65535, 'bounded outgoing WebSocket message');
        const mask = crypto.randomBytes(4), header = Buffer.alloc(payload.length < 126 ? 6 : 8);
        header[0] = 0x80 | opcode;
        if (payload.length < 126) { header[1] = 0x80 | payload.length; mask.copy(header, 2); }
        else { header[1] = 0x80 | 126; header.writeUInt16BE(payload.length, 2); mask.copy(header, 4); }
        const encoded = Buffer.from(payload);
        for (let i = 0; i < encoded.length; i++) encoded[i] ^= mask[i % 4];
        socket.write(Buffer.concat([header, encoded]));
    }
    socket.on('data', bytes => {
        try {
            buffer = Buffer.concat([buffer, bytes]);
            assert.ok(buffer.length <= 32 * 1024 * 1024, 'bounded WebSocket receive buffer');
            if (!upgraded) {
                const end = buffer.indexOf('\r\n\r\n');
                if (end < 0) return;
                const headers = buffer.subarray(0, end).toString();
                assert.match(headers, /^HTTP\/1\.1 101\b/);
                const expected = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
                assert.ok(headers.split('\r\n').some(line => line.toLowerCase().startsWith('sec-websocket-accept:') && line.split(':').slice(1).join(':').trim() === expected), 'WebSocket accept key');
                buffer = buffer.subarray(end + 4); upgraded = true;
            }
            while (buffer.length >= 2) {
                const opcode = buffer[0] & 15;
                assert.equal(buffer[1] & 128, 0, 'server WebSocket frames are unmasked');
                let length = buffer[1] & 127, offset = 2;
                if (length === 126) { if (buffer.length < 4) return; length = buffer.readUInt16BE(2); offset = 4; }
                if (length === 127) { if (buffer.length < 10) return; length = Number(buffer.readBigUInt64BE(2)); offset = 10; }
                assert.ok(Number.isSafeInteger(length) && length <= 24 * 1024 * 1024, 'bounded desktop frame');
                if (buffer.length < offset + length) return;
                const payload = Buffer.from(buffer.subarray(offset, offset + length));
                buffer = buffer.subarray(offset + length);
                if (opcode === 9) send(10, payload);
                else { messages.push({ opcode, payload }); assert.ok(messages.length <= 512, 'bounded received messages'); }
            }
        } catch (error) { errors.push(error); socket.destroy(); }
    });
    socket.write(`GET ${endpoint} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\nCookie: ${cookie}\r\n\r\n`);
    await until(() => { if (errors.length) throw errors[0]; return upgraded; }, 'WebSocket upgrade', 3000);
    send(1, JSON.stringify(config));
    return { socket, messages, errors, send: value => send(1, JSON.stringify(value)) };
}
function jsonMessages(viewer) {
    if (viewer.errors.length) throw viewer.errors[0];
    return viewer.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload));
}
function jpegSize(bytes) {
    assert.ok(bytes.length >= 12, 'JPEG has a complete header');
    assert.equal(bytes.readUInt16BE(0), 0xffd8, 'JPEG SOI');
    assert.equal(bytes.readUInt16BE(bytes.length - 2), 0xffd9, 'JPEG EOI');
    for (let at = 2; at < bytes.length;) {
        assert.equal(bytes[at++], 0xff, 'JPEG segment marker');
        while (bytes[at] === 0xff) at++;
        const marker = bytes[at++];
        assert.ok(marker !== 0xda && marker !== 0xd9, 'SOF precedes scan data');
        assert.ok(at + 2 <= bytes.length, 'JPEG segment length exists');
        const length = bytes.readUInt16BE(at);
        assert.ok(length >= 2 && at + length <= bytes.length, 'JPEG segment fits the payload');
        if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
            assert.ok(length >= 8, 'JPEG SOF dimensions exist');
            return [bytes.readUInt16BE(at + 5), bytes.readUInt16BE(at + 3)];
        }
        at += length;
    }
    assert.fail('JPEG does not contain a SOF marker');
}
async function firstFrame(viewer, entry) {
    const frame = await until(() => {
        const error = jsonMessages(viewer).find(message => message.error);
        if (error) throw new Error(JSON.stringify(error));
        return viewer.messages.find(message => message.opcode === 2);
    }, `first JPEG from ${entry.display}`, 5000);
    assert.ok(frame.payload.length > 16, 'rectangle header precedes JPEG');
    assert.deepEqual([0, 4, 8, 12].map(offset => frame.payload.readInt32LE(offset)), [0, 0, entry.width, entry.height]);
    assert.deepEqual(jpegSize(frame.payload.subarray(16)), [entry.width, entry.height], 'JPEG is from the selected source');
    assert.ok(jsonMessages(viewer).some(message => message.type === 'desktop_size' && message.width === entry.width && message.height === entry.height), 'matching desktop dimensions announced');
}

async function main() {
    assert.equal(process.platform, 'linux', 'discovery smoke runs on Linux');
    assert.ok(process.argv[2], 'provide a freshly built binary path');
    const binary = path.resolve(process.argv[2]);
    await fs.access(binary, constants.X_OK);
    const temporary = await fs.mkdtemp('/tmp/opencode/winmng-discovery-');
    const children = [], sockets = new Set(), listeners = [], ownedSockets = new Map(), fixtures = [];
    const trace = path.join(temporary, 'grim-trace.jsonl');
    let manager, hungX11, lastList;
    const records = async () => (await fs.readFile(trace, 'utf8').catch(error => {
        if (error.code === 'ENOENT') return ''; throw error;
    })).trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
    async function alive(pid) {
        try {
            const stat = await fs.readFile(`/proc/${pid}/stat`, 'utf8');
            return stat.slice(stat.lastIndexOf(')') + 2).split(' ')[0] !== 'Z';
        } catch (error) { if (error.code === 'ENOENT' || error.code === 'ESRCH') return false; throw error; }
    }
    async function rememberSocket(filename) {
        const stat = await fs.lstat(filename);
        assert.ok(stat.isSocket(), `created a real Unix socket: ${filename}`);
        ownedSockets.set(filename, { dev: stat.dev, ino: stat.ino });
    }
    async function unixListener(filename) {
        const peers = new Set(), server = net.createServer(socket => {
            peers.add(socket); socket.on('error', () => {});
            socket.on('data', () => {}); socket.on('close', () => peers.delete(socket));
            server.accepted++;
        });
        server.accepted = 0;
        server.peers = peers;
        listeners.push(server);
        await timed(new Promise((resolve, reject) => {
            server.once('error', reject); server.listen(filename, resolve);
        }), 'Unix socket listen', 3000);
        await rememberSocket(filename);
        return server;
    }
    async function newXSocket(stale) {
        for (let attempt = 0; attempt < 20; attempt++) {
            const number = crypto.randomInt(40000, 59000), filename = `/tmp/.X11-unix/X${number}`;
            const exists = await fs.lstat(filename).then(() => true, error => { if (error.code === 'ENOENT') return false; throw error; });
            if (exists) continue;
            if (stale) {
                // Exiting without server.close() deliberately leaves one dead
                // socket inode. Its exact path/inode is recorded for cleanup.
                await run(children, process.execPath, ['-e', "require('node:net').createServer().listen(process.argv[1], () => process.exit(0))", filename]);
                await rememberSocket(filename);
                return { number, filename };
            }
            try { return { number, filename, server: await unixListener(filename) }; }
            catch (error) { if (error.code !== 'EADDRINUSE') throw error; }
        }
        throw new Error('Cannot allocate an unused isolated X11 socket');
    }
    try {
        const home = path.join(temporary, 'home'), root = path.join(temporary, 'data');
        const helpers = path.join(temporary, 'helpers'), runtime = path.join(temporary, 'runtime');
        await Promise.all([home, root, helpers, runtime].map(directory => fs.mkdir(directory, { mode: 0o700 })));
        await fs.writeFile(path.join(helpers, 'grim'), grimSource, { mode: 0o755 });
        const executable = path.join(temporary, 'x11-fixture'), source = path.join(temporary, 'fixture.c');
        await fs.writeFile(source, fixtureSource);
        await run(children, 'cc', ['-O2', '-Wall', '-Wextra', source, '-o', executable, '-lX11']);
        const env = { ...process.env, HOME: home, USERPROFILE: home, XDG_RUNTIME_DIR: runtime,
            PATH: helpers + path.delimiter + (process.env.PATH || ''),
            WINMNG_DISCOVERY_TRACE: trace, WINMNG_DISCOVERY_RUNTIME: runtime };
        for (const name of ['DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'XDG_SESSION_TYPE', 'HOST', 'PORT',
            'WINMNG_REMOTE_BACKEND', 'WINMNG_GPU_CARD', 'WINMNG_FFMPEG', 'WINMNG_RELAY_TOKEN', 'SVTWINMNG_STATE']) delete env[name];
        assert.equal(Object.hasOwn(env, 'DISPLAY') || Object.hasOwn(env, 'WAYLAND_DISPLAY'), false, 'manager gets no display hints');
        const authenticated = await available('xauth'), authority = path.join(home, '.Xauthority');
        if (authenticated) await fs.writeFile(authority, '', { mode: 0o600 });
        else console.log('xauth unavailable: using isolated Xvfb -ac; authenticated discovery is not checked.');
        for (const [index, [width, height]] of [[640, 480], [800, 600]].entries()) {
            const auth = path.join(temporary, `xvfb-${index}.auth`), cookie = crypto.randomBytes(16).toString('hex');
            if (authenticated) {
                await fs.writeFile(auth, '', { mode: 0o600 });
                // The server loads the cookie independently of the client-side
                // display number; displayfd chooses that number at startup.
                await run(children, 'xauth', ['-f', auth, 'add', ':65534', 'MIT-MAGIC-COOKIE-1', cookie], { env });
            }
            const xvfb = start(children, 'Xvfb', ['-displayfd', '1', '-screen', '0', `${width}x${height}x24`,
                '-nolisten', 'tcp', '-noreset', ...(authenticated ? ['-auth', auth] : ['-ac'])], { env });
            const number = await until(() => {
                if (xvfb.spawnError) throw xvfb.spawnError;
                if (xvfb.exitCode !== null) throw new Error('Xvfb exited: ' + xvfb.output);
                return xvfb.output.match(/^(\d+)\s/m)?.[1];
            }, 'isolated Xvfb displayfd');
            const display = ':' + number;
            assert.ok((await fs.lstat(`/tmp/.X11-unix/X${number}`)).isSocket(), 'Xvfb published a real socket');
            if (authenticated) await run(children, 'xauth', ['-f', authority, 'add', display, 'MIT-MAGIC-COOKIE-1', cookie], { env });
            const fixtureEnv = { ...env, DISPLAY: display, XAUTHORITY: authority };
            if (authenticated) {
                await run(children, executable, ['probe'], { env: { ...fixtureEnv, XAUTHORITY: path.join(temporary, 'missing-authority') } }, 2);
            }
            const child = start(children, executable, [], { env: fixtureEnv, stdio: ['pipe', 'pipe', 'pipe'] });
            const events = [];
            let pending = '', parseError;
            child.stdout.on('data', bytes => {
                pending += bytes;
                let end;
                while ((end = pending.indexOf('\n')) >= 0) {
                    const line = pending.slice(0, end); pending = pending.slice(end + 1);
                    try { events.push(JSON.parse(line)); } catch (error) { parseError = error; }
                }
            });
            async function command(line, kind) {
                const mark = events.length;
                child.stdin.write(line + '\n');
                return until(() => {
                    if (parseError) throw parseError;
                    if (child.exitCode !== null || child.signalCode !== null) throw new Error('Xlib fixture exited: ' + child.output);
                    return events.slice(mark).find(event => event.kind === kind);
                }, `${display}: ${kind}`, 3000);
            }
            await until(() => events.find(event => event.kind === 'ready'), 'independent Xlib client');
            fixtures.push({ display, width, height, child, xvfb, command });
        }
        assert.notEqual(fixtures[0].display, fixtures[1].display, 'independent X11 servers');
        const stale = await newXSocket(true);
        hungX11 = await newXSocket(false);
        await Promise.all(['wayland-good', 'wayland-bad', 'wayland-hang'].map(name => unixListener(path.join(runtime, name))));
        await run(children, binary, ['--root', root, '--setpass', 'discovery-smoke-password'], { env, cwd: temporary });
        manager = start(children, binary, ['--root', root, '--host', '127.0.0.1', '--port', '0',
            '--remote-backend', 'auto', '--allow-remote-input'], { env, cwd: temporary });
        const base = await until(() => {
            if (manager.spawnError) throw manager.spawnError;
            if (manager.exitCode !== null) throw new Error('Manager exited: ' + manager.output);
            return manager.output.match(/listening on (http:\/\/[^\s]+)/)?.[1];
        }, 'manager listen');
        // Debug password verification can outlast a display probe under load.
        // Keep the separate 2 s bound on actual discovery below.
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=discovery-smoke-password', signal: AbortSignal.timeout(30000) });
        assert.ok([302, 303].includes(login.status), 'isolated manager login');
        const cookie = login.headers.get('set-cookie')?.split(';')[0];
        assert.ok(cookie, 'authenticated cookie returned');
        async function response(route, value, method = value === undefined ? 'GET' : 'POST') {
            const result = await fetch(base + route, { method,
                headers: { cookie, 'content-type': 'application/json' },
                body: value === undefined ? undefined : JSON.stringify(value), signal: AbortSignal.timeout(4000) });
            return { status: result.status, headers: result.headers, bytes: Buffer.from(await result.arrayBuffer()) };
        }
        async function request(route, value, method) {
            const result = await response(route, value, method);
            assert.equal(result.status, 200, `${route}: ${result.bytes.toString().slice(0, 1000)}`);
            return JSON.parse(result.bytes);
        }
        async function list(refresh = false) {
            const began = performance.now(), items = await request('/api/monitor/list' + (refresh ? '?refresh=1' : ''));
            const elapsed = performance.now() - began;
            assert.ok(elapsed < 2000, `discovery remains bounded with dead/hung sources: ${elapsed.toFixed(0)} ms`);
            assert.ok(Array.isArray(items), 'monitor/list returns an array');
            for (const entry of items.filter(item => item.type === 'local')) {
                assert.match(entry.source, /^[a-f0-9]{64}$/, 'discovered source has a stable opaque ID');
                assert.ok(['x11', 'wayland', 'gpu'].includes(entry.backend), 'source has a concrete backend');
                assert.ok(typeof entry.display === 'string' && entry.display.length, 'source has a descriptive display');
                assert.ok(Number.isInteger(entry.monitor) && entry.monitor >= 1, 'monitor index is local to the source');
                assert.ok(Number.isInteger(entry.width) && entry.width > 0 && Number.isInteger(entry.height) && entry.height > 0, 'only validated dimensions are listed');
            }
            assert.ok(!items.some(item => item.backend === 'x11' && [stale.number, hungX11.number].some(number => new RegExp(`^:${number}(?:\\.|$)`).test(item.display))), 'dead/hung X11 sockets are not displays');
            assert.ok(!items.some(item => item.backend === 'wayland' && /wayland-(bad|hang)$/.test(item.display)), 'failed/hung grim probes are not displays');
            lastList = items;
            return { items, elapsed };
        }
        function x11Entry(items, fixture) {
            const match = items.filter(item => item.backend === 'x11' && new RegExp(`^${fixture.display}(?:\\.0)?$`).test(item.display));
            assert.equal(match.length, 1, `${fixture.display} discovered from its socket: ${JSON.stringify(items)}`);
            const entry = match[0];
            assert.equal(entry.display, fixture.display + '.0', 'X11 screen has a canonical descriptive name');
            assert.deepEqual([entry.width, entry.height, entry.monitor, entry.left, entry.top], [fixture.width, fixture.height, 1, 0, 0]);
            assert.ok(entry.label.includes(fixture.display), 'label distinguishes the X11 server');
            assert.match(entry.label, /x11/i, 'label identifies X11');
            assert.ok(entry.label.includes(String(entry.width)) && entry.label.includes(String(entry.height)), 'label includes geometry');
            assert.notEqual(entry.source, entry.display, 'source is an opaque identity');
            return entry;
        }
        function waylandEntry(items, name, dimensions) {
            const match = items.filter(item => item.backend === 'wayland' && item.display === path.join(runtime, name));
            assert.equal(match.length, 1, `filesystem Wayland fixture ${name} discovered: ${JSON.stringify(items)}`);
            assert.deepEqual([match[0].width, match[0].height, match[0].monitor], [...dimensions, 1]);
            assert.match(match[0].label, /wayland/i);
            assert.ok(match[0].label.includes(name), 'Wayland label identifies its socket');
            return match[0];
        }
        const initial = await list(), scannedAt = performance.now();
        const entries = fixtures.map(fixture => x11Entry(initial.items, fixture));
        const wayland = waylandEntry(initial.items, 'wayland-good', [83, 47]);
        assert.equal(new Set([...entries, wayland].map(entry => entry.source)).size, 3, 'each source has a distinct stable ID');
        assert.ok(hungX11.server.accepted > 0, 'discovery really probed the hung X11 socket');
        await until(() => hungX11.server.peers.size === 0, 'hung X11 probe connection released', 1500);
        const firstTrace = await records();
        for (const name of ['wayland-good', 'wayland-bad', 'wayland-hang']) {
            assert.ok(firstTrace.some(item => item.kind === 'start' && item.display === name), `grim probed ${name}`);
        }
        const hungPids = firstTrace.filter(item => item.display === 'wayland-hang' && ['start', 'child'].includes(item.kind));
        assert.ok(hungPids.some(item => item.kind === 'child'), 'hung grim fixture spawned a child');
        await until(async () => (await Promise.all(hungPids.map(item => alive(item.pid)))).every(value => !value), 'timed-out grim and its child stopped', 1500);
        const cached = await list();
        assert.deepEqual(cached.items, initial.items, 'ordinary discovery returns the cached sources');
        assert.deepEqual(await records(), firstTrace, 'cached list does not invoke grim again');
        await unixListener(path.join(runtime, 'wayland-late'));
        assert.ok(!(await list()).items.some(item => item.display === path.join(runtime, 'wayland-late')), 'new sockets do not invalidate the cache by themselves');
        if (performance.now() - scannedAt < 300) {
            const throttled = await list(true);
            assert.deepEqual(throttled.items, initial.items, 'refresh within 500 ms reuses the completed scan');
            assert.deepEqual(await records(), firstTrace, 'throttled refresh does not start more helper processes');
        }
        await pause(Math.max(0, 550 - (performance.now() - scannedAt)));
        const refreshed = await list(true);
        const late = waylandEntry(refreshed.items, 'wayland-late', [97, 59]);
        assert.notEqual(late.source, wayland.source);
        assert.deepEqual(fixtures.map(fixture => x11Entry(refreshed.items, fixture).source), entries.map(entry => entry.source), 'X11 source IDs survive refresh');
        assert.equal(waylandEntry(refreshed.items, 'wayland-good', [83, 47]).source, wayland.source, 'Wayland source ID survives refresh');
        assert.ok((await records()).length > firstTrace.length, 'refresh forces probes while the 10-second cache is fresh');
        console.log(`Filesystem discovery passed without DISPLAY/WAYLAND_DISPLAY: two ${authenticated ? 'authenticated ' : ''}Xvfb servers, stale/hung X11 sockets and Wayland grim fixtures; scans ${initial.elapsed.toFixed(0)}/${refreshed.elapsed.toFixed(0)} ms, cache and refresh.`);

        await request('/api/rdp/settings', { scale: 1 }, 'PUT');
        const query = entry => new URLSearchParams({ source: entry.source, monitor: String(entry.monitor), scale: '1' });
        for (const entry of [...entries, wayland, late]) {
            const shot = await response('/api/rdp/screenshot?' + query(entry));
            assert.equal(shot.status, 200, `screenshot from ${entry.display}: ${shot.bytes.toString().slice(0, 200)}`);
            assert.match(shot.headers.get('content-type'), /^image\/jpeg\b/);
            assert.deepEqual(jpegSize(shot.bytes), [entry.width, entry.height], `HTTP screenshot uses ${entry.display}`);
        }
        const viewers = await Promise.all(entries.map(entry => desktopSocket(base, cookie, {
            source: entry.source, monitor: 1, fps: 5, quality: 70, scale: 1, codec: 'jpeg', frame_ack: true, frame_window: 1
        }, sockets)));
        await Promise.all(viewers.map((viewer, index) => firstFrame(viewer, entries[index])));
        const positions = async () => Promise.all(fixtures.map(fixture => fixture.command('POINTER', 'pointer')));
        async function expectPointer(index, x, y) {
            return until(async () => {
                const value = await fixtures[index].command('POINTER', 'pointer');
                return Math.abs(value.x - x * fixtures[index].width) <= 2 && Math.abs(value.y - y * fixtures[index].height) <= 2 && value;
            }, `pointer reaches source ${index + 1}`, 3000);
        }
        for (const [index, entry] of entries.entries()) {
            const before = await positions(), x = .21 + index * .4, y = .31 + index * .35;
            await request('/api/monitor/action', { action: 'mousemove', source: entry.source, monitor: 1, x_percent: x, y_percent: y });
            await expectPointer(index, x, y);
            const after = await positions();
            assert.deepEqual(after[1 - index], before[1 - index], 'HTTP input does not move the other X11 pointer');
            viewers[index].send({ type: 'input', id: index + 1, data: {
                action: 'mousemove', monitor: 1, x_percent: x + .08, y_percent: y + .08
            } });
            const ack = await until(() => jsonMessages(viewers[index]).find(message => message.type === 'input_ack' && message.id === index + 1), 'source-bound video input ACK');
            assert.equal(ack.ok, true, JSON.stringify(ack));
            await expectPointer(index, x + .08, y + .08);
            assert.deepEqual((await positions())[1 - index], before[1 - index], 'WebSocket handshake binds input to its source');
        }
        const controls = await Promise.all(entries.map(entry => desktopSocket(base, cookie, { source: entry.source, monitor: 1 }, sockets, '/ws/rdp/input')));
        for (const [index, control] of controls.entries()) {
            await until(() => jsonMessages(control).some(message => message.type === 'capabilities'), 'dedicated control capabilities');
            const before = await positions(), x = .35 + index * .3, y = .45 + index * .2;
            control.send({ type: 'input', id: 10 + index, data: { action: 'mousemove', monitor: 1, x_percent: x, y_percent: y } });
            const ack = await until(() => jsonMessages(control).find(message => message.type === 'input_ack' && message.id === 10 + index), 'source-bound control ACK');
            assert.equal(ack.ok, true, JSON.stringify(ack));
            await expectPointer(index, x, y);
            assert.deepEqual((await positions())[1 - index], before[1 - index], 'dedicated control uses its own source');
            assert.ok(!control.messages.some(message => message.opcode === 2), 'dedicated input carries no video');
        }
        const externalClips = ['X11 thứ nhất — tiếng Việt 😀', 'X11 thứ hai — separate selection 🦀'];
        for (const [index, fixture] of fixtures.entries()) await fixture.command('OWN ' + Buffer.from(externalClips[index]).toString('hex'), 'owned');
        for (const [index, entry] of entries.entries()) {
            const clip = await request('/api/clipboard?' + query(entry));
            assert.equal(clip.available, true); assert.equal(clip.text, externalClips[index], 'clipboard GET uses its source');
        }
        const localClips = ['Manager → display A "quotes"\nTiếng Việt', 'Manager → display B 😀'];
        for (const [index, entry] of entries.entries()) await request('/api/clipboard', { source: entry.source, monitor: 1, text: localClips[index] });
        const readClips = async () => Promise.all(fixtures.map(async fixture => {
            const value = await fixture.command('READ', 'read');
            assert.equal(value.missing, undefined, 'native clipboard has an owner');
            return Buffer.from(value.hex, 'hex').toString();
        }));
        assert.deepEqual(await readClips(), localClips, 'clipboard POST owns a separate selection on each X server');
        console.log('Source routing passed: distinct HTTP/JPEG and concurrent WebSocket dimensions, HTTP/video/dedicated-control pointer input and native clipboard GET/POST on both X11 servers. Wayland screenshots used the grim fixture.');

        const unknown = crypto.randomBytes(32).toString('hex');
        assert.ok(!refreshed.items.some(item => item.source === unknown));
        const beforeUnknown = await positions();
        for (const [source, status] of [[unknown, 409], ['malformed source: Tiếng Việt & ?', 400]]) {
            for (const [route, body] of [
                ['/api/rdp/screenshot?' + new URLSearchParams({ source }), undefined],
                ['/api/monitor/action', { source, monitor: 1, action: 'mousemove', x_percent: .97, y_percent: .97 }],
                ['/api/clipboard?' + new URLSearchParams({ source }), undefined],
                ['/api/clipboard', { source, monitor: 1, text: 'must never replace a real clipboard' }]
            ]) {
                const result = await response(route, body);
                assert.equal(result.status, status, `${route} rejects unknown source: ${result.bytes.toString().slice(0, 500)}`);
                assert.doesNotMatch(result.headers.get('content-type') || '', /^image\//, 'unknown source never returns an image');
                assert.match(result.bytes.toString(), /source|display/i, 'error identifies the unavailable source');
            }
        }
        assert.deepEqual(await positions(), beforeUnknown, 'unknown-source HTTP input never falls back');
        assert.deepEqual(await readClips(), localClips, 'unknown-source clipboard write never falls back');
        for (const endpoint of ['/ws/rdp', '/ws/rdp/input']) {
            // The same authenticated browser has already selected a real
            // source. An invalid explicit target must not reuse that source.
            for (const target of [{ session_id: 'invalid' }, { monitor: 0 }]) {
                const invalid = await desktopSocket(base, cookie, { source: entries[0].source, ...target }, sockets, endpoint);
                const reply = await until(() => jsonMessages(invalid)[0], `${endpoint} invalid target`, 3000);
                assert.match(reply.error || '', /session|monitor/i, `${endpoint} did not reject ${JSON.stringify(target)}`);
                assert.ok(!invalid.messages.some(message => message.opcode === 2));
                invalid.socket.destroy();
            }
            const rejected = await desktopSocket(base, cookie, { source: unknown, monitor: 1, scale: 1 }, sockets, endpoint);
            const error = await until(() => jsonMessages(rejected).find(message => message.error), `${endpoint} unknown-source error`, 3000);
            assert.match(error.error, /source|display/i);
            assert.ok(!rejected.messages.some(message => message.opcode === 2), 'unknown-source WebSocket never captures a fallback');
            rejected.socket.destroy();
        }
        for (const viewer of [...viewers, ...controls]) viewer.socket.destroy();
        await stop(fixtures[1].child); await stop(fixtures[1].xvfb);
        await pause(550);
        const removed = await list(true);
        assert.ok(!removed.items.some(item => item.source === entries[1].source), 'refresh removes a stopped X11 source');
        assert.equal(x11Entry(removed.items, fixtures[0]).source, entries[0].source, 'remaining source keeps its identity');
        const staleShot = await response('/api/rdp/screenshot?' + query(entries[1]));
        assert.equal(staleShot.status, 409, 'removed source cannot capture another desktop');
        await until(async () => {
            const pids = (await records()).filter(item => item.display === 'wayland-hang' && ['start', 'child'].includes(item.kind));
            return (await Promise.all(pids.map(item => alive(item.pid)))).every(value => !value);
        }, 'all timed-out Wayland helper groups released', 1500);
        assert.equal(hungX11.server.peers.size, 0, 'all hung X11 probes released their connections');
        assert.doesNotMatch(manager.output, /panicked/);
        console.log('Unknown/removed source rejection passed for screenshot, action, clipboard and both WebSocket endpoints; no fallback, leaked probe socket or surviving hung grim helper.');
    } catch (error) {
        throw new Error(`${error.message}\nManager output:\n${manager?.output || ''}\nLast discovered displays: ${JSON.stringify(lastList)}\nFixture output:\n${fixtures.map(fixture => fixture.display + ': ' + fixture.child.output.slice(-1500)).join('\n')}\nGrim trace: ${JSON.stringify((await records()).slice(-24))}`, { cause: error });
    } finally {
        for (const socket of sockets) socket.destroy();
        const cleanupErrors = [];
        for (const child of [...children].reverse()) {
            try { await stop(child); } catch (error) { cleanupErrors.push(error); }
        }
        // Only kill traced helpers whose environment still identifies this
        // exact temporary run, guarding against PID reuse during failure cleanup.
        for (const item of await records()) {
            if (!['start', 'child'].includes(item.kind) || !Number.isInteger(item.pid)) continue;
            try {
                const environment = (await fs.readFile(`/proc/${item.pid}/environ`)).toString().split('\0');
                if (environment.includes('WINMNG_DISCOVERY_TRACE=' + trace)) process.kill(item.pid, 'SIGKILL');
            } catch (error) { if (!['ENOENT', 'ESRCH'].includes(error.code)) cleanupErrors.push(error); }
        }
        for (const server of listeners) {
            for (const peer of server.peers) peer.destroy();
            if (!server.listening) continue;
            try { await timed(new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve())), 'Unix listener shutdown', 3000); }
            catch (error) { cleanupErrors.push(error); }
        }
        for (const [filename, owned] of ownedSockets) {
            try {
                const current = await fs.lstat(filename);
                if (current.dev === owned.dev && current.ino === owned.ino) await fs.unlink(filename);
            } catch (error) { if (error.code !== 'ENOENT') cleanupErrors.push(error); }
        }
        await fs.rm(temporary, { recursive: true, force: true });
        if (cleanupErrors.length) throw new AggregateError(cleanupErrors, 'Discovery smoke cleanup failed');
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
