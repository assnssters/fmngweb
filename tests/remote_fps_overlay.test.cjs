require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
function section(start, end) {
    const from = html.indexOf(start), to = html.indexOf(end, from);
    assert.ok(from >= 0 && to > from, `client section exists: ${start}`);
    return html.slice(from, to);
}
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };

function fixture({ enabled = true, supported = true, drawError = false } = {}) {
    let now = 0, current = true, nextId = 0;
    const intervals = new Map(), animations = new Map(), timers = new Map(), images = [], decoders = [], draws = [], failures = [], rendered = [];
    const output = { hidden: !enabled, textContent: '0 FPS', set innerHTML(_) { assert.fail('FPS must use textContent'); } };
    const document = { visibilityState: 'visible' };
    const sandbox = vm.createContext({
        document, performance: { now: () => now }, ArrayBuffer, Blob,
        URL: { createObjectURL: () => 'blob:fps-test', revokeObjectURL() {} },
        requestAnimationFrame(fn) { const id = ++nextId; animations.set(id, fn); return id; },
        cancelAnimationFrame(id) { animations.delete(id); },
        setInterval(fn, delay) { const id = ++nextId; intervals.set(id, { fn, delay }); return id; },
        clearInterval(id) { intervals.delete(id); },
        setTimeout(fn, delay) { const id = ++nextId; timers.set(id, { fn, delay }); return id; },
        clearTimeout(id) { timers.delete(id); },
        Image: class {
            constructor() { images.push(this); }
            complete(width, height) { this.naturalWidth = width; this.naturalHeight = height; this.onload?.(); }
        },
        EncodedVideoChunk: class { constructor(value) { Object.assign(this, value); } },
        VideoDecoder: class {
            static async isConfigSupported() { return { supported }; }
            constructor(callbacks) { this.callbacks = callbacks; this.chunks = []; decoders.push(this); }
            configure() {}
            decode(chunk) { this.chunks.push(chunk); }
            close() { this.closed = true; }
            emit(overrides = {}) {
                const frame = { timestamp: this.chunks.at(-1).timestamp, displayWidth: 18, displayHeight: 20,
                    closed: false, close() { this.closed = true; }, ...overrides };
                this.callbacks.output(frame);
                return frame;
            }
        }
    });
    vm.runInContext(section('    function createDesktopFpsMeter(', '    function normalizeStreamChoices(')
        + section('    function createDesktopFrameRenderer(', '    const AUDIO_SR ='), sandbox);
    const meter = sandbox.createDesktopFpsMeter(output, () => current);
    meter.sync();
    const renderer = sandbox.createDesktopFrameRenderer({ width: 0, height: 0 },
        { drawImage(image) { if (drawError) throw new Error('canvas draw failed'); draws.push(image); } }, () => current,
        codec => { failures.push(codec); meter.reset(); }, codec => { rendered.push(codec); meter.rendered(codec); }, () => true, () => false);
    return { sandbox, meter, renderer, output, document, intervals, animations, timers, images, decoders, draws, failures, rendered,
        time(value) { now = value; },
        refresh(value = now) { now = value; for (const { fn } of [...intervals.values()]) fn(); },
        present(value = now) {
            now = value;
            const pending = [...animations.values()]; animations.clear();
            for (const fn of pending) fn(now);
        },
        stale() { current = false; }
    };
}
function jpeg(x = 0, y = 0, width = 17, height = 19) {
    const data = new ArrayBuffer(18), view = new DataView(data);
    [x, y, width, height].forEach((value, index) => view.setInt32(index * 4, value, true));
    return data;
}
function h264(sequence = 1) {
    const payload = Buffer.from('AAAAAQkQAAAAAWdCwAraJeInwEQAAAMABAAAAwAKPEiagAAAAAFozg/IAAABZYiEOhGKAAIY8cAAQPY4AAh5Sdde', 'base64');
    const data = new ArrayBuffer(16 + payload.length), view = new DataView(data);
    [0, 0, 17, 19].forEach((value, index) => view.setInt32(index * 4, value, true));
    new Uint8Array(data, 16).set(payload);
    return { data, meta: { type: 'desktop_format', codec: 'h264', video_protocol: 1, bitstream: 'annexb', codec_string: 'avc1.42C00A',
        width: 17, height: 19, coded_width: 18, coded_height: 20, stream_id: 1, sequence, timestamp: sequence * 1000, key: true, packet_bytes: data.byteLength } };
}

test('FPS is a small, non-interactive, hidden-by-default wrapper overlay and an existing-dialog option', () => {
    assert.match(html, /<div id="remote-fps-overlay" hidden[^>]*aria-live="off">0 FPS<\/div>/);
    assert.match(html, /<input id="setting-show-fps" type="checkbox" role="switch" onchange="toggleDesktopFps\(\)">/);
    const style = section('    #remote-fps-overlay {', '    #remote-controls {');
    assert.match(style, /position: absolute/);
    assert.match(style, /pointer-events: none/);
    assert.match(style, /font: 11px/);
    assert.match(style, /safe-area-inset-top/);
    const markup = section('<div id="monitor-wrapper">', '    <div id="remote-viewport">');
    assert.ok(markup.includes('id="remote-fps-overlay"'), 'a wrapper child stays visible when the desktop pans, zooms or goes fullscreen');
    assert.match(html, /"Show FPS": "Hiện FPS"/);
});

test('a hidden FPS overlay allocates no interval or presentation callback', () => {
    const f = fixture({ enabled: false });
    f.meter.rendered('jpeg'); f.meter.rendered('h264');
    assert.equal(f.intervals.size, 0);
    assert.equal(f.animations.size, 0);
    assert.equal(f.output.textContent, '0 FPS');
});

test('JPEG receipt and per-tile ACKs do not inflate displayed FPS within one presentation', () => {
    const f = fixture();
    f.renderer.push(jpeg()); f.renderer.push(jpeg(1, 2, 3, 4));
    f.refresh(100);
    assert.equal(f.output.textContent, '0 FPS', 'receiving and queueing JPEGs is not a displayed frame');
    f.images[0].complete(17, 19); f.images[1].complete(3, 4);
    assert.equal(f.draws.length, 2);
    assert.equal(f.rendered.length, 2, 'ACK callbacks still run immediately for both rectangles');
    assert.equal(f.animations.size, 1, 'tiles share one pending browser presentation');
    f.refresh(200); assert.equal(f.output.textContent, '0 FPS', 'a draw awaits its browser presentation');
    f.present(210); f.refresh(250);
    assert.equal(f.output.textContent, '1 FPS');
    for (let tile = 0; tile < 8; tile++) f.meter.rendered('jpeg');
    f.present(310); f.refresh(500);
    assert.equal(f.output.textContent, '2 FPS', 'the next presentation contributes one, not eight tile acknowledgements');
});

test('H264 ACKs and decoder draining stay immediate while rapid draws count only one presentation', async () => {
    const f = fixture(), packet = h264();
    f.renderer.push(packet.meta); f.renderer.push(packet.data); await tick();
    const next = h264(2);
    f.renderer.push(next.meta); f.renderer.push(next.data);
    f.refresh(100);
    assert.equal(f.output.textContent, '0 FPS', 'metadata and decoder submission do not count');
    const frame = f.decoders[0].emit();
    assert.equal(frame.closed, true);
    assert.equal(f.draws.length, 1);
    assert.deepEqual(f.rendered, ['h264']);
    assert.equal(f.decoders[0].chunks.length, 2, 'the next decode starts before the browser presentation');
    const second = f.decoders[0].emit();
    assert.equal(second.closed, true);
    assert.equal(f.draws.length, 2);
    assert.deepEqual(f.rendered, ['h264', 'h264'], 'both completion/ACK callbacks run before presentation');
    assert.equal(f.animations.size, 1, 'overwritten H264 draws share one browser presentation');
    f.refresh(200); assert.equal(f.output.textContent, '0 FPS', 'successful decode is not yet presentation');
    f.present(210); f.refresh(250); assert.equal(f.output.textContent, '1 FPS');
    f.renderer.stop(); f.meter.stop();
    assert.equal(f.intervals.size, 0);
    assert.equal(f.timers.size, 0);
});

test('H264 failures never schedule or count a presentation', async () => {
    for (const failure of ['unsupported', 'error', 'timeout', 'dimensions', 'timestamp', 'draw']) {
        const f = fixture({ supported: failure !== 'unsupported', drawError: failure === 'draw' }), packet = h264();
        f.renderer.push(packet.meta); f.renderer.push(packet.data); await tick();
        const decoder = f.decoders[0];
        if (failure === 'error') decoder.callbacks.error(new Error('decode failed'));
        else if (failure === 'timeout') {
            for (const { fn } of [...f.timers.values()]) fn();
        } else if (failure !== 'unsupported') {
            const frame = decoder.emit(failure === 'dimensions' ? { displayWidth: 1 }
                : failure === 'timestamp' ? { timestamp: -1 } : {});
            assert.equal(frame.closed, true);
        }
        f.present(200); f.refresh(250);
        assert.equal(f.output.textContent, '0 FPS', failure);
        assert.equal(f.animations.size, 0, failure);
        assert.deepEqual(f.rendered, [], failure);
        assert.deepEqual(f.failures, ['h264'], failure);
        assert.ok(f.decoders.every(value => value.closed), failure);
        assert.equal(f.timers.size, 0, failure);
        f.meter.stop();
    }
});

test('invalid JPEG decodes and stale asynchronous output never contribute FPS', () => {
    const f = fixture(); f.renderer.push(jpeg()); f.images[0].complete(1, 1); f.refresh(250);
    assert.equal(f.output.textContent, '0 FPS');
    assert.equal(f.failures.length, 1);
    const stale = fixture(); stale.renderer.push(jpeg()); stale.stale(); stale.images[0].complete(17, 19); stale.refresh(250);
    assert.equal(stale.output.textContent, '0 FPS');
    assert.equal(stale.animations.size, 0);
    assert.equal(stale.intervals.size, 0);
});

test('rapid H264/JPEG bursts count presentation ticks, expire when idle and never reuse wrapped buckets', () => {
    const f = fixture(); f.time(100);
    for (const time of [100, 117, 134]) {
        f.time(time);
        for (let frame = 0; frame < 120; frame++) f.meter.rendered(frame % 2 ? 'jpeg' : 'h264');
        assert.equal(f.animations.size, 1, 'both codecs share one presentation callback per burst');
        f.present(time);
    }
    f.refresh(250); assert.equal(f.output.textContent, '3 FPS', '360 draws in three presentation ticks count only three');
    f.refresh(1150); assert.equal(f.output.textContent, '0 FPS', 'an idle desktop must not retain its last active rate');
    f.time(2150); f.meter.rendered('h264'); f.present(2160); f.refresh(2250);
    assert.equal(f.output.textContent, '1 FPS', 'expired buckets cannot reappear after a clock/window rollover');
});

test('hiding and restoring the page cancels pending presentations and starts a fresh zero window', () => {
    for (const codec of ['jpeg', 'h264']) {
        const f = fixture(); f.meter.rendered(codec); f.present(100); f.refresh(250);
        assert.equal(f.output.textContent, '1 FPS');
        f.meter.rendered(codec);
        assert.equal(f.animations.size, 1);
        f.document.visibilityState = 'hidden'; f.meter.sync();
        assert.equal(f.output.textContent, '0 FPS');
        assert.equal(f.intervals.size, 0);
        assert.equal(f.animations.size, 0);
        f.meter.rendered(codec);
        f.document.visibilityState = 'visible'; f.meter.sync(); f.refresh(300);
        assert.equal(f.output.textContent, '0 FPS', 'hidden decodes are not displayed frames');
        assert.equal(f.intervals.size, 1);
        f.meter.rendered(codec); f.present(350); f.refresh(500);
        assert.equal(f.output.textContent, '1 FPS');
        f.meter.stop();
    }
});

test('reset cancels pending H264 presentations and stale decoder output cannot count', async () => {
    const f = fixture(); f.meter.rendered('h264');
    assert.equal(f.animations.size, 1);
    f.meter.reset(); f.present(100); f.refresh(250);
    assert.equal(f.output.textContent, '0 FPS');
    assert.equal(f.animations.size, 0);
    const packet = h264(); f.renderer.push(packet.meta); f.renderer.push(packet.data); await tick();
    f.stale(); const frame = f.decoders[0].emit(); f.present(300); f.refresh(500);
    assert.equal(frame.closed, true);
    assert.equal(f.draws.length, 0);
    assert.deepEqual(f.rendered, []);
    assert.equal(f.output.textContent, '0 FPS');
    assert.equal(f.animations.size, 0);
    assert.equal(f.intervals.size, 0);
    f.renderer.stop();
});

test('toggle, disconnect and repeated cleanup never leak FPS timers or revive old frame callbacks', () => {
    const f = fixture();
    for (let repeat = 0; repeat < 30; repeat++) {
        f.meter.sync(); assert.equal(f.intervals.size, 1);
        f.meter.rendered(repeat % 2 ? 'jpeg' : 'h264'); assert.equal(f.animations.size, 1);
        f.output.hidden = true; f.meter.sync();
        assert.equal(f.intervals.size, 0); assert.equal(f.animations.size, 0);
        f.output.hidden = false;
    }
    f.meter.sync(); f.meter.rendered('h264');
    const late = [...f.animations.values()][0];
    f.meter.stop(); f.meter.stop(); late(); f.meter.sync();
    assert.equal(f.output.textContent, '0 FPS');
    assert.equal(f.intervals.size, 0);
    assert.equal(f.animations.size, 0);
});

function settingsFixture(saved) {
    let stored = saved === undefined ? null : JSON.stringify(saved);
    const writes = [], fields = {
        'setting-monitor': { value: 'local:1', selectedIndex: 0, options: [{ dataset: { key: 'local:1', sessionId: '', monitorIdx: '1' } }] },
        'setting-codec': { value: 'jpeg' }, 'setting-encoder': { value: 'auto' }, 'setting-preset': { value: 'auto' },
        'setting-fast-mode': { checked: false }, 'setting-show-fps': { checked: false },
        'remote-fps-overlay': { hidden: true, textContent: '0 FPS' },
        'setting-fps': { value: '25' }, 'setting-scale': { value: '70' }, 'setting-quality': { value: '70' },
        'setting-resolution': { value: 'auto' }, 'setting-clip-c2s': { checked: false }, 'setting-clip-s2c': { checked: false },
        'setting-encoder-group': { style: {} }, 'setting-preset-group': { style: {} },
        'val-fps': {}, 'val-scale': {}, 'val-quality': {}, 'val-fast-mode': {}, 'rdp-codec-status': {}
    };
    const localStorage = { getItem: () => stored, setItem(key, value) { assert.equal(key, 'rdp_config_v2'); stored = value; writes.push(JSON.parse(value)); } };
    const sandbox = vm.createContext({ document: { getElementById: id => fields[id] }, localStorage,
        RDP_STORAGE_KEY: 'rdp_config_v2', remoteText: key => key, clipC2S: false, clipS2C: false });
    vm.runInContext(section('    let desktopMonitorPreference =', '    const DESKTOP_RECONNECT_MS ='), sandbox);
    sandbox.loadRDPConfig();
    return { sandbox, fields, localStorage, writes, saved: () => stored && JSON.parse(stored) };
}

test('FPS toggles persist only the local preference, preserve unrelated choices and do not pin server defaults', () => {
    const saved = { codec: 'h264', preset: 'p6', monitorKey: 'source:remote:monitor:1', clipC2S: true };
    const f = settingsFixture(saved);
    assert.equal(f.fields['remote-fps-overlay'].hidden, true);
    assert.equal(f.writes.length, 0, 'loading old valid preferences adds no new defaults');
    f.fields['setting-show-fps'].checked = true; f.sandbox.toggleDesktopFps();
    assert.equal(f.fields['remote-fps-overlay'].hidden, false);
    assert.deepEqual(f.saved(), { ...saved, showFps: true });
    assert.equal('showFps' in f.sandbox.getCurrentCfg(), false, 'stream configs never contain this browser-only field');
    assert.equal('show_fps' in f.sandbox.getCurrentCfg(), false);
    const next = settingsFixture(f.saved());
    assert.equal(next.fields['setting-show-fps'].checked, true);
    assert.equal(next.fields['remote-fps-overlay'].hidden, false);
    next.sandbox.saveRDPConfig(); assert.equal(next.saved().showFps, true, 'ordinary stream saves retain the enabled overlay');
    f.fields['setting-show-fps'].checked = false; f.sandbox.toggleDesktopFps();
    assert.deepEqual(f.saved(), saved, 'off is the default and does not invent absent FPS/encoder/Fast fields');
    assert.equal(f.fields['remote-fps-overlay'].hidden, true);
});

test('migration keeps a valid FPS preference, removes malformed ones and defaults old browsers to hidden', () => {
    const f = settingsFixture({ codec: 'raw', decoder: 'legacy', showFps: true, monitorKey: 'local:1' });
    assert.deepEqual(f.saved(), { showFps: true, monitorKey: 'local:1' });
    assert.equal(f.fields['remote-fps-overlay'].hidden, false);
    for (const showFps of [undefined, false, 'true', 1, null, {}]) {
        const next = settingsFixture(showFps === undefined ? {} : { showFps });
        assert.equal(next.fields['setting-show-fps'].checked, false);
        assert.equal(next.fields['remote-fps-overlay'].hidden, true);
        assert.deepEqual(next.saved(), showFps === false ? { showFps: false } : {});
    }
});

test('denied or malformed browser storage cannot prevent changing the visible FPS option', () => {
    const f = settingsFixture();
    f.localStorage.getItem = () => { throw new Error('storage unavailable'); };
    f.localStorage.setItem = () => { throw new Error('storage unavailable'); };
    f.fields['setting-show-fps'].checked = true;
    assert.doesNotThrow(() => f.sandbox.toggleDesktopFps());
    assert.equal(f.fields['remote-fps-overlay'].hidden, false);
    const malformed = settingsFixture(['not a configuration']);
    malformed.fields['setting-show-fps'].checked = true; malformed.sandbox.toggleDesktopFps();
    assert.deepEqual(malformed.saved(), { showFps: true });
});

test('FPS lifecycle hooks are attached without changing ACK, reconnect or backend settings schemas', () => {
    assert.match(html, /stopDesktopRenderer = \(\) => \{[^\n]*renderer\.stop\(\); fpsMeter\.stop\(\);/);
    assert.match(section('        connection.onclose = () => {', '    function createDesktopControlSocket('), /renderer\.stop\(\);\s+fpsMeter\.stop\(\);/);
    assert.match(html, /document\.addEventListener\('visibilitychange', \(\) => desktopFpsMeter\?\.sync\(\)\)/);
    assert.match(html, /const DESKTOP_RECONNECT_MS = 2000/);
    assert.doesNotMatch(section('    function saveRemoteControls(', '    let desktopMonitorPreference ='), /showFps|show_fps|setting-show-fps/);
    assert.doesNotMatch(section('    function getCurrentCfg(', '    const streamProfiles ='), /showFps|show_fps|setting-show-fps/);
});
});
