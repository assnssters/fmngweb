const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const test = require('node:test');

// Execute the actual inline client code. The lightweight textarea mock keeps
// these event-order regressions runnable without a DOM package or node_modules.
const html = fs.readFileSync(path.join(__dirname, '..', 'shell.html'), 'utf8');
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
function bridge() {
    const input = new Input();
    const sent = [];
    const controller = sandbox.createTerminalInputBridge(input, data => {
        sent.push(data);
        return true;
    });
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

test('Vietnamese composition suppresses intermediate fragments and final duplicate', () => {
    const { input, sent } = bridge();
    input.fire('compositionstart');
    for (const value of ['t', 'ti', 'tie', 'tiê', 'tiế', 'tiếng']) {
        change(input, value, 'insertCompositionText', { isComposing: true });
    }
    assert.equal(sent.length, 0);
    input.fire('compositionend');
    change(input, 'tiếng', 'insertFromComposition');
    flushTimers();
    assert.equal(sent.join(''), 'tiếng');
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
