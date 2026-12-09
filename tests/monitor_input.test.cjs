const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const test = require('node:test');
const html = fs.readFileSync(path.join(__dirname, '..', 'monitor.html'), 'utf8');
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
    URL: { createObjectURL() { return 'blob:' + images.length; }, revokeObjectURL(url) { revoked.push(url); } },
    document: { getElementById() { return { style: {} }; } },
    setTimeout(fn) { timers.push(fn); return fn; },
    clearTimeout(fn) { const i = timers.indexOf(fn); if (i >= 0) timers.splice(i, 1); }
});
vm.runInContext(section('    function createDesktopInputBridge(', '    const desktopInput ='), sandbox);
vm.runInContext(section('    function createDesktopFrameRenderer(', '    const AUDIO_SR ='), sandbox);
vm.runInContext(section('    function getMonitorIdx()', '    function getCoords('), sandbox);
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
    await Promise.resolve();
    assert.equal(sent.length, 1);
    assert.equal(sent[0].text, 'Việt');
    assert.equal(sent[0].session_id, 7);
    assert.equal(sent[0].monitor, 3);
    releases.shift()({});
    await first;
    await Promise.resolve(); await Promise.resolve();
    assert.equal(sent.length, 2);
    assert.equal(sent[1].key, 'Enter');
    assert.equal(sent[1].session_id, 8);
    releases.shift()({}); await second;
});

function frame(x, y, w, h) {
    const data = new ArrayBuffer(18), view = new DataView(data);
    [x, y, w, h].forEach((n, i) => view.setInt32(i * 4, n, true));
    return data;
}
function renderer() {
    images.length = 0;
    const target = { width: 0, height: 0 }, draws = [];
    let current = true, failures = 0;
    const renderer = sandbox.createDesktopFrameRenderer(target, {
        drawImage(image, x, y) { draws.push([x, y]); }
    }, () => current, () => failures++);
    return { target, draws, renderer, stale() { current = false; }, failures: () => failures };
}
test('desktop size changes and JPEG deltas render in wire order', () => {
    const { target, draws, renderer: client } = renderer();
    client.push(JSON.stringify({ type: 'desktop_size', width: 100, height: 80 }));
    client.push(frame(0, 0, 100, 80));
    client.push(frame(3, 4, 5, 6));
    assert.equal(images.length, 1);
    client.push(JSON.stringify({ type: 'desktop_size', width: 40, height: 30 }));
    client.push(frame(0, 0, 40, 30));
    assert.equal(target.width, 100);
    images[0].complete(100, 80);
    assert.equal(images.length, 2);
    images[1].complete(5, 6);
    assert.equal(target.width, 40);
    images[2].complete(40, 30);
    assert.deepEqual(draws, [[0, 0], [3, 4], [0, 0]]);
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
    for (const invalid of [new ArrayBuffer(3), JSON.stringify({ type: 'desktop_size', width: 1000000, height: 1000000 })]) {
        const state = renderer(); state.renderer.push(invalid);
        assert.equal(state.failures(), 1);
    }
});
