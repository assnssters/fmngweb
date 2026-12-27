// Linux, Node 22+, Xvfb and xsetroot. No npm packages or external encoders.
// SOAK_SECONDS=300 SOAK_SIZE=640x480 node tests/remote_soak_smoke.cjs ./target/debug/winmng
// Run on a headless worker: manager discovery probes every local X11 socket.
'use strict';

const assert = require('node:assert/strict');
const { spawn, execFile } = require('node:child_process');
const { createHash, randomBytes } = require('node:crypto');
const { once } = require('node:events');
const { existsSync } = require('node:fs');
const fs = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { setTimeout: sleep } = require('node:timers/promises');
const run = require('node:util').promisify(execFile);

const size = process.env.SOAK_SIZE ?? '192x128';
assert.ok(['192x128', '640x480', '1280x720'].includes(size), 'SOAK_SIZE must be 192x128, 640x480 or 1280x720');
const [width, height] = size.split('x').map(Number), maxBytes = 1024 * 1024;
const controller = new AbortController(), { signal } = controller;
const fail = error => controller.abort(error);
const children = [], sockets = new Set();
const stats = { size, jpeg: 0, h264: 0, deltas: 0, stalls: 0, reconnects: 0 };

async function until(check, label, timeout = 10000) {
    const deadline = performance.now() + timeout;
    for (;;) {
        signal.throwIfAborted();
        const result = check();
        if (result) return result;
        if (performance.now() >= deadline) throw new Error(`Timeout: ${label}`);
        await sleep(10, undefined, { signal });
    }
}

function start(program, args, env) {
    const child = spawn(program, args, { env, cwd: env.HOME, stdio: ['ignore', 'pipe', 'pipe'] });
    children.push(child);
    child.output = '';
    let stderr = '';
    child.stdout.on('data', data => { child.output = (child.output + data).slice(-8192); });
    child.stderr.on('data', data => { stderr = (stderr + data).slice(-2048); });
    child.once('error', fail);
    child.once('exit', (code, sig) => fail(new Error(`${program} exited (${sig ?? code}): ${stderr}`)));
    return child;
}

async function stop(child) {
    if (!child.pid || child.exitCode !== null || child.signalCode !== null) return;
    const exited = once(child, 'exit', { signal: AbortSignal.timeout(5000) });
    const force = setTimeout(() => child.kill('SIGKILL'), 2000);
    child.kill('SIGTERM');
    try { await exited; } finally { clearTimeout(force); }
}

async function sampleResources(pid) {
    // Sample at the same point in each cycle, with all four viewers live.
    // Keep just the first, maximum and latest measurements, even for long runs.
    const [status, fds] = await Promise.all([
        fs.readFile(`/proc/${pid}/status`, 'utf8'), fs.readdir(`/proc/${pid}/fd`)
    ]);
    const rss = Number(status.match(/^VmRSS:\s+(\d+)\s+kB/m)?.[1]);
    const threads = Number(status.match(/^Threads:\s+(\d+)/m)?.[1]);
    assert.ok(rss > 0 && fds.length > 0 && threads > 0, 'manager resource counters unavailable');
    stats.rssStartKiB ??= rss;
    stats.rssPeakKiB = Math.max(stats.rssPeakKiB ?? 0, rss);
    stats.rssEndKiB = rss;
    stats.fdStart ??= fds.length;
    stats.fdPeak = Math.max(stats.fdPeak ?? 0, fds.length);
    stats.fdEnd = fds.length;
    stats.threadsStart ??= threads;
    stats.threadsPeak = Math.max(stats.threadsPeak ?? 0, threads);
    stats.threadsEnd = threads;
    // Generous headroom for debug allocator arenas and transient sockets.
    // All viewers use the same fixed size, without external encoder processes.
    assert.ok(rss <= stats.rssStartKiB + 32768, `RSS grew over 32 MiB: ${JSON.stringify(stats)}`);
    assert.ok(fds.length <= stats.fdStart + 8, `unexpected open descriptor growth: ${JSON.stringify(stats)}`);
    assert.ok(threads <= stats.threadsStart + 8, `unexpected worker growth: ${JSON.stringify(stats)}`);
}

// The backend scans /tmp/.X11-unix even with --remote-backend x11. Check
// before discovery and each new pair, including when the cache can expire.
async function checkDisplay(display) {
    const entries = await fs.readdir('/tmp/.X11-unix', { withFileTypes: true });
    const own = 'X' + display.slice(1);
    assert.ok(entries.some(entry => entry.name === own && entry.isSocket()), 'private Xvfb socket missing');
    assert.ok(!entries.some(entry => /^X\d+$/.test(entry.name) && entry.name !== own && !entry.isFile()),
        'Another X11 socket is present; refusing to probe a shared desktop');
}

function validateFrame(view, format, packet) {
    assert.ok(view.pending && view.size && format, `${view.codec}: unexpected frame or missing metadata`);
    assert.equal(format.codec, view.codec);
    assert.ok(packet.length > 20 && packet.length <= maxBytes);
    assert.deepEqual([0, 4, 8, 12].map(i => packet.readInt32LE(i)), [0, 0, width, height]);
    const bytes = packet.subarray(16);
    assert.ok(!view.previous?.equals(bytes), `${view.codec}: stale frame after repaint`);
    if (view.codec === 'jpeg') {
        assert.equal(format.encoder, 'builtin');
        assert.equal(bytes.readUInt16BE(0), 0xffd8, 'JPEG SOI');
        assert.equal(bytes.readUInt16BE(bytes.length - 2), 0xffd9, 'JPEG EOI');
        const sof = bytes.indexOf(Buffer.from([0xff, 0xc0]));
        assert.ok(sof >= 0, 'baseline JPEG header');
        assert.deepEqual([bytes.readUInt16BE(sof + 7), bytes.readUInt16BE(sof + 5)], [width, height]);
    } else {
        assert.deepEqual([format.encoder, format.video_protocol, format.bitstream], ['rust', 1, 'annexb']);
        assert.deepEqual([format.width, format.height, format.packet_bytes], [width, height, packet.length]);
        assert.equal(format.sequence, view.count + 1);
        assert.ok(format.timestamp > (view.timestamp ?? 0));
        view.timestamp = format.timestamp;
        const prefix = Buffer.from([0, 0, 1]), types = new Set();
        let at = bytes.indexOf(prefix);
        assert.ok(at === 0 || (at === 1 && bytes[0] === 0), 'Annex B start code');
        for (; at >= 0; at = bytes.indexOf(prefix, at + 4)) {
            assert.ok(at + 4 < bytes.length && !(bytes[at + 3] & 0x80), 'invalid NAL unit');
            types.add(bytes[at + 3] & 31);
        }
        assert.ok(types.has(5) || types.has(1), 'missing H.264 picture');
        assert.equal(format.key, types.has(5));
        if (!view.count) assert.ok(format.key, 'reconnected stream needs an IDR');
        if (format.key) assert.ok(types.has(7) && types.has(8), 'IDR needs SPS/PPS');
        else stats.deltas++;
    }
    view.previous = Buffer.from(bytes);
    view.outstanding.push(performance.now());
    assert.ok(view.held <= view.window, 'server exceeded negotiated frame window');
    view.pending = false;
    view.count++;
    stats[view.codec]++;
}

// Node's browser-style WebSocket does not consistently expose Cookie headers
// across Node 22 versions. Only unfragmented, uncompressed server frames are used.
function viewer({ base, cookie, source }, codec, window = 1) {
    const input = codec === 'idle' || codec === 'silent';
    const socket = net.connect({ host: '127.0.0.1', port: Number(base.port), noDelay: true });
    sockets.add(socket);
    const key = randomBytes(16).toString('base64');
    const accept = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    const view = { codec, count: 0, pending: true, outstanding: [], window, pings: 0,
        get held() { return this.outstanding.length; }, ack() {
        assert.ok(view.held > 0); view.outstanding.shift(); send(1, Buffer.from('{"type":"frame_ack"}'));
    } };
    let buffer = Buffer.alloc(0), upgraded = false, format;
    function send(opcode, payload) {
        assert.ok(payload.length <= 65535);
        const header = Buffer.alloc(payload.length < 126 ? 2 : 4);
        header[0] = 0x80 | opcode;
        header[1] = 0x80 | (header.length === 2 ? payload.length : 126);
        if (header.length === 4) header.writeUInt16BE(payload.length, 2);
        const mask = randomBytes(4), data = Buffer.from(payload);
        for (let i = 0; i < data.length; i++) data[i] ^= mask[i % 4];
        socket.write(Buffer.concat([header, mask, data]));
    }
    function receive(chunk) {
        buffer = Buffer.concat([buffer, chunk]);
        assert.ok(buffer.length <= 2 * maxBytes, 'receive buffer exceeded');
        if (!upgraded) {
            const end = buffer.indexOf('\r\n\r\n');
            if (end < 0) return;
            const headers = buffer.toString('ascii', 0, end);
            assert.ok(/^HTTP\/1\.1 101\b/.test(headers), `${codec}: WebSocket upgrade failed`);
            assert.equal(headers.match(/^sec-websocket-accept:\s*(\S+)/im)?.[1], accept);
            buffer = buffer.subarray(end + 4);
            upgraded = true;
            send(1, Buffer.from(JSON.stringify({ backend: 'x11', monitor: 1, source, codec,
                encoder: codec === 'h264' ? 'rust' : 'builtin', video_protocol: 1, preset: 'ultrafast',
                frame_ack: true, frame_window: window, scale: 1, fps: 15, quality: 75, fast_mode: false, turbo_mode: false })));
        }
        while (buffer.length >= 2) {
            assert.equal(buffer[0] & 0xf0, 0x80);
            assert.equal(buffer[1] & 0x80, 0);
            const opcode = buffer[0] & 15, size = buffer[1];
            const offset = size === 127 ? 10 : size === 126 ? 4 : 2;
            if (buffer.length < offset) return;
            const length = size === 127 ? Number(buffer.readBigUInt64BE(2)) : size === 126 ? buffer.readUInt16BE(2) : size;
            assert.ok(length <= maxBytes, 'oversized WebSocket frame');
            if (buffer.length < offset + length) return;
            const data = buffer.subarray(offset, offset + length);
            buffer = buffer.subarray(offset + length);
            if (opcode === 9) { view.pings++; if (codec !== 'silent') send(10, data); continue; }
            if (opcode === 8) { send(8, data); return; }
            if (opcode === 2) {
                validateFrame(view, format, data);
                format = undefined;
                continue;
            }
            assert.equal(opcode, 1);
            assert.equal(format, undefined, 'desktop_format must precede binary data');
            const msg = JSON.parse(data);
            if (msg.error || msg.type === 'codec_fallback') throw new Error(`${codec}: ${msg.code || msg.type}: ${msg.error || msg.reason}`);
            if (msg.type === 'capabilities') {
                if (input) assert.equal(msg.input_ack, true);
                else assert.deepEqual([msg.frame_ack, msg.frame_window], [true, window]);
                view.negotiated = true;
            } else if (msg.type === 'desktop_size') {
                assert.ok(view.negotiated);
                assert.deepEqual([msg.width, msg.height], [width, height]);
                view.size = true;
            } else if (msg.type === 'desktop_format') {
                assert.ok(view.pending, `${codec}: extra frame while idle or waiting for ACK`);
                format = msg;
            }
        }
    }
    socket.on('data', chunk => { try { receive(chunk); } catch (error) { fail(error); } });
    socket.on('error', fail);
    socket.once('close', () => {
        sockets.delete(socket);
        view.closed = performance.now();
        if (!view.stalling && codec !== 'silent') {
            const ages = view.outstanding.map(at => Math.round(view.closed - at));
            fail(new Error(`${codec}: unexpected disconnect after ${view.count} frames; unacknowledged ages (ms): [${ages}], totals: ${JSON.stringify(stats)}`));
        }
    });
    socket.write(`GET /ws/rdp${input ? '/input' : ''} HTTP/1.1\r\nHost: ${base.host}\r\nOrigin: ${base.origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\nCookie: ${cookie}\r\n\r\n`);
    return view;
}

async function soak(manager, env, seconds) {
    const colors = ['#00ff00', '#0000ff', '#ff0000', '#ffff00'];
    let step = 0;
    const paint = () => run('xsetroot', ['-display', env.DISPLAY, '-solid', colors[step++ % colors.length]],
        { env, cwd: env.HOME, signal, timeout: 3000, killSignal: 'SIGKILL' });
    const frames = (pair, label) => until(() => pair.every(v => !v.pending), label, 12000);
    async function pair(window = 4) {
        await checkDisplay(env.DISPLAY);
        const clients = ['jpeg', 'h264'].map(codec => viewer(manager, codec, window));
        await frames(clients, 'JPEG + Rust H.264 first frames');
        return clients;
    }
    async function change(clients) {
        // Fill the multi-frame window, then allow one fresh image per ACK.
        for (const v of clients) v.pending = true;
        await paint();
        for (const v of clients) if (v.held === v.window && v.pending) v.ack();
        await frames(clients, `repaint ${step}`);
    }
    function activeDelay(clients) {
        const now = performance.now();
        for (const v of clients) {
            const age = Math.round(now - v.outstanding[0]);
            stats.maxActiveAgeMs = Math.max(stats.maxActiveAgeMs ?? 0, age);
        }
    }

    const start = performance.now(), end = start + seconds * 1000;
    await paint();
    const idle = viewer(manager, 'idle'), silent = viewer(manager, 'silent');
    let first = await pair(1);
    // Give capture credit throughout idle. It must outlive the 5 s stall
    // deadline, suppress duplicates and resume before the 10 s full refresh.
    for (const v of first) v.ack();
    await sleep(5600, undefined, { signal });
    for (const v of first) v.pending = true;
    await paint();
    await frames(first, 'resume after acknowledged idle');
    let second = await pair();
    await sampleResources(manager.pid);
    while (performance.now() + 5500 < end) {
        while (second.some(v => v.held < v.window)) await change([...first, ...second]);
        await change([...first, ...second]);
        activeDelay([...first, ...second]);
        // Keep reading all four sockets. Withhold ACKs on just two while
        // continuously repainting and acknowledging the other two.
        for (const v of first) v.stalling = true;
        do {
            await change(second);
            activeDelay(second);
            for (const v of first) {
                // ACKs retire frames in order. A four-frame window closes
                // five seconds after its oldest outstanding frame, not its last.
                assert.equal(v.held, v.window);
                const ms = (v.closed ?? performance.now()) - v.outstanding[0];
                assert.ok(ms < 8500, `${v.codec}: ACK stall did not close in time`);
                if (v.closed) assert.ok(ms >= 4200, `${v.codec}: premature close at ${ms.toFixed()} ms`);
            }
        } while (!first.every(v => v.closed));
        stats.stalls += first.length;
        first = second;
        // No retries on capture_busy. Even one retained permit blocks this pair.
        second = await pair();
        stats.reconnects += second.length;
        await sampleResources(manager.pid);
    }
    do {
        await change([...first, ...second]);
        activeDelay([...first, ...second]);
    } while (performance.now() < end);
    assert.ok(stats.reconnects >= 6 && stats.reconnects === stats.stalls, 'at least three full reconnect rounds');
    assert.ok(stats.deltas > 0, 'expected Rust inter-frame updates');
    assert.ok(idle.negotiated && idle.pings >= 4 && !idle.closed, 'idle responsive input connection survives');
    assert.ok(silent.negotiated && silent.pings >= 2 && silent.closed, 'unresponsive input connection expires');
    stats.inputExpirySec = Number(((silent.closed - start) / 1000).toFixed(2));
    assert.ok(stats.inputExpirySec >= 28 && stats.inputExpirySec <= 36, 'input liveness deadline');
    await sampleResources(manager.pid);
    stats.seconds = Number(((performance.now() - start) / 1000).toFixed(2));
    signal.throwIfAborted();
}

async function main() {
    assert.equal(process.platform, 'linux');
    assert.ok(process.argv[2], 'provide a freshly built winmng binary');
    const binary = path.resolve(process.argv[2]), seconds = Number(process.env.SOAK_SECONDS ?? 60);
    assert.ok(Number.isInteger(seconds) && seconds >= 60 && seconds <= 1800, 'SOAK_SECONDS must be 60..1800');
    for (const name of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(name, () => fail(new Error(name)));
    const home = await fs.mkdtemp(path.join(existsSync('/tmp/opencode') ? '/tmp/opencode' : os.tmpdir(), 'winmng-soak-'));
    let watchdog;
    try {
        const root = path.join(home, 'manager'), auth = path.join(home, '.Xauthority');
        const env = { HOME: home, USERPROFILE: home, TMPDIR: home, XDG_RUNTIME_DIR: home, XAUTHORITY: auth, PATH: process.env.PATH };
        // FamilyWild, empty address/display (assigned later by -displayfd).
        const magic = Buffer.from('MIT-MAGIC-COOKIE-1');
        await fs.writeFile(auth, Buffer.concat([Buffer.from([255, 255, 0, 0, 0, 0, 0, magic.length]), magic,
            Buffer.from([0, 16]), randomBytes(16)]), { mode: 0o600 });
        const xvfb = start('Xvfb', ['-displayfd', '1', '-screen', '0', `${width}x${height}x24`,
            '-nolisten', 'tcp', '-noreset', '-nocursor', '-auth', auth], env);
        env.DISPLAY = ':' + await until(() => xvfb.output.match(/^(\d+)\n/)?.[1], 'Xvfb displayfd');
        // No inherited desktop, relay, helper or FFmpeg settings for winmng.
        const isolated = { ...env, PATH: path.join(home, 'empty-bin') };
        await fs.mkdir(isolated.PATH);
        const password = randomBytes(24).toString('hex'), file = path.join(home, 'initial-password');
        await fs.writeFile(file, password, { mode: 0o600 });
        await run(binary, ['--root', root, '--reg-pass-once-file', file],
            { env: isolated, cwd: home, signal, timeout: 120000, killSignal: 'SIGKILL' });
        await fs.unlink(file);
        const server = start(binary, ['--root', root, '--host', '127.0.0.1', '--port', '0', '--remote-backend', 'x11'], isolated);
        const base = new URL(await until(() => server.output.match(/listening on (http:\/\/127\.0\.0\.1:\d+)\s/)?.[1], 'manager listen'));
        const login = await fetch(new URL('/login', base), { method: 'POST', redirect: 'manual',
            body: new URLSearchParams({ password }), signal: AbortSignal.any([signal, AbortSignal.timeout(120000)]) });
        assert.ok([302, 303].includes(login.status), `login: HTTP ${login.status}`);
        const cookie = login.headers.get('set-cookie')?.split(';')[0];
        assert.ok(cookie?.startsWith('winmng_session='), 'missing manager session');
        await login.body?.cancel();
        await checkDisplay(env.DISPLAY);
        const response = await fetch(new URL('/api/monitor/list?backend=x11', base), { headers: { cookie },
            redirect: 'error', signal: AbortSignal.any([signal, AbortSignal.timeout(10000)]) });
        assert.equal(response.status, 200);
        const monitor = (await response.json()).find(m => m.backend === 'x11' && m.display === env.DISPLAY + '.0' &&
            m.monitor === 1 && m.width === width && m.height === height);
        assert.ok(monitor && /^[a-f0-9]{64}$/i.test(monitor.source), 'private Xvfb source unavailable');
        watchdog = setTimeout(() => fail(new Error('soak deadline exceeded')), (seconds + 15) * 1000);
        await soak({ base, cookie, source: monitor.source, pid: server.pid }, env, seconds);
    } catch (error) {
        throw signal.reason ?? error;
    } finally {
        clearTimeout(watchdog);
        controller.abort();
        for (const socket of sockets) socket.destroy();
        try { await Promise.all(children.reverse().map(stop)); }
        finally { await fs.rm(home, { recursive: true, force: true, maxRetries: 3 }); }
    }
    console.log('Remote soak passed:', JSON.stringify(stats));
}

main().catch(error => { console.error(error); process.exitCode = 1; });
