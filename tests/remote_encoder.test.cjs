require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
function section(from, to) {
    const start = html.indexOf(from), end = html.indexOf(to, start);
    assert.ok(start >= 0 && end > start);
    return html.slice(start, end);
}
class Select {
    constructor(values = ['auto']) { this.options = values.map(value => ({ value, disabled: false, dataset: {} })); this.current = values[0]; this.disabled = false; }
    get value() { return this.options.some(option => option.value === this.current) ? this.current : ''; }
    set value(value) { this.current = String(value); }
    get selectedIndex() { return this.options.findIndex(option => option.value === this.value); }
    replaceChildren(...options) { this.options = options; this.current = options[0]?.value || ''; }
    append(option) { this.options.push(option); }
}
function codecFixture({ saved, infos = [], support = () => true, decoder = true, fail = false } = {}) {
    const fields = {
        'setting-codec': new Select(['jpeg', 'raw', 'h264', 'h265', 'av1']),
        'setting-encoder': new Select(), 'setting-preset': new Select(),
        'setting-decoder': new Select(['no-preference', 'prefer-hardware', 'prefer-software']),
        'setting-monitor': new Select(['1']), 'setting-resolution': new Select(['auto']),
        'setting-fps': { value: '25' }, 'setting-scale': { value: '70' }, 'setting-quality': { value: '70' },
        'setting-clip-c2s': { checked: false }, 'setting-clip-s2c': { checked: false },
        'rdp-codec-status': { textContent: '' }, 'val-fps': {}, 'val-scale': {}, 'val-quality': {}
    };
    fields['setting-monitor'].options[0].dataset = { sessionId: '', monitorIdx: '1' };
    for (const option of fields['setting-codec'].options) option.disabled = !['jpeg', 'raw'].includes(option.value);
    const storage = new Map(saved ? [['rdp_config_v2', JSON.stringify(saved)]] : []), starts = [], probes = [];
    const VideoDecoder = { async isConfigSupported(config) { probes.push(config); return { supported: await support(config) }; } };
    const sandbox = vm.createContext({
        document: { getElementById: id => fields[id], createElement: () => ({}) },
        localStorage: { getItem: key => storage.get(key), setItem: (key, value) => storage.set(key, value) },
        window: decoder ? { VideoDecoder } : {}, VideoDecoder, RDP_STORAGE_KEY: 'rdp_config_v2',
        remoteJson: async () => { if (fail) throw new Error('Offline'); return { codecs: infos }; },
        startWebSocketRDP: async config => starts.push(config), clipC2S: false, clipS2C: false
    });
    vm.runInContext(section('    let desktopCodecInfos =', '    async function updateRDPConfig()'), sandbox);
    const value = () => JSON.parse(JSON.stringify(sandbox.getCurrentCfg()));
    const run = code => vm.runInContext(code, sandbox);
    return { fields, storage, sandbox, run, value, starts, probes };
}
const cpu = (codec = 'h264', encoder = 'libx264') => ({ codec, encoder, hardware: false, device: 'cpu', codec_string: codec + '-cpu', presets: ['ultrafast', 'fast', 'medium', 'slow', 'placebo'], default_preset: 'ultrafast' });
const gpu = (codec = 'h264', encoder = 'h264_nvenc') => ({ codec, encoder, hardware: true, device: 'nvidia', codec_string: codec + '-gpu', presets: ['p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7'], default_preset: 'p1' });

test('encoder controls retain every compatible CPU/GPU option and all advertised presets', async () => {
    const f = codecFixture({ infos: [cpu(), gpu()] });
    await f.sandbox.loadDesktopCodecOptions();
    f.fields['setting-codec'].value = 'h264';
    await f.sandbox.updateDesktopCodec('codec');
    assert.deepEqual(f.fields['setting-encoder'].options.map(option => option.value), ['auto', 'libx264', 'h264_nvenc']);
    assert.equal(f.fields['setting-encoder'].disabled, false);
    assert.match(f.fields['setting-encoder'].options[1].textContent, /CPU/);
    assert.match(f.fields['setting-encoder'].options[2].textContent, /GPU NVIDIA/);
    assert.deepEqual(f.fields['setting-preset'].options.map(option => option.value), ['auto', ...cpu().presets]);
    f.fields['setting-encoder'].value = 'h264_nvenc';
    await f.sandbox.updateDesktopCodec('encoder');
    assert.deepEqual(f.fields['setting-preset'].options.map(option => option.value), ['auto', ...gpu().presets]);
    f.fields['setting-preset'].value = 'p7';
    await f.sandbox.updateDesktopCodec('preset');
    assert.equal(f.starts.at(-1).encoder, 'h264_nvenc');
    assert.equal(f.starts.at(-1).preset, 'p7');
    assert.equal(JSON.parse(f.storage.get('rdp_config_v2')).preset, 'p7');
});

test('saved explicit encoder and preset restore only after capabilities are validated', async () => {
    const f = codecFixture({ saved: { codec: 'h264', encoder: 'h264_nvenc', preset: 'p6' }, infos: [cpu(), gpu()] });
    f.sandbox.loadRDPConfig();
    await f.sandbox.loadDesktopCodecOptions();
    assert.equal(f.value().encoder, 'h264_nvenc');
    assert.equal(f.value().preset, 'p6');
    assert.equal(f.value().codec, 'h264');
});

test('legacy and invalid encoder preferences use automatic safe defaults', async () => {
    for (const saved of [{ codec: 'h264' }, { codec: 'h264', encoder: 'fake -i secret', preset: '<img src=x onerror=alert(1)>' }]) {
        const f = codecFixture({ saved, infos: [cpu()] });
        f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
        assert.equal(f.fields['setting-encoder'].value, 'auto');
        assert.equal(f.value().encoder, 'libx264');
        assert.equal(f.value().preset, 'auto');
        assert.equal(f.value().codec, 'h264');
    }
});

test('changing encoders or codecs clears incompatible presets and builtin formats disable controls', async () => {
    const f = codecFixture({ saved: { codec: 'h264', encoder: 'h264_nvenc', preset: 'p6' }, infos: [cpu(), gpu(), cpu('av1', 'libaom-av1')] });
    f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
    f.fields['setting-encoder'].value = 'libx264'; await f.sandbox.updateDesktopCodec('encoder');
    assert.equal(f.value().preset, 'auto');
    f.fields['setting-preset'].value = 'slow'; await f.sandbox.updateDesktopCodec('preset');
    f.fields['setting-codec'].value = 'av1'; await f.sandbox.updateDesktopCodec('codec');
    assert.equal(f.fields['setting-encoder'].value, 'auto'); assert.equal(f.value().preset, 'auto');
    assert.equal(f.value().encoder, 'libaom-av1');
    f.fields['setting-codec'].value = 'raw'; await f.sandbox.updateDesktopCodec('codec');
    assert.equal(f.fields['setting-encoder'].disabled, true); assert.equal(f.fields['setting-preset'].disabled, true);
    assert.equal(f.value().encoder, 'auto'); assert.equal(f.value().preset, 'auto');
});

test('codec support tests each profile and retains a codec when only one encoder profile decodes', async () => {
    const f = codecFixture({ saved: { codec: 'h264', encoder: 'h264_nvenc', preset: 'p1' }, infos: [cpu(), gpu()], support: config => config.codec.endsWith('-cpu') });
    f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
    assert.equal(f.fields['setting-codec'].options.find(option => option.value === 'h264').disabled, false);
    assert.deepEqual(f.fields['setting-encoder'].options.map(option => option.value), ['auto', 'libx264']);
    assert.equal(f.fields['setting-encoder'].value, 'auto');
    assert.equal(f.value().encoder, 'libx264');
    assert.equal(f.probes.length, 2);
});

test('automatic encoding selects the first browser-compatible profile when earlier CPU profiles cannot decode', async () => {
    const f = codecFixture({ saved: { codec: 'h264' }, infos: [cpu(), gpu()], support: config => config.codec.endsWith('-gpu') });
    f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
    assert.deepEqual(f.fields['setting-encoder'].options.map(option => option.value), ['auto', 'h264_nvenc']);
    assert.equal(f.fields['setting-encoder'].value, 'auto');
    assert.equal(f.value().encoder, 'h264_nvenc');
    assert.match(f.fields['setting-encoder'].options[0].textContent, /GPU NVIDIA/);
    assert.deepEqual(f.fields['setting-preset'].options.map(option => option.value), ['auto', ...gpu().presets]);
    f.sandbox.saveRDPConfig();
    assert.equal(JSON.parse(f.storage.get('rdp_config_v2')).encoder, 'auto');
});

test('missing WebCodecs, missing capabilities or offline server returns saved video selection to JPEG', async () => {
    for (const options of [{ decoder: false, infos: [cpu()] }, { infos: [] }, { fail: true }]) {
        const f = codecFixture({ saved: { codec: 'h264', encoder: 'libx264', preset: 'slow' }, ...options });
        f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
        assert.equal(f.value().codec, 'jpeg'); assert.equal(f.value().encoder, 'auto'); assert.equal(f.value().preset, 'auto');
        assert.equal(f.fields['setting-encoder'].disabled, true); assert.equal(f.fields['setting-preset'].disabled, true);
    }
});

test('decoder preference changes recheck profiles and preserve compatible encoder and preset', async () => {
    const f = codecFixture({ saved: { codec: 'h264', encoder: 'h264_nvenc', preset: 'p6' }, infos: [cpu(), gpu()], support: config => config.hardwareAcceleration !== 'prefer-software' });
    f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
    f.fields['setting-decoder'].value = 'prefer-hardware'; await f.sandbox.updateDesktopCodec('decoder');
    assert.equal(f.value().encoder, 'h264_nvenc'); assert.equal(f.value().preset, 'p6');
    f.fields['setting-decoder'].value = 'prefer-software'; await f.sandbox.updateDesktopCodec('decoder');
    assert.equal(f.value().codec, 'jpeg'); assert.equal(f.value().encoder, 'auto');
});

test('server encoder failure switches to JPEG once, preserves reason, and reconnects safely', async () => {
    const f = codecFixture({ saved: { codec: 'h264', encoder: 'h264_nvenc', preset: 'p6' }, infos: [cpu(), gpu()] });
    f.sandbox.loadRDPConfig(); await f.sandbox.loadDesktopCodecOptions();
    const sockets = [], timers = [], pushed = [];
    Object.assign(f.sandbox, {
        cancelNativeMove() {}, clearDesktopInputSocket() {}, startClipS2C() {}, canvas: {}, ctx: {},
        buildWsUrl: path => path, createDesktopFrameRenderer: () => ({ stop() {}, push: data => pushed.push(data) }),
        WebSocket: class { constructor() { sockets.push(this); } close() { this.closed = true; this.onclose?.(); } },
        setTimeout(fn) { timers.push(fn); }, clearTimeout() {}
    });
    f.run('let wsConn = null, rdpRunning = false, stopDesktopRenderer = null, stopDesktopControl = null, rdpSwitchToken = 0;');
    f.run(section('    async function startWebSocketRDP(', '    function createDesktopControlSocket('));
    await f.sandbox.startWebSocketRDP(f.value());
    sockets[0].onmessage({ data: JSON.stringify({ error: 'Cannot load libcuda.so.1' }) });
    assert.equal(f.value().codec, 'jpeg'); assert.equal(f.value().encoder, 'auto'); assert.equal(f.value().preset, 'auto');
    assert.equal(sockets[0].closed, true); assert.equal(timers.length, 1); assert.equal(pushed.length, 0);
    assert.match(f.fields['rdp-codec-status'].textContent, /Cannot load libcuda/);
    await timers[0]();
    assert.equal(sockets.length, 2);
    sockets[1].onmessage({ data: JSON.stringify({ type: 'desktop_format', codec: 'jpeg', encoder: 'builtin' }) });
    assert.match(f.fields['rdp-codec-status'].textContent, /Cannot load libcuda/);
    assert.equal(JSON.parse(f.storage.get('rdp_config_v2')).codec, 'jpeg');
});

function rendererFixture() {
    const decoders = [], failed = [], drawn = [], timers = new Set();
    let acknowledgements = 0;
    class Decoder {
        constructor(callbacks) { this.callbacks = callbacks; this.decodeQueueSize = 0; this.frames = []; decoders.push(this); }
        configure(config) { this.config = config; }
        decode(chunk) { this.frames.push(chunk); this.decodeQueueSize++; }
        output() { this.decodeQueueSize--; this.callbacks.output({ close() {} }); }
        close() { this.closed = true; }
    }
    const sandbox = vm.createContext({
        window: { VideoDecoder: Decoder }, VideoDecoder: Decoder, EncodedVideoChunk: class { constructor(fields) { Object.assign(this, fields); } },
        ArrayBuffer, DataView, Uint8Array,
        setTimeout(fn) { timers.add(fn); return fn; }, clearTimeout(fn) { timers.delete(fn); }
    });
    vm.runInContext(section('    function createDesktopFrameRenderer(', '    const AUDIO_SR ='), sandbox);
    const renderer = sandbox.createDesktopFrameRenderer({}, { drawImage: (...args) => drawn.push(args) }, 'no-preference', () => true, codec => failed.push(codec), () => acknowledgements++);
    const size = (width = 2, height = 2) => renderer.push(JSON.stringify({ type: 'desktop_size', width, height }));
    const frame = (keyframe, width = 2, height = 2) => {
        renderer.push(JSON.stringify({ type: 'desktop_format', codec: 'h264', codec_string: 'avc1.42E034', keyframe, timestamp_us: 1000 }));
        const packet = new ArrayBuffer(17), view = new DataView(packet); view.setInt32(8, width, true); view.setInt32(12, height, true);
        renderer.push(packet);
    };
    size();
    return { renderer, decoders, failed, drawn, timers, size, frame, acknowledgements: () => acknowledgements };
}

test('compressed renderer accepts delta frames after the previous frame has finished and ACKs each output', () => {
    const f = rendererFixture();
    f.frame(true); f.decoders[0].output();
    assert.equal(f.decoders[0].config.optimizeForLatency, true, 'one-frame acknowledgement flow requires immediate decoder output');
    for (let count = 0; count < 3; count++) { f.frame(false); f.decoders[0].output(); }
    assert.deepEqual(f.failed, []);
    assert.deepEqual(f.decoders[0].frames.map(frame => frame.type), ['key', 'delta', 'delta', 'delta']);
    assert.equal(f.acknowledgements(), 4); assert.equal(f.drawn.length, 4); assert.equal(f.timers.size, 0);
    f.renderer.stop(); assert.equal(f.decoders[0].closed, true);
});

test('compressed renderer still rejects a first delta and requires a new keyframe after dimensions change', () => {
    const first = rendererFixture(); first.frame(false);
    assert.deepEqual(first.failed, ['h264']); assert.equal(first.decoders[0].closed, true);
    const resized = rendererFixture(); resized.frame(true); resized.decoders[0].output();
    resized.size(4, 2); resized.frame(false, 4, 2);
    assert.deepEqual(resized.failed, ['h264']); assert.equal(resized.decoders.length, 2);
    assert.ok(resized.decoders.every(decoder => decoder.closed));
});
});
