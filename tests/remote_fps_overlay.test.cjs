require('./source_paths.cjs').withSourceTemplates(['monitor.html', 'remote_tools.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const tools = fs.readFileSync(require.resolve('../static/remote-tools.js'), 'utf8');
const markup = fs.readFileSync(sourcePath('remote_tools.html'), 'utf8');
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };

function fixture({ supported = true, drawError = false } = {}) {
    let now = 0, current = true, nextId = 0;
    const animations = new Map(), timers = new Map(), images = [], decoders = [], draws = [], failures = [], rendered = [];
    const document = { hidden: false }, canvas = { width: 0, height: 0 };
    const sandbox = vm.createContext({
        window: {}, document, canvas, desktopFrameReady: false, loading: { textContent: 'Waiting' }, remoteText: k => k,
        performance: { now: () => now }, ArrayBuffer, Blob,
        URL: { createObjectURL: () => 'blob:stats-test', revokeObjectURL() {} },
        requestAnimationFrame(fn) { const id = ++nextId; animations.set(id, fn); return id; },
        cancelAnimationFrame(id) { animations.delete(id); },
        setInterval() { assert.fail('statistics must share the existing connection tick'); },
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
    vm.runInContext(tools, sandbox);
    vm.runInContext(html.slice(html.indexOf('    function createDesktopFrameRenderer('), html.indexOf('    const AUDIO_SR =')), sandbox);
    const stats = sandbox.createRemoteStatistics();
    const renderer = sandbox.createDesktopFrameRenderer(canvas,
        { drawImage(image) { if (drawError) throw new Error('canvas draw failed'); draws.push(image); } }, () => current,
        codec => { failures.push(codec); stats.closed(); }, codec => {
            rendered.push(codec); stats.rendered(codec, !sandbox.desktopFrameReady); sandbox.desktopFrameReady = true;
        }, () => true, () => false);
    return { stats, renderer, document, animations, timers, images, decoders, draws, failures, rendered,
        sample(ms = 1000) { now += ms; stats.sample(now); return Number(/(\d+) FPS/.exec(stats.line())[1]); },
        present() {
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

test('Tools owns the only settings dialog, statistics HUD and clipboard switches', () => {
    const page = html.replace("{% include 'remote_tools.html' %}", markup);
    assert.doesNotMatch(page + tools, /rdp-settings-modal|remote-settings-btn|remote-fps-overlay|setting-show-fps|[dD]esktopFps|rdp-stream-stats|toggleSettingsModalRDP|tool-settings|setting-clip-|tutorial-modal/);
    assert.equal(page.match(/role="dialog"/g).length, 1);
    for (const id of ['remote-tools-btn','remote-tools-modal','remote-hud','tool-hud','tool-paste','tool-receive','tool-status','setting-view-only']) {
        assert.equal(page.split(`id="${id}"`).length, 2, id);
    }
    assert.match(markup, /<div id="remote-hud" hidden aria-live="off"><\/div>/);
    assert.match(markup, /#remote-hud \{ pointer-events: none/);
    assert.match(markup, /--remote-keybar-height/);
    assert.match(html, /const DESKTOP_RECONNECT_MS = 2000/);
    for (const name of ['saveRemoteControls','getCurrentCfg','saveRDPConfig']) {
        const start = html.indexOf(`    function ${name}(`);
        assert.ok(start > 0);
        assert.doesNotMatch(html.slice(start, html.indexOf('\n    }', start)), /showFps|show_fps|\bhud\b/);
    }
});

test('JPEG tiles are acknowledged immediately; session and HUD count only one presentation', () => {
    const f = fixture();
    f.renderer.push(jpeg()); f.renderer.push(jpeg(1, 2, 3, 4));
    assert.equal(f.sample(), 0);
    f.images[0].complete(17, 19); f.images[1].complete(3, 4);
    assert.equal(f.draws.length, 2);
    assert.deepEqual(f.rendered, ['jpeg', 'jpeg']);
    assert.equal(f.animations.size, 1);
    assert.equal(f.sample(), 0, 'both draws are awaiting presentation');
    f.present(); f.stats.received(250000); f.stats.format('builtin'); f.stats.pong(21.6);
    assert.equal(f.sample(), 1);
    assert.equal(f.stats.line(), 'JPEG · 1 FPS · 2.00 Mb/s · 22 ms');
    assert.equal(f.stats.report().split('\n')[0], f.stats.line());
    assert.match(f.stats.report(), /17×19 · builtin · 0.24 MiB\n00:00:03 · 2 frames/);
    assert.equal(f.sample(), 0, 'static image');
});

test('H264 decoder draining and ACKs stay immediate while rapid draws share a presentation', async () => {
    const f = fixture(), packet = h264();
    f.renderer.push(packet.meta); f.renderer.push(packet.data); await tick();
    const next = h264(2);
    f.renderer.push(next.meta); f.renderer.push(next.data);
    assert.equal(f.sample(), 0);
    assert.equal(f.decoders[0].emit().closed, true);
    assert.equal(f.decoders[0].chunks.length, 2, 'the next decode starts before the browser presentation');
    assert.equal(f.decoders[0].emit().closed, true);
    assert.equal(f.draws.length, 2);
    assert.deepEqual(f.rendered, ['h264', 'h264']);
    assert.equal(f.animations.size, 1);
    assert.equal(f.sample(), 0);
    f.present(); assert.equal(f.sample(), 1);
    assert.match(f.stats.line(), /^H\.264 · 1 FPS/);
    f.renderer.stop(); f.stats.closed();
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
        assert.equal(f.animations.size, 0, failure);
        assert.equal(f.sample(), 0, failure);
        assert.deepEqual(f.rendered, [], failure);
        assert.deepEqual(f.failures, ['h264'], failure);
        assert.ok(f.decoders.every(value => value.closed), failure);
        assert.equal(f.timers.size, 0, failure);
    }
});

test('invalid JPEG decodes and stale asynchronous output cannot contribute to FPS', async () => {
    const f = fixture(); f.renderer.push(jpeg()); f.images[0].complete(1, 1);
    assert.equal(f.sample(), 0); assert.equal(f.failures.length, 1);
    const stale = fixture(); stale.renderer.push(jpeg()); stale.stale(); stale.images[0].complete(17, 19);
    assert.equal(stale.sample(), 0); assert.equal(stale.animations.size, 0);
    const video = fixture(), packet = h264();
    video.renderer.push(packet.meta); video.renderer.push(packet.data); await tick();
    video.stale(); assert.equal(video.decoders[0].emit().closed, true);
    assert.equal(video.draws.length, 0); assert.equal(video.sample(), 0); assert.equal(video.animations.size, 0);
    video.renderer.stop();
});

test('rapid H264/JPEG bursts count presentation ticks and use the actual elapsed time', () => {
    const f = fixture();
    for (let repeat = 0; repeat < 6; repeat++) {
        for (let frame = 0; frame < 120; frame++) f.stats.rendered(frame % 2 ? 'jpeg' : 'h264');
        assert.equal(f.animations.size, 1); f.present();
    }
    f.stats.received(1000000);
    assert.equal(f.sample(2000), 3);
    assert.equal(f.stats.line(), 'JPEG · 3 FPS · 4.00 Mb/s · — ms');
    assert.equal(f.sample(), 0);
});

test('hidden tabs cancel pending presentations and start a fresh sample on restore', () => {
    for (const codec of ['jpeg', 'h264']) {
        const f = fixture(); f.stats.rendered(codec); f.present(); assert.equal(f.sample(), 1);
        f.stats.rendered(codec); assert.equal(f.animations.size, 1);
        f.document.hidden = true; f.stats.resetSample(); assert.equal(f.animations.size, 0);
        f.stats.rendered(codec); assert.equal(f.animations.size, 0);
        f.document.hidden = false; f.stats.resetSample(); assert.equal(f.sample(), 0);
        f.stats.rendered(codec); f.present(); assert.equal(f.sample(), 1);
    }
});

test('report history remains bounded, and reset drops all counts and unsampled traffic', () => {
    const f = fixture();
    for (let n = 1; n <= 150; n++) { f.stats.received(n * 125000); f.sample(); }
    assert.equal(f.stats.history.length, 60);
    assert.equal(f.stats.history[0], 91); assert.equal(f.stats.history.at(-1), 150);
    f.stats.retry(); f.stats.received(250000); f.stats.rendered('jpeg');
    f.stats.reset(); assert.equal(f.stats.history.length, 0); assert.equal(f.animations.size, 0);
    assert.equal(f.sample(), 0); assert.match(f.stats.line(), /0\.00 Mb\/s/);
    assert.match(f.stats.report(), /0\.00 MiB\n00:00:01 · 0 frames · 0 retries/);
});

test('repeated cleanup cancels pending callbacks without counting an obsolete display', () => {
    const f = fixture();
    for (let repeat = 0; repeat < 30; repeat++) {
        f.stats.rendered('h264'); const late = [...f.animations.values()][0];
        f.stats.closed(); f.stats.closed(); assert.equal(f.animations.size, 0);
        f.stats.rendered('jpeg'); late(); assert.equal(f.sample(), 0);
        f.present(); assert.equal(f.sample(), 1);
    }
});
});
