require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const from = html.indexOf('    function createDesktopFrameRenderer(');
const to = html.indexOf('    const AUDIO_SR =', from);
assert.ok(from > 0 && to > from);
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
// FFmpeg libx264 baseline, one red 18x20 frame, Annex B (SEI removed).
const idr = Buffer.from('AAAAAQkQAAAAAWdCwAraJeInwEQAAAMABAAAAwAKPEiagAAAAAFozg/IAAABZYiEOhGKAAIY8cAAQPY4AAh5Sdde', 'base64');
function packet(key = true, overrides = {}) {
    const payload = key ? idr : Buffer.from([0, 0, 1, 0x41, 0x80]);
    const data = new ArrayBuffer(payload.length + 16), view = new DataView(data);
    [0, 0, 17, 19].forEach((n, i) => view.setInt32(i * 4, n, true));
    new Uint8Array(data, 16).set(payload);
    const meta = { type: 'desktop_format', codec: 'h264', video_protocol: 1, bitstream: 'annexb', codec_string: 'avc1.42C00A',
        width: 17, height: 19, coded_width: 18, coded_height: 20, stream_id: 1, sequence: key ? 1 : 2,
        timestamp: key ? 1000 : 2000, key, packet_bytes: data.byteLength, ...overrides };
    return { data, meta };
}
function fixture({ supported = true, allowVideo = true, probeError = false, configureError = false } = {}) {
    const timers = new Map(), images = [], decoders = [], probes = [], draws = [], rendered = [], failures = [], frames = [];
    let current = true;
    const target = { width: 0, height: 0 };
    const sandbox = vm.createContext({
        ArrayBuffer, Blob, URL: { createObjectURL: () => 'blob:fixture', revokeObjectURL() {} },
        Image: class {
            constructor() { images.push(this); }
            complete(width, height) { this.naturalWidth = width; this.naturalHeight = height; this.onload?.(); }
        },
        EncodedVideoChunk: class { constructor(value) { Object.assign(this, value); } },
        VideoDecoder: class {
            static async isConfigSupported(config) { probes.push(config); if (probeError) throw new Error('unsupported color config'); return { supported }; }
            constructor(callbacks) { this.callbacks = callbacks; this.chunks = []; this.closed = false; decoders.push(this); }
            configure(config) { this.config = config; if (configureError) throw new Error('decoder configuration failed'); }
            decode(chunk) { assert.equal(this.closed, false); this.chunks.push(chunk); }
            close() { this.closed = true; }
            emit(overrides = {}) {
                const frame = { timestamp: this.chunks.at(-1).timestamp, displayWidth: 18, displayHeight: 20, closed: 0,
                    close() { this.closed++; }, ...overrides };
                frames.push(frame); this.callbacks.output(frame); return frame;
            }
        },
        setTimeout(fn, delay) { timers.set(fn, delay); return fn; }, clearTimeout(fn) { timers.delete(fn); }
    });
    vm.runInContext(html.slice(from, to), sandbox);
    const renderer = sandbox.createDesktopFrameRenderer(target, { drawImage(...args) { draws.push(args); } },
        () => current, codec => failures.push(codec), codec => rendered.push(codec), () => allowVideo, () => false);
    return { sandbox, renderer, target, timers, images, decoders, probes, draws, rendered, failures, frames,
        stale() { current = false; },
        send(frame = packet()) { renderer.push(frame.meta); renderer.push(frame.data); },
        timeout() { const pending = [...timers.keys()]; for (const fn of pending) { timers.delete(fn); fn(); } }
    };
}

test('negotiated Annex B uses the actual SPS codec, bounded dimensions and ACKs only after drawing and closing frames', async () => {
    const f = fixture(); f.send(); await tick();
    assert.equal(f.decoders.length, 1);
    assert.deepEqual(JSON.parse(JSON.stringify(f.probes[0])), { codec: 'avc1.42C00A', codedWidth: 18, codedHeight: 20, optimizeForLatency: true });
    assert.equal(f.decoders[0].config.description, undefined, 'Annex B is not AVCC');
    assert.equal(f.decoders[0].chunks[0].type, 'key');
    assert.equal(f.rendered.length, 0, 'receipt and decode submission are not render acknowledgements');
    const frame = f.decoders[0].emit();
    assert.equal(frame.closed, 1);
    assert.deepEqual(f.draws[0].slice(1), [0, 0, 17, 19, 0, 0, 17, 19], 'crop even padding instead of stretching the visible desktop');
    assert.deepEqual(f.target, { width: 17, height: 19 });
    assert.deepEqual(f.rendered, ['h264']);
    assert.equal(f.timers.size, 0);
    f.send(packet(false)); await tick();
    assert.equal(f.probes.length, 1, 'same stream reuses the configured decoder');
    assert.equal(f.decoders[0].chunks[1].type, 'delta');
    f.decoders[0].emit(); f.renderer.stop();
    assert.equal(f.decoders[0].closed, true);
});

test('H264 packets queue in wire order and a new encoder stream requires its own key frame', async () => {
    const f = fixture(); f.send(); f.send(packet(false)); await tick();
    assert.equal(f.decoders[0].chunks.length, 1, 'one decode pending at a time bounds browser decoding');
    f.decoders[0].emit(); await tick();
    assert.equal(f.decoders[0].chunks.length, 2);
    f.decoders[0].emit();
    f.send(packet(true, { stream_id: 2, sequence: 3, timestamp: 3000 })); await tick();
    assert.equal(f.decoders[0].closed, true);
    assert.equal(f.decoders.length, 2);
    f.decoders[1].emit();
    assert.deepEqual(f.rendered, ['h264', 'h264', 'h264']);
    f.send(packet(false, { stream_id: 3, sequence: 4, timestamp: 4000 }));
    assert.deepEqual(f.failures, ['h264']);
});

test('unsupported or unnegotiated H264 never reaches the JPEG decoder and never acknowledges garbage', async () => {
    for (const options of [{ supported: false }, { allowVideo: false }]) {
        const f = fixture(options); f.send(); await tick();
        assert.deepEqual(f.failures, ['h264']);
        assert.equal(f.decoders.length, 0);
        assert.equal(f.images.length, 0);
        assert.equal(f.rendered.length, 0);
    }
});

test('H264 rejects incomplete or mismatched metadata, AVCC, missing SPS/PPS and reordered sequence numbers', async () => {
    for (const overrides of [{ video_protocol: 2 }, { bitstream: 'avcc' }, { codec_string: 'avc1.64001F' },
        { coded_width: 17 }, { width: 9000 }, { packet_bytes: 25 * 1024 * 1024 }, { timestamp: -1 },
        { sequence: Number.MAX_SAFE_INTEGER + 1 }, { key: false }]) {
        const f = fixture(); f.send(packet(true, overrides)); await tick();
        assert.deepEqual(f.failures, ['h264'], JSON.stringify(overrides));
        assert.equal(f.rendered.length, 0);
    }
    const f = fixture(); f.send(); await tick(); f.decoders[0].emit();
    f.send(packet(false, { sequence: 1 }));
    assert.deepEqual(f.failures, ['h264']);
    const noMetadata = fixture(); noMetadata.send(); await tick(); noMetadata.decoders[0].emit();
    noMetadata.renderer.push(packet(false).data);
    assert.deepEqual(noMetadata.failures, ['h264']);
    const noParameters = fixture();
    const invalid = packet(false, { key: true });
    new Uint8Array(invalid.data)[19] = 0x65;
    noParameters.send(invalid);
    assert.deepEqual(noParameters.failures, ['h264']);
});

test('H264 timeout, decoder error and malformed output close resources without acknowledging an unusable frame', async () => {
    for (const failure of ['timeout', 'error', 'dimensions', 'timestamp']) {
        const f = fixture(); f.send(); await tick();
        const decoder = f.decoders[0];
        if (failure === 'timeout') f.timeout();
        else if (failure === 'error') decoder.callbacks.error(new Error('decode failed'));
        else decoder.emit(failure === 'dimensions' ? { displayWidth: 1 } : { timestamp: 999 });
        assert.deepEqual(f.failures, ['h264'], failure);
        assert.equal(decoder.closed, true);
        assert.equal(f.rendered.length, 0);
        assert.equal(f.timers.size, 0);
    }
});

test('late decoder output and capability probes after disconnect cannot paint or revive a renderer', async () => {
    const f = fixture(); f.send(); await tick();
    f.stale(); const frame = f.decoders[0].emit();
    assert.equal(frame.closed, 1);
    assert.equal(f.rendered.length, 0);
    f.renderer.stop(); assert.equal(f.timers.size, 0);
    const pending = fixture(); pending.send(); pending.renderer.stop(); await tick();
    assert.equal(pending.decoders.length, 0);
    assert.equal(pending.failures.length, 0);
});

test('server JPEG fallback drains older video first and remains a normal JPEG renderer', async () => {
    const f = fixture(); f.send(); await tick();
    f.renderer.push({ type: 'desktop_format', codec: 'jpeg' });
    const jpeg = new ArrayBuffer(18), view = new DataView(jpeg);
    [0, 0, 17, 19].forEach((n, i) => view.setInt32(i * 4, n, true));
    f.renderer.push(jpeg);
    assert.equal(f.images.length, 0);
    f.decoders[0].emit();
    assert.equal(f.decoders[0].closed, true);
    assert.equal(f.images.length, 1);
    f.images[0].complete(17, 19);
    assert.deepEqual(f.rendered, ['h264', 'jpeg']);
    assert.deepEqual(f.failures, []);
});

test('ACK-controlled JPEG streams cannot discard outstanding full frames and strand server credits', () => {
    const f = fixture();
    const jpeg = new ArrayBuffer(18), view = new DataView(jpeg);
    [0, 0, 17, 19].forEach((n, i) => view.setInt32(i * 4, n, true));
    for (let i = 0; i < 5; i++) f.renderer.push(jpeg);
    assert.equal(f.images.length, 1, 'unlike unacknowledged legacy streams, no accepted decode is cancelled');
    for (let i = 0; i < 5; i++) f.images[i].complete(17, 19);
    assert.equal(f.rendered.length, 5);
    assert.deepEqual(f.failures, []);
});

const nativeColor = { primaries: 'smpte170m', transfer: 'smpte170m', matrix: 'smpte170m', fullRange: false };
const plain = value => JSON.parse(JSON.stringify(value));

test('native Rust color metadata is copied into both the support probe and decoder configuration', async () => {
    const f = fixture(), color = { ...nativeColor };
    // The fixed Annex B fixture above tests decoding/framing; encoder behavior
    // itself belongs to the native capture/encoder integration smoke.
    const frame = packet(true, { encoder: 'rust', preset: 'ultrafast', color_space: color });
    f.renderer.push(frame.meta);
    color.matrix = 'bt709'; color.fullRange = true; color.untrusted = 'must not be forwarded';
    f.renderer.push(frame.data); await tick();
    assert.deepEqual(plain(f.probes[0].colorSpace), nativeColor, 'only validated fields are retained, not a mutable wire object');
    assert.deepEqual(plain(f.decoders[0].config.colorSpace), nativeColor);
    assert.equal('color_space' in f.decoders[0].config, false, 'WebCodecs uses colorSpace, not the wire field name');
    assert.equal(f.rendered.length, 0);
    assert.equal(f.decoders[0].emit().closed, 1);
    assert.deepEqual(f.rendered, ['h264']);
    f.send(packet(false, { encoder: 'rust', color_space: nativeColor })); await tick(); f.decoders[0].emit();
    assert.equal(f.probes.length, 1, 'matching native color metadata reuses the decoder');
    assert.deepEqual(f.rendered, ['h264', 'h264']);
});

test('untrusted native color metadata rejects missing, extra or non-allowlisted fields before any decoder call', async () => {
    const missing = { ...nativeColor }; delete missing.fullRange;
    for (const color_space of [null, false, 601, 'bt601', [], missing,
        { ...nativeColor, fullRange: true }, { ...nativeColor, fullRange: 'false' },
        { ...nativeColor, primaries: 'bt709' }, { ...nativeColor, transfer: 'bt709' }, { ...nativeColor, matrix: 'bt709' },
        { ...nativeColor, primaries: {} }, { ...nativeColor, full_range: false },
        { ...nativeColor, hardwareAcceleration: 'prefer-hardware' }, Object.create(nativeColor)]) {
        const f = fixture();
        assert.doesNotThrow(() => f.send(packet(true, { encoder: 'rust', color_space })));
        await tick();
        assert.deepEqual(f.failures, ['h264']);
        assert.equal(f.probes.length, 0);
        assert.equal(f.decoders.length, 0);
        assert.equal(f.images.length, 0);
        assert.equal(f.rendered.length, 0);
        assert.equal(f.timers.size, 0);
    }
});

test('color-space changes are decoder identity changes, require a key frame and preserve legacy defaults', async () => {
    const f = fixture(); f.send(); await tick(); f.decoders[0].emit();
    assert.equal('colorSpace' in f.probes[0], false, 'legacy H264 has no forced color configuration');
    f.send(packet(true, { encoder: 'rust', sequence: 3, timestamp: 3000, color_space: nativeColor })); await tick();
    assert.equal(f.decoders[0].closed, true);
    assert.equal(f.decoders.length, 2);
    assert.deepEqual(plain(f.probes[1].colorSpace), nativeColor);
    f.decoders[1].emit();
    f.send(packet(true, { encoder: 'libx264', sequence: 4, timestamp: 4000 })); await tick();
    assert.equal(f.decoders[1].closed, true);
    assert.equal(f.decoders.length, 3);
    assert.equal('colorSpace' in f.probes[2], false, 'returning to a legacy encoder restores its bitstream defaults');
    f.decoders[2].emit();
    assert.deepEqual(f.failures, []);
    const delta = fixture(); delta.send(); await tick(); delta.decoders[0].emit();
    delta.send(packet(false, { encoder: 'rust', color_space: nativeColor })); await tick();
    assert.deepEqual(delta.failures, ['h264'], 'a color-changing delta cannot reuse old decoder state');
    assert.equal(delta.rendered.length, 1);
});

test('native color configuration failures remain controlled H264 fallback and release resources', async () => {
    for (const options of [{ supported: false }, { probeError: true }, { configureError: true }]) {
        const f = fixture(options);
        assert.doesNotThrow(() => f.send(packet(true, { encoder: 'rust', color_space: nativeColor })));
        await tick();
        assert.deepEqual(f.failures, ['h264']);
        assert.equal(f.rendered.length, 0);
        assert.equal(f.images.length, 0);
        assert.equal(f.timers.size, 0);
        assert.ok(f.decoders.every(decoder => decoder.closed));
    }
});
});
