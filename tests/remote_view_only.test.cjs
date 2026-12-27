require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const tick = async () => { for (let i = 0; i < 128; i++) await Promise.resolve(); };
function section(start, end) {
    const from = html.indexOf(start), to = html.indexOf(end, from);
    assert.ok(from >= 0 && to > from, 'shipped client section exists: ' + start);
    return html.slice(from, to);
}
function fixture() {
    const fields = new Map(), sent = [], requests = [], saves = [], timers = new Map();
    let nextTimer = 0, closed = 0, restarts = 0;
    function element(id) {
        if (!fields.has(id)) {
            const classes = new Set();
            fields.set(id, {
                checked: false, disabled: false, value: '', textContent: '', style: {}, dataset: {},
                classList: { toggle(name, value) { value ? classes.add(name) : classes.delete(name); }, contains: name => classes.has(name) },
                setAttribute(name, value) { this[name] = String(value); },
                removeAttribute(name) { delete this[name]; },
                blur() {}, querySelectorAll() { return []; }
            });
        }
        return fields.get(id);
    }
    element('setting-fps').value = '25';
    element('setting-quality').value = '70';
    element('setting-scale').value = '70';
    element('setting-codec').value = 'jpeg';
    element('setting-encoder').value = 'auto';
    element('setting-preset').value = 'auto';
    const sandbox = vm.createContext({
        AbortController, document: { getElementById: element, querySelectorAll: () => [] }, window: {}, desktopFrameReady: true,
        remoteControls: { backend: 'auto', allow_input: false, fps: 25, quality: 70, scale: 0.7 },
        remoteSave: Promise.resolve(), remoteControlsRevision: 0, remoteText: key => key,
        remoteCursor: element('remote-cursor'), interactionLayer: element('interaction-layer'),
        remoteKeybar: { querySelectorAll: () => [] }, hiddenInput: { value: '', blur() {} },
        nativeButtons: new Map(), nativePointerId: null,
        img: { hasPointerCapture: () => false },
        desktopTouch: { cancel() {} }, desktopInput: { reset() {}, resetModifiers() {} },
        remoteKeyboard: { close() {} }, clipboardSync: { refresh() {} },
        stopRemoteKeyRepeat() {}, resetRemoteModifiers() {}, releaseNativePointer() {}, startClipS2C() {},
        stopDesktopControl() { closed++; }, stopDesktopRenderer: null, wsConn: null,
        getCurrentCfg: () => ({ monitor: 2, session_id: 7 }),
        async startWebSocketRDP() { restarts++; },
        remoteJson(url, options = {}) {
            assert.equal(url, '/api/rdp/settings');
            assert.equal(options.method, 'PUT');
            const patch = JSON.parse(options.body);
            return new Promise((resolve, reject) => saves.push({ patch, resolve, reject }));
        },
        setTimeout(fn) { const id = ++nextTimer; timers.set(id, fn); return id; },
        clearTimeout(id) { timers.delete(id); },
        fetch(url, options) {
            assert.equal(url, '/api/monitor/action');
            sent.push(JSON.parse(options.body));
            return new Promise((resolve, reject) => requests.push(Object.assign(resolve, { reject })));
        }
    });
    vm.runInContext(section('    function getMonitorIdx()', '    function getCoords('), sandbox);
    vm.runInContext(section('    let desktopMonitorPreference =', '    function saveRDPConfig('), sandbox);
    vm.runInContext(section('    function getStreamLimits()', '    function getCurrentCfg(')
        + section('    const streamProfiles =', '    function setStreamProfile('), sandbox);
    vm.runInContext(section('    function applyRemoteControls(', '    let desktopMonitorPreference ='), sandbox);
    return {
        sandbox, element, saves, sent, requests,
        state: () => JSON.parse(vm.runInContext('JSON.stringify({ enabled: remoteInputEnabled, generation: desktopInputGeneration, pointerQueue: pointerQueue.length, held: pointerButtons.size, httpHeld: desktopHttpButtons.size, keyboardPending, keyboardPendingBytes })', sandbox)),
        enable(value) { return sandbox.setRemoteInputEnabled(value); },
        apply(value) { sandbox.applyRemoteControls(value); },
        toggle(checked) { element('setting-view-only').checked = checked; return sandbox.toggleRemoteViewOnly(); },
        send: (...args) => sandbox.sendAction(...args),
        transport: (...args) => sandbox.sendDesktopAction(...args),
        closed: () => closed, restarts: () => restarts,
        connect() {
            const socket = { readyState: 1, wire: [], send(packet) { this.wire.push(JSON.parse(packet)); }, close() { this.readyState = 3; } };
            sandbox.configureDesktopInputSocket(socket, sandbox.getCurrentCfg());
            return socket;
        },
        async finishHttp(response = { ok: true }) { requests.shift()?.(response); await tick(); },
        async failHttp() { requests.shift()?.reject(new Error('Connection lost')); await tick(); }
    };
}

test('View only restores the inverse of existing allow_input settings without rewriting preferences', () => {
    const f = fixture();
    f.apply({ allow_input: false });
    assert.equal(f.element('setting-view-only').checked, true);
    assert.equal(f.state().enabled, false);
    f.apply({ allow_input: true });
    assert.equal(f.element('setting-view-only').checked, false);
    assert.equal(f.state().enabled, true);
    assert.equal(f.saves.length, 0, 'reading old settings never writes config');
});

test('server codec choices restore and save independently of input permission', async () => {
    const f = fixture();
    f.sandbox.applyRemoteControls({ allow_input: false, codec: 'h264', encoder: 'libx264', preset: 'veryfast', fast_mode: true }, true);
    assert.equal(f.element('setting-codec').value, 'h264');
    assert.equal(f.element('setting-encoder').value, 'libx264', 'an explicit optional FFmpeg encoder is preserved');
    assert.equal(f.element('setting-preset').value, 'veryfast');
    assert.equal(f.element('setting-fast-mode').checked, true);
    assert.equal(f.element('setting-encoder-group').style.display, '');
    const saving = f.sandbox.saveRemoteControls(false); await tick();
    assert.deepEqual(f.saves[0].patch, { fps: 25, quality: 70, scale: 0.7, codec: 'h264', encoder: 'libx264', preset: 'veryfast', fast_mode: true });
    f.saves.shift().resolve({ codec: 'h264', encoder: 'libx264', preset: 'veryfast', fast_mode: true });
    await saving;
    assert.equal(f.state().enabled, false, 'saving codec settings never enables remote input');
});

test('another viewer revoking control invalidates pending reads, saves and drag state', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left' }); await tick();
    await f.finishHttp(); await press;
    const saving = f.sandbox.saveRemoteControls(false); await tick();
    let resolveLoad;
    f.sandbox.remoteJson = () => new Promise(resolve => { resolveLoad = resolve; });
    const loading = f.sandbox.loadRemoteControls();
    f.sandbox.remoteInputDisabled();
    f.saves.shift().resolve({ quality: 70, allow_input: true });
    resolveLoad({ allow_input: true }); await Promise.all([saving, loading]);
    assert.equal(f.state().enabled, false);
    assert.equal(f.state().httpHeld, 0);
    assert.equal(f.sandbox.remoteControls.allow_input, false);
    assert.equal(f.element('setting-view-only').checked, true);
    assert.deepEqual(f.sent.map(p => p.action), ['mousedown'], 'server already owns cleanup');
});

test('an unrelated save observes revocation but cannot silently grant control', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    for (const allow_input of [false, true]) {
        const saving = f.sandbox.saveRemoteControls(false); await tick();
        assert.equal('allow_input' in f.saves[0].patch, false);
        f.saves.shift().resolve({ allow_input }); await saving;
        assert.equal(f.state().enabled, false);
        assert.equal(f.sandbox.remoteControls.allow_input, false);
        assert.equal(f.element('setting-view-only').checked, true);
    }
});

test('a grant waiting behind another settings write cannot outlive input revocation', async () => {
    const f = fixture(); f.apply({ allow_input: false });
    const first = f.sandbox.saveRemoteControls(false); await tick();
    const enabling = f.toggle(false); await tick();
    assert.equal(f.saves.length, 1);
    f.sandbox.remoteInputDisabled();
    f.saves.shift().resolve({ allow_input: false }); await first; await tick();
    assert.equal(f.saves.length, 0, 'a revoked pending grant must not reach the manager');
    await enabling;
    assert.equal(f.element('setting-view-only').checked, true);
    assert.equal(f.state().enabled, false);
});

test('403 on HTTP or socket input stops the queue before its next event', async () => {
    for (const transport of ['http', 'socket']) {
        const f = fixture(); f.apply({ allow_input: true });
        const socket = transport === 'socket' && f.connect();
        const send = () => f.transport({action:'text', text:'a', monitor:2, session_id:7});
        if (socket) {
            for (let i = 0; i < 8; i++) await send();
            const waiting = send();
            f.sandbox.acknowledgeDesktopInput({ id:1, status:403, ok:false });
            await waiting;
            assert.equal(socket.wire.length, 8);
            assert.equal(socket.readyState, 3);
            assert.equal(f.sent.length, 0);
        } else {
            const pending = [send(), send()]; await tick();
            await f.finishHttp({ok:false, status:403}); await Promise.all(pending);
            assert.equal(f.sent.length, 1);
        }
        assert.equal(f.state().enabled, false);
        assert.equal(f.element('setting-view-only').checked, true);
    }
});

test('View only blocks keyboard, pointer and direct transport before any server response', async () => {
    const f = fixture();
    for (const [action, fields] of [['text', { text: 'Tiếng Việt 🎉' }], ['key', { key: 'Enter' }], ['click', {}], ['mousemove', {}], ['scroll', { delta: 120 }]])
        await f.send(action, fields);
    await f.transport({ action: 'text', monitor: 2, session_id: 7, text: 'direct' });
    await tick();
    assert.deepEqual(f.sent, []);
    assert.equal(f.state().keyboardPending, 0);
    assert.equal(f.state().pointerQueue, 0);
});

test('turning View only on immediately gates input and saves allow_input false', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const toggled = f.toggle(true); await tick();
    assert.equal(f.state().enabled, false, 'the save round trip cannot leave control enabled');
    assert.equal(f.element('setting-view-only').disabled, true);
    assert.equal(f.saves.length, 1);
    assert.equal(f.saves[0].patch.allow_input, false);
    await f.send('text', { text: 'must not reach host' });
    assert.equal(f.sent.length, 0);
    f.saves.shift().resolve({ allow_input: false });
    await toggled;
    assert.equal(f.element('setting-view-only').disabled, false);
    assert.equal(f.element('setting-view-only').checked, true);
    assert.equal(f.state().enabled, false);
});

test('turning View only off waits for save success before accepting input', async () => {
    const f = fixture(); f.apply({ allow_input: false });
    const toggled = f.toggle(false); await tick();
    assert.equal(f.state().enabled, false);
    assert.equal(f.saves[0].patch.allow_input, true);
    await f.send('key', { key: 'Enter' });
    assert.equal(f.sent.length, 0);
    f.saves.shift().resolve({ allow_input: true }); await toggled;
    assert.equal(f.state().enabled, true);
    assert.equal(f.element('setting-view-only').checked, false);
    const fresh = f.send('text', { text: 'Việt 👩🏽‍💻' }); await tick();
    assert.equal(f.sent[0].text, 'Việt 👩🏽‍💻');
    await f.finishHttp(); await fresh;
});

test('failed View only save restores the last server setting and leaves an actionable error', async () => {
    for (const allowed of [false, true]) {
        const f = fixture(); f.apply({ allow_input: allowed });
        const toggled = Promise.resolve(f.toggle(allowed)).catch(() => {});
        await tick(); f.saves.shift().reject(new Error('Unable to save settings')); await toggled;
        assert.equal(f.element('setting-view-only').disabled, false);
        assert.equal(f.element('setting-view-only').checked, !allowed);
        assert.equal(f.state().enabled, allowed);
        assert.match(f.element('tool-status').textContent, /Unable to save settings/);
    }
});

test('an older settings load cannot undo a newer View only choice', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    let resolveLoad;
    const save = f.sandbox.remoteJson;
    f.sandbox.remoteJson = (url, options = {}) => options.method ? save(url, options) : new Promise(resolve => { resolveLoad = resolve; });
    const loading = f.sandbox.loadRemoteControls();
    const toggled = f.toggle(true); await tick();
    f.saves.shift().resolve({ allow_input: false }); await toggled;
    resolveLoad({ allow_input: true }); await loading;
    assert.equal(f.state().enabled, false);
    assert.equal(f.element('setting-view-only').checked, true);
});

test('a settings refresh cannot re-enable input during the View only save', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const toggled = f.toggle(true); await tick();
    const save = f.sandbox.remoteJson;
    f.sandbox.remoteJson = (url, options = {}) => options.method ? save(url, options) : Promise.resolve({ allow_input: true });
    await f.sandbox.loadRemoteControls();
    assert.equal(f.state().enabled, false);
    assert.equal(f.element('setting-view-only').checked, true);
    f.saves.shift().resolve({ allow_input: false }); await toggled;
});

test('queued HTTP and Unicode keyboard events cannot replay after View only is toggled off again', async () => {
    const f = fixture(); f.enable(true);
    const first = f.transport({ action: 'text', monitor: 2, session_id: 7, text: 'already sent' }); await tick();
    const queued = f.transport({ action: 'click', monitor: 2, session_id: 7 });
    const keyboard = f.send('text', { text: 'stale Việt 🎉' });
    await tick(); assert.equal(f.sent.length, 1);
    f.enable(false); f.enable(true);
    await f.finishHttp(); await Promise.all([first, queued, keyboard]); await tick();
    assert.deepEqual(f.sent.map(value => value.text), ['already sent']);
    assert.equal(f.state().keyboardPending, 0);
    assert.equal(f.state().keyboardPendingBytes, 0);
    const fresh = f.send('text', { text: 'new' }); await tick();
    assert.equal(f.sent.at(-1).text, 'new');
    await f.finishHttp(); await fresh;
});

test('View only discards unsent socket window waiters instead of resuming them through HTTP', async () => {
    const f = fixture(); f.enable(true); const socket = f.connect();
    for (let i = 0; i < 8; i++) await f.transport({ action: 'text', monitor: 2, session_id: 7, text: String(i) });
    assert.equal(socket.wire.length, 8);
    const waiting = f.transport({ action: 'text', monitor: 2, session_id: 7, text: 'stale' });
    f.enable(false); f.enable(true);
    f.sandbox.clearDesktopInputSocket(socket);
    await waiting; await tick();
    assert.equal(socket.wire.length, 8);
    assert.equal(f.sent.length, 0, 'disabled input never falls back to HTTP');
});

test('View only clears accepted drag state and queued pointer actions', async () => {
    const f = fixture(); f.enable(true);
    const press = f.send('mousedown', { x_percent: 0.5, y_percent: 0.5, button: 'left' }); await tick();
    f.send('mousemove', { x_percent: 0.8, y_percent: 0.5 });
    f.send('click', { x_percent: 0.8, y_percent: 0.5 }); await tick();
    assert.equal(f.state().held, 1);
    const released = f.enable(false);
    assert.equal(f.state().held, 0);
    assert.equal(f.state().pointerQueue, 0);
    assert.ok(f.closed() > 0, 'old control connection closes so the server releases held input');
    f.enable(true); await f.finishHttp();
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
    assert.deepEqual([f.sent[1].monitor, f.sent[1].session_id, f.sent[1].button], [2, 7, 'left']);
    assert.equal('x_percent' in f.sent[1] || 'y_percent' in f.sent[1], false, 'cleanup releases in place without jumping to the original press');
    await f.finishHttp(); await Promise.all([press, released]); await tick();
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
});

test('View only sends exactly one cleanup release when an unsent mouseup was already queued', async () => {
    const f = fixture(); f.enable(true);
    const press = f.send('mousedown', { button: 'right', x_percent: 0.3, y_percent: 0.4 }); await tick();
    f.send('mousemove', { button: 'right', x_percent: 0.7, y_percent: 0.4 });
    f.send('mouseup', { button: 'right', x_percent: 0.7, y_percent: 0.4 });
    const released = f.enable(false);
    await f.finishHttp();
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
    assert.equal(f.sent[1].button, 'right');
    await f.finishHttp(); await Promise.all([press, released]); await tick();
    assert.equal(f.sent.length, 2, 'queued ordinary release was cancelled and cleanup released only once');
});

test('View only permission save waits for HTTP drag cleanup while all normal input is gated', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left', x_percent: 0.3, y_percent: 0.4 }); await tick();
    const toggled = f.toggle(true); await tick();
    assert.equal(f.state().enabled, false);
    assert.equal(f.element('setting-view-only').disabled, true);
    assert.equal(f.saves.length, 0, 'server must still allow the cleanup mouseup');
    await f.finishHttp();
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
    assert.equal(f.saves.length, 0, 'persisting disabled input waits for cleanup response');
    await f.send('click', {}); await f.send('text', { text: 'must not run' });
    await f.finishHttp(); await press;
    assert.equal(f.saves.length, 1);
    assert.equal(f.saves[0].patch.allow_input, false);
    f.saves.shift().resolve({ allow_input: false }); await toggled;
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
});

test('a concurrent slider save cannot persist disabled input before HTTP drag cleanup', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left', x_percent: 0.3, y_percent: 0.4 }); await tick();
    const toggled = f.toggle(true);
    f.element('setting-quality').value = '85';
    const sliderSave = f.sandbox.saveRemoteControls(); await tick();
    assert.equal(f.saves.length, 0, 'both saves wait while the accepted press is in flight');
    await f.finishHttp();
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
    assert.equal(f.saves.length, 0, 'slider cannot overtake cleanup mouseup');
    await f.finishHttp(); await press;
    assert.equal(f.saves.length, 1, 'the first save starts after cleanup response');
    assert.equal(f.saves[0].patch.allow_input, false);
    assert.equal(f.saves[0].patch.quality, 85);
    f.saves.shift().resolve({ allow_input: false, quality: 85 }); await sliderSave; await tick();
    assert.equal(f.saves.length, 1, 'toggle save remains serialized after the slider save');
    assert.equal(f.saves[0].patch.allow_input, false);
    f.saves.shift().resolve({ allow_input: false, quality: 85 }); await toggled;
    assert.equal(f.element('setting-view-only').checked, true);
    assert.equal(f.state().enabled, false);
});

test('View only waits for recovery of a failed HTTP mouseup without duplicating it', async () => {
    for (const failure of ['http', 'network']) {
        const f = fixture(); f.apply({ allow_input: true });
        const press = f.send('mousedown', { button: 'left' }); await tick();
        await f.finishHttp(); await press;
        const release = f.send('mouseup', { button: 'left' }); await tick();
        if (failure === 'http') await f.finishHttp({ ok: false, status: 500 });
        else await f.failHttp();
        await release;
        assert.equal(f.state().httpHeld, 1, 'unconfirmed release must retain the accepted press');
        assert.equal(f.sent.length, 3, 'retry starts without another interaction');
        const toggled = f.toggle(true); await tick();
        assert.equal(f.sent.at(-1).action, 'mouseup');
        assert.equal(f.sent.length, 3, 'mode transition waits for the retry');
        assert.equal(f.saves.length, 0);
        await f.finishHttp();
        assert.equal(f.sent.length, 3);
        assert.equal(f.state().httpHeld, 0);
        f.saves.shift().resolve({ allow_input: false }); await toggled;
    }
});

test('a rejected HTTP press needs no release while an unconfirmed press still needs cleanup', async () => {
    for (const failure of ['http', 'network']) {
        const f = fixture(); f.apply({ allow_input: true });
        const press = f.send('mousedown', { button: 'left' }); await tick();
        if (failure === 'http') await f.finishHttp({ ok: false, status: 429 });
        else await f.failHttp();
        await press;
        assert.equal(f.state().httpHeld, failure === 'http' ? 0 : 1);
        const toggled = f.toggle(true); await tick();
        if (failure === 'network') {
            assert.equal(f.saves.length, 0, 'the host may have accepted a press before connection loss');
            assert.equal(f.sent.at(-1).action, 'mouseup');
            await f.finishHttp();
        }
        assert.equal(f.saves.length, 1, 'explicitly rejected press does not block the mode change');
        f.saves.shift().resolve({ allow_input: false }); await toggled;
    }
});

test('repeated reconnects join a single HTTP release batch, including a second button', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    for (const button of ['left', 'right']) {
        const down = f.send('mousedown', { button }); await tick();
        await f.finishHttp(); await down;
    }
    const left = JSON.stringify([2, 7, null, 'left']);
    const release = f.sandbox.releaseDesktopHttpButtons(left); await tick();
    for (let i = 0; i < 1000; i++) assert.equal(f.sandbox.releaseDesktopHttpButtons(), release);
    assert.equal(vm.runInContext('desktopHttpPending', f.sandbox), 1);
    await f.finishHttp(); await f.finishHttp(); await release;
    assert.deepEqual(f.sent.map(p => [p.action, p.button]), [
        ['mousedown','left'], ['mousedown','right'], ['mouseup','left'], ['mouseup','right']
    ]);
    assert.equal(f.state().httpHeld, 0);
    assert.equal(vm.runInContext('desktopHttpPending', f.sandbox), 0);
});

test('a rejected retry before a new drag keeps the earlier unconfirmed HTTP press', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    let action = f.send('mousedown', { button: 'left' }); await tick();
    await f.finishHttp(); await action;
    action = f.send('mouseup', { button: 'left' }); await tick();
    await f.failHttp(); await action;
    for (let retry = 0; retry < 3; retry++) await f.failHttp();
    assert.equal(f.sent.length, 5, 'automatic release retries are bounded');
    action = f.send('mousedown', { button: 'left' }); await tick();
    assert.equal(f.sent.at(-1).action, 'mouseup', 'retry the original release before starting another drag');
    await f.finishHttp({ ok: false, status: 429 }); await action;
    assert.equal(f.state().httpHeld, 1, 'the first accepted press still needs cleanup');
    const toggled = f.toggle(true); await tick();
    assert.equal(f.sent.at(-1).action, 'mouseup');
    assert.equal(f.saves.length, 0);
    await f.finishHttp();
    f.saves.shift().resolve({ allow_input: false }); await toggled;
    assert.equal(f.state().httpHeld, 0);
});

test('a new drag after a lost HTTP release needs its own ID and cannot outlive a mode change', async () => {
    for (const revoke of [false, true]) {
        const f = fixture(); f.apply({ allow_input: true });
        const down = f.send('mousedown', { button: 'left' }); await tick();
        await f.finishHttp(); await down;
        const up = f.send('mouseup', { button: 'left' }); await tick();
        for (let i = 0; i < 4; i++) await f.failHttp();
        await up;
        const next = f.send('mousedown', { button: 'left', x_percent: .7 }); await tick();
        assert.equal(f.sent.at(-1).action, 'mouseup');
        assert.ok(f.sent.every(p => p.drag_id === f.sent[0].drag_id));
        if (revoke) f.sandbox.remoteInputDisabled();
        await f.finishHttp();
        if (revoke) {
            await next;
            assert.equal(f.sent.length, 6, 'no new press after permission was revoked');
            assert.equal(f.state().httpHeld, 0);
            continue;
        }
        assert.equal(f.sent.at(-1).action, 'mousedown');
        assert.notEqual(f.sent.at(-1).drag_id, f.sent[0].drag_id);
        await f.finishHttp(); await next;
        const end = f.send('mouseup', { button: 'left' }); await tick();
        assert.equal(f.sent.at(-1).drag_id, f.sent.at(-2).drag_id);
        await f.finishHttp(); await end;
        assert.equal(f.state().httpHeld, 0);
    }
});

test('a slider save queued just before View only also waits for HTTP cleanup', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left' }); await tick();
    await f.finishHttp(); await press;
    const slider = f.sandbox.saveRemoteControls();
    const toggled = f.toggle(true); await tick();
    assert.equal(f.saves.length, 0);
    await f.finishHttp();
    assert.equal(f.saves.length, 1);
    f.saves.shift().resolve({ allow_input: true }); await slider; await tick();
    assert.equal(f.saves[0].patch.allow_input, false);
    f.saves.shift().resolve({ allow_input: false }); await toggled;
});

test('View only retries transient cleanup failures before saving disabled input', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'right' }); await tick();
    await f.finishHttp(); await press;
    const toggled = f.toggle(true); await tick();
    await f.finishHttp({ ok: false, status: 503 });
    assert.equal(f.saves.length, 0);
    assert.equal(f.state().httpHeld, 1);
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup', 'mouseup']);
    await f.finishHttp();
    f.saves.shift().resolve({ allow_input: false }); await toggled;
    assert.equal(f.state().httpHeld, 0);
});

test('failed cleanup blocks concurrent settings saves and leaves the drag available for retry', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left' }); await tick();
    await f.finishHttp(); await press;
    const toggled = f.toggle(true).catch(error => error);
    const slider = f.sandbox.saveRemoteControls().catch(error => error);
    await tick();
    for (let attempt = 0; attempt < 3; attempt++) await f.failHttp();
    const [toggleError, sliderError] = await Promise.all([toggled, slider]);
    assert.match(toggleError.message, /release remote mouse/);
    assert.match(sliderError.message, /release remote mouse/);
    assert.equal(f.saves.length, 0, 'permission cannot be disabled before releasing the host mouse');
    assert.equal(f.state().httpHeld, 1);
    assert.deepEqual([f.element('setting-view-only').checked, f.element('setting-view-only').disabled, f.state().enabled], [false, false, true]);
    assert.match(f.element('tool-status').textContent, /release remote mouse/);
    const retried = f.toggle(true); await tick(); await f.finishHttp();
    assert.equal(f.saves.length, 1);
    f.saves.shift().resolve({ allow_input: false }); await retried;
    assert.equal(f.state().httpHeld, 0);
});

test('View only does not duplicate a successful HTTP release already in flight', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left' }); await tick();
    await f.finishHttp(); await press;
    const release = f.send('mouseup', { button: 'left' }); await tick();
    const toggled = f.toggle(true); await tick();
    await f.finishHttp(); await release;
    assert.deepEqual(f.sent.map(value => value.action), ['mousedown', 'mouseup']);
    assert.equal(f.state().httpHeld, 0);
    f.saves.shift().resolve({ allow_input: false }); await toggled;
});

test('a failed cleanup cannot poison later saves after a confirmed ordinary release', async () => {
    const f = fixture(); f.apply({ allow_input: true });
    const press = f.send('mousedown', { button: 'left' }); await tick();
    await f.finishHttp(); await press;
    const toggled = f.toggle(true).catch(error => error); await tick();
    for (let attempt = 0; attempt < 3; attempt++) await f.failHttp();
    assert.match((await toggled).message, /release remote mouse/);
    const release = f.transport({ action: 'mouseup', monitor: 2, session_id: 7, button: 'left' }); await tick();
    await f.finishHttp(); await release;
    assert.equal(f.state().httpHeld, 0);
    const slider = f.sandbox.saveRemoteControls(); await tick();
    assert.equal(f.saves.length, 1, 'an old cleanup rejection cannot reject a later settings save');
    f.saves.shift().resolve({ allow_input: true }); await slider;
    const retried = f.toggle(true); await tick();
    assert.equal(f.saves.length, 1);
    f.saves.shift().resolve({ allow_input: false }); await retried;
});

test('resetting the IME after a mode change cancels composed commits and starts a fresh text context', () => {
    const timers = new Map(), sent = [];
    let nextTimer = 0;
    const sandbox = vm.createContext({
        setTimeout(fn) { const id = ++nextTimer; timers.set(id, fn); return id; },
        clearTimeout(id) { timers.delete(id); }
    });
    vm.runInContext(section('    function createDesktopInputBridge(', '    const desktopInput ='), sandbox);
    const input = {
        value: '', listeners: {},
        addEventListener(type, handler) { this.listeners[type] = handler; },
        fire(type, fields = {}) { this.listeners[type]?.({ preventDefault() {}, ...fields }); }
    };
    const bridge = sandbox.createDesktopInputBridge(input, (action, fields) => sent.push({ action, ...fields }));
    input.fire('compositionstart'); input.value = 'Việt';
    input.fire('compositionend');
    assert.equal(timers.size, 1, 'composition scheduled its delayed commit');
    bridge.reset();
    assert.equal(timers.size, 0, 'stale composed text cannot commit after re-enabling');
    assert.equal(input.value, '');
    input.value = 'new 🎉'; input.fire('input', { inputType: 'insertText' });
    assert.deepEqual(sent.map(value => value.text), ['new 🎉']);
    assert.equal(sent.some(value => value.action === 'key'), false, 'new text has no backspaces from the old context');
});
});
