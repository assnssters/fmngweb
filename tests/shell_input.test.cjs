require('./source_paths.cjs').withSourceTemplates(['shell.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const test = require('node:test');

// Execute the actual inline client code. The lightweight textarea mock keeps
// these event-order regressions runnable without a DOM package or node_modules.
const html = fs.readFileSync(sourcePath('shell.html'), 'utf8');
const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
const timers = [];
const sandbox = {
    navigator: { maxTouchPoints: 0 },
    document: { getElementById() { return null; } },
    window: { addEventListener() {}, matchMedia() { return { matches: false }; } },
    TextEncoder,
    TextDecoder,
    WebSocket: { OPEN: 1 },
    setTimeout(fn) { timers.push(fn); return fn; },
    clearTimeout(fn) {
        const index = timers.indexOf(fn);
        if (index >= 0) timers.splice(index, 1);
    }
};
vm.createContext(sandbox);
vm.runInContext(script, sandbox);

function flushTimers() {
    while (timers.length) timers.shift()();
}
test('new terminal tabs are ordinary shells with fixed bounded scrollback', () => {
    const button = html.match(/<button\b[^>]*data-shell-create[^>]*>/)[0];
    const click = button.match(/onclick="([^"]+)"/)[1];
    let requestedType;
    vm.runInNewContext(click, { createNewTab(type) { requestedType = type; } });
    assert.equal(requestedType, 'user');
    const originalDocument = sandbox.document;
    const stop = new Error('captured terminal options');
    let options;
    sandbox.document = {
        createElement() { return { style: {} }; },
        getElementById() { return { appendChild() {} }; }
    };
    sandbox.window.WinMNGSettings = { get: () => ({ terminalFontSize: 18, terminalScrollback: 0 }) };
    sandbox.Terminal = function(value) { options = value; throw stop; };
    try {
        assert.throws(() => sandbox.attachTab('test', 'user', 'Shell'), error => error === stop);
        assert.equal(options.scrollback, 3500, 'old zero-scrollback preference cannot remove history');
        assert.equal(options.fontSize, 18, 'text-size preference remains active');
    } finally {
        sandbox.document = originalDocument;
        delete sandbox.Terminal;
        delete sandbox.window.WinMNGSettings;
    }
});

test('terminal app touch stays enabled despite obsolete browser preferences', () => {
    sandbox.window.WinMNGSettings = { get: () => ({ terminalTouchMouse: false }) };
    try {
        const tab = { term: { modes: { mouseTrackingMode: 'none' }, buffer: { active: { type: 'normal' } } } };
        assert.equal(sandbox.terminalTouchActive(tab), false, 'ordinary terminal uses native scrolling');
        tab.term.modes.mouseTrackingMode = 'vt200';
        assert.equal(sandbox.terminalTouchActive(tab), true, 'mouse-aware apps receive touch gestures');
        tab.term.modes.mouseTrackingMode = 'none';
        tab.term.buffer.active.type = 'alternate';
        assert.equal(sandbox.terminalTouchActive(tab), true, 'alternate screen keeps terminal app controls');
    } finally { delete sandbox.window.WinMNGSettings; }
});

test('running a Unix file quotes its exact native path as a single shell word', () => {
    const value = "/tmp/Tiếng Việt ' \" $HOME `id`\\ file.sh";
    assert.equal(sandbox.fileRunCommand(value), "'/tmp/Tiếng Việt '\"'\"' \" $HOME `id`\\ file.sh'\r");
    assert.equal(sandbox.fileRunCommand('C:\\Users\\file.exe'), '"C:\\Users\\file.exe"\r');
});
class Input {
    value = '';
    listeners = {};
    addEventListener(name, handler) { (this.listeners[name] ??= []).push(handler); }
    removeEventListener(name, handler) {
        this.listeners[name] = this.listeners[name].filter(item => item !== handler);
    }
    setSelectionRange() {}
    focus() {}
    remove() {}
    fire(type, fields = {}) {
        const event = {
            cancelable: true,
            defaultPrevented: false,
            preventDefault() { this.defaultPrevented = true; },
            ...fields
        };
        for (const handler of this.listeners[type] ?? []) handler(event);
        return event;
    }
}
function bridge(options) {
    const input = new Input();
    const sent = [];
    const controller = sandbox.createTerminalInputBridge(input, data => {
        sent.push(data);
        return true;
    }, options);
    return { input, sent, controller };
}
function change(input, value, inputType = 'insertText', fields = {}) {
    input.value = value;
    input.fire('input', { inputType, data: null, ...fields });
}
function terminalResult(sent) {
    const text = [];
    for (const character of sent.join('')) {
        if (character === '\x7f') text.pop();
        else text.push(character);
    }
    return text.join('');
}

test('Vietnamese composition commits ASCII prefixes but defers marked text', () => {
    const { input, sent } = bridge();
    input.fire('compositionstart');
    for (const value of ['t', 'ti', 'tie', 'tiê', 'tiế', 'tiếng']) {
        change(input, value, 'insertCompositionText', { isComposing: true });
    }
    assert.equal(sent.join(''), 'tie');
    input.fire('compositionend');
    change(input, 'tiếng', 'insertFromComposition');
    flushTimers();
    assert.equal(sent.join(''), 'tie\x7fếng');
});

test('composition end before and after final input both commit once', () => {
    for (const finalBefore of [false, true]) {
        const { input, sent } = bridge();
        input.fire('compositionstart');
        change(input, 'Viê', 'insertCompositionText', { isComposing: true });
        if (finalBefore) change(input, 'Việt', 'insertCompositionText', { isComposing: true });
        input.fire('compositionend');
        if (!finalBefore) change(input, 'Việt', 'insertFromComposition');
        flushTimers();
        assert.equal(sent.join(''), 'Việt');
    }
});

test('ordinary ASCII input is not blocked by a keyboard that keeps composition open', () => {
    const { input, sent } = bridge();
    input.fire('compositionstart');
    for (const value of ['a', 'ab', 'abc']) change(input, value, 'insertText', { data: value.slice(-1), isComposing: false });
    assert.equal(sent.join(''), 'abc');
    // The IME can end later without duplicating the already delivered text.
    input.fire('compositionend');
    flushTimers();
    assert.equal(sent.join(''), 'abc');
});

test('noncomposition Telex and VNI replacements retain their editing context', () => {
    for (const values of [
        ['t', 'ti', 'tie', 'tiê', 'tiế', 'tiếng', 'tiếng Việt'],
        ['d', 'đ', 'đa', 'đă', 'đắ', 'đắng']
    ]) {
        const { input, sent } = bridge();
        for (const value of values) change(input, value, 'insertReplacementText');
        assert.equal(terminalResult(sent), values.at(-1));
        const shortened = Array.from(values.at(-1)).slice(0, -1).join('');
        change(input, shortened, 'deleteContentBackward');
        assert.equal(terminalResult(sent), shortened);
    }
});

test('Telex escaping an accent sends complete Unicode replacements before Enter once', () => {
    for (const composing of [false, true]) {
        const { input, sent } = bridge();
        for (const value of ['ba', 'bá', 'bas', 'bash']) {
            if (composing) input.fire('compositionstart');
            change(input, value, composing ? 'insertCompositionText' : 'insertReplacementText',
                { isComposing: composing });
            if (composing) {
                input.fire('compositionend');
                change(input, value, 'insertFromComposition');
                flushTimers();
            }
        }
        input.fire('keydown', { key: 'Enter' });
        input.fire('beforeinput', { inputType: 'insertLineBreak' });
        change(input, '\n', 'insertLineBreak');
        flushTimers();
        assert.equal(sent.join(''), 'ba\x7fá\x7fash\r');
        assert.equal(terminalResult(sent), 'bash\r');
        assert.equal(input.value, '');
    }
});

test('decomposed Unicode is normalized before backspace replacement', () => {
    const { input, sent } = bridge();
    change(input, 'a\u0301');
    change(input, 'a\u0300');
    assert.equal(terminalResult(sent), 'à');
    assert.equal(sent.join(''), 'á\x7fà');
});

test('emoji deletion uses one Unicode scalar rather than two UTF-16 surrogates', () => {
    const { input, sent } = bridge();
    change(input, 'Việt 🎉');
    change(input, 'Việt ', 'deleteContentBackward');
    assert.equal(sent.at(-1), '\x7f');
    assert.equal(terminalResult(sent), 'Việt ');
});

test('physical Enter plus beforeinput/input executes one command', () => {
    for (const cancelable of [true, false]) {
        const { input, sent } = bridge();
        change(input, 'echo chào');
        input.fire('keydown', { key: 'Enter' });
        input.fire('beforeinput', { inputType: 'insertLineBreak', cancelable });
        change(input, '\n', 'insertLineBreak');
        assert.equal(sent.join(''), 'echo chào\r');
        input.fire('keyup', { key: 'Enter' });
    }
});

test('virtual Enter works with only beforeinput or noncancelable input', () => {
    for (const cancelable of [true, false]) {
        const { input, sent } = bridge();
        change(input, 'chào');
        const event = input.fire('beforeinput', { inputType: 'insertParagraph', cancelable });
        if (!event.defaultPrevented) change(input, 'chào\n', 'insertParagraph');
        assert.equal(sent.join(''), 'chào\r');
        assert.equal(input.value, '');
    }
});

test('Backspace with empty context is emitted once', () => {
    const { input, sent } = bridge();
    input.fire('keydown', { key: 'Backspace' });
    input.fire('beforeinput', { inputType: 'deleteContentBackward' });
    change(input, '', 'deleteContentBackward');
    assert.equal(sent.join(''), '\x7f');
});

test('virtual keyboard deletion with null data works without keydown', () => {
    const { input, sent } = bridge();
    change(input, 'chào');
    input.fire('beforeinput', { inputType: 'deleteContentBackward', data: null });
    change(input, 'chà', 'deleteContentBackward');
    assert.equal(terminalResult(sent), 'chà');
});

test('separate tabs keep their composition context', () => {
    const first = bridge();
    const second = bridge();
    first.input.fire('compositionstart');
    change(first.input, 'tiế', 'insertCompositionText', { isComposing: true });
    change(second.input, 'khác');
    change(first.input, 'tiếng', 'insertCompositionText', { isComposing: true });
    first.input.fire('compositionend');
    flushTimers();
    assert.equal(first.sent.join(''), 'tiếng');
    assert.equal(second.sent.join(''), 'khác');
});

test('IME Enter keyCode 229 commits text without executing a command', () => {
    const { input, sent } = bridge();
    input.fire('compositionstart');
    change(input, 'Việt', 'insertCompositionText', { isComposing: true });
    input.fire('keydown', { key: 'Enter', keyCode: 229, isComposing: true });
    input.fire('compositionend');
    flushTimers();
    assert.equal(sent.join(''), 'Việt');
});

test('desktop focus continues through the xterm helper', () => {
    let terminalFocused = 0;
    let proxyFocused = 0;
    const tab = {
        mobileInputMode: false,
        term: { textarea: {}, focus() { terminalFocused++; } },
        inputBridge: { focus() { proxyFocused++; }, clearContext() {} }
    };
    sandbox.focusTerminal(tab);
    assert.equal(terminalFocused, 1);
    assert.equal(proxyFocused, 0);
    assert.equal(tab.term.textarea.readOnly, false);
    sandbox.focusTerminal(tab, true);
    assert.equal(proxyFocused, 1);
    assert.equal(tab.term.textarea.readOnly, true);
});

test('switching from mobile to desktop clears only the local replacement context', () => {
    const { input, sent, controller } = bridge();
    change(input, 'chào');
    controller.clearContext();
    assert.equal(input.value, '');
    change(input, 'mới');
    assert.equal(sent.join(''), 'chàomới');
});

test('large paste splits below the wire limit and preserves Unicode', () => {
    const sent = [];
    const tab = { ws: { readyState: 1, send(data) { sent.push(data); } } };
    const text = 'Tiếng Việt 🎉'.repeat(10000);
    assert.equal(sandbox.sendTerminalData(tab, text), true);
    assert(sent.length > 1);
    assert.equal(sent.join(''), text);
    for (const chunk of sent) assert(Buffer.byteLength(chunk) <= 32768);
});

test('relay terminal input keeps WebSocket text and binary types without internal framing', () => {
    const originalLocation = sandbox.location;
    sandbox.location = { pathname:'/winmng/remote/web/shell' };
    try {
        const sent = [];
        const tab = { wsUrl:'ws://localhost/winmng/remote/wsp/ws/shell',
            ws:{ readyState:1, send:data => sent.push(data) } };
        const text = 'Tiếng Việt 🎉'.repeat(10000);
        assert.equal(sandbox.sendTerminalData(tab, text), true);
        assert(sent.length > 1);
        assert(sent.every(chunk => typeof chunk === 'string'));
        assert.equal(sent.join(''), text);
        for (const chunk of sent) assert(Buffer.byteLength(chunk) <= 32768);
        sent.length = 0;
        const bytes = Uint8Array.of(87, 77, 66, 49, 1, 116, 27, 91, 77, 232);
        assert.equal(sandbox.sendTerminalBinary(tab, bytes), true);
        assert.deepEqual([...sent[0]], [...bytes], 'WMB1-like application bytes stay opaque');
    } finally { sandbox.location = originalLocation; }
});

function sessionClient() {
    const scheduled = new Map();
    const events = {};
    const status = { textContent:'' };
    const createButton = { disabled:false, setAttribute() {} };
    const sockets = [];
    class Socket {
        static OPEN = 1;
        readyState = 1;
        constructor() { sockets.push(this); }
        close() { this.readyState = 3; this.onclose?.(); }
        send() {}
    }
    const client = vm.createContext({
        navigator:{ maxTouchPoints:0 }, TextEncoder, TextDecoder, AbortController, WebSocket:Socket, queueMicrotask,
        location:{ protocol:'http:', host:'localhost', pathname:'/shell' },
        document:{
            getElementById:id => id === 'shell-status' ? status : null,
            querySelectorAll:selector => selector === '[data-shell-create]' ? [createButton] : []
        },
        window:{
            addEventListener(name, handler) { (events[name] ??= []).push(handler); },
            matchMedia:() => ({ matches:false }), location:{ search:'' }
        },
        setTimeout(fn) { scheduled.set(fn, fn); return fn; },
        clearTimeout(fn) { scheduled.delete(fn); }, clearInterval() {}
    });
    vm.runInContext(script, client);
    client.updateTabMenu = () => {};
    return { client, scheduled, events, status, createButton, sockets };
}

// Drive the actual socket callbacks and mobile input bridge, with a synchronous
// xterm resize notification as emitted by xterm.js (also for a remote resize).
function connectedTab(mobile = false) {
    const { client, sockets, scheduled } = sessionClient();
    const sent = [], resizes = [], frames = [], requests = [];
    const input = new Input(), status = {}, take = {};
    const doc = client.document;
    doc.activeElement = doc.body = {};
    doc.getElementById = id => ({ 'shell-control-state':status, 'shell-take-control':take })[id] || null;
    doc.documentElement = { style:{ setProperty() {} } };
    doc.querySelector = () => null;
    client.window.innerWidth = 800;
    client.window.innerHeight = 500;
    client.requestAnimationFrame = fn => { frames.push(fn); return fn; };
    client.cancelAnimationFrame = fn => {
        const index = frames.indexOf(fn);
        if (index >= 0) frames.splice(index, 1);
    };
    client.fetch = async (url, options) => {
        requests.push([options.method, url]);
        return { ok:true, json:async () => ({}) };
    };
    input.readOnly = true;
    input.focus = () => { doc.activeElement = input; };
    input.blur = () => { doc.activeElement = doc.body; input.fire('blur'); };
    const tab = {
        id:'one', sid:'one', name:'Shell', controlled:null, mobileInputMode:mobile,
        container:{ clientWidth:780, clientHeight:410, scrollLeft:0, scrollTop:0, classList:classes(),
            querySelector:() => ({ clientWidth:tab.term.cols * 8, clientHeight:tab.term.rows * 16 }), remove() {} },
        term:{ cols:80, rows:24, options:{ disableStdin:true }, textarea:{ readOnly:true },
            buffer:{ active:{ type:'normal', cursorX:0, cursorY:0, baseY:0, viewportY:0 } },
            modes:{ mouseTrackingMode:'vt200' }, focus() { doc.activeElement = this.textarea; },
            resize(cols, rows) {
                resizes.push([cols, rows]); this.cols = cols; this.rows = rows;
                client.sendTerminalResize(tab, this);
            }, dispose() {} },
        fitAddon:{ fit() { if (tab.term.cols !== 90 || tab.term.rows !== 30) tab.term.resize(90, 30); } }
    };
    tab.inputBridge = client.createTerminalInputBridge(input, data => client.sendTerminalData(tab, data), { term:tab.term });
    client.__tab = tab;
    vm.runInContext('tabs = {one:__tab}; activeTabId = "one"', client);
    client.connectWS('one');
    const ws = sockets[0];
    ws.send = data => sent.push(data);
    ws.onopen();
    function packet(state) {
        const data = state ? 'WMC1' + JSON.stringify(state) : 'WMS1';
        client.__bytes = Buffer.from(data);
        ws.onmessage({ data:vm.runInContext('Uint8Array.from(__bytes).buffer', client) });
        assert.equal(ws.readyState, 1, 'handshake processed without closing socket');
    }
    const render = () => { while (frames.length) frames.shift()(); };
    return { client, tab, input, ws, packet, render, doc, status, take, requests, resizes, scheduled, sent };
}

const shared = { shared_input:true, participants:2, controlled:false, cols:100, rows:40 };
const owner = { ...shared, controlled:true, controller_key:'owner+key' };

test('only the grid owner answers ConPTY and other xterm queries, even when ownership moves', async () => {
    const xterm = { self:{}, setTimeout, clearTimeout, performance, console };
    vm.runInNewContext(fs.readFileSync(require.resolve('../static/vendor/xterm.min.js'), 'utf8'), xterm);
    function terminal(controlled) {
        const term = new xterm.self.Terminal();
        // The parser and paste pipeline run without a renderer. Paste clears
        // the browser helper after emitting the user input event.
        term._core.textarea = { value:'' };
        const sent = [];
        const tab = { term, controlled, sharedInput:true, ws:{ readyState:1, send:data => sent.push(data) } };
        sandbox.setupTerminalData(tab);
        return { tab, sent, write:data => new Promise(resolve => term.write(data, resolve)) };
    }
    const first = terminal(true), second = terminal(false);
    try {
        const queries = '\x1b[6n\x1b[?6n\x1b[5n\x1b[c\x1b[>c\x1b[?1$p\x1bP$qm\x1b\\';
        await Promise.all([first.write(queries), second.write(queries)]);
        assert.equal(first.sent[0], '\x1b[1;1R');
        assert.equal(first.sent.length, 7);
        assert.deepEqual(second.sent, []);
        second.tab.term.paste('Tiếng Việt 🎉');
        second.tab.term.paste('\x1b[1;1R');
        assert.deepEqual(second.sent, ['Tiếng Việt 🎉', '\x1b[1;1R'], 'pasted data is never mistaken for a reply');
        first.tab.controlled = false;
        second.tab.controlled = true;
        await Promise.all([first.write('\x1b[6n'), second.write('\x1b[6n')]);
        assert.equal(first.sent.length, 7);
        assert.deepEqual(second.sent.slice(2), ['\x1b[1;1R']);
    } finally {
        first.tab.term.dispose();
        second.tab.term.dispose();
    }
});

test('shared desktop accepts text, paste and binary mouse while only the grid owner sends resizes', () => {
    const { client, tab, input, packet, render, doc, status, take, resizes, sent } = connectedTab();
    assert.deepEqual(sent, [], 'no speculative resize on open');
    assert.equal(client.sendTerminalData(tab, 'early'), false);
    packet(shared);
    packet();
    assert.equal(doc.activeElement, tab.term.textarea);
    assert.equal(input.readOnly, false);
    assert.equal(tab.term.textarea.readOnly, false);
    assert.equal(tab.term.options.disableStdin, false);
    assert.match(status.textContent, /Shared input.*2 connected/);
    assert.equal(take.textContent, 'Fit to this device');
    assert.equal(take.hidden, false);
    client.refreshMobileViewport();
    render();
    assert.deepEqual(resizes, [[100, 40]]);
    assert.deepEqual(sent, [], 'remote resize must never echo back to the PTY');
    client.sendTerminalData(tab, 'Việt 🎉\r');
    client.sendTerminalMouse(tab, { x:200, y:10 }, 0);
    assert.equal(sent.shift(), 'Việt 🎉\r');
    assert.deepEqual([...sent.shift()], [27, 91, 77, 32, 232, 42]);
    client.takeTerminalControl();
    assert.deepEqual(sent.splice(0), ['\x02control:take']);
    packet(owner);
    render();
    assert.deepEqual(sent.splice(0), ['\x0190;30']);
    assert.equal(take.hidden, true);
    packet({ ...owner, cols:90, rows:30, participants:3 });
    render();
    assert.match(status.textContent, /3 connected/);
    packet(shared);
    assert.equal(tab.controllerKey, '');
    assert.equal(client.sendTerminalData(tab, 'still typing'), true);
    assert.deepEqual(sent, ['still typing']);
});

test('shared mobile composition and focus survive joins, grid changes, takeover and release', () => {
    const { client, tab, input, doc, packet, render, resizes, sent, scheduled } = connectedTab(true);
    packet(shared);
    assert.equal(doc.activeElement, doc.body, 'no automatic soft keyboard');
    client.toggleKeyboard();
    assert.equal(doc.activeElement, input);
    assert.equal(tab.term.textarea.readOnly, true, 'only the mobile proxy is editable');
    input.fire('compositionstart');
    change(input, 'tie', 'insertCompositionText', { isComposing:true });
    change(input, 'tiế', 'insertCompositionText', { isComposing:true });
    packet({ ...shared, participants:3 });
    assert.deepEqual(resizes, [[100, 40]], 'joining does not resize an unchanged grid');
    packet({ ...shared, cols:110, rows:35 });
    packet(owner);
    render();
    packet({ ...shared, available:true });
    assert.equal(input.value, 'tiế');
    assert.equal(doc.activeElement, input);
    assert.deepEqual(sent, ['tie', '\x0190;30']);
    change(input, 'tiếng', 'insertCompositionText', { isComposing:true });
    input.fire('compositionend');
    for (const fn of scheduled.values()) fn();
    client.sendMobileKey('left');
    change(input, '🎉', 'insertFromPaste');
    input.fire('beforeinput', { inputType:'insertLineBreak' });
    assert.deepEqual(sent.slice(2), ['\x7fếng', '\x1b[D', '🎉', '\r']);
});

test('a gap on the live socket leaves mouse and alternate-screen modes before replay, preserving scrollback', async () => {
    const { tab, packet, ws, sent } = connectedTab();
    const xterm = { self:{}, setTimeout, clearTimeout, performance, console };
    vm.runInNewContext(fs.readFileSync(require.resolve('../static/vendor/xterm.min.js'), 'utf8'), xterm);
    const term = new xterm.self.Terminal({ cols:100, rows:40 });
    tab.term = term;
    const drain = () => new Promise(resolve => term.write('', resolve));
    try {
        packet({ ...shared, output_start:100 });
        packet();
        const initial = 'keep this line\r\n\x1b[?1049;1003;1006;2004;1h';
        ws.onmessage({ data:initial });
        await drain();
        assert.equal(term.buffer.active.type, 'alternate');
        assert.equal(term.modes.mouseTrackingMode, 'any');
        assert.equal(tab.outputOffset, 100 + Buffer.byteLength(initial));
        packet({ ...shared, output_start:90000 });
        ws.onmessage({ data:'Việt 🎉' });
        await drain();
        assert.equal(term.buffer.active.type, 'normal');
        assert.equal(term.modes.mouseTrackingMode, 'none');
        assert.equal(term.modes.bracketedPasteMode, false);
        assert.equal(term.modes.applicationCursorKeysMode, false);
        const buffer = term.buffer.active;
        const lines = Array.from({length:buffer.length}, (_, i) => buffer.getLine(i).translateToString(true));
        assert.match(lines.join('\n'), /keep this line[\s\S]*Some output expired[\s\S]*Việt 🎉/);
        assert.deepEqual(sent, [initial, 'Việt 🎉'].map(data => '\x02ack:' + Buffer.byteLength(data)));
        assert.equal(tab.outputOffset, 90000 + Buffer.byteLength('Việt 🎉'));
    } finally { term.dispose(); }
});

test('ConPTY metadata keeps the cursor stable when the screen grows, independent of browser OS', async () => {
    const { tab, packet } = connectedTab();
    const xterm = { self:{}, setTimeout, clearTimeout, performance, console };
    vm.runInNewContext(fs.readFileSync(require.resolve('../static/vendor/xterm.min.js'), 'utf8'), xterm);
    const term = new xterm.self.Terminal({ cols:10, rows:4 });
    tab.term = term;
    try {
        packet({ ...shared, cols:10, rows:4, windows_pty:{ backend:'conpty', buildNumber:19041 } });
        await new Promise(resolve => term.write('one\r\ntwo\r\nthree\r\nfour\r\nfive', resolve));
        assert.equal(term.buffer.active.cursorY, 3);
        assert.equal(term.buffer.active.baseY, 1);
        packet({ ...shared, cols:10, rows:8, windows_pty:{ backend:'conpty', buildNumber:19041 } });
        assert.equal(term.buffer.active.cursorY, 3, 'growing ConPTY does not pull scrollback into its screen');
        assert.equal(term.buffer.active.baseY, 1);
        assert.equal(term.options.windowsPty.backend, 'conpty');
        assert.equal(term.options.windowsPty.buildNumber, 19041);
    } finally { term.dispose(); }
});

test('modern ConPTY keeps reflow enabled and missing build metadata falls back safely', () => {
    const { tab, packet } = connectedTab();
    packet({ ...shared, windows_pty:{ backend:'conpty', buildNumber:26100 } });
    assert.equal(tab.term.options.windowsPty?.buildNumber, 26100);
    assert.equal(tab.term.options.windowsMode, false);
    packet({ ...shared, windows_pty:{ backend:'conpty' } });
    assert.equal(tab.term.options.windowsPty?.backend, 'conpty');
    assert.equal(tab.term.options.windowsMode, true);
    packet({ ...shared, windows_pty:null });
    assert.equal(tab.term.options.windowsMode, false);
    assert.equal(tab.term.options.windowsPty?.backend, undefined);
});

test('a smaller participant screen follows the cursor locally unless holding or reading history', () => {
    const { client, tab, packet, render, sent } = connectedTab(true);
    const { container, term } = tab;
    container.clientWidth = 300;
    container.clientHeight = 240;
    packet(shared);
    Object.assign(term.buffer.active, { cursorX:99, cursorY:39 });
    render();
    assert.equal(container.scrollLeft, 500);
    assert.equal(container.scrollTop, 400);
    Object.assign(term.buffer.active, { cursorX:1, cursorY:2 });
    tab.scrollLocked = true;
    client.followSharedCursor(tab);
    render();
    assert.equal(container.scrollTop, 400);
    tab.scrollLocked = false;
    term.buffer.active.baseY = 12;
    client.followSharedCursor(tab);
    render();
    assert.equal(container.scrollTop, 400);
    term.buffer.active.viewportY = 12;
    client.followSharedCursor(tab);
    render();
    assert.equal(container.scrollLeft, 8);
    assert.equal(container.scrollTop, 32);
    assert.deepEqual(sent, []);
    packet(owner);
    render();
    assert.equal(container.scrollLeft, 0);
    assert.equal(container.scrollTop, 0);
});

test('legacy WMC1 keeps exclusive input and WMS1-only connections still fit locally', () => {
    const { client, tab, packet, render, status, take, sent } = connectedTab();
    packet({ controlled:false, cols:110, rows:32 });
    packet();
    assert.match(status.textContent, /Read only/);
    assert.equal(take.textContent, 'Take control');
    assert.equal(client.sendTerminalData(tab, 'blocked'), false);
    assert.equal(client.sendTerminalBinary(tab, 'blocked'), false);
    assert.equal(tab.term.options.disableStdin, true);
    packet({ controlled:true, controller_key:'old' });
    render();
    client.sendTerminalData(tab, 'ok');
    packet({ controlled:false, available:true });
    assert.equal(client.sendTerminalData(tab, 'blocked'), false);
    assert.equal(tab.inputBridge.input.readOnly, true);
    assert.equal(tab.term.textarea.readOnly, true);
    assert.deepEqual(sent, ['\x0190;30', 'ok']);
    const legacy = connectedTab();
    legacy.packet();
    legacy.render();
    assert.equal(legacy.client.sendTerminalData(legacy.tab, 'older'), true);
    assert.deepEqual(legacy.sent, ['\x0190;30', 'older']);
});

test('leaving a shared tab or reconnecting view is local, including for its grid owner', async () => {
    for (const state of [shared, owner, { ...owner, participants:undefined }, null]) {
        const { client, ws, packet, requests, scheduled } = connectedTab();
        if (state) packet(state);
        else { packet(owner); ws.close(); }
        await client.closeTab('one');
        assert.deepEqual(requests, []);
        assert.equal(client.activeTerminal(), null);
        assert.equal(ws.readyState, 3);
        assert.equal(scheduled.size, 0);
    }
});

test('ordinary close checks that the owner is still alone when the request reaches the server', async () => {
    const { client, packet, requests } = connectedTab();
    packet({ ...owner, participants:1 });
    await client.closeTab('one');
    assert.deepEqual(requests, [['DELETE', '/api/shell/sessions/one?controller_key=owner%2Bkey&if_alone=true']]);
    assert.equal(client.activeTerminal(), null);
});

test('a closed PTY keeps its final screen and stops reconnecting, a network loss retries', async () => {
    for (const sessions of [[], [{ id:'one' }], null]) {
        const { client, packet, ws, tab, status, input } = connectedTab();
        packet(shared);
        client.fetch = async url => {
            assert.equal(url, '/api/shell/sessions');
            if (!sessions) throw new Error('offline');
            return { ok:true, json:async () => sessions };
        };
        ws.close();
        await tab.reconnectTimer();
        assert.equal(input.readOnly, true);
        assert.equal(client.activeTerminal(), tab);
        if (sessions?.length === 0) {
            assert.equal(status.textContent, 'Session ended');
            client.connectWS('one');
            assert.equal(tab.ws, ws, 'no new socket for an ended session');
            await client.closeTab('one');
            assert.equal(client.activeTerminal(), null);
        } else {
            assert.notEqual(tab.ws, ws);
            assert.match(status.textContent, /Connecting/);
        }
    }
});

test('leaving while waiting for a reconnect lookup cannot revive the tab', async () => {
    const { client, packet, ws, tab } = connectedTab();
    packet(owner);
    let finish;
    client.fetch = () => new Promise(resolve => { finish = resolve; });
    ws.close();
    const reconnect = tab.reconnectTimer();
    await client.closeTab('one');
    finish({ ok:true, json:async () => [{ id:'one' }] });
    await reconnect;
    assert.equal(tab.ws, ws);
    assert.equal(client.activeTerminal(), null);
});

test('ending a shared session for everyone needs the current owner and explicit confirmation', async () => {
    const { client, packet, requests } = connectedTab();
    let confirms = 0;
    client.window.confirm = message => {
        assert.match(message, /2 connected\nEnd this session for everyone/);
        return ++confirms === 2;
    };
    packet(shared);
    await client.closeTab('one', null, true);
    assert.equal(confirms, 0);
    packet(owner);
    await client.closeTab('one', null, true);
    assert.deepEqual(requests, [], 'cancel keeps the view and process alive');
    await client.closeTab('one', null, true);
    assert.deepEqual(requests, [['DELETE', '/api/shell/sessions/one?controller_key=owner%2Bkey']]);
    assert.equal(client.activeTerminal(), null);
});

test('rapid new-tab taps create one session and restore controls after success', async () => {
    const { client, scheduled, status, createButton } = sessionClient();
    let finish, calls = 0;
    const attached = [];
    client.fetch = () => { calls++; return new Promise(resolve => { finish = resolve; }); };
    client.attachTab = (...args) => attached.push(args);
    const pending = client.createNewTab('user');
    await client.createNewTab('user');
    assert.equal(calls, 1);
    assert.equal(createButton.disabled, true);
    assert.match(status.textContent, /Creating/);
    finish({ ok:true, json:async () => ({ id:'one', type:'user', name:'Shell' }) });
    await pending;
    assert.equal(attached.length, 1);
    assert.equal(createButton.disabled, false);
    assert.equal(status.textContent, '');
    assert.equal(scheduled.size, 0);
});

test('closing a tab suppresses duplicate deletes and keeps failed sessions available to retry', async () => {
    const { client, status } = sessionClient();
    let finish, calls = 0, disposed = 0;
    const tab = {
        sid:'Tiếng Việt / tab', ws:{ readyState:1, close() {} },
        inputBridge:{ dispose() { disposed++; } }, term:{ dispose() {} }, container:{ remove() {} }
    };
    client.__tab = tab;
    vm.runInContext('tabs = {one:__tab}; activeTabId = "one"', client);
    client.fetch = (url, options) => {
        calls++;
        assert.equal(url, '/api/shell/sessions/Ti%E1%BA%BFng%20Vi%E1%BB%87t%20%2F%20tab');
        assert.equal(options.method, 'DELETE');
        return new Promise(resolve => { finish = resolve; });
    };
    const pending = client.closeTab('one');
    await client.closeTab('one');
    assert.equal(calls, 1);
    assert.equal(tab.closing, true);
    assert.match(status.textContent, /Closing/);
    finish({ ok:false, status:503, json:async () => ({ error:'Temporarily unavailable' }) });
    await pending;
    assert.equal(tab.closing, false);
    assert.equal(disposed, 0);
    assert.match(status.textContent, /Temporarily unavailable/);
    // A session removed by another browser is already closed successfully.
    client.fetch = async () => ({ ok:false, status:404 });
    await client.closeTab('one');
    assert.equal(disposed, 1);
    assert.equal(vm.runInContext('Object.keys(tabs).length', client), 0);
});

test('session requests have a deadline and release their timer when aborted', async () => {
    const { client, scheduled } = sessionClient();
    client.fetch = (_, options) => new Promise((_, reject) => {
        options.signal.addEventListener('abort', () => reject(Object.assign(new Error('aborted'), { name:'AbortError' })));
    });
    const pending = client.shellRequest('/api/shell/sessions');
    assert.equal(scheduled.size, 1);
    scheduled.values().next().value();
    await assert.rejects(pending, /timed out/);
    assert.equal(scheduled.size, 0);
});

test('stale sockets and page exit cannot reconnect or write into disposed terminal views', () => {
    const { client, scheduled, events, sockets } = sessionClient();
    let writes = 0;
    const tab = { sid:'one', term:{ cols:80, rows:24 }, inputBridge:{ commit() {} } };
    client.__tab = tab;
    vm.runInContext('tabs = {one:__tab}', client);
    client.writeTerminalOutput = () => writes++;
    client.connectWS('one');
    const staleClose = sockets[0].onclose, staleOutput = sockets[0].onmessage;
    staleClose();
    assert.equal(scheduled.size, 1);
    client.connectWS('one');
    assert.equal(scheduled.size, 0);
    staleClose(); staleOutput({ data:'stale' });
    assert.equal(scheduled.size, 0);
    assert.equal(writes, 0);
    const lastClose = sockets[1].onclose, lastOutput = sockets[1].onmessage;
    events.pagehide.forEach(fn => fn());
    lastClose(); lastOutput({ data:'after page exit' });
    client.connectWS('one');
    assert.equal(writes, 0);
    assert.equal(scheduled.size, 0);
    assert.equal(sockets.length, 2);
});

test('terminal output acknowledges parsed UTF-8 bytes only after negotiated rendering', async () => {
    const { client, events, sockets } = sessionClient();
    const parsed = [];
    const sent = [];
    const tab = { sid:'one', scrollLocked:false,
        term:{ cols:80, rows:24, write(data, complete) { parsed.push({data, complete}); } },
        inputBridge:{ commit() {} } };
    client.__tab = tab;
    vm.runInContext('tabs = {one:__tab}', client);
    client.connectWS('one');
    const socket = sockets[0];
    socket.send = data => sent.push(data);
    socket.onmessage({data:'legacy text'});
    parsed.shift().complete();
    assert.deepEqual(sent, [], 'legacy servers never receive reserved control data');
    client.__hello = event => socket.onmessage(event);
    vm.runInContext('__hello({data:Uint8Array.of(87,77,83,49).buffer})', client);
    assert.equal(parsed.length, 0, 'binary capability marker is not printed');
    socket.onmessage({data:'Tiếng Việt 🎉'});
    assert.deepEqual(sent, [], 'the receive event cannot outrun the xterm parser');
    parsed.shift().complete();
    await new Promise(queueMicrotask);
    assert.deepEqual(sent, ['\x02ack:' + Buffer.byteLength('Tiếng Việt 🎉')]);
    socket.onmessage({data:'already queued'});
    events.pagehide.forEach(fn => fn());
    parsed.shift().complete();
    await new Promise(queueMicrotask);
    assert.equal(sent.length, 1, 'disposed terminal callbacks cannot acknowledge stale sockets');
});

test('terminal binary output never strips WMB1-looking application data and counts split UTF-8 bytes', async () => {
    const { client, sockets } = sessionClient();
    const parsed = [], sent = [];
    const tab = { sid:'one', outputOffset:0, scrollLocked:false,
        term:{ cols:80, rows:24, write(data, complete) { parsed.push({ data, complete }); } },
        inputBridge:{ commit() {} } };
    client.__tab = tab;
    vm.runInContext('tabs = {one:__tab}', client);
    client.connectWS('one');
    const socket = sockets[0];
    socket.send = data => sent.push(data);
    client.__deliver = event => socket.onmessage(event);
    function binary(bytes) {
        client.__bytes = bytes;
        vm.runInContext('__deliver({ data:Uint8Array.from(__bytes).buffer })', client);
    }
    binary(Buffer.from('WMS1'));
    const literal = Buffer.from('WMB1\x01xnot a relay envelope');
    binary(literal);
    assert.equal(parsed[0].data, literal.toString());
    parsed.shift().complete();
    const text = 'WMC1{"this":"is ordinary output"}\r\nWMS1';
    socket.onmessage({ data:text });
    assert.equal(parsed[0].data, text, 'text output cannot masquerade as binary control');
    parsed.shift().complete();
    binary(Uint8Array.of(0xf0, 0x9f));
    assert.equal(parsed[0].data, '');
    parsed.shift().complete();
    binary(Uint8Array.of(0x8e, 0x89));
    assert.equal(parsed[0].data, '🎉');
    parsed.shift().complete();
    await new Promise(queueMicrotask);
    assert.deepEqual(sent, ['\x02ack:' + (literal.length + Buffer.byteLength(text) + 4)]);
    assert.equal(tab.outputOffset, literal.length + Buffer.byteLength(text) + 4);
});

function outputClient(term) {
    const session = sessionClient();
    const { client, sockets } = session;
    const tab = { sid:'one', outputOffset:0, scrollLocked:false, term, inputBridge:{ commit() {} } };
    client.__tab = tab;
    vm.runInContext('tabs = {one:__tab}', client);
    client.connectWS('one');
    const socket = sockets[0], sent = [];
    socket.send = data => sent.push(data);
    client.__hello = event => socket.onmessage(event);
    vm.runInContext('__hello({data:Uint8Array.of(87,77,83,49).buffer})', client);
    return { ...session, tab, socket, sent };
}

test('ACKs aggregate one parser turn but never include still-unparsed output', async () => {
    const parsed = [];
    const { socket, sent } = outputClient({ write(data, complete) { parsed.push(complete); } });
    for (let index = 0; index < 256; index++) socket.onmessage({ data:'Việt 🎉' });
    await new Promise(queueMicrotask);
    assert.deepEqual(sent, [], 'receiving a burst alone cannot acknowledge it');
    for (let index = 0; index < 128; index++) parsed.shift()();
    assert.deepEqual(sent, [], 'callbacks in the same turn do not flood the relay');
    await new Promise(queueMicrotask);
    assert.deepEqual(sent, ['\x02ack:' + 128 * Buffer.byteLength('Việt 🎉')]);
    while (parsed.length) parsed.shift()();
    await new Promise(queueMicrotask);
    assert.deepEqual(sent, Array(2).fill('\x02ack:' + 128 * Buffer.byteLength('Việt 🎉')));
});

test('real xterm parser batches burst ACKs and acknowledges a single short output promptly', async () => {
    const xterm = { self:{}, setTimeout, clearTimeout, performance, console };
    vm.runInNewContext(fs.readFileSync(require.resolve('../static/vendor/xterm.min.js'), 'utf8'), xterm);
    const term = new xterm.self.Terminal();
    const { socket, sent } = outputClient(term);
    const drain = () => new Promise(resolve => term.write('', resolve));
    try {
        for (let index = 0; index < 128; index++) socket.onmessage({ data:'Việt 🎉\r\n' });
        assert.deepEqual(sent, [], 'actual asynchronous parser has not consumed the burst yet');
        await drain();
        // The actual xterm parser can yield under load, but a burst must not
        // generate one relay message for every output fragment.
        assert.ok(sent.length > 0 && sent.length < 16, `${sent.length} ACKs for 128 writes`);
        assert.equal(sent.reduce((bytes, data) => bytes + Number(data.slice(5)), 0),
            128 * Buffer.byteLength('Việt 🎉\r\n'));
        sent.length = 0;
        socket.onmessage({ data:'ready' });
        assert.deepEqual(sent, []);
        await drain();
        assert.deepEqual(sent, ['\x02ack:5'], 'no batch threshold, network RTT or additional timer is required');
    } finally { term.dispose(); }
});

test('queued ACKs and late parser callbacks from a replaced or removed tab cannot leak into its socket', async () => {
    const parsed = [];
    const { client, socket, sockets, sent } = outputClient({ write(data, complete) { parsed.push(complete); } });
    socket.onmessage({ data:'parsed on old connection' });
    socket.onmessage({ data:'still in old parser queue' });
    parsed.shift()();
    client.connectWS('one');
    const nextSocket = sockets[1], nextSent = [];
    nextSocket.send = data => nextSent.push(data);
    client.__hello = event => nextSocket.onmessage(event);
    vm.runInContext('__hello({data:Uint8Array.of(87,77,83,49).buffer})', client);
    parsed.shift()();
    nextSocket.onmessage({ data:'new' });
    parsed.shift()();
    await new Promise(queueMicrotask);
    assert.deepEqual(sent, [], 'old scheduled ACK is discarded');
    assert.deepEqual(nextSent, ['\x02ack:3'], 'only bytes parsed on this connection count');
    nextSocket.onmessage({ data:'removed before ACK flush' });
    parsed.shift()();
    vm.runInContext('tabs = {}', client);
    await new Promise(queueMicrotask);
    assert.deepEqual(nextSent, ['\x02ack:3'], 'tab removal invalidates an already queued ACK');
});

test('navigation follows application cursor mode and encodes modifiers', () => {
    const term = { modes: { applicationCursorKeysMode:true } };
    assert.equal(sandbox.terminalKeySequence(term, 'up'), '\x1bOA');
    assert.equal(sandbox.terminalKeySequence(term, 'home'), '\x1bOH');
    assert.equal(sandbox.terminalKeySequence(term, 'down', {ctrl:true}), '\x1b[1;5B');
    assert.equal(sandbox.terminalKeySequence(term, 'left', {alt:true,shift:true}), '\x1b[1;4D');
    assert.equal(sandbox.terminalKeySequence(term, 'pageup', {ctrl:true}), '\x1b[5;5~');
    term.modes.applicationCursorKeysMode = false;
    assert.equal(sandbox.terminalKeySequence(term, 'up'), '\x1b[A');
    const {input,sent} = bridge({term});
    term.modes.applicationCursorKeysMode = true;
    input.fire('keydown', {key:'ArrowDown'});
    assert.deepEqual(sent, ['\x1bOB']);
});

test('extra navigation commits IME context and clears it before new text', () => {
    const {input,sent,controller} = bridge();
    change(input, 'Việt');
    assert.equal(controller.control('\x1b[A'), true);
    assert.equal(input.value, '');
    change(input, 'mới');
    assert.equal(sent.join(''), 'Việt\x1b[Amới');
    input.fire('compositionstart');
    change(input, 'mới tiếng', 'insertCompositionText', {isComposing:true});
    assert.equal(controller.control('\x1b[A'), false);
    input.fire('compositionend');
    flushTimers();
    assert.equal(sent.join(''), 'Việt\x1b[Amới tiếng');
});

function classes() {
    const values = new Set();
    return {
        add(value) { values.add(value); }, remove(value) { values.delete(value); },
        toggle(value, enabled = !values.has(value)) {
            if (enabled) values.add(value); else values.delete(value);
        }, contains(value) { return values.has(value); }
    };
}
function toolbarClient() {
    const bar = new Input();
    bar.dataset = {};
    bar.style = {};
    bar.offsetHeight = 72;
    bar.querySelectorAll = () => [];
    bar.contains = button => buttons.includes(button);
    const buttons = [];
    const css = {};
    const doc = {
        getElementById:id => id === 'mobileTerminalBar' ? bar : null,
        querySelector:() => ({offsetHeight:60}), querySelectorAll:() => [],
        addEventListener() {}, documentElement:{style:{setProperty:(key,value) => {css[key]=value;}}}
    };
    const context = {
        navigator:{maxTouchPoints:1}, document:doc, TextEncoder, TextDecoder, Uint8Array,
        WebSocket:{OPEN:1}, requestAnimationFrame:() => 1,
        setTimeout, clearTimeout, setInterval, clearInterval,
        window:{addEventListener() {}, matchMedia:() => ({matches:true}),
            visualViewport:{offsetLeft:7,offsetTop:9,width:390,height:480,addEventListener() {}}}
    };
    vm.createContext(context);
    vm.runInContext(script, context);
    const sent = [];
    let focusCount = 0;
    const input = new Input();
    input.blur = () => { focusCount--; doc.activeElement = null; };
    const tab = {term:{modes:{applicationCursorKeysMode:true},textarea:{}},
        inputBridge:{input,control(data) {sent.push(data);return true;},clearContext() {},
            focus() {focusCount++;doc.activeElement=input;}},mobileInputMode:true};
    context.testTab = tab;
    vm.runInContext("tabs.test=testTab;activeTabId='test'", context);
    function button(dataset) {
        const result = {dataset,classList:classes(),setAttribute() {}};
        result.closest = () => result;
        buttons.push(result);
        return result;
    }
    function fire(type, target, fields={}) {
        return bar.fire(type, {target,stopPropagation() {},...fields});
    }
    return {context,bar,css,doc,tab,sent,button,fire,focusCount:() => focusCount};
}

test('all extra-key touch targets preserve keyboard focus and suppress duplicate clicks', () => {
    const client = toolbarClient();
    const up = client.button({terminalKey:'up'});
    client.doc.activeElement = client.tab.inputBridge.input;
    assert(client.fire('pointerdown',up,{pointerId:1,button:0}).defaultPrevented);
    client.fire('pointerup',up);
    client.fire('click',up,{detail:1});
    assert.deepEqual(client.sent,['\x1bOA']);
    assert.equal(client.focusCount(),0);
    assert.equal(client.doc.activeElement,client.tab.inputBridge.input);
    const gap = {closest:() => null};
    assert(client.fire('pointerdown',gap).defaultPrevented);
    assert(client.fire('touchstart',gap).defaultPrevented);
    const ctrl = client.button({terminalAction:'ctrl'});
    client.fire('pointerdown',ctrl);
    assert.equal(client.focusCount(),0);
    client.doc.activeElement = null;
    client.fire('pointerdown',up);
    client.fire('pointercancel',up);
    assert.equal(client.sent.at(-1),'\x1b[1;5A');
    assert.equal(client.doc.activeElement,null);
    const keyboard = client.button({terminalAction:'keyboard'});
    client.fire('pointerdown',keyboard);
    assert.equal(client.focusCount(),1);
    client.fire('pointerdown',keyboard);
    assert.equal(client.focusCount(),0);
});

test('shell and toolbar use the visible viewport after keyboard, zoom and rotation changes', () => {
    const client = toolbarClient();
    client.context.refreshMobileViewport();
    assert.equal(client.css['--shell-viewport-height'],'480px');
    assert.equal(client.css['--shell-navbar-height'],'60px');
    assert.equal(client.css['--shell-bar-height'],'72px');
    assert.equal(client.bar.style.top,'417px');
    assert.equal(client.bar.style.left,'7px');
    assert.equal(client.bar.style.width,'390px');
    Object.assign(client.context.window.visualViewport,{offsetLeft:20,offsetTop:15,width:640,height:270});
    client.context.refreshMobileViewport();
    assert.equal(client.css['--shell-viewport-width'],'640px');
    assert.equal(client.css['--shell-viewport-height'],'270px');
    assert.equal(client.bar.style.top,'213px');
    assert.equal(client.bar.style.left,'20px');
});

test('TUI mouse coordinates and negotiated reports retain exact byte values', () => {
    const term = {cols:100,rows:20,modes:{mouseTrackingMode:'vt200'}};
    const tab = {term,mouseEncoding:'sgr',container:{querySelector:() => ({
        getBoundingClientRect:() => ({left:10,top:20,right:410,bottom:220,width:400,height:200})
    })}};
    const position = sandbox.terminalCellAt(tab,{clientX:212,clientY:71});
    assert.equal(position.x,51);
    assert.equal(position.y,6);
    assert.equal(sandbox.terminalMouseSequence(tab,position,0),'\x1b[<0;51;6M');
    assert.equal(sandbox.terminalMouseSequence(tab,position,0,true),'\x1b[<0;51;6m');
    tab.mouseEncoding = 'legacy';
    const raw = sandbox.terminalMouseSequence(tab,{x:200,y:10},0);
    assert.deepEqual([...raw],[27,91,77,32,232,42]);
    const sent = [];
    tab.ws = {readyState:1,send(data) {sent.push([...data]);}};
    assert.equal(sandbox.sendTerminalBinary(tab,String.fromCharCode(27,91,77,32,232,42)),true);
    assert.deepEqual(sent,[[27,91,77,32,232,42]]);
    term.modes.mouseTrackingMode = 'x10';
    assert.equal(sandbox.terminalMouseSequence(tab,position,0,true),null);
    term.modes.mouseTrackingMode = 'none';
    assert.equal(sandbox.terminalMouseSequence(tab,position,0),null);
    assert.equal(sandbox.terminalCellAt(tab,{clientX:500,clientY:71}),null);
});

test('TUI touch taps report mouse without changing keyboard focus and swipes scroll the app', () => {
    const container = new Input();
    container.querySelector = () => ({getBoundingClientRect:() => ({
        left:0,top:0,right:400,bottom:200,width:400,height:200
    })});
    container.classList = classes();
    const sent = [];
    const controls = [];
    let focusCount = 0;
    const term = {cols:80,rows:20,modes:{mouseTrackingMode:'vt200',applicationCursorKeysMode:true},
        buffer:{active:{type:'alternate'}},parser:{registerCsiHandler() {},registerEscHandler() {}},
        onWriteParsed() {}};
    const tab = {container,term,mouseEncoding:'sgr',ws:{readyState:1,send:data => sent.push(data)},
        mobileInputMode:true,inputBridge:{focus() {focusCount++;},control:data => controls.push(data)}};
    sandbox.setupTerminalTouch(tab);
    const fields = {stopImmediatePropagation() {}};
    function touch(type,x,y) {
        return container.fire(type,{...fields,touches:type === 'touchend' ? [] : [{clientX:x,clientY:y}],
            changedTouches:[{clientX:x,clientY:y}]});
    }
    assert(touch('touchstart',42,35).defaultPrevented);
    assert(touch('touchend',42,35).defaultPrevented);
    assert.deepEqual(sent,['\x1b[<0;9;4M','\x1b[<0;9;4m']);
    assert.equal(focusCount,0);
    sent.length = 0;
    touch('touchstart',42,35);
    touch('touchmove',42,65);
    touch('touchend',42,65);
    assert.equal(sent.length,3);
    assert(sent.every(data => data.startsWith('\x1b[<64;')));
    assert.equal(focusCount,0);
    term.modes.mouseTrackingMode = 'none';
    touch('touchstart',42,35);
    touch('touchmove',42,65);
    touch('touchend',42,65);
    assert.deepEqual(controls,['\x1bOA','\x1bOA','\x1bOA']);
    assert.equal(focusCount,0);
});

test('Hold pins output at bottom across asynchronous writes, user scroll and history eviction', () => {
    const container = new Input();
    const viewport = new Input();
    container.querySelector = () => viewport;
    const buffer = {type:'normal',viewportY:10,baseY:10,cursorY:2};
    const markers = [];
    const pending = [];
    let rendered = '';
    const term = {buffer:{active:buffer},
        registerMarker(offset) {
            const marker = {line:buffer.baseY + buffer.cursorY + offset,isDisposed:false,
                dispose() {this.isDisposed=true;}};
            markers.push(marker);
            return marker;
        },
        scrollToLine(line) {buffer.viewportY=Math.max(0,Math.min(buffer.baseY,line));},
        scrollToBottom() {buffer.viewportY=buffer.baseY;},
        write(data,callback) {
            pending.push(() => {
                rendered += data;
                const atBottom = buffer.viewportY === buffer.baseY;
                buffer.baseY++;
                if (atBottom) buffer.viewportY=buffer.baseY;
                callback();
            });
        }
    };
    const tab = {term,container,scrollLocked:false};
    sandbox.setupTerminalOutput(tab);
    sandbox.setTerminalScrollLock(tab,true);
    for (const data of ['first','second','third']) sandbox.writeTerminalOutput(tab,data);
    assert.equal(rendered,'');
    pending.shift()();
    assert.equal(buffer.viewportY,10);
    pending.shift()();
    assert.equal(buffer.viewportY,10);
    // A user can select a different held position while output is queued.
    buffer.viewportY=5;
    viewport.fire('scroll');
    pending.shift()();
    assert.equal(buffer.viewportY,5);
    assert.equal(rendered,'firstsecondthird');
    // Markers move when old history is trimmed and dispose when evicted.
    const marker = tab.heldScrollMarker;
    marker.line=2;
    sandbox.writeTerminalOutput(tab,'more');
    pending.shift()();
    assert.equal(buffer.viewportY,2);
    marker.isDisposed=true;
    sandbox.writeTerminalOutput(tab,'trimmed');
    pending.shift()();
    assert.equal(buffer.viewportY,0);
    assert.equal(tab.heldScrollMarker.line,0);
    const lastMarker = tab.heldScrollMarker;
    sandbox.setTerminalScrollLock(tab,false);
    assert.equal(lastMarker.isDisposed,true);
    assert.equal(buffer.viewportY,buffer.baseY);
    sandbox.writeTerminalOutput(tab,'unlocked');
    pending.shift()();
    assert.equal(buffer.viewportY,buffer.baseY);
    assert.equal(rendered,'firstsecondthirdmoretrimmedunlocked');
});

});
