require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const from = html.indexOf('    let desktopMonitorPreference =');
const to = html.indexOf('    const AUDIO_SR =', from);
assert.ok(from >= 0 && to > from);

function fixture(saved) {
    const fields = {
        'setting-monitor': { value: 'local:1', selectedIndex: 0, options: [
            { dataset: { key: 'local:1', sessionId: '', monitorIdx: '1' } },
            { dataset: { key: 'session:9:monitor:2', sessionId: '9', monitorIdx: '2' } }
        ] },
        'setting-resolution': { value: 'auto' }, 'setting-view-only': { disabled: false, checked: true },
        'setting-fps': { value: '25' }, 'setting-scale': { value: '70' }, 'setting-quality': { value: '70' },
        'setting-clip-c2s': { checked: false }, 'setting-clip-s2c': { checked: false },
        'rdp-stream-stats': {}, 'val-fps': {}, 'val-scale': {}, 'val-quality': {}
    };
    const buttons = ['low', 'balanced', 'smooth'].map(profile => ({ dataset: { profile }, setAttribute(name, value) { this[name] = value; } }));
    const sockets = [], images = [], saves = [], draws = [], timers = new Map(), intervals = new Set();
    let stored = JSON.stringify(saved), now = 0;
    const loading = { style: {} };
    const sandbox = vm.createContext({
        document: { getElementById: id => fields[id], querySelectorAll: () => buttons },
        localStorage: { getItem: () => stored, setItem(key, value) { assert.equal(key, 'rdp_config_v2'); stored = value; } },
        RDP_STORAGE_KEY: 'rdp_config_v2', clipC2S: false, clipS2C: false,
        remoteText: key => key, loading, showStreamStatus(key) { loading.textContent = key; loading.style.display = ''; },
        leavingRemote: false, remoteInputEnabled: false, location: { protocol: 'https:', pathname: '/monitor', host: 'example.test' },
        cancelNativeMove() {}, clearDesktopInputSocket() {}, startClipS2C() {}, saveRemoteControls: async input => saves.push(input),
        canvas: {}, ctx: { drawImage(image, x, y) { draws.push([x, y]); } },
        ArrayBuffer, Blob, URL, Image: class {
            constructor() { images.push(this); }
            complete(w, h) { this.naturalWidth = w; this.naturalHeight = h; this.onload?.(); }
        },
        WebSocket: class {
            constructor() { sockets.push(this); this.sent = []; this.readyState = 0; }
            open() { this.readyState = 1; this.onopen(); return this; }
            message(value) { this.onmessage({ data: JSON.stringify(value) }); }
            frame(x = 0, y = 0, w = 20, h = 10) {
                this.message({ type: 'desktop_format', codec: 'jpeg', encoder: 'builtin', preset: 'auto' });
                const data = new ArrayBuffer(18), view = new DataView(data);
                [x, y, w, h].forEach((n, i) => view.setInt32(i * 4, n, true));
                this.onmessage({ data });
            }
            send(value) { this.sent.push(JSON.parse(value)); }
            close() { if (this.readyState !== 3) { this.readyState = 3; this.onclose?.(); } }
        },
        performance: { now: () => now },
        setTimeout(fn, ms) { timers.set(fn, ms); return fn; }, clearTimeout(fn) { timers.delete(fn); },
        setInterval(fn) { intervals.add(fn); return fn; }, clearInterval(fn) { intervals.delete(fn); }
    });
    vm.runInContext(html.slice(from, to) + '\ninitialDiscovery = false;', sandbox);
    const start = async () => {
        await sandbox.startWebSocketRDP(sandbox.getCurrentCfg());
        return sockets.at(-1);
    };
    function retry(delay) {
        assert.deepEqual([...timers.values()], [delay]);
        const [fn] = timers.keys(); timers.delete(fn); fn();
    }
    function tick() { now += 1000; for (const fn of intervals) fn(); }
    return { fields, buttons, sandbox, sockets, images, saves, draws, intervals, loading, tick, start, retry,
        saved: () => JSON.parse(stored), stats: () => fields['rdp-stream-stats'].textContent };
}

test('old browser configs migrate to JPEG while retaining display, quality and clipboard choices', async () => {
    const settings = { fps: '43', quality: '88', scale: '72', resolution: '854x480', monitorKey: 'local:1', clipC2S: true, clipS2C: true };
    for (const codec of ['h264', 'h265', 'av1', 'raw', 'jpeg', undefined]) {
        const f = fixture({ ...settings, codec, encoder: 'legacy', preset: 'balanced', decoder: 'prefer-software' });
        f.sandbox.loadRDPConfig();
        assert.deepEqual(f.saved(), { ...settings, codec: 'jpeg' });
        assert.ok(f.sandbox.clipC2S && f.sandbox.clipS2C);
        const socket = (await f.start()).open();
        assert.deepEqual(socket.sent, [{ codec: 'jpeg', encoder: 'builtin', preset: 'auto', fps: 43, quality: 88, scale: 0.72,
            resolution: '854x480', monitor: 1, session_id: null, frame_ack: true, frame_window: 2 }]);
        f.sandbox.saveRDPConfig();
        assert.deepEqual(f.saved(), { ...settings, codec: 'jpeg', monitor: 'local:1' });
    }
});

test('read-only browser storage still restores the saved stream limits and connects using JPEG', async () => {
    const f = fixture({ codec: 'raw', fps: '48', quality: '90', scale: '60' });
    f.sandbox.localStorage.setItem = () => { throw new Error('storage denied'); };
    f.sandbox.loadRDPConfig();
    const socket = (await f.start()).open();
    const { codec, fps, quality, scale, frame_window } = socket.sent[0];
    assert.deepEqual([codec, fps, quality, scale, frame_window], ['jpeg', 48, 90, 0.6, 2]);
});

test('profiles and resolution update in place while changing monitors opens a fresh stream', async () => {
    const f = fixture(), socket = await f.start();
    await f.sandbox.setStreamProfile('low');
    assert.deepEqual(socket.sent, [], 'changes wait for a connecting socket');
    socket.open();
    assert.deepEqual([socket.sent[0].fps, socket.sent[0].quality, socket.sent[0].scale], [15, 50, 0.45]);
    f.fields['setting-resolution'].value = '854x480';
    await f.sandbox.updateRDPConfig('resolution');
    assert.equal(f.fields['setting-scale'].disabled, true);
    assert.equal(socket.sent[1].resolution, '854x480');
    await f.sandbox.setStreamProfile('smooth');
    assert.equal(f.fields['setting-scale'].disabled, false);
    assert.equal(f.buttons[2]['aria-pressed'], 'true');
    const { resolution, fps, quality, scale, codec } = socket.sent[2];
    assert.deepEqual([resolution, fps, quality, scale, codec], ['auto', 60, 65, 0.7, 'jpeg']);
    assert.deepEqual(f.saves, [false, false], 'profile changes never persist View only');
    assert.equal(f.sockets.length, 1);
    Object.assign(f.fields['setting-monitor'], { selectedIndex: 1, value: 'session:9:monitor:2' });
    await f.sandbox.updateRDPConfig('monitor');
    assert.equal(socket.readyState, 3);
    const next = f.sockets[1].open().sent[0];
    assert.deepEqual([next.monitor, next.session_id, next.frame_window], [2, 9, 2]);
    assert.equal(f.saved().monitorKey, 'session:9:monitor:2');
});

test('JPEG ACKs follow ordered draws and stats show capture errors until the next successful draw', async () => {
    const f = fixture(), socket = (await f.start()).open();
    socket.message({ type: 'capabilities', frame_ack: true, frame_window: 2 });
    socket.message({ type: 'desktop_size', width: 20, height: 10 });
    socket.frame(); socket.frame(1, 2, 3, 4);
    assert.equal(socket.sent.length, 1);
    f.images[0].complete(20, 10);
    assert.deepEqual(socket.sent.slice(1), [{ type: 'frame_ack' }]);
    f.images[1].complete(3, 4);
    assert.deepEqual(f.draws, [[0, 0], [1, 2]]);
    assert.deepEqual(socket.sent.slice(1), [{ type: 'frame_ack' }, { type: 'frame_ack' }]);
    f.tick(); assert.match(f.stats(), /20×10 · JPEG · 1 FPS · [\d.]+ Mb\/s/);
    socket.message({ code: 'capture_busy', error: 'Capture unavailable' });
    f.tick(); assert.equal(f.stats(), 'Capture unavailable');
    assert.equal(f.loading.style.display, '');
    socket.frame(); f.images[2].complete(20, 10); f.tick();
    assert.equal(f.loading.style.display, 'none');
    assert.match(f.stats(), /JPEG/);
    assert.equal(f.sockets.length, 1);
    socket.close(); assert.equal(f.intervals.size, 0);
});

test('ACKs need server support and a closed socket cannot repaint a replacement stream', async () => {
    const f = fixture(), socket = (await f.start()).open();
    socket.message({ type: 'capabilities', frame_ack: false });
    socket.frame(); f.images[0].complete(20, 10);
    assert.equal(socket.sent.length, 1);
    socket.frame(); socket.close(); f.retry(2000);
    const next = f.sockets[1].open();
    socket.message({ code: 'capture_error', error: 'stale' });
    f.images[1].complete(20, 10);
    assert.equal(f.draws.length, 1);
    assert.equal(next.sent[0].codec, 'jpeg');
    assert.equal(next.readyState, 1);
    assert.notEqual(f.stats(), 'stale');
});

test('repeated bad frames slow down reconnection until a good JPEG restores quick recovery', async () => {
    const f = fixture();
    let socket = (await f.start()).open();
    for (const delay of [150, 150, 2000]) {
        socket.onmessage({ data: new ArrayBuffer(16) });
        assert.equal(socket.readyState, 3);
        assert.equal(socket.sent.length, 1);
        f.retry(delay);
        socket = f.sockets.at(-1).open();
    }
    socket.frame(); f.images[0].complete(20, 10);
    socket.frame(); f.images[1].onerror();
    f.retry(150);
    assert.equal(f.sockets.at(-1).open().sent[0].frame_window, 2);
});

test('switching monitors supersedes a pending reconnect', async () => {
    const f = fixture(), socket = (await f.start()).open();
    socket.close();
    await f.sandbox.updateRDPConfig('monitor');
    f.retry(2000);
    assert.equal(f.sockets.length, 2);
});
});
