const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '../static/remote-media.js'), 'utf8');
const MiB = 1024 * 1024;

class Events {
    listeners = new Map();
    addEventListener(type, fn) { this.listeners.set(type, fn); }
    removeEventListener(type, fn) { if (this.listeners.get(type) === fn) this.listeners.delete(type); }
    fire(type, event = {}) { this.listeners.get(type)?.(event); this['on' + type]?.(event); }
}

function fixture(options = {}) {
    let time = 0, next = 0;
    const timers = new Map(), urls = new Map(), window = new Events(), document = new Events();
    const f = {
        window, document, timers, urls, ready: true, streams: [], recorders: [], players: [],
        notes: [], states: [], files: [], writes: [], images: [], paints: [], exits: 0,
        advance(ms) {
            const end = time + ms;
            for (;;) {
                const entry = [...timers].sort((a, b) => a[1].due - b[1].due)[0];
                if (!entry || entry[1].due > end) break;
                timers.delete(entry[0]);
                time = entry[1].due;
                entry[1].fn();
            }
            time = end;
        },
        hide(hidden) { document.hidden = hidden; document.fire('visibilitychange'); }
    };
    function fault(name) { if (options.fault === name) throw new Error(name); }
    const ctx = {
        fillStyle: 'red', save() { this.previous = this.fillStyle; }, resetTransform() {},
        fillRect(...rect) { f.paints.push([this.fillStyle, ...rect]); fault('paint'); },
        restore() { this.fillStyle = this.previous; }
    };
    const canvas = f.canvas = {
        width: 640, height: 480, getContext: () => ctx,
        toBlob(cb, type) {
            fault('encode');
            const send = () => cb(options.empty ? null : { type, size: 123 });
            f.images.push({ type, send });
            if (!options.deferImage) send();
        },
        captureStream(fps) {
            fault('stream');
            const track = {
                enabled: true, requests: 0, stops: 0,
                requestFrame() { this.requests++; }, stop() { this.stops++; }
            };
            if (options.noRequestFrame) delete track.requestFrame;
            const stream = { fps, track, getVideoTracks: () => [track], getTracks: () => [track] };
            f.streams.push(stream);
            return stream;
        }
    };
    class Recorder {
        static isTypeSupported(type) { return (options.formats ?? ['video/webm;codecs=vp8']).includes(type); }
        state = 'inactive';
        stops = 0;
        constructor(stream, params) {
            fault('constructor');
            this.mimeType = params.mimeType;
            this.track = stream.track;
            f.recorders.push(this);
        }
        start(slice) { fault('start'); this.slice = slice; this.state = 'recording'; }
        pause() { fault('pause'); this.state = 'paused'; }
        resume() { fault('resume'); this.state = 'recording'; }
        stop() { fault('stop'); this.state = 'inactive'; this.stops++; }
        chunk(size, type = this.mimeType) { this.ondataavailable?.({ data: { size, type } }); }
        end() { this.state = 'inactive'; this.onstop?.(); }
    }
    class Player extends Events {
        style = {};
        setAttribute() {}
        remove() { this.removed = true; }
        play() { fault('play'); return options.play; }
        pause() { this.paused = true; }
        async requestPictureInPicture() {
            fault('pip');
            await options.enter;
            document.pictureInPictureElement = this;
        }
        webkitSetPresentationMode(mode) { this.webkitPresentationMode = mode; this.fire('webkitpresentationmodechanged'); }
    }
    if (options.defaultMime) delete Recorder.isTypeSupported;
    if (options.noCapture) delete canvas.captureStream;
    Object.assign(window, {
        isSecureContext: !options.insecure, HTMLVideoElement: Player, MediaRecorder: Recorder,
        ClipboardItem: class {
            constructor(data) {
                if (options.blobOnly && data['image/png'].then) throw new TypeError('Expected Blob');
                this.data = data;
            }
        }
    });
    if (options.worker) {
        f.workers = []; f.bitmaps = [];
        document.currentScript = { src: 'https://example.test/winmng/client/web/static/remote-media.js' };
        window.URL = URL;
        window.OffscreenCanvas = class { convertToBlob() {} };
        window.createImageBitmap = async source => {
            const bitmap = { source, closed: 0, close() { this.closed++; } };
            f.bitmaps.push(bitmap);
            await options.pendingBitmap;
            return bitmap;
        };
        window.Worker = class {
            stops = 0;
            constructor(url) { fault('worker'); this.url = url.href; f.workers.push(this); }
            postMessage({ frame, type }, transfer) {
                this.frame = frame; this.transfer = transfer;
                this.finish = () => this.onmessage({ data: { type, size: 456 } });
                if (options.worker === 'success') this.finish();
                if (options.worker === 'error') this.onerror({ preventDefault() {} });
            }
            terminate() { this.stops++; }
        };
    }
    Object.assign(document, {
        body: { append() {} }, hidden: false,
        pictureInPictureEnabled: options.webkit ? undefined : !options.noPip,
        async exitPictureInPicture() { f.exits++; this.pictureInPictureElement = null; },
        createElement(tag) {
            if (tag === 'video') {
                const player = new Player();
                f.players.push(player);
                return player;
            }
            assert.equal(tag, 'a');
            return {
                click() { fault('download'); f.files.push({ name: this.download, blob: urls.get(this.href) }); },
                remove() {}
            };
        }
    });
    const navigator = { clipboard: {
        async write([item]) {
            fault('permission'); f.writes.push(item);
            await item.data['image/png']; await options.permission;
        }
    } };
    vm.runInNewContext(source, {
        window, document, navigator, performance: { now: () => time },
        setTimeout(fn, ms) { timers.set(++next, { fn, due: time + ms }); return next; },
        clearTimeout(id) { timers.delete(id); },
        URL: {
            createObjectURL(blob) { const url = 'blob:' + ++next; urls.set(url, blob); return url; },
            revokeObjectURL(url) { urls.delete(url); }
        },
        // Sum the reported chunk sizes without allocating a 128 MiB test video.
        Blob: class {
            constructor(parts, { type }) {
                this.type = type;
                this.sizes = parts.map(blob => blob.size);
                this.size = this.sizes.reduce((sum, n) => sum + n, 0);
            }
        }
    });
    f.media = window.createRemoteMedia({
        canvas, ready: () => f.ready, notify: text => f.notes.push(text),
        changed(...args) { assert.equal(args.length, 0); f.states.push({ ...f.media.state() }); }
    });
    return f;
}

test('capture requires a visible desktop frame and a supported local API', async () => {
    for (const [options, supported] of [[{}, true], [{ formats: [], noPip: true, insecure: true }, false], [{ noCapture: true, insecure: true }, false]]) {
        const f = fixture(options), m = f.media;
        f.ready = !supported;
        assert.deepEqual({ ...m.state() }, {
            recording: false, paused: false, elapsed: 0, bytes: 0, pip: false,
            canRecord: supported, canPip: supported, canCopy: supported
        });
        m.record(); await m.pip(); await m.copyImage();
        f.canvas.width = 0; await m.snapshot('png');
        f.canvas.width = 640; f.ready = true; f.hide(true);
        m.record(); await m.pip(); await m.copyImage(); await m.snapshot('jpeg');
        assert.equal(f.streams.length + f.images.length + f.writes.length, 0);
        assert.equal(f.notes.length, 4);
        assert.equal(f.timers.size, 0);
    }
});

test('PNG and JPEG downloads use the encoded format, bound object URLs and clean up failures', async () => {
    const f = fixture();
    await f.media.snapshot('png'); await f.media.snapshot('jpeg');
    assert.deepEqual(f.files.map(file => file.blob.type), ['image/png', 'image/jpeg']);
    assert.match(f.files[0].name, /\.png$/); assert.match(f.files[1].name, /\.jpg$/);
    await f.media.snapshot('png'); assert.equal(f.urls.size, 2);
    f.advance(30000); assert.equal(f.urls.size, 0);
    for (const options of [{ empty: true }, { fault: 'encode' }, { fault: 'download' }]) {
        const broken = fixture(options);
        await broken.media.snapshot('png');
        assert.match(broken.notes[0], /screenshot/);
        assert.equal(broken.files.length + broken.urls.size + broken.timers.size, 0);
    }
});

test('copy calls clipboard.write in the original gesture with a PNG promise and handles denial', async () => {
    const f = fixture({ deferImage: true });
    const copying = f.media.copyImage();
    assert.equal(f.writes.length, 1);
    assert.equal(f.notes.length, 0);
    await f.media.copyImage(); assert.equal(f.images.length, 1);
    f.images[0].send(); await copying;
    assert.equal((await f.writes[0].data['image/png']).type, 'image/png');
    assert.deepEqual(f.notes, ['Image copied.']); assert.equal(f.files.length, 0);
    const denied = fixture({ fault: 'permission', deferImage: true });
    await denied.media.copyImage(); denied.images[0].send();
    assert.match(denied.notes[0], /clipboard access/);
    const empty = fixture({ empty: true }); await empty.media.copyImage();
    assert.match(empty.notes[0], /Could not copy/);
    const legacy = fixture({ blobOnly: true }); await legacy.media.copyImage();
    assert.equal(legacy.writes[0].data['image/png'].type, 'image/png');
});

test('a stalled clipboard prompt or canvas encoder cannot block later screenshots', async () => {
    for (const copy of [true, false]) {
        let grant;
        const options = { deferImage: !copy, permission: new Promise(resolve => { grant = resolve; }) };
        const f = fixture(options);
        const pending = copy ? f.media.copyImage() : f.media.snapshot('jpeg');
        await new Promise(resolve => setImmediate(resolve));
        f.advance(10000);
        await new Promise(resolve => setImmediate(resolve));
        assert.equal(f.notes.length, 1, 'timeout reports the failed operation');
        await pending;
        assert.equal(f.timers.size, 0);
        options.deferImage = false;
        await f.media.snapshot('png');
        grant(); f.images[0].send();
        await new Promise(resolve => setImmediate(resolve));
        assert.equal(f.files.length, 1); assert.match(f.files[0].name, /\.png$/);
        assert.equal(f.notes.length, 1, 'late completion cannot claim success');
    }
});

test('disconnect releases the pending screenshot immediately without saving an old frame', async () => {
    const f = fixture({ deferImage: true });
    const previous = f.media.snapshot('jpeg');
    f.media.disconnect();
    await previous;
    assert.equal(f.timers.size, 0);
    const next = f.media.snapshot('png');
    f.images[0].send(); f.images[1].send(); await next;
    assert.equal(f.notes.length, 0); assert.equal(f.files.length, 1);
    assert.match(f.files[0].name, /\.png$/);
});

test('snapshot workers preserve relay paths, transfer a single frame and keep clipboard user activation', async () => {
    const f = fixture({ worker: 'success' });
    const copying = f.media.copyImage();
    assert.equal(f.writes.length, 1, 'clipboard.write starts during the original gesture');
    await copying;
    assert.equal((await f.writes[0].data['image/png']).type, 'image/png');
    await f.media.snapshot('jpeg');
    assert.equal(f.files[0].blob.type, 'image/jpeg');
    assert.equal(f.images.length, 0, 'worker avoids the main-thread idle encoder');
    assert.equal(f.workers.length, 2);
    for (const [i, worker] of f.workers.entries()) {
        assert.equal(worker.url, 'https://example.test/winmng/client/web/static/remote-snapshot.js');
        assert.equal(worker.transfer.length, 1); assert.equal(worker.transfer[0], worker.frame);
        assert.equal(worker.frame, f.bitmaps[i]); assert.equal(worker.frame.source, f.canvas);
        assert.equal(worker.stops, 1); assert.equal(worker.frame.closed, 1);
    }
});

test('blocked or failed snapshot workers fall back to canvas encoding and release resources', async () => {
    for (const fault of ['worker', null]) {
        const f = fixture({ worker: 'error', fault });
        await f.media.snapshot('png');
        assert.equal(f.images.length, 1); assert.equal(f.files.length, 1);
        assert.equal(f.bitmaps[0].closed, 1);
        assert.ok(f.workers.every(worker => worker.stops === 1));
        f.media.dispose(); assert.equal(f.urls.size + f.timers.size, 0);
    }
});

test('late bitmaps and stalled workers cannot save or recapture another desktop', async () => {
    for (const state of ['bitmap', 'running', 'timeout']) {
        let complete;
        const pendingBitmap = state === 'bitmap' ? new Promise(resolve => { complete = resolve; }) : null;
        const f = fixture({ worker: 'stall', pendingBitmap });
        const pending = f.media.snapshot('png');
        await new Promise(resolve => setImmediate(resolve));
        if (state === 'timeout') f.advance(10000);
        else f.media.disconnect();
        await pending;
        complete?.(); f.workers[0]?.finish();
        await new Promise(resolve => setImmediate(resolve));
        assert.equal(f.workers.length, state === 'bitmap' ? 0 : 1);
        assert.equal(f.bitmaps[0].closed, 1);
        assert.ok(f.workers.every(worker => worker.stops === 1));
        assert.equal(f.files.length + f.images.length + f.timers.size, 0);
        assert.equal(f.notes.length, state === 'timeout' ? 1 : 0);
    }
});

test('a static desktop paints immediately and on resume; stop saves all chunks in order once', async () => {
    const f = fixture(), m = f.media;
    m.record(); m.record();
    const [r] = f.recorders;
    assert.equal(f.recorders.length, 1); assert.equal(r.slice, 1000);
    assert.equal(r.mimeType, 'video/webm;codecs=vp8');
    assert.equal(r.track.requests, 1); assert.deepEqual(f.paints, [['transparent', 0, 0, 1, 1]]);
    assert.equal(f.canvas.getContext().fillStyle, 'red');
    f.advance(1750); r.chunk(0); r.chunk(8); m.pause();
    assert.equal(f.states.at(-1).paused, true); assert.equal(m.state().bytes, 8);
    assert.equal(r.state, 'paused'); assert.equal(r.track.enabled, false);
    f.advance(45000); assert.equal(m.state().elapsed, 1); assert.equal(r.track.requests, 2);
    m.pause(); assert.equal(r.track.requests, 3); assert.equal(r.track.enabled, true);
    f.advance(250); assert.equal(m.state().elapsed, 2);
    const stopping = m.stop(); assert.equal(m.stop(), stopping);
    assert.equal(r.track.stops, 1); assert.equal(r.stops, 1);
    assert.equal(m.state().recording, false); assert.equal(m.state().canRecord, false);
    m.record(); assert.equal(f.recorders.length, 1);
    r.chunk(3); r.end(); await stopping;
    assert.equal(f.files.length, 1); assert.match(f.files[0].name, /\.webm$/);
    assert.deepEqual(Array.from(f.files[0].blob.sizes), [8, 3]);
    assert.equal(m.state().canRecord, true); assert.equal(f.notes.length, 0);
    f.advance(30000); assert.equal(f.timers.size, 0);
});

test('MP4-only and browser-default recorders use the actual container even when stopped paused', async () => {
    for (const options of [{ formats: ['video/mp4'] }, { defaultMime: true, noRequestFrame: true }]) {
        const f = fixture(options), m = f.media;
        m.record(); const [r] = f.recorders;
        assert.equal(r.mimeType, options.defaultMime ? undefined : 'video/mp4');
        m.pause(); const stopped = m.stop();
        r.chunk(123, 'video/mp4;codecs=avc1'); r.end(); await stopped;
        assert.match(f.files[0].name, /\.mp4$/); assert.equal(f.files[0].blob.type, 'video/mp4;codecs=avc1');
    }
});

test('hidden or disconnected sessions pause with capture disabled until an explicit visible resume', () => {
    const f = fixture(), m = f.media;
    m.record(); const [r] = f.recorders;
    f.hide(true); m.pause(); assert.equal(r.track.enabled, false);
    f.hide(false); f.advance(5000); assert.equal(m.state().paused, true);
    assert.equal(f.timers.size, 0); assert.equal(f.paints.length, 1);
    m.pause(); f.ready = false; f.advance(1000);
    assert.equal(r.state, 'paused'); assert.equal(r.track.enabled, false);
    m.pause(); assert.equal(m.state().paused, true);
    f.ready = true; m.pause(); assert.equal(m.state().paused, false);
    m.discard(); assert.equal(r.track.stops, 1); assert.equal(f.files.length, 0);
});

test('duration limit counts ten active minutes, excludes pauses and downloads once', () => {
    const f = fixture(), m = f.media;
    m.record(); const [r] = f.recorders;
    f.advance(2500); m.pause(); f.advance(900000); m.pause(); f.advance(597499);
    assert.equal(m.state().elapsed, 599); assert.equal(r.stops, 0);
    f.advance(1); assert.equal(r.stops, 1); assert.equal(r.track.stops, 1);
    r.chunk(42); r.end(); assert.equal(f.files.length, 1);
    assert.match(f.notes[0], /limit/);
});

test('size limit reserves the last chunk; oversized chunks never produce a truncated download', () => {
    for (const [first, last, saved] of [[126 * MiB, 2 * MiB, true], [126 * MiB, 2 * MiB + 1, false], [129 * MiB, 1, false]]) {
        const f = fixture(); f.media.record(); const [r] = f.recorders;
        r.chunk(first - 1); r.chunk(1);
        assert.equal(r.stops, 1); assert.equal(r.track.stops, 1);
        r.chunk(last); r.end();
        assert.equal(f.files.length, Number(saved));
        if (saved) assert.equal(f.files[0].blob.size, 128 * MiB);
        assert.match(f.notes[0], saved ? /limit/ : /discarded/);
        assert.equal(f.media.state().bytes, 0);
    }
});

test('recorder failures, missing final events and lost tracks release all capture resources', async () => {
    for (const fault of ['stream', 'constructor', 'start', 'paint', 'pause', 'resume', 'track', 'error', 'unexpected', 'stop', 'empty', 'timeout', 'download']) {
        const f = fixture({ fault }), m = f.media;
        m.record(); const [r] = f.recorders;
        if (fault === 'pause' || fault === 'resume') m.pause();
        if (fault === 'resume') m.pause();
        if (fault === 'error') r.onerror();
        if (fault === 'track') r.track.onended();
        if (fault === 'unexpected') r.end();
        if (['stop', 'empty', 'timeout', 'download'].includes(fault)) {
            const stopped = m.stop();
            if (fault !== 'empty') r.chunk(1);
            if (fault !== 'timeout') r.end();
            f.advance(8000); await stopped;
        }
        assert.equal(m.state().recording, false, fault);
        assert.ok(f.streams.every(stream => stream.track.stops === 1), fault);
        assert.equal(f.files.length + f.timers.size + f.urls.size, 0, fault);
        assert.equal(f.notes.length, 1, fault);
    }
});

test('discard cancels an asynchronous stop and stale recorder events cannot affect a new session', async () => {
    const f = fixture(), m = f.media;
    m.record(); const [old] = f.recorders;
    old.chunk(5); const done = m.stop();
    const { ondataavailable, onstop, onerror } = old;
    m.discard(); await done; m.record();
    ondataavailable({ data: { size: 42 } }); onstop(); onerror();
    assert.equal(m.state().recording, true); assert.equal(m.state().bytes, 0);
    assert.equal(f.files.length + f.notes.length, 0);
    m.discard(); m.discard(); assert.equal(f.timers.size, 0);
});

test('PiP owns a separate muted inline stream and closes on toggle, browser leave or track end', async () => {
    const f = fixture(), m = f.media;
    m.record(); await m.pip(); const [v] = f.players;
    assert.ok(v.muted && v.playsInline && v.disableRemotePlayback);
    assert.equal(m.state().pip, true); assert.equal(f.streams[1].track.requests, 1);
    f.hide(true); assert.equal(m.state().paused, true); assert.equal(m.state().pip, true);
    f.hide(false); await m.pip();
    assert.equal(f.exits, 1); assert.ok(v.removed && v.paused && !v.srcObject);
    assert.equal(f.streams[1].track.stops, 1); assert.equal(f.streams[0].track.stops, 0);
    await m.pip(); f.document.pictureInPictureElement = {}; f.players[1].fire('leavepictureinpicture');
    assert.equal(f.exits, 1, 'do not exit another player'); assert.equal(m.state().pip, false);
    await m.pip(); f.streams[3].track.onended();
    assert.equal(m.state().pip, false); assert.equal(f.streams[3].track.stops, 1);
    m.discard(); assert.equal(f.timers.size, 0);
});

test('WebKit inline mode and rejected or stalled PiP requests release the player', async () => {
    const webkit = fixture({ webkit: true });
    await webkit.media.pip(); assert.equal(webkit.media.state().pip, true);
    webkit.players[0].webkitSetPresentationMode('inline'); assert.equal(webkit.media.state().pip, false);
    for (const fault of ['play', 'pip', 'timeout']) {
        let resume;
        const play = fault === 'timeout' ? new Promise(resolve => { resume = resolve; }) : undefined;
        const f = fixture({ fault, play });
        const opening = f.media.pip();
        if (resume) { f.advance(5000); resume(); }
        await opening;
        assert.equal(f.media.state().pip, false); assert.equal(f.streams[0].track.stops, 1);
        assert.ok(f.players[0].removed); assert.equal(f.timers.size, 0); assert.equal(f.notes.length, 1);
    }
});

test('pagehide and dispose cancel pending work, revoke URLs and ignore a late PiP entry', async () => {
    let enter;
    const options = { enter: new Promise(resolve => { enter = resolve; }) };
    const f = fixture(options), m = f.media;
    await m.snapshot('png'); options.deferImage = true;
    const image = m.snapshot('jpeg');
    m.record(); f.recorders[0].chunk(12); const stopped = m.stop();
    const opening = m.pip(); await Promise.resolve();
    f.window.fire('pagehide'); m.dispose(); enter(); f.images[1].send();
    await Promise.all([image, stopped, opening]);
    assert.equal(f.exits, 1); assert.equal(f.files.length, 1);
    assert.equal(f.timers.size + f.urls.size + f.window.listeners.size + f.document.listeners.size, 0);
    assert.ok(f.streams.every(stream => stream.track.stops === 1));
    assert.equal(f.notes.length, 0); assert.equal(m.state().canRecord, false);
    m.record(); await m.pip(); await m.copyImage(); assert.equal(f.streams.length, 2);
    const cached = fixture(); cached.media.record(); cached.window.fire('pagehide', { persisted: true });
    assert.equal(cached.media.state().recording, false); assert.equal(cached.timers.size, 0);
    cached.media.record(); assert.equal(cached.media.state().recording, true); cached.media.dispose();
});
