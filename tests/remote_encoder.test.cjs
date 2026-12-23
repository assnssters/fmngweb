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

function fixture(saved, apiSettings) {
    const fields = {
        'setting-monitor': { value: 'local:1', selectedIndex: 0, options: [
            { dataset: { key: 'local:1', sessionId: '', monitorIdx: '1' } },
            { dataset: { key: 'session:9:monitor:2', sessionId: '9', monitorIdx: '2' } }
        ] },
        'setting-resolution': { value: 'auto' }, 'setting-view-only': { disabled: false, checked: true },
        'setting-fps': { value: '25' }, 'setting-scale': { value: '70' }, 'setting-quality': { value: '70' },
        'setting-codec': { value: 'jpeg' }, 'setting-encoder': { value: 'auto' }, 'setting-preset': { value: 'auto' },
        'setting-fast-mode': { checked: false }, 'val-fast-mode': {}, 'rdp-codec-status': {},
        'setting-encoder-group': { style: {} }, 'setting-preset-group': { style: {} },
        'setting-clip-c2s': { checked: false }, 'setting-clip-s2c': { checked: false },
        'rdp-stream-stats': {}, 'rdp-settings-status': {}, 'val-fps': {}, 'val-scale': {}, 'val-quality': {}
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
        cancelRemoteTouchGesture() {}, cancelNativeMove() {}, clearDesktopInputSocket() {}, startClipS2C() {}, saveRemoteControls: async input => saves.push(input),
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
    const settingsReads = [], cached = [];
    let serverSettings = apiSettings && { ...apiSettings };
    if (serverSettings) {
        Object.assign(sandbox, {
            window: { WinMNGSettings: {
                loadRemoteDesktop() { assert.fail('legacy helper filters the new settings fields'); },
                saveRemoteDesktop() { assert.fail('legacy helper filters the new settings fields'); },
                setRemoteDesktop(value) { cached.push(JSON.parse(JSON.stringify(value))); return { allow_input: value.allow_input }; }
            } },
            remoteControls: { backend: 'auto', allow_input: false, fps: 25, quality: 70, scale: 0.7 },
            remoteControlsRevision: 0, remoteSave: Promise.resolve(), desktopHttpCleanup: Promise.resolve(),
            setRemoteInputEnabled(value) { sandbox.remoteInputEnabled = value; },
            async remoteJson(url, options = {}, timeout) {
                assert.equal(url, '/api/rdp/settings');
                if (options.method) {
                    assert.equal(options.method, 'PUT');
                    assert.equal(options.headers['Content-Type'], 'application/json');
                    const patch = JSON.parse(options.body);
                    saves.push(patch); serverSettings = { ...serverSettings, ...patch };
                    return { ...serverSettings, status: 'ok' };
                }
                settingsReads.push(timeout);
                return { ...serverSettings };
            }
        });
        vm.runInContext(html.slice(html.indexOf('    function applyRemoteControls('), from), sandbox);
    }
    vm.runInContext(html.slice(from, to) + '\ninitialDiscovery = false;', sandbox);
    const start = async () => {
        await sandbox.startWebSocketRDP(sandbox.getCurrentCfg());
        return sockets.at(-1);
    };
    function retry(delay) {
        let foundFn = null;
        for (const [fn, ms] of timers) {
            if (ms === delay) { foundFn = fn; break; }
        }
        assert.ok(foundFn, `expected a ${delay} ms timer among ${[...timers.values()].join(', ')}`);
        timers.delete(foundFn); foundFn();
    }
    function tick() { now += 1000; for (const fn of intervals) fn(); }
    return { fields, buttons, sandbox, sockets, images, saves, draws, intervals, loading, tick, start, retry,
        settingsReads, cached, serverSettings: () => ({ ...serverSettings }),
        saved: () => stored === undefined ? undefined : JSON.parse(stored), stats: () => fields['rdp-stream-stats'].textContent };
}

const defaultSettings = { backend: 'auto', allow_input: false, fps: 25, quality: 70, scale: 0.7,
    codec: 'jpeg', encoder: 'auto', preset: 'auto', fast_mode: false };
const choicesOf = f => JSON.parse(JSON.stringify(f.sandbox.getStreamChoices()));

test('valid local choices beat new server defaults; Fast persists the full choices without changing input permission', async () => {
    const choices = { codec: 'h264', encoder: 'h264_nvenc', preset: 'p6', fast_mode: true };
    const f = fixture(choices, defaultSettings);
    f.sandbox.loadRDPConfig(); await f.sandbox.loadRemoteControls(true);
    assert.deepEqual(choicesOf(f), choices);
    assert.deepEqual(f.saved(), choices, 'loading server defaults never rewrites valid local choices');
    assert.deepEqual(f.saves, [], 'reading preferences does not write server settings');
    assert.deepEqual(f.settingsReads, [5000]);
    assert.equal(f.sandbox.remoteInputEnabled, false);
    f.fields['setting-fast-mode'].checked = false;
    await f.sandbox.updateRDPConfig('fast_mode');
    const expected = { ...choices, fast_mode: false };
    assert.deepEqual(f.saves, [{ fps: 25, quality: 70, scale: 0.7, ...expected }]);
    assert.equal(f.fields['val-fast-mode'].textContent, 'Off');
    assert.equal(f.serverSettings().allow_input, false);
    assert.deepEqual(choicesOf(f), expected, 'full PUT response and legacy cache normalization cannot reset the selection');
    await f.sandbox.loadRemoteControls(true);
    assert.deepEqual(choicesOf(f), expected);
    const next = fixture(undefined, f.serverSettings());
    next.sandbox.loadRDPConfig(); await next.sandbox.loadRemoteControls(true);
    assert.deepEqual(choicesOf(next), expected, 'a browser with no local preferences restores the API choices');
    assert.equal(next.saves.length, 0);
    assert.equal(next.cached.at(-1).preset, 'p6', 'the complete API value is passed to the legacy cache without using its filtered return');
});

test('missing and obsolete local fields inherit server settings while each valid saved field retains precedence', async () => {
    const server = { ...defaultSettings, codec: 'h264', encoder: 'h264_qsv', preset: 'balanced', fast_mode: true };
    for (const saved of [undefined, {}, { codec: 'raw', encoder: 'legacy', preset: 'retired-preset', decoder: 'old', fast_mode: 'false' },
        { codec: 'jpeg', encoder: 'libx264', fast_mode: false, monitorKey: 'local:1', clipC2S: true }]) {
        const f = fixture(saved, server); f.sandbox.loadRDPConfig();
        await f.sandbox.loadRemoteControls(true);
        const expected = saved?.codec === 'jpeg'
            ? { codec: 'jpeg', encoder: 'libx264', preset: 'balanced', fast_mode: false }
            : { codec: 'h264', encoder: 'h264_qsv', preset: 'balanced', fast_mode: true };
        assert.deepEqual(choicesOf(f), expected);
        assert.equal(f.saves.length, 0);
        if (saved?.decoder) assert.deepEqual(f.saved(), {}, 'migration removes only obsolete values and does not invent local defaults');
        if (saved?.monitorKey) {
            assert.equal(f.saved().monitorKey, 'local:1');
            assert.equal(f.saved().clipC2S, true);
        }
        const next = fixture(f.saved(), { ...server, preset: 'p7' });
        next.sandbox.loadRDPConfig(); await next.sandbox.loadRemoteControls(true);
        assert.equal(next.fields['setting-preset'].value, 'p7', 'an absent preset keeps inheriting server changes after reload');
    }
});

test('all server-supported presets survive local migration and API roundtrip', async () => {
    const select = html.match(/<select id="setting-preset"[\s\S]*?<\/select>/)[0];
    const presets = ['auto', 'low-latency', 'ultrafast', 'superfast', 'veryfast', 'faster', 'fast', 'medium',
        'slow', 'slower', 'veryslow', 'fastest', 'slowest', 'speed', 'balanced', 'quality', 'p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7'];
    for (const preset of presets) {
        assert.ok(select.includes(`value="${preset}"`), `${preset} is selectable in the real DOM`);
        const choices = { codec: 'h264', encoder: 'gpu', preset, fast_mode: false };
        const f = fixture(choices, defaultSettings); f.sandbox.loadRDPConfig(); await f.sandbox.loadRemoteControls(true);
        assert.deepEqual(choicesOf(f), choices);
        assert.deepEqual(f.saved(), choices);
        await f.sandbox.updateRDPConfig('preset');
        assert.equal(f.serverSettings().preset, preset);
        assert.equal(f.saves.length, 1);
    }
});

test('Fast on/off saves once per change while explicit slider/resolution updates keep their existing no-PUT path', async () => {
    assert.match(html, /id="setting-fast-mode" onchange="updateRDPConfig\('fast_mode'\)"/);
    const f = fixture(undefined, defaultSettings); await f.sandbox.loadRemoteControls(true);
    const socket = (await f.start()).open();
    for (const fast of [true, false]) {
        f.fields['setting-fast-mode'].checked = fast;
        await f.sandbox.updateRDPConfig('fast_mode');
        assert.equal(f.saves.at(-1).fast_mode, fast);
        assert.equal(socket.sent.at(-1).fast_mode, fast);
        assert.equal(f.fields['val-fast-mode'].textContent, fast ? 'On' : 'Off');
        assert.equal('allow_input' in f.saves.at(-1), false);
    }
    assert.equal(f.saves.length, 2);
    for (const change of ['fps', 'quality', 'scale', 'resolution']) await f.sandbox.updateRDPConfig(change);
    assert.equal(f.saves.length, 2, 'do not broaden the existing change-discriminator persistence behavior');
    await f.sandbox.updateRDPConfig();
    assert.equal(f.saves.length, 3, 'unnamed slider/profile updates retain their existing save behavior');
    assert.equal(f.sockets.length, 1, 'setting changes do not reconnect a healthy stream');
});

test('late settings GET and earlier full PUT responses cannot reset a newer local Fast choice', async () => {
    const f = fixture(undefined, defaultSettings), request = f.sandbox.remoteJson;
    let resolveGet;
    f.sandbox.remoteJson = (url, options = {}, timeout) => options.method
        ? request(url, options, timeout) : new Promise(resolve => { resolveGet = resolve; });
    const loading = f.sandbox.loadRemoteControls(true);
    f.fields['setting-codec'].value = 'h264';
    f.fields['setting-encoder'].value = 'cpu';
    f.fields['setting-preset'].value = 'slow';
    f.fields['setting-fast-mode'].checked = true;
    await f.sandbox.updateRDPConfig('fast_mode');
    resolveGet(defaultSettings); await loading;
    assert.deepEqual(choicesOf(f), { codec: 'h264', encoder: 'cpu', preset: 'slow', fast_mode: true });
    const pending = [];
    f.sandbox.remoteJson = (url, options) => new Promise(resolve => pending.push({ patch: JSON.parse(options.body), resolve }));
    f.fields['setting-fast-mode'].checked = false;
    const first = f.sandbox.updateRDPConfig('fast_mode');
    for (let i = 0; i < 16; i++) await Promise.resolve();
    f.fields['setting-fast-mode'].checked = true;
    const second = f.sandbox.updateRDPConfig('fast_mode');
    for (let i = 0; i < 16; i++) await Promise.resolve();
    assert.equal(pending.length, 1, 'PUTs are serialized');
    pending[0].resolve({ ...defaultSettings, ...pending[0].patch }); await first;
    for (let i = 0; i < 16; i++) await Promise.resolve();
    assert.equal(f.fields['setting-fast-mode'].checked, true, 'an older response never restores the older checkbox');
    assert.equal(pending.length, 2);
    pending[1].resolve({ ...defaultSettings, ...pending[1].patch }); await second;
    assert.equal(f.saved().fast_mode, true);
    assert.equal(f.fields['setting-preset'].value, 'slow');
});

test('obsolete choices migrate without resetting valid H264 or losing display, quality and clipboard choices', async () => {
    const settings = { fps: '43', quality: '88', scale: '72', resolution: '854x480', monitorKey: 'local:1', clipC2S: true, clipS2C: true };
    for (const codec of ['h264', 'h265', 'av1', 'raw', 'jpeg', undefined]) {
        const f = fixture({ ...settings, codec, encoder: 'legacy', preset: 'retired-preset', decoder: 'prefer-software' });
        f.sandbox.loadRDPConfig();
        const choices = { codec: codec === 'h264' ? 'h264' : 'jpeg', encoder: 'auto', preset: 'auto', fast_mode: false };
        const savedChoice = ['h264', 'jpeg'].includes(codec) ? { codec } : {};
        assert.deepEqual(f.saved(), { ...settings, ...savedChoice }, 'obsolete values are removed; absent fields keep inheriting server settings');
        assert.ok(f.sandbox.clipC2S && f.sandbox.clipS2C);
        const socket = (await f.start()).open();
        assert.deepEqual(socket.sent, [{ codec: 'jpeg', encoder: 'builtin', preset: 'auto', fps: 43, quality: 88, scale: 0.72,
            resolution: '854x480', monitor: 1, session_id: null, fast_mode: false, frame_ack: true, frame_window: 2 }]);
        f.sandbox.saveRDPConfig();
        assert.deepEqual(f.saved(), { ...settings, ...choices, monitor: 'local:1' });
    }
});

test('codec, encoder, preset and Fast choices survive save/load while unsupported browsers explicitly use JPEG', async () => {
    const choices = { codec: 'h264', encoder: 'h264_nvenc', preset: 'fast', fast_mode: true };
    const f = fixture(choices);
    f.sandbox.loadRDPConfig();
    assert.deepEqual(f.saved(), choices, 'reading valid preferences does not rewrite storage');
    f.sandbox.syncStreamControls();
    assert.equal(f.fields['setting-encoder-group'].style.display, '');
    assert.equal(f.fields['setting-preset-group'].style.display, '');
    assert.equal(f.fields['val-fast-mode'].textContent, 'On');
    assert.match(f.fields['rdp-codec-status'].textContent, /WebCodecs.*Using JPEG/);
    const socket = (await f.start()).open();
    assert.deepEqual([socket.sent[0].codec, socket.sent[0].encoder, socket.sent[0].preset, socket.sent[0].fast_mode], ['jpeg', 'builtin', 'auto', true]);
    assert.equal(socket.sent[0].video_protocol, undefined);
    f.sandbox.saveRDPConfig();
    const next = fixture(f.saved()); next.sandbox.loadRDPConfig();
    assert.deepEqual(JSON.parse(JSON.stringify(next.sandbox.getStreamChoices())), choices);
    f.fields['setting-codec'].value = 'jpeg';
    f.fields['setting-fast-mode'].checked = false;
    await f.sandbox.updateRDPConfig('codec');
    assert.equal(f.fields['setting-encoder-group'].style.display, 'none');
    assert.equal(f.fields['setting-preset-group'].style.display, 'none');
    assert.equal(f.fields['val-fast-mode'].textContent, 'Off');
    assert.equal(f.fields['rdp-codec-status'].textContent, '');
    assert.equal(f.saved().encoder, 'h264_nvenc', 'temporarily choosing JPEG preserves the preferred H264 encoder');
    assert.deepEqual(f.saves, [false], 'codec changes also persist server settings without changing input permissions');
});

test('H264 handshake is explicit only with WebCodecs and uses the latest choices during connection setup', async () => {
    const f = fixture();
    f.sandbox.VideoDecoder = class { static isConfigSupported() {} };
    f.sandbox.EncodedVideoChunk = class {};
    const socket = await f.start();
    f.fields['setting-codec'].value = 'h264';
    f.fields['setting-encoder'].value = 'cpu';
    f.fields['setting-preset'].value = 'ultrafast';
    await f.sandbox.updateRDPConfig('codec');
    socket.open();
    assert.deepEqual([socket.sent[0].codec, socket.sent[0].encoder, socket.sent[0].preset, socket.sent[0].video_protocol], ['h264', 'cpu', 'ultrafast', 1]);
    f.sandbox.isSecureContext = false;
    await f.sandbox.updateRDPConfig();
    assert.equal(socket.sent.at(-1).codec, 'jpeg', 'insecure context cannot negotiate H264 even when APIs are stubbed');
    assert.equal(socket.sent.at(-1).video_protocol, undefined);
});

test('unsupported actual H264 format reconnects once as JPEG without erasing the selected encoder', async () => {
    const f = fixture({ codec: 'h264', encoder: 'cpu', preset: 'ultrafast', fast_mode: false });
    f.sandbox.VideoDecoder = class { static async isConfigSupported() { return { supported: false }; } };
    f.sandbox.EncodedVideoChunk = class {};
    f.sandbox.loadRDPConfig();
    const socket = (await f.start()).open();
    assert.equal(socket.sent[0].video_protocol, 1);
    const payload = Buffer.from('AAAAAQkQAAAAAWdCwAraJeInwEQAAAMABAAAAwAKPEiagAAAAAFozg/IAAABZYiEOhGKAAIY8cAAQPY4AAh5Sdde', 'base64');
    const data = new ArrayBuffer(payload.length + 16), view = new DataView(data);
    [0, 0, 17, 19].forEach((n, i) => view.setInt32(i * 4, n, true));
    new Uint8Array(data, 16).set(payload);
    socket.message({ type: 'desktop_format', codec: 'h264', video_protocol: 1, bitstream: 'annexb', codec_string: 'avc1.42C00A',
        width: 17, height: 19, coded_width: 18, coded_height: 20, stream_id: 1, sequence: 1, timestamp: 1000, key: true, packet_bytes: data.byteLength });
    socket.onmessage({ data });
    for (let i = 0; i < 12; i++) await Promise.resolve();
    assert.equal(socket.readyState, 3);
    assert.equal(f.images.length, 0, 'video bytes never enter the JPEG decoder');
    assert.match(f.fields['rdp-codec-status'].textContent, /could not be decoded.*Using JPEG/);
    f.retry(2000);
    const jpeg = f.sockets.at(-1).open();
    assert.deepEqual([jpeg.sent[0].codec, jpeg.sent[0].encoder, jpeg.sent[0].video_protocol], ['jpeg', 'builtin', undefined]);
    assert.deepEqual([f.saved().codec, f.saved().encoder, f.saved().preset], ['h264', 'cpu', 'ultrafast']);
    jpeg.message({ type: 'capabilities', frame_ack: true });
    jpeg.frame(); f.images[0].complete(20, 10);
    assert.deepEqual(jpeg.sent[1], { type: 'frame_ack' });
});

test('server codec fallback keeps the same socket and truthful JPEG stats without overwriting H264 preferences', async () => {
    const f = fixture({ codec: 'h264', encoder: 'gpu', preset: 'auto', fast_mode: false });
    f.sandbox.VideoDecoder = class { static isConfigSupported() {} };
    f.sandbox.EncodedVideoChunk = class {};
    f.sandbox.loadRDPConfig();
    const socket = (await f.start()).open();
    socket.message({ type: 'codec_fallback', requested_codec: 'h264', codec: 'jpeg', reason: 'FFmpeg is not enabled' });
    socket.message({ type: 'capabilities', frame_ack: true });
    socket.frame(); f.images[0].complete(20, 10); f.tick();
    assert.equal(f.sockets.length, 1);
    assert.match(f.stats(), /JPEG/);
    assert.match(f.fields['rdp-codec-status'].textContent, /encoder unavailable.*Using JPEG/);
    assert.equal(f.saved().codec, 'h264');
    await f.sandbox.updateRDPConfig('quality');
    assert.equal(socket.sent.at(-1).codec, 'jpeg', 'ordinary slider changes do not repeatedly retry a failed encoder');
    f.fields['setting-encoder'].value = 'cpu';
    await f.sandbox.updateRDPConfig('encoder');
    assert.equal(socket.sent.at(-1).codec, 'h264', 'an explicit new encoder selection can retry H264');
    assert.equal(socket.sent.at(-1).video_protocol, 1);
    assert.deepEqual(f.saves, [false], 'encoder changes persist without modifying View only');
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

test('transport, malformed frames and decode failures always wait two seconds before reconnecting', async () => {
    const f = fixture();
    let socket = (await f.start()).open();
    socket.close(); f.retry(2000);
    socket = f.sockets.at(-1).open();
    for (let attempt = 0; attempt < 3; attempt++) {
        socket.onmessage({ data: new ArrayBuffer(16) });
        assert.equal(socket.readyState, 3);
        assert.equal(socket.sent.length, 1);
        f.retry(2000);
        socket = f.sockets.at(-1).open();
    }
    socket.frame(); f.images[0].complete(20, 10);
    socket.frame(); f.images[1].onerror();
    f.retry(2000);
    assert.equal(f.sockets.at(-1).open().sent[0].frame_window, 2);
});

test('desktop input reconnect also waits two seconds without replacing the healthy picture stream', async () => {
    const f = fixture();
    f.sandbox.remoteInputEnabled = true;
    const picture = (await f.start()).open();
    picture.message({ type: 'capabilities', frame_ack: true, input_ws_path: '/ws/rdp/input' });
    const input = f.sockets[1].open();
    input.close();
    f.retry(2000);
    assert.equal(f.sockets.length, 3);
    assert.equal(picture.readyState, 1);
    assert.equal(f.sockets[2].open().sent[0].monitor, 1);
});

test('switching monitors supersedes a pending reconnect', async () => {
    const f = fixture(), socket = (await f.start()).open();
    socket.close();
    await f.sandbox.updateRDPConfig('monitor');
    // Monitor switch cancels the pending 2 s reconnect and starts a new 6 s connect timer.
    f.retry(6000);
    assert.equal(f.sockets.length, 2);
});
});
