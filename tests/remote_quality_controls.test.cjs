require('./source_paths.cjs').withSourceTemplates(['monitor.html', 'remote_tools.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const test = require('node:test');
const vm = require('node:vm');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8').replace("{% include 'remote_tools.html' %}",
    fs.readFileSync(sourcePath('remote_tools.html'), 'utf8'));
function fixture(codec = 'h264', encoder = 'cpu') {
    const defaults = { allow_input: false, codec, encoder, preset: 'auto', quality: 70, fps: 25, scale: 0.7, fast_mode: true };
    const fields = {
        'setting-monitor': { value: 'local:1', selectedIndex: 0, options: [{ dataset: { key: 'local:1', sessionId: '', monitorIdx: '1' } }] },
        'setting-codec': { value: codec }, 'setting-encoder': { value: encoder }, 'setting-preset': { value: 'auto' },
        'setting-fast-mode': { checked: true }, 'val-fast-mode': {},
        'setting-resolution': { value: 'auto' }, 'setting-view-only': { disabled: false },
        'setting-fps': { value: '25' }, 'setting-scale': { value: '70' }, 'setting-quality': { value: '70', disabled: true },
        'tool-paste': { checked: false }, 'tool-receive': { checked: false },
        'setting-encoder-group': { style: {} }, 'setting-preset-group': { style: {} },
        'rdp-quality-label': { dataset: {} }, 'rdp-quality-hint': { hidden: true },
        'val-fps': {}, 'val-scale': {}, 'val-quality': {}, 'tool-status': {}, 'rdp-codec-status': {}
    };
    const sockets = [], writes = [];
    let saved, server = { ...defaults }, read;
    const sandbox = vm.createContext({
        document: { getElementById: id => fields[id], querySelectorAll: () => [] },
        localStorage: { getItem: () => saved, setItem(key, value) { assert.equal(key, 'rdp_config_v2'); saved = value; } },
        remoteControls: { ...defaults }, remoteControlsRevision: 0, remoteSave: Promise.resolve(), desktopHttpCleanup: Promise.resolve(),
        setRemoteInputEnabled() {}, remoteText: key => key, RDP_STORAGE_KEY: 'rdp_config_v2',
        leavingRemote: false, remoteInputEnabled: false, loading: { style: {} },
        location: { protocol: 'https:', host: 'example.test', pathname: '/monitor' },
        cancelRemoteTouchGesture() {}, endDesktopInput() {}, resetDesktopGestures() {}, clearDesktopInputSocket() {}, startClipS2C() {}, showStreamStatus() {},
        canvas: {}, ctx: {}, clipC2S: false, clipS2C: false, performance: { now: () => 0 },
        VideoDecoder: class { static async isConfigSupported() { return { supported: true }; } }, EncodedVideoChunk: class {},
        setTimeout() {}, clearTimeout() {}, setInterval() {}, clearInterval() {},
        remoteJson(url, options = {}) {
            assert.equal(url, '/api/rdp/settings');
            if (!options.method) return read ? new Promise(resolve => { read.resolve = resolve; }) : Promise.resolve({ ...server });
            const patch = JSON.parse(options.body); writes.push(patch); server = { ...server, ...patch };
            return Promise.resolve({ ...server });
        },
        WebSocket: class {
            constructor() { this.sent = []; this.readyState = 0; sockets.push(this); }
            send(value) { this.sent.push(JSON.parse(value)); }
            close() { this.readyState = 3; this.onclose?.(); }
        }
    });
    const from = html.indexOf('    function applyRemoteControls('), to = html.indexOf('    const AUDIO_SR =', from);
    vm.runInContext(html.slice(from, to) + '\ninitialDiscovery = false;', sandbox);
    return { sandbox, fields, writes, sockets, saved: () => JSON.parse(saved),
        server: () => server, holdRead() { read = {}; return read; },
        async start() { await sandbox.startWebSocketRDP(sandbox.getCurrentCfg()); const socket = sockets.at(-1); socket.readyState = 1; socket.onopen(); return socket; }
    };
}

test('quality is enabled for H264 and the label/hint explain the Fast interaction', () => {
    const f = fixture(); f.sandbox.syncCodecControls();
    assert.equal(f.fields['setting-quality'].disabled, false);
    assert.equal(f.fields['rdp-quality-label'].textContent, 'Video quality');
    f.sandbox.remoteText = key => key === 'Video quality' ? 'Chất lượng video' : key;
    f.sandbox.syncCodecControls();
    assert.equal(f.fields['rdp-quality-label'].textContent, 'Chất lượng video');
    assert.equal(f.fields['rdp-quality-hint'].hidden, false);
    f.fields['setting-codec'].value = 'jpeg'; f.sandbox.syncCodecControls();
    assert.equal(f.fields['rdp-quality-label'].textContent, 'JPEG quality');
    assert.match(html, /id="setting-quality"[^>]+onchange="updateRDPQuality\(\)"/);
    assert.match(html, /"Video quality": "Chất lượng video"/);
});

test('an explicit quality move disables Fast and sends/saves the selected H264 or JPEG quality without reconnecting', async () => {
    for (const codec of ['h264', 'jpeg']) {
        const f = fixture(codec), socket = await f.start();
        for (const quality of [93, 10, 100]) {
            f.fields['setting-fast-mode'].checked = true;
            f.fields['setting-quality'].value = String(quality);
            await f.sandbox.updateRDPQuality();
            const wire = socket.sent.at(-1), saved = f.saved(), patch = f.writes.at(-1);
            assert.deepEqual([wire.quality, patch.quality, saved.quality], [quality, quality, String(quality)]);
            assert.deepEqual([wire.fast_mode, patch.fast_mode, saved.fast_mode], [false, false, false]);
            assert.equal(wire.codec, codec);
            assert.equal(patch.codec, codec);
            assert.equal(f.fields['setting-quality'].value, String(quality));
            assert.equal(f.fields['val-quality'].textContent, String(quality));
            assert.equal(f.fields['setting-fast-mode'].checked, false);
            assert.equal(f.fields['val-fast-mode'].textContent, 'Off');
            assert.equal(f.fields['rdp-quality-hint'].hidden, true);
            assert.equal('allow_input' in patch, false, 'a quality save cannot enable remote input');
            assert.equal('showFps' in patch, false);
        }
        assert.equal(f.sockets.length, 1);
        assert.equal(f.writes.length, 3, 'exactly one full settings save per adjustment');
    }
});

test('Turbo persists a four-frame window and manual settings restore the ordinary window', async () => {
    const f = fixture('jpeg');
    const turbo = f.fields['setting-turbo-mode'] = { checked: false };
    const label = f.fields['val-turbo-mode'] = { dataset: {} };
    const first = await f.start();
    turbo.checked = true;
    await f.sandbox.updateRDPConfig('turbo_mode');
    const open = () => { const ws = f.sockets.at(-1); ws.readyState = 1; ws.onopen(); return ws.sent[0]; };
    assert.equal(first.readyState, 3);
    assert.equal(open().frame_window, 4);
    assert.equal(f.server().turbo_mode, true);
    assert.equal(f.saved().turbo_mode, true);
    assert.equal(f.server().fast_mode, false);
    assert.equal(label.textContent, 'On');
    assert.equal(f.fields['rdp-quality-hint'].hidden, false);
    f.fields['setting-fps'].value = '41'; await f.sandbox.updateRDPQuality();
    const manual = open();
    assert.deepEqual([manual.frame_window,manual.turbo_mode,manual.fast_mode,manual.fps], [2,false,false,41]);
    assert.equal(f.saved().turbo_mode, false);
    assert.equal(f.server().turbo_mode, false);
    assert.equal(label.textContent, 'Off');
    assert.match(html, /id="setting-fps"[^>]+onchange="updateRDPQuality\(\)"/);
});

test('a pending defaults GET cannot restore Fast or overwrite quality selected during startup', async () => {
    const f = fixture(), pending = f.holdRead();
    const loading = f.sandbox.loadRemoteControls(true);
    const socket = await f.start();
    f.fields['setting-quality'].value = '89'; await f.sandbox.updateRDPQuality();
    pending.resolve({ ...f.server(), quality: 30, fast_mode: true }); await loading;
    assert.equal(f.fields['setting-quality'].value, '89');
    assert.equal(f.fields['setting-fast-mode'].checked, false);
    assert.equal(socket.sent.at(-1).quality, 89);
    assert.equal(f.saved().quality, '89');
    assert.equal(f.saved().fast_mode, false);
});

test('built-in Rust and optional libx264 choices have truthful labels and remain distinct through storage/API/wire saves', async () => {
    assert.match(html, /<option value="rust"[^>]*>Rust \(CPU, built-in\)<\/option>/);
    assert.match(html, /<option value="libx264"[^>]*>FFmpeg \/ libx264 \(optional\)<\/option>/);
    assert.match(html, /<option value="auto"[^>]*>Auto \(Rust CPU, built-in\)<\/option>/);
    assert.match(html, /<option value="cpu"[^>]*>CPU \(Rust, built-in\)<\/option>/);
    for (const encoder of ['rust', 'libx264', 'auto', 'cpu']) {
        const f = fixture('h264', encoder);
        f.sandbox.saveRDPConfig();
        f.fields['setting-encoder'].value = 'auto';
        f.sandbox.loadRDPConfig(); await f.sandbox.loadRemoteControls(true);
        assert.equal(f.fields['setting-encoder'].value, encoder, 'loading must not migrate explicit FFmpeg to built-in CPU');
        const socket = await f.start();
        assert.equal(socket.sent[0].encoder, encoder);
        f.fields['setting-quality'].value = '94'; await f.sandbox.updateRDPQuality();
        assert.equal(socket.sent.at(-1).encoder, encoder);
        assert.equal(f.writes.at(-1).encoder, encoder);
        assert.equal(f.saved().encoder, encoder);
        assert.equal(f.writes.at(-1).quality, 94);
    }
});
});
