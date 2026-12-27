require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const start = html.indexOf('    const AUDIO_SR =');
const end = html.indexOf('    function releaseDesktopHttpButtons(', start);
assert.ok(start > 0 && end > start);
const tick = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };

function fixture() {
    const fields = { 'setting-audio': {}, 'tool-status': {}, 'tool-volume': { value: '75' } };
    const requests = [], contexts = [], timers = new Map();
    class AudioContext {
        constructor() { contexts.push(this); this.currentTime = 0; this.state = 'running'; this.played = []; }
        createGain() { return this.gain = { gain: {}, connect() {} }; }
        createBuffer(ch, size, rate) {
            assert.deepEqual([ch, size, rate], [2, 2048, 44100]);
            const data = [new Float32Array(size), new Float32Array(size)];
            return { duration: size / rate, getChannelData: i => data[i] };
        }
        createBufferSource() {
            const context = this;
            return { connect(node) { assert.equal(node, context.gain); }, start(at) { context.played.push({ at, data: this.buffer }); } };
        }
        async close() { this.state = 'closed'; }
    }
    const sandbox = vm.createContext({
        window: { AudioContext }, desktopFrameReady: true, leavingRemote: false, wsConn: {readyState: 1},
        document: { getElementById: id => fields[id] }, remoteText: key => key,
        URLSearchParams, AbortController, getCurrentCfg: () => ({ session_id: sandbox.session }),
        setTimeout(fn, delay) { timers.set(fn, delay); return fn; }, clearTimeout(fn) { timers.delete(fn); },
        pointerQueue: [], pointerButtons: new Set(), cancelNativeMove() {}, cancelRemoteTouchGesture() {},
        releaseNativePointer() {}, stopRemoteKeyRepeat() {}, resetRemoteModifiers() {}, desktopInput: {reset() {}},
        releaseDesktopHttpButtons: async () => {},
        fetch(url, options) {
            return new Promise(resolve => {
                const reader = { url, options, reads: 0,
                    accept(mime = 'audio/raw') { resolve({ ok: true, headers: {get: () => mime}, body: {getReader: () => reader} }); },
                    read() { this.reads++; return new Promise(resolve => { this.push = value => resolve({ done: !value, value }); }); },
                    releaseLock() { this.released = true; }
                };
                requests.push(reader);
            });
        }
    });
    vm.runInContext(html.slice(start, end), sandbox);
    return { sandbox, contexts, timers, fields, active: () => fields['setting-audio'].checked,
        async start(session = null, mime) {
            sandbox.session = session; sandbox.toggleAudio();
            const reader = requests.at(-1); reader.accept(mime); await tick(); return reader;
        }, requests };
}

test('PCM handles fragmented stereo samples, bounds latency after bursts and honors the volume slider', async () => {
    const f = fixture(), reader = await f.start(42), context = f.contexts[0];
    assert.equal(reader.url, '/api/monitor/audio?session_id=42');
    assert.equal(reader.options.cache, 'no-store'); assert.equal(reader.options.redirect, 'error');
    assert.equal(context.gain.gain.value, 0.75);
    f.fields['tool-volume'].value = '0'; f.sandbox.applyDesktopVolume();
    assert.equal(context.gain.gain.value, 0);
    const block = Buffer.alloc(8192); block.writeInt16LE(-32768, 0); block.writeInt16LE(16384, 2);
    reader.push(block.subarray(0, 3)); await tick(); assert.equal(context.played.length, 0);
    reader.push(block.subarray(3)); await tick();
    const { data, at } = context.played[0];
    assert.deepEqual([data.getChannelData(0)[0], data.getChannelData(1)[0], at], [-1, 0.5, 0.1]);
    const buffer = vm.runInContext('audioBuf', f.sandbox);
    reader.push(Buffer.alloc(8192 * 512 + 1)); await tick();
    assert.equal(vm.runInContext('audioBuf', f.sandbox), buffer);
    assert.equal(vm.runInContext('audioUsed', f.sandbox), 1);
    assert.ok(context.played.length <= 5 && context.played.at(-1).at <= 0.25);
    assert.equal(f.timers.size, 1);
    f.sandbox.endDesktopInput();
    assert.equal(context.state, 'closed'); assert.ok(reader.options.signal.aborted);
    assert.equal(f.timers.size, 0); assert.equal(f.active(), false);
    f.sandbox.toggleAudio(); assert.equal(f.requests.length, 1, 'no audio on a disconnected desktop');
});

test('late headers, pending reads and partial samples from another login cannot affect a new audio stream', async () => {
    const f = fixture();
    f.sandbox.toggleAudio(); f.sandbox.toggleAudio();
    const first = await f.start(2);
    f.requests[0].accept(); await tick(); assert.equal(f.requests[0].reads, 0);
    first.push(Buffer.alloc(8191, 255)); await tick();
    f.sandbox.endDesktopInput(); f.sandbox.desktopFrameReady = true;
    const second = await f.start();
    assert.equal(second.url, '/api/monitor/audio?session_id=null');
    first.push(Buffer.alloc(8192)); await tick();
    assert.ok(first.released); assert.ok(f.active());
    second.push(Buffer.alloc(1)); await tick(); assert.equal(f.contexts.at(-1).played.length, 0);
    second.push(Buffer.alloc(8191)); await tick(); assert.equal(f.contexts.at(-1).played.length, 1);
    second.push(); await tick(); assert.ok(second.released); assert.equal(f.active(), false);
    assert.equal(f.timers.size, 0);
});

test('stalled setup, idle PCM and non-audio responses leave no request, timer or context running', async () => {
    for (const mode of ['setup', 'idle', 'html']) {
        const f = fixture();
        if (mode === 'setup') f.sandbox.toggleAudio();
        else await f.start(null, mode === 'html' ? 'text/html' : 'audio/raw');
        if (mode !== 'html') {
            assert.deepEqual([...f.timers.values()], [mode === 'setup' ? 20000 : 12000]);
            f.timers.keys().next().value();
        }
        assert.equal(f.timers.size, 0); assert.equal(f.active(), false);
        assert.equal(f.contexts[0].state, 'closed'); assert.ok(f.requests[0].options.signal.aborted);
        assert.equal(f.fields['tool-status'].textContent, 'Audio unavailable.');
    }
});
});
