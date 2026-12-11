require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const test = require('node:test');

const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
function section(start, end) {
    const from = html.indexOf(start), to = html.indexOf(end, from);
    assert.ok(from >= 0 && to > from, `remote client section exists: ${start}`);
    return html.slice(from, to);
}
function bridge() {
    const timers = [], sent = [];
    const sandbox = vm.createContext({
        setTimeout(fn) { timers.push(fn); return fn; },
        clearTimeout(fn) { const index = timers.indexOf(fn); if (index >= 0) timers.splice(index, 1); }
    });
    vm.runInContext(section('    function createDesktopInputBridge(', '    const desktopInput ='), sandbox);
    const input = {
        value: '', listeners: {},
        addEventListener(type, fn) { (this.listeners[type] ??= []).push(fn); },
        fire(type, fields = {}) {
            const event = { cancelable: true, preventDefault() { this.defaultPrevented = true; }, ...fields };
            for (const fn of this.listeners[type] ?? []) fn(event);
            return event;
        }
    };
    const controller = sandbox.createDesktopInputBridge(input, (action, fields) => sent.push({ action, ...fields }));
    return {
        input, sent, controller,
        change(value, fields = {}) { input.value = value; return input.fire('input', fields); },
        flushTimers() { while (timers.length) timers.shift()(); }
    };
}
function keyEvents(sent) {
    return JSON.parse(JSON.stringify(sent.filter(event => event.action === 'key')));
}

test('mobile input-only typing respects latched Ctrl and Alt without a keyboard keydown', () => {
    const { controller, change, sent } = bridge();
    controller.setSticky('ctrlKey', true);
    controller.setSticky('altKey', true);
    change('c', { inputType: 'insertText', data: 'c' });
    assert.deepEqual(keyEvents(sent), [{ action: 'key', key: 'c', ctrlKey: true, altKey: true, shiftKey: false, metaKey: false }]);
    assert.equal(sent.some(event => event.action === 'text'), false, 'shortcut must reach remote as a key combination');
});

test('mobile beforeinput sends a latched shortcut once and cancels local insertion', () => {
    const { controller, input, sent } = bridge();
    controller.setSticky('ctrlKey', true);
    const event = input.fire('beforeinput', { inputType: 'insertText', data: 'v' });
    assert.equal(event.defaultPrevented, true);
    assert.deepEqual(keyEvents(sent).map(({ key, ctrlKey }) => ({ key, ctrlKey })), [{ key: 'v', ctrlKey: true }]);
    assert.equal(input.value, '');
});

test('virtual Ctrl+Alt+Delete and navigation retain both latched modifiers', () => {
    const { controller, sent } = bridge();
    controller.setSticky('ctrlKey', true);
    controller.setSticky('altKey', true);
    for (const key of ['Delete', 'ArrowLeft', 'ArrowDown', 'ArrowRight', 'ArrowUp']) controller.press(key);
    assert.deepEqual(keyEvents(sent).map(event => event.key), ['Delete', 'ArrowLeft', 'ArrowDown', 'ArrowRight', 'ArrowUp']);
    assert.ok(sent.every(event => event.ctrlKey && event.altKey));
    controller.setSticky('ctrlKey', false);
    controller.setSticky('altKey', false);
    controller.press('Escape');
    assert.equal(sent.at(-1).ctrlKey, false);
    assert.equal(sent.at(-1).altKey, false);
});

test('virtual Ctrl+Backspace sends the modifier even after typing into the IME buffer', () => {
    const { controller, change, sent } = bridge();
    change('abc', { inputType: 'insertText', data: 'abc' });
    sent.length = 0;
    controller.setSticky('ctrlKey', true);
    controller.press('Backspace');
    assert.deepEqual(keyEvents(sent).map(({ key, ctrlKey }) => ({ key, ctrlKey })), [{ key: 'Backspace', ctrlKey: true }]);
});

test('plain Vietnamese and emoji composition remains committed exactly once', () => {
    const { input, change, sent, flushTimers } = bridge();
    input.fire('compositionstart');
    change('Vie', { inputType: 'insertCompositionText', isComposing: true });
    input.fire('compositionend');
    change('Việt 👩🏽‍💻', { inputType: 'insertFromComposition' });
    flushTimers();
    assert.equal(sent.length, 1);
    assert.equal(sent[0].action, 'text');
    assert.equal(sent[0].text, 'Việt 👩🏽‍💻');
});

function keyboardController({ coarse = true, withViewport = true } = {}) {
    let clock = 1000, shows = 0;
    const document = { activeElement: null };
    const target = () => ({
        listeners: {}, attributes: {},
        addEventListener(type, fn) { (this.listeners[type] ??= []).push(fn); },
        fire(type, fields = {}) {
            const event = { preventDefault() {}, stopPropagation() {}, ...fields };
            for (const fn of this.listeners[type] ?? []) fn(event);
        },
        setAttribute(name, value) { this.attributes[name] = String(value); },
        removeAttribute(name) { delete this.attributes[name]; }
    });
    const input = Object.assign(target(), {
        focusCalls: 0, blurCalls: 0,
        focus(options) { this.focusCalls++; this.focusOptions = options; document.activeElement = this; },
        blur() { this.blurCalls++; if (document.activeElement === this) { document.activeElement = null; this.fire('blur'); } }
    });
    const button = target(), viewport = Object.assign(target(), { width: 390, height: 844, scale: 1 });
    const virtualKeyboard = Object.assign(target(), { boundingRect: { height: 0 }, show() { shows++; } });
    const window = { innerWidth: 390, innerHeight: 844, visualViewport: withViewport ? viewport : undefined, matchMedia: () => ({ matches: coarse }) };
    const sandbox = vm.createContext({
        Date: { now: () => clock }, document,
        navigator: { virtualKeyboard }, window
    });
    vm.runInContext(section('    function createRemoteKeyboardController(', '    const keyboardBtn ='), sandbox);
    const controller = sandbox.createRemoteKeyboardController(input, button, withViewport ? viewport : undefined);
    return {
        controller, input, button, document,
        resize(height, width = viewport.width, scale = viewport.scale, layoutHeight) { if (layoutHeight !== undefined) window.innerHeight = layoutHeight; Object.assign(viewport, { height, width, scale }); viewport.fire('resize'); },
        overlay(height) { virtualKeyboard.boundingRect.height = height; virtualKeyboard.fire('geometrychange'); },
        advance(milliseconds) { clock += milliseconds; },
        shows: () => shows
    };
}

test('desktop keyboard button focuses editable input within its gesture and toggles off once', () => {
    const { controller, input, button, document, shows } = keyboardController({ coarse: false });
    button.fire('click');
    assert.equal(controller.isOpen(), true);
    assert.equal(document.activeElement, input);
    assert.equal(input.attributes.readonly, undefined);
    assert.equal(input.focusOptions.preventScroll, true);
    assert.equal(shows(), 1);
    assert.equal(button.attributes['aria-pressed'], 'true');
    button.fire('click');
    assert.equal(controller.isOpen(), false);
    assert.equal(document.activeElement, null);
    assert.equal(input.attributes.readonly, undefined, 'blurring never changes the IME target to readonly');
    assert.equal(button.attributes['aria-pressed'], 'false');
});

test('OS keyboard dismissal resets state even when the textarea retains focus', () => {
    const { controller, input, button, document, resize } = keyboardController();
    button.fire('click'); resize(500);
    assert.equal(controller.isOpen(), true);
    assert.equal(document.activeElement, input);
    resize(844);
    assert.equal(controller.isOpen(), false);
    assert.equal(document.activeElement, null);
    button.fire('click');
    assert.equal(controller.isOpen(), true, 'the next tap reopens instead of consuming a stale close');
    assert.equal(document.activeElement, input);
});

test('retrying a keyboard that did not appear refocuses instead of toggling closed', () => {
    const { controller, input, button, advance } = keyboardController();
    button.fire('click'); advance(1000); button.fire('click');
    assert.equal(controller.isOpen(), true);
    assert.equal(input.focusCalls, 2);
    assert.equal(input.inputMode, 'text');
});

test('touch release opens keyboard without requiring a compatibility click and ignores its duplicate click', () => {
    const { controller, input, button, document, resize } = keyboardController();
    button.fire('pointerdown', { pointerId: 3, pointerType: 'touch', isPrimary: true });
    assert.equal(input.focusCalls, 0, 'touch pointerdown has no transient activation');
    button.fire('pointerup', { pointerId: 3, pointerType: 'touch' });
    assert.equal(document.activeElement, input);
    assert.equal(controller.isOpen(), true);
    button.fire('click');
    assert.equal(input.focusCalls, 1, 'compatibility click does not focus or toggle a second time');
    resize(500);
    button.fire('pointerdown', { pointerId: 4, pointerType: 'touch', isPrimary: true });
    button.fire('pointerup', { pointerId: 4, pointerType: 'touch' });
    button.fire('click');
    assert.equal(controller.isOpen(), false, 'a confirmed keyboard closes exactly once on the next tap');
    assert.equal(document.activeElement, null);
});

test('quick retry refocuses an unconfirmed touch keyboard and cancelled gestures never open it', () => {
    const { controller, input, button, advance } = keyboardController();
    button.fire('pointerdown', { pointerId: 1, pointerType: 'touch' });
    button.fire('pointercancel');
    button.fire('pointerup', { pointerId: 1, pointerType: 'touch' });
    assert.equal(input.focusCalls, 0);
    for (let id = 2; id <= 3; id++) {
        button.fire('pointerdown', { pointerId: id, pointerType: 'touch' });
        button.fire('pointerup', { pointerId: id, pointerType: 'touch' });
        button.fire('click');
        advance(100);
    }
    assert.equal(input.focusCalls, 2);
    assert.equal(controller.isOpen(), true, 'retry before 750ms still asks the OS to show its keyboard');
    assert.equal(input.attributes.readonly, undefined);
});

test('blur clears keyboard state and rotation does not dismiss a requested IME', () => {
    const { controller, input, button, resize } = keyboardController();
    button.fire('click'); resize(500); resize(390, 844);
    assert.equal(controller.isOpen(), true, 'orientation resize is not OS keyboard dismissal');
    input.blur();
    assert.equal(controller.isOpen(), false);
    assert.equal(button.attributes['aria-pressed'], 'false');
    button.fire('click'); assert.equal(controller.isOpen(), true);
});

test('keyboard controller works on desktop browsers without visualViewport', () => {
    const { controller, input, document, button } = keyboardController({ coarse: false, withViewport: false });
    button.fire('click'); assert.equal(document.activeElement, input);
    controller.sync(); button.fire('click');
    assert.equal(controller.isOpen(), false);
});

test('composed shortcut text is committed once with both latched modifiers', () => {
    const { controller, input, change, sent, flushTimers } = bridge();
    controller.setSticky('ctrlKey', true); controller.setSticky('altKey', true);
    input.fire('compositionstart');
    change('a', { inputType: 'insertCompositionText', isComposing: true });
    input.fire('compositionend');
    change('á', { inputType: 'insertFromComposition' });
    flushTimers();
    assert.deepEqual(keyEvents(sent).map(({ key, ctrlKey, altKey }) => ({ key, ctrlKey, altKey })), [{ key: 'á', ctrlKey: true, altKey: true }]);
    assert.equal(sent.length, 1);
});

test('open keyboard still toggles off after rotating the visual and layout viewport', () => {
    const { controller, button, resize, advance } = keyboardController();
    button.fire('click'); resize(500); advance(1000);
    resize(200, 844, 1, 390);
    assert.equal(controller.isOpen(), true);
    button.fire('click');
    assert.equal(controller.isOpen(), false, 'an observed IME remains confirmed across orientation changes');
});

test('overlay keyboard geometry confirms visibility so a later toggle closes it', () => {
    const { controller, button, overlay, advance } = keyboardController();
    button.fire('click'); overlay(300); advance(1000);
    button.fire('click');
    assert.equal(controller.isOpen(), false, 'overlay keyboards do not need a visual viewport shrink to be recognized');
});

test('resetting modifiers clears lost hardware keyup and sticky latches together', () => {
    const { controller, sent } = bridge();
    controller.updateModifier({ key: 'Control', cancelable: true, preventDefault() {} }, true);
    controller.setSticky('altKey', true);
    controller.resetModifiers(); controller.press('ArrowLeft');
    const [key] = keyEvents(sent);
    assert.equal(key.ctrlKey, false);
    assert.equal(key.altKey, false);
    assert.equal(key.shiftKey, false);
    assert.equal(key.metaKey, false);
});

test('sticky Shift applies to mobile printable input without a physical keydown', () => {
    const { controller, change, sent } = bridge();
    controller.setSticky('shiftKey', true);
    change('a', { inputType: 'insertText', data: 'a' });
    assert.deepEqual(keyEvents(sent).map(({ key, shiftKey }) => ({ key, shiftKey })), [{ key: 'a', shiftKey: true }]);
});

test('physical AltGraph text stays text when hardware Ctrl and Alt are held', () => {
    const { controller, change, sent } = bridge();
    const event = fields => ({ cancelable: true, preventDefault() { this.defaultPrevented = true; }, ...fields });
    controller.keydown(event({ key: 'Control' })); controller.keydown(event({ key: 'Alt' }));
    const printable = event({ key: 'q', ctrlKey: true, altKey: true, getModifierState: name => name === 'AltGraph' });
    controller.keydown(printable);
    change('@', { inputType: 'insertText', data: '@' });
    assert.equal(printable.defaultPrevented, undefined);
    assert.deepEqual(JSON.parse(JSON.stringify(sent)), [{ action: 'text', text: '@' }]);
});

});
