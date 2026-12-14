const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');

const html = fs.readFileSync(path.join(__dirname, '../modules/qemu/gui.html'), 'utf8');
const source = html.split('<script>')[1].split('</script>')[0];
const tick = () => new Promise(resolve => setImmediate(resolve));

function fixture(options = {}) {
    const nodes = new Map(), timers = new Map(), images = [], painted = [], sockets = [], requests = [], documentHandlers = new Map();
    let timer = 0;
    class Element {
        constructor() { this.handlers = new Map(); this.style = {}; this.dataset = {}; this.attrs = {}; this.value = ''; this.children = []; }
        addEventListener(type, handler) { if (!this.handlers.has(type)) this.handlers.set(type, []); this.handlers.get(type).push(handler); }
        emit(type, detail = {}) { const event = { preventDefault() { this.prevented = true; }, ...detail }; for (const handler of this.handlers.get(type) || []) handler(event); return event; }
        replaceChildren(...children) { this.children = children; }
        after(node) { this.afterNode = node; }
        setAttribute(key, value) { this.attrs[key] = String(value); }
        focus() { document.activeElement = this; }
        setPointerCapture() {}
        getBoundingClientRect() { return { left: 0, top: 0, width: this.width, height: this.height }; }
    }
    for (const match of html.matchAll(/\bid="([^"]+)"/g)) nodes.set(match[1], new Element());
    const canvas = nodes.get('qemu-screen'); canvas.width = 640; canvas.height = 480;
    canvas.getContext = () => ({
        createImageData(width, height) { const image = { width, height, data: new Uint8ClampedArray(width * height * 4) }; images.push(image); return image; },
        putImageData(image, x, y) { painted.push({ image, x, y }); }
    });
    nodes.get('qemu-arch').value = 'x86_64';
    const paths = [...html.matchAll(/data-qemu-pick="([^"]+)"/g)].map(match => { const node = new Element(); node.dataset.qemuPick = match[1]; return node; });
    const mods = [65507, 65513].map(code => { const node = new Element(); node.dataset.mod = String(code); return node; });
    const keys = [65307, 65362].map(code => { const node = new Element(); node.dataset.key = String(code); return node; });
    const document = { hidden: false, activeElement: null, getElementById: id => nodes.get(id), createElement: () => new Element(), addEventListener: (type, handler) => documentHandlers.set(type, handler),
        querySelectorAll(selector) { if (selector === '[data-qemu-pick]') return paths; if (selector === '[data-mod]') return mods; if (selector === '[data-key]') return keys; return selector.split(',').map(id => nodes.get(id.slice(1))); }
    };
    const window = new Element(); window.__MODULE_ID__ = 'qemu'; window.parent = options.parent || window; window.WinMNGFiles = options.files;
    class WebSocket {
        constructor(url) { this.url = String(url); this.readyState = 1; this.bufferedAmount = 0; this.sent = []; sockets.push(this); }
        send(bytes) { this.sent.push(Buffer.from(bytes)); }
        close() { this.readyState = 3; }
        receive(bytes) { this.onmessage({ data: Uint8Array.from(bytes).buffer }); }
    }
    const setTimer = (fn, delay) => { timers.set(++timer, { fn, delay }); return timer; };
    vm.runInNewContext(source, { window, document, WebSocket, URL, TextEncoder, TextDecoder, AbortController, Uint8Array,
        location: { href: 'https://manager.invalid/app_modules/qemu/gui', protocol: 'https:' },
        setTimeout: setTimer, clearTimeout: id => timers.delete(id), setInterval: setTimer, clearInterval: id => timers.delete(id),
        fetch: async route => { requests.push(route); return { ok: true, status: 200, json: async () => route.includes('/detail') ? { config: {} } : route.includes('/detect') ? { targets: [{ id: 'x86_64', cpus: ['host', 'max'], machines: ['q35'], version: 'QEMU test' }] } : { running: false } }; },
        moduleApplyConfig() {}, moduleGetConfig: () => ({}), moduleSaveConfig: async () => ({}), moduleAction: async () => ({})
    });
    return { nodes, canvas, window, document, documentHandlers, paths, mods, keys, timers, images, painted, sockets, requests, connect() { nodes.get('qemu-connect').onclick(); return sockets.at(-1); } };
}

function initialize(socket, width = 3, height = 2) {
    socket.receive(Buffer.from('RFB 003.008\n')); socket.receive([1, 1]); socket.receive([0, 0, 0, 0]);
    const init = Buffer.alloc(24); init.writeUInt16BE(width); init.writeUInt16BE(height, 2); socket.receive(init);
}
function rectangle(width, height, pixels) {
    const header = Buffer.alloc(16); header.writeUInt16BE(1, 2); header.writeUInt16BE(width, 8); header.writeUInt16BE(height, 10);
    return Buffer.concat([header, Buffer.from(pixels)]);
}
function keyEvents(socket) {
    const events = [];
    for (const bytes of socket.sent) if (bytes[0] === 4) for (let offset = 0; offset + 8 <= bytes.length; offset += 8) {
        assert.equal(bytes[offset], 4);
        events.push({ down: bytes[offset + 1] === 1, code: bytes.readUInt32BE(offset + 4) });
    }
    return events;
}

test('QEMU display uses the authenticated websocket path supported by direct and relay routes', async () => {
    const f = fixture(); await tick();
    const socket = f.connect();
    assert.equal(socket.url, 'wss://manager.invalid/ws/modules/qemu?id=qemu');
});

test('QEMU viewer streams fragmented raw pixels and converts BGR to opaque RGBA', async () => {
    const f = fixture(); await tick(); const socket = f.connect(); initialize(socket);
    const pixels = [10,20,30,0, 40,50,60,0, 70,80,90,0, 100,110,120,0, 130,140,150,0, 160,170,180,0];
    const frame = rectangle(3, 2, pixels);
    socket.receive(frame.subarray(0, 17));
    assert.equal(f.images.length, 1); assert.equal(f.painted.length, 0);
    socket.receive(frame.subarray(17, 22));
    assert.deepEqual(Array.from(f.images[0].data.subarray(0, 4)), [30,20,10,255], 'first pixel decoded before remaining rectangle arrives');
    assert.equal(f.painted.length, 0);
    for (let offset = 22; offset < frame.length; offset += 3) socket.receive(frame.subarray(offset, offset + 3));
    assert.equal(f.painted.length, 1);
    assert.deepEqual(Array.from(f.painted[0].image.data), [30,20,10,255, 60,50,40,255, 90,80,70,255, 120,110,100,255, 150,140,130,255, 180,170,160,255]);
    assert.equal(f.nodes.get('qemu-status').textContent, 'Connected. Click the display to control.');
});

test('QEMU reconnect ignores obsolete socket messages, errors and close events', async () => {
    const f = fixture(); await tick(); const old = f.connect(); initialize(old); const socket = f.connect(); initialize(socket);
    socket.receive(rectangle(1, 1, [1,2,3,0]));
    const status = f.nodes.get('qemu-status').textContent;
    f.canvas.emit('keydown', { key: 'A' });
    const count = keyEvents(socket).length, timerCount = f.timers.size;
    old.receive([255]); old.onerror(); old.onclose();
    assert.equal(f.nodes.get('qemu-status').textContent, status); assert.equal(socket.readyState, 1);
    assert.equal(f.timers.size, timerCount, 'old close leaves current refresh timer alive');
    f.canvas.emit('keydown', { key: 'A' });
    assert.equal(keyEvents(socket).length, count, 'old close cannot forget keys held on new connection');
    f.canvas.emit('keyup', { key: 'A' });
    assert.deepEqual(keyEvents(socket).slice(-2), [{ down: true, code: 65 }, { down: false, code: 65 }]);
});

test('QEMU mobile input preserves IME composition until ASCII commit without duplicate Enter or Backspace', async () => {
    const f = fixture(); await tick(); const socket = f.connect(); initialize(socket); const input = f.nodes.get('qemu-mobile-input');
    input.emit('compositionstart'); input.value = 'hà làm gì Đắk 😀';
    input.emit('input', { isComposing: true });
    assert.equal(input.value, 'hà làm gì Đắk 😀');
    assert.equal(input.emit('beforeinput', { inputType: 'deleteContentBackward', isComposing: true }).prevented, undefined);
    assert.equal(input.emit('keydown', { key: 'Enter', keyCode: 229, isComposing: true }).prevented, undefined);
    assert.deepEqual(keyEvents(socket), []);
    input.emit('compositionend'); input.emit('input', { isComposing: false });
    const text = keyEvents(socket).filter(event => event.down).map(event => String.fromCharCode(event.code)).join('');
    assert.equal(text, 'ha lam gi Dak '); assert.equal(input.value, '');
    assert.equal(keyEvents(socket).length, text.length * 2);
    assert.equal(input.emit('keydown', { key: 'Enter' }).prevented, true);
    assert.equal(input.emit('beforeinput', { inputType: 'deleteContentBackward' }).prevented, true);
    assert.deepEqual(keyEvents(socket).slice(-4), [{ down: true, code: 65293 }, { down: false, code: 65293 }, { down: true, code: 65288 }, { down: false, code: 65288 }]);
});

test('QEMU paste batches bounded RFB keys in order and leaves no queued input after reconnect', async () => {
    const f = fixture(); await tick(); const socket = f.connect(); initialize(socket);
    const input = f.nodes.get('qemu-mobile-input'), before = socket.sent.length;
    input.value = 'ABC'.repeat(1400); input.emit('input');
    const packets = socket.sent.slice(before);
    assert.equal(packets.length, 2, '4096 keys fit two bounded WebSocket messages rather than thousands');
    assert.ok(packets.every(bytes => bytes.length <= 32768));
    assert.equal(keyEvents(socket).filter(event => event.down).map(event => String.fromCharCode(event.code)).join(''), 'ABC'.repeat(1400).slice(0,4096));
    assert.ok(keyEvents(socket).every((event,index) => event.down === (index % 2 === 0)), 'press/release order stays intact');
    assert.equal(input.value, '');
    const replacement = f.connect(); initialize(replacement);
    assert.deepEqual(keyEvents(replacement), [], 'new socket receives no old batch');
    input.value = 'Z'; input.emit('input');
    assert.deepEqual(keyEvents(replacement), [{down:true,code:90},{down:false,code:90}]);
    replacement.onclose(); const count = replacement.sent.length;
    input.value = 'closed'; input.emit('input');
    assert.equal(replacement.sent.length, count, 'closed socket retains no queued paste');
});

for (const parentPicker of [false, true]) test('QEMU Browse uses ' + (parentPicker ? 'parent' : 'local') + ' WinMNGFiles.pick and preserves special paths', async () => {
    const calls = [], selected = "/tmp/ổ đĩa,' <img>.qcow2", picker = { pick: async options => { calls.push(options); return { path: selected }; } };
    const f = fixture(parentPicker ? { parent: { WinMNGFiles: picker } } : { files: picker }); await tick();
    const disk = f.paths[0]; disk.value = '/tmp/current.raw';
    assert.equal(disk.afterNode.textContent, 'Browse'); await disk.afterNode.onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(calls)), [{ mode: 'file', path: '/tmp/current.raw' }]);
    assert.equal(disk.value, selected);
    await f.paths[1].afterNode.onclick(); assert.equal(calls[1].path, '~');
});

test('QEMU viewer rejects oversized displays and out of bounds rectangles before allocating pixels', async () => {
    const f = fixture(); await tick(); let socket = f.connect(); initialize(socket, 8192, 8192);
    assert.match(f.nodes.get('qemu-status').textContent, /16 megapixels/); assert.equal(socket.readyState, 3); assert.equal(f.images.length, 0);
    socket = f.connect(); initialize(socket); socket.receive(rectangle(4, 2, []));
    assert.match(f.nodes.get('qemu-status').textContent, /Invalid QEMU rectangle/); assert.equal(socket.readyState, 3); assert.equal(f.images.length, 0);
});

test('QEMU live socket close cancels partial frame and input state before reconnect', async () => {
    const f = fixture(); await tick(); const old = f.connect(); initialize(old);
    old.receive(rectangle(3, 2, [1,2,3,0])); assert.equal(f.painted.length, 0);
    f.canvas.emit('keydown', { key: 'A' }); f.mods[0].onclick(); f.keys[0].emit('pointerdown'); f.mods[1].onclick();
    assert.equal(f.mods[1].attrs['aria-pressed'], 'true'); assert.equal(f.timers.size, 1);
    old.readyState = 3; old.onclose();
    assert.equal(f.timers.size, 0); assert.ok(f.mods.every(mod => mod.attrs['aria-pressed'] === 'false'));
    assert.match(f.nodes.get('qemu-status').textContent, /Display disconnected/);
    const socket = f.connect();
    f.canvas.emit('pointermove', { clientX: 1, clientY: 1 });
    assert.equal(socket.sent.length, 0, 'input is blocked until handshake completes');
    initialize(socket);
    socket.receive(rectangle(1, 1, [7,8,9,0]));
    assert.equal(f.painted.length, 1); assert.deepEqual(Array.from(f.painted[0].image.data), [9,8,7,255]);
    f.canvas.emit('keydown', { key: 'A' });
    assert.deepEqual(keyEvents(socket), [{ down: true, code: 65 }], 'new connection has no stale held key');
});

for (const reason of ['canvas blur', 'window blur', 'hidden', 'pagehide']) test('QEMU key hold stops repeating on ' + reason, async () => {
    const f = fixture(); await tick(); const socket = f.connect(); initialize(socket);
    f.keys[1].emit('pointerdown'); const first = [...f.timers.values()][0]; first.fn();
    assert.equal(keyEvents(socket).filter(event => event.down).length, 2);
    f.canvas.emit('keydown', { key: 'A' }); f.mods[0].onclick();
    if (reason === 'canvas blur') f.canvas.emit('blur');
    else if (reason === 'window blur') f.window.emit('blur');
    else if (reason === 'pagehide') f.window.emit('pagehide');
    else { f.document.hidden = true; f.documentHandlers.get('visibilitychange')(); }
    assert.equal(f.timers.size, 0); assert.ok(f.mods.every(mod => mod.attrs['aria-pressed'] === 'false'));
    assert.deepEqual(keyEvents(socket).slice(-2), [{ down: false, code: 65 }, { down: false, code: 65507 }]);
});

test('QEMU receive cap rejects an oversized packet without painting or keeping refresh timers', async () => {
    const f = fixture(); await tick(); const socket = f.connect(); initialize(socket);
    socket.receive(Buffer.alloc(2 * 1048576 + 1));
    assert.match(f.nodes.get('qemu-status').textContent, /QEMU receive limit/);
    assert.equal(socket.readyState, 3); assert.equal(f.painted.length, 0); assert.equal(f.timers.size, 0);
});
