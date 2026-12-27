require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const test = require('node:test');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
function section(start, end) {
    const from = html.indexOf(start), to = html.indexOf(end, from);
    assert.ok(from >= 0 && to > from);
    return html.slice(from, to);
}
const timers = [];
const images = [];
const revoked = [];
class Image {
    constructor() { images.push(this); }
    complete(width, height) { this.naturalWidth = width; this.naturalHeight = height; this.onload?.(); }
}
const sandbox = vm.createContext({
    ArrayBuffer, DataView, Uint8Array, Blob, Image,
    window: {}, desktopFrameReady: true,
    URL: { createObjectURL() { return 'blob:' + images.length; }, revokeObjectURL(url) { revoked.push(url); } },
    document: { getElementById() { return { style: {} }; } },
    setTimeout(fn) { timers.push(fn); return fn; },
    clearTimeout(fn) { const i = timers.indexOf(fn); if (i >= 0) timers.splice(i, 1); }
});
vm.runInContext(section('    function createDesktopInputBridge(', '    const desktopInput ='), sandbox);
vm.runInContext(section('    function createDesktopFrameRenderer(', '    const AUDIO_SR ='), sandbox);
vm.runInContext(section('    function getMonitorIdx()', '    function getCoords('), sandbox);
vm.runInContext('remoteInputEnabled = true', sandbox);
function flushTimers() { while (timers.length) timers.shift()(); }
class Input {
    value = '';
    listeners = {};
    addEventListener(type, fn) { (this.listeners[type] ??= []).push(fn); }
    fire(type, fields = {}) {
        const event = { cancelable: true, preventDefault() { this.defaultPrevented = true; }, ...fields };
        for (const fn of this.listeners[type] ?? []) fn(event);
    }
}
function bridge() {
    const input = new Input(), sent = [];
    const controller = sandbox.createDesktopInputBridge(input, (action, fields) => sent.push({ action, ...fields }));
    const change = (value, fields = {}) => { input.value = value; input.fire('input', fields); };
    return { input, sent, controller, change };
}
function result(sent) {
    const value = [];
    for (const item of sent) {
        if (item.action === 'text') value.push(...item.text);
        else if (item.key === 'Backspace') value.pop();
        else if (item.key === 'Enter') value.push('\n');
    }
    return value.join('');
}
test('desktop Vietnamese composition commits once after final input', () => {
    for (const finalBefore of [true, false]) {
        const { input, sent, change } = bridge();
        input.fire('compositionstart');
        change('tie', { isComposing: true });
        if (finalBefore) change('tiếng', { isComposing: true });
        input.fire('compositionend');
        if (!finalBefore) change('tiếng', { inputType: 'insertFromComposition' });
        assert.equal(sent.length, 0);
        flushTimers();
        assert.equal(sent.length, 1);
        assert.equal(sent[0].action, 'text');
        assert.equal(sent[0].text, 'tiếng');
    }
});
test('desktop Telex replacements, combining marks and emoji remain editable', () => {
    const { sent, change } = bridge();
    for (const value of ['t', 'ti', 'tie', 'tiê', 'tiế', 'tiếng Việt 🎉', 'tiếng Việt ']) change(value);
    assert.equal(result(sent), 'tiếng Việt ');
    change('a\u0301'); change('a\u0300');
    assert.equal(result(sent), 'à');
});
test('desktop IME enter does not submit and normal enter only submits once', () => {
    const { input, sent, controller, change } = bridge();
    input.fire('compositionstart'); change('Việt', { isComposing: true });
    controller.keydown({ key: 'Enter', keyCode: 229, isComposing: true });
    input.fire('compositionend'); flushTimers();
    assert.equal(result(sent), 'Việt');
    controller.keydown({ key: 'Enter', cancelable: true, preventDefault() {} });
    input.fire('beforeinput', { inputType: 'insertLineBreak' });
    change('\n', { inputType: 'insertLineBreak' });
    assert.equal(result(sent), 'Việt\n');
    flushTimers();
});
test('large Unicode text batches respect server byte bound', () => {
    const { sent, change } = bridge();
    const text = 'Chào 🎉'.repeat(2000);
    change(text);
    assert.equal(sent.map(item => item.text).join(''), text);
    assert.ok(sent.length > 1);
    for (const item of sent) assert.ok(Buffer.byteLength(item.text) <= 4096);
});
test('keyboard requests stay ordered and retain target session metadata', async () => {
    const sent = [], releases = [];
    sandbox.getCurrentCfg = () => ({ monitor: 3, session_id: 7 });
    sandbox.fetch = (url, options) => {
        sent.push(JSON.parse(options.body));
        return new Promise(resolve => releases.push(resolve));
    };
    const first = sandbox.sendAction('text', { text: 'Việt' });
    sandbox.getCurrentCfg = () => ({ monitor: 4, session_id: 8 });
    const second = sandbox.sendAction('key', { key: 'Enter' });
    for (let i = 0; i < 8; i++) await Promise.resolve();
    assert.equal(sent.length, 1);
    assert.equal(sent[0].text, 'Việt');
    assert.equal(sent[0].session_id, 7);
    assert.equal(sent[0].monitor, 3);
    releases.shift()({});
    await first;
    for (let i = 0; i < 8; i++) await Promise.resolve();
    assert.equal(sent.length, 2);
    assert.equal(sent[1].key, 'Enter');
    assert.equal(sent[1].session_id, 8);
    releases.shift()({}); await second;
});

function frame(x, y, w, h, bytes = 18) {
    const data = new ArrayBuffer(bytes), view = new DataView(data);
    [x, y, w, h].forEach((n, i) => view.setInt32(i * 4, n, true));
    return data;
}
function renderer(drawImage) {
    images.length = 0;
    const target = { width: 0, height: 0 }, draws = [];
    let current = true, failures = 0, rendered = 0;
    const renderer = sandbox.createDesktopFrameRenderer(target, {
        drawImage(image, x, y) { if (drawImage) drawImage(image, x, y); draws.push([x, y]); }
    }, () => current, () => failures++, () => rendered++);
    return { target, draws, renderer, stale() { current = false; }, failures: () => failures, rendered: () => rendered };
}
test('desktop size changes and JPEG deltas render in wire order', () => {
    const { target, draws, renderer: client, rendered } = renderer();
    const format = { type: 'desktop_format', codec: 'jpeg', encoder: 'builtin', preset: 'auto' };
    client.push({ type: 'desktop_size', width: 100, height: 80 });
    client.push(format);
    client.push(frame(0, 0, 100, 80));
    client.push(format);
    client.push(frame(3, 4, 5, 6));
    assert.equal(images.length, 1);
    client.push({ type: 'desktop_size', width: 40, height: 30 });
    client.push(format);
    client.push(frame(0, 0, 40, 30));
    assert.equal(target.width, 100);
    assert.equal(rendered(), 0);
    images[0].complete(100, 80);
    assert.equal(images.length, 2);
    images[1].complete(5, 6);
    assert.equal(target.width, 40);
    images[2].complete(40, 30);
    assert.deepEqual(draws, [[0, 0], [3, 4], [0, 0]]);
    assert.equal(rendered(), 3);
});
test('old connection cannot repaint after asynchronous decode', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 10));
    state.stale(); images[0].complete(20, 10);
    assert.equal(state.draws.length, 0);
});
test('desktop backlog reconnects to a full frame instead of dropping deltas', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 20));
    for (let i = 0; i < 14; i++) state.renderer.push(frame(1, 1, 2, 2));
    assert.equal(state.failures(), 1);
    images[0].complete(20, 20);
    assert.equal(state.draws.length, 0);
});
test('invalid desktop metadata and truncated frames close safely', () => {
    for (const invalid of [new ArrayBuffer(3), new ArrayBuffer(16), { type: 'desktop_size', width: 1000000, height: 1000000 },
        frame(-1, 0, 1, 1), frame(0, 0, 0, 2), frame(0, 0, 4096, 4096), frame(0, 0, 1, 1, 24 * 1024 * 1024 + 1)]) {
        const state = renderer(); state.renderer.push(invalid);
        assert.equal(state.failures(), 1);
        assert.equal(state.rendered(), 0);
    }
});
test('an unexpected desktop format cancels queued JPEG work without acknowledging it', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 10));
    state.renderer.push({ type: 'desktop_format', codec: 'raw' });
    state.renderer.push(frame(0, 0, 20, 10));
    images[0].complete(20, 10);
    assert.equal(images.length, 1);
    assert.equal(state.failures(), 1);
    assert.equal(state.rendered(), 0);
});
test('a broken JPEG releases the blob and requests one fresh frame without an ACK', () => {
    const state = renderer();
    const releases = revoked.length;
    state.renderer.push(frame(0, 0, 20, 10));
    images[0].onerror();
    flushTimers();
    assert.equal(state.failures(), 1);
    assert.equal(state.rendered(), 0);
    assert.equal(revoked.length, releases + 1);
});
test('desktop frame acknowledgement follows successful draw and excludes stale or invalid decodes', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 10));
    assert.equal(state.rendered(), 0, 'receipt alone cannot release server frame backpressure');
    images[0].complete(20, 10);
    assert.equal(state.rendered(), 1);
    state.renderer.push(frame(1, 1, 2, 2));
    images[1].complete(3, 2);
    assert.equal(state.rendered(), 1, 'bad JPEG dimensions do not acknowledge an unusable frame');
    assert.equal(state.failures(), 1);
    const stale = renderer();
    stale.renderer.push(frame(0, 0, 20, 10));
    stale.stale(); images[0].complete(20, 10);
    assert.equal(stale.rendered(), 0, 'old connection cannot acknowledge a current stream');
});
test('a newer full image safely replaces obsolete legacy frame backlog', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 20));
    for (let i = 0; i < 3; i++) state.renderer.push(frame(1, 1, 2, 2));
    state.renderer.push(frame(0, 0, 20, 20));
    assert.equal(images.length, 2, 'full frame cancels decode of old desktop');
    images[0].complete(20, 20);
    assert.equal(state.draws.length, 0);
    images[1].complete(20, 20);
    assert.deepEqual(state.draws, [[0, 0]]);
    assert.equal(state.rendered(), 1);
    assert.equal(state.failures(), 0, 'safe replacement avoids a reconnect pause');
});
test('a stalled JPEG decoder requests a fresh desktop and releases its image resources', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 20));
    const decoded = images[0];
    const previousReleases = revoked.length;
    flushTimers();
    assert.equal(state.failures(), 1, 'a decode that never loads cannot freeze frame acknowledgement');
    assert.equal(decoded.src, '', 'cancel the stuck image request');
    assert.equal(revoked.length, previousReleases + 1, 'release the outstanding JPEG blob');
    decoded.complete(20, 20);
    assert.equal(state.draws.length, 0, 'late decode cannot repaint after recovery');
});
test('stopping a desktop stream cancels its JPEG watchdog without starting a reconnect', () => {
    const state = renderer();
    state.renderer.push(frame(0, 0, 20, 20));
    state.renderer.stop();
    flushTimers();
    assert.equal(state.failures(), 0);
});
test('canvas draw failures recover instead of stranding the frame acknowledgement', () => {
    const state = renderer(() => { throw new Error('canvas unavailable'); });
    state.renderer.push(frame(0, 0, 20, 20));
    assert.doesNotThrow(() => images[0].complete(20, 20));
    assert.equal(state.failures(), 1);
    assert.equal(state.rendered(), 0);
});

test('dedicated desktop control socket negotiates independently, retries and releases its resources', () => {
    const connections = [], configured = [], cleared = [], acknowledgements = [], scheduled = new Map();
    let timerId = 0, disconnects = 0;
    class WebSocket {
        constructor(url) { this.url = url; this.sent = []; connections.push(this); }
        send(packet) { this.sent.push(JSON.parse(packet)); }
        close() { this.closed = true; }
        message(packet) { this.onmessage?.({ data: JSON.stringify(packet) }); }
    }
    const sandbox = vm.createContext({
        WebSocket, buildWsUrl: path => 'wss://relay.invalid/winmng/test/wsp' + path,
        setTimeout(fn, delay) { const id = ++timerId; scheduled.set(id, { fn, delay }); return id; },
        clearTimeout(id) { scheduled.delete(id); },
        configureDesktopInputSocket: (socket, config) => configured.push({ socket, config }),
        clearDesktopInputSocket: socket => cleared.push(socket),
        acknowledgeDesktopInput: message => acknowledgements.push(message)
    });
    vm.runInContext(section('    const DESKTOP_RECONNECT_MS =', '    let wsConn =')
        + section('    function createDesktopControlSocket(', '    function createDesktopFrameRenderer('), sandbox);
    const config = { monitor: 2, session_id: 7 };
    const stop = sandbox.createDesktopControlSocket(config, () => true, () => { disconnects++; });
    assert.equal(connections[0].url, 'wss://relay.invalid/winmng/test/wsp/ws/rdp/input');
    connections[0].onopen();
    assert.deepEqual(connections[0].sent, [config]);
    assert.equal(configured.length, 0, 'frame negotiation cannot prematurely enable an unready control lane');
    connections[0].message({ type: 'capabilities', input_ws: true, input_ack: true });
    assert.equal(configured.length, 1);
    assert.equal(configured[0].socket, connections[0]);
    assert.equal(scheduled.size, 0, 'ready control socket cancels its handshake timeout');
    connections[0].message({ type: 'input_ack', id: 3, ok: true });
    assert.equal(acknowledgements[0].id, 3);
    connections[0].onclose();
    assert.equal(disconnects, 1, 'control loss cancels local gestures before reconnect');
    const [id, retry] = [...scheduled].find(([, item]) => item.delay === 2000);
    scheduled.delete(id); retry.fn();
    assert.equal(connections.length, 2, 'control lane retries without reopening capture');
    stop();
    assert.equal(disconnects, 1, 'explicit stop does not invoke a stale disconnect callback');
    assert.equal(connections[1].closed, true);
    assert.equal(connections[1].onclose, null);
    assert.equal(scheduled.size, 0, 'leaving the desktop cancels control connection timers');
    assert.ok(cleared.includes(connections[0]) && cleared.includes(connections[1]));
});

});
