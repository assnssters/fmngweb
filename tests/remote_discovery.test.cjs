require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
function section(start, end) {
    const from = html.indexOf(start), to = html.indexOf(end, from);
    assert.ok(from >= 0 && to > from, `client section exists: ${start}`);
    return html.slice(from, to);
}
const tick = async () => { for (let i = 0; i < 64; i++) await Promise.resolve(); };
const sourceKey = (source, monitor = 1) => `source:${source}:monitor:${monitor}`;
const display = (source, extra = {}) => ({ source, monitor: 1, label: source, ...extra });
const point = x => ({ x_percent: x, y_percent: 0.5, button: 'left' });

function fixture(saved) {
    const select = {
        options: [], selectedIndex: -1,
        get value() { return this.options[this.selectedIndex]?.value || ''; },
        set value(value) { this.selectedIndex = this.options.findIndex(opt => opt.value === value); },
        replaceChildren(...options) {
            this.options = options;
            this.selectedIndex = options.findIndex(opt => opt.selected);
            if (options.length && this.selectedIndex < 0) this.selectedIndex = 0;
        }
    };
    const fields = {
        'setting-monitor': select, 'setting-resolution': { value: 'auto' },
        'setting-fps': { value: '25' }, 'setting-quality': { value: '70' }, 'setting-scale': { value: '70' },
        'setting-codec': { value: 'jpeg' }, 'setting-encoder': { value: 'auto' }, 'setting-preset': { value: 'auto' },
        'setting-fast-mode': { checked: false }, 'val-fast-mode': {}, 'rdp-codec-status': {},
        'setting-encoder-group': { style: {} }, 'setting-preset-group': { style: {} },
        'setting-view-only': { disabled: false }, 'tool-paste': { checked: false }, 'tool-receive': { checked: false },
        'val-fps': {}, 'val-quality': {}, 'val-scale': {}, 'tool-status': {}
    };
    const profiles = ['low', 'balanced', 'smooth'].map(profile => ({ dataset: { profile }, setAttribute() {} }));
    const sockets = [], listRequests = [], listResponses = [], actions = [], timers = new Map();
    const state = { holdActions: false };
    let stored = saved ? JSON.stringify(saved) : null, nextTimer = 0;
    const loading = { style: {} };
    const sandbox = vm.createContext({
        document: {
            getElementById: id => fields[id], querySelectorAll: () => profiles,
            createElement(tag) {
                assert.equal(tag, 'option');
                return { dataset: {}, selected: false, set innerHTML(_) { throw new Error('unsafe label'); } };
            }
        },
        localStorage: { getItem: () => stored, setItem(key, value) { assert.equal(key, 'rdp_config_v2'); stored = value; } },
        RDP_STORAGE_KEY: 'rdp_config_v2', clipC2S: false, clipS2C: false,
        leavingRemote: false, displayDiscoveryError: '', updateDisplayLabel() {},
        remoteText: key => key, loading, showStreamStatus(key) { loading.textContent = key; },
        location: { protocol: 'https:', host: 'example.test', pathname: '/monitor' },
        canvas: {}, ctx: {}, Image: class {}, ArrayBuffer, Blob, URL, URLSearchParams, AbortController,
        cancelRemoteTouchGesture() {}, startClipS2C() {}, saveRemoteControls: async () => {}, performance: { now: () => 0 },
        lastMoveTime: 0, wheelRemainder: 0, audioActive: false,
        releaseNativePointer() {}, stopRemoteKeyRepeat() {}, resetRemoteModifiers() {}, desktopInput: {reset() {}},
        setTimeout(fn, delay) { const id = ++nextTimer; timers.set(id, { fn, delay }); return id; },
        clearTimeout(id) { timers.delete(id); }, setInterval() {}, clearInterval() {},
        remoteJson(url) {
            listRequests.push(url);
            assert.ok(listResponses.length, 'discovery response supplied');
            return Promise.resolve(listResponses.shift());
        },
        fetch(url, options) {
            assert.equal(url, '/api/monitor/action');
            const request = { data: JSON.parse(options.body) };
            actions.push(request);
            if (state.holdActions) return new Promise(resolve => { request.resolve = () => resolve({ ok: true }); });
            return Promise.resolve({ ok: true });
        },
        WebSocket: class {
            constructor(url) { this.url = url; this.sent = []; this.readyState = 0; sockets.push(this); }
            open() { this.readyState = 1; this.onopen?.(); return this; }
            message(data) { this.onmessage?.({ data: JSON.stringify(data) }); }
            send(data) { this.sent.push(JSON.parse(data)); }
            close() { this.readyState = 3; this.onclose?.(); }
        }
    });
    vm.runInContext(section('    let desktopMonitorPreference =', '    const AUDIO_SR =')
        + section('    function getMonitorIdx()', '    function getCoords(')
        + section('    let monitorListRevision =', '    function createRemoteKeyboardController(')
        + section('    function createDesktopClipboardSync(', '    const clipboardSync =')
        + '\ninitialDiscovery = false; remoteInputEnabled = true; desktopFrameReady = true;', sandbox);
    sandbox.loadRDPConfig();
    return {
        sandbox, fields, select, sockets, listRequests, actions, state, timers,
        saved: () => JSON.parse(stored),
        async discover(data, refresh = false) { listResponses.push(data); return sandbox.populateMonitorList(refresh); },
        async refresh(data, button) { listResponses.push(data); return sandbox.refreshDisplays(button); },
        selectSource(source) { select.value = sourceKey(source); },
        async start() {
            await sandbox.startWebSocketRDP(sandbox.getCurrentCfg());
            const socket = sockets.at(-1).open();
            vm.runInContext('desktopFrameReady = true', sandbox);
            return socket;
        }
    };
}

test('discovery uses opaque source identities, safe labels and legacy Windows entries', async () => {
    const f = fixture();
    const source = 'x11::2/auth:Việt & "<script>🎉';
    await f.discover([
        display('wayland:wayland-0'),
        display(source, { monitor: undefined, label: '<img src=x onerror=alert(1)> · X11 :2' }),
        { monitor: 3, label: 'Windows local' }, { session_id: 8, monitor: 2, label: 'Windows session' }
    ]);
    assert.deepEqual(f.select.options.map(opt => opt.value), [
        sourceKey('wayland:wayland-0'), sourceKey(source), 'local:3', 'session:8:monitor:2'
    ]);
    f.selectSource(source);
    assert.equal(f.sandbox.getCurrentCfg().source, source);
    assert.equal(f.sandbox.getCurrentCfg().monitor, 1, 'source default monitor is independent of its list position');
    assert.equal(f.select.options[1].textContent, '<img src=x onerror=alert(1)> · X11 :2');
    assert.equal(f.select.options[2].dataset.source, '');
    f.select.value = 'session:8:monitor:2';
    const config = f.sandbox.getCurrentCfg();
    assert.deepEqual([config.source, config.monitor, config.session_id], [null, 2, 8]);
});

test('legacy monitor preference migrates to a matching source and exact source selection wins', async () => {
    const f = fixture({ codec: 'jpeg', monitor: 'local:1', monitorKey: 'local:1' });
    await f.discover([display('x11::2', { monitor: 2 }), display('x11::1')]);
    assert.equal(f.select.value, sourceKey('x11::1'));
    f.sandbox.saveRDPConfig();
    assert.equal(f.saved().monitorKey, sourceKey('x11::1'));
    await f.discover([display('wayland:wayland-0'), display('x11::1')]);
    assert.equal(f.select.value, sourceKey('x11::1'), 'matching monitor numbers cannot override an exact source');
});

test('legacy preference matches a source with an omitted monitor independently of list position', async () => {
    for (const monitor of [undefined, null]) {
        const f = fixture({ codec: 'jpeg', monitorKey: 'local:1' });
        await f.discover([display('x11::2', { monitor: 2 }), display('x11::1', { monitor })]);
        assert.equal(f.select.value, sourceKey('x11::1'));
        assert.equal(f.sandbox.getCurrentCfg().monitor, 1);
        f.sandbox.saveRDPConfig();
        assert.equal(f.saved().monitorKey, sourceKey('x11::1'));
    }
});

test('legacy migration pins the discovered source before settings are saved or displays reorder', async () => {
    const f = fixture({ codec: 'jpeg', monitorKey: 'local:1' });
    await f.discover([display('x11::1'), display('x11::2')]);
    assert.equal(f.select.value, sourceKey('x11::1'));
    await f.discover([display('x11::2'), display('x11::1')]);
    assert.equal(f.select.value, sourceKey('x11::1'));
    await f.discover([display('x11::2')]);
    f.sandbox.saveRDPConfig();
    assert.equal(f.saved().monitorKey, sourceKey('x11::1'), 'migration cannot save a temporary fallback');
    await f.discover([display('x11::2'), display('x11::1')]);
    assert.equal(f.select.value, sourceKey('x11::1'));
});

test('temporarily missing sources survive preference saves and return until the user chooses another', async () => {
    const preferred = sourceKey('x11::2');
    const f = fixture({ codec: 'jpeg', monitor: preferred, monitorKey: preferred });
    await f.discover([display('x11::1')]);
    assert.equal(f.select.value, sourceKey('x11::1'));
    f.fields['setting-fps'].value = '40';
    f.sandbox.saveRDPConfig();
    assert.deepEqual([f.saved().monitorKey, f.saved().monitor, f.saved().fps], [preferred, preferred, '40']);
    await f.discover([display('x11::1'), display('x11::2')]);
    assert.equal(f.select.value, preferred, 'restores the saved source even when a fallback is selected');
    await f.discover([]);
    f.sandbox.saveRDPConfig();
    assert.equal(f.saved().monitorKey, preferred, 'an empty rescan cannot discard the source');
    await f.discover([display('x11::1')]);
    await f.sandbox.updateRDPConfig('monitor');
    assert.equal(f.saved().monitorKey, sourceKey('x11::1'), 'explicit monitor change replaces the missing preference');
    await f.discover([display('x11::2'), display('x11::1')]);
    assert.equal(f.select.value, sourceKey('x11::1'));
});

test('automatic discovery uses cache and the refresh button rescans and replaces a different source stream', async () => {
    const f = fixture();
    await f.discover([display('x11::1')]);
    const first = await f.start();
    await f.refresh([display('x11::1')]);
    assert.equal(f.sockets.length, 1, 'ordinary discovery preserves the current connection');
    const button = { disabled: false };
    await f.refresh([display('wayland:wayland-0')], button);
    assert.deepEqual(f.listRequests, ['/api/monitor/list', '/api/monitor/list', '/api/monitor/list?refresh=1']);
    assert.equal(button.disabled, false);
    assert.equal(first.readyState, 3);
    const second = f.sockets.at(-1).open();
    assert.equal(second.sent[0].source, 'wayland:wayland-0');
    assert.equal(second.sent[0].monitor, first.sent[0].monitor);
});

test('video and dedicated input handshakes route to the selected source and preserve legacy wire configs', async () => {
    for (const source of ['x11::2', '']) {
        const f = fixture();
        await f.discover([display(source)]);
        const video = await f.start();
        assert.equal(video.sent[0].source, source || undefined);
        video.message({ type: 'capabilities', input_ws_path: '/ws/rdp/input' });
        const input = f.sockets.at(-1).open();
        assert.match(input.url, /\/ws\/rdp\/input$/);
        assert.equal(input.sent[0].source, source || undefined);
        input.message({ type: 'capabilities', input_ws: true, input_ack: true });
        await f.sandbox.sendAction('text', { text: 'Tiếng Việt 🎉' });
        assert.equal(input.sent[1].data.source, source || undefined);
        assert.equal(input.sent[1].data.text, 'Tiếng Việt 🎉');
        assert.equal(f.actions.length, 0);
        f.fields['setting-quality'].value = '80';
        await f.sandbox.updateRDPConfig('quality');
        assert.equal(video.sent[1].source, source || undefined, 'in-place stream updates retain source');
    }
});

test('input for a new source cannot reuse a socket for the same monitor on another source', async () => {
    const f = fixture();
    await f.discover([display('x11::1'), display('x11::2')]);
    const socket = { readyState: 1, sent: [], send(data) { this.sent.push(JSON.parse(data)); } };
    f.sandbox.configureDesktopInputSocket(socket, f.sandbox.getCurrentCfg());
    f.selectSource('x11::2');
    await f.sandbox.sendAction('text', { text: 'new desktop' });
    assert.equal(socket.sent.length, 0);
    assert.equal(f.actions[0].data.source, 'x11::2');
    f.sandbox.configureDesktopInputSocket(socket, f.sandbox.getCurrentCfg());
    await f.sandbox.sendAction('key', { key: 'Enter' });
    assert.equal(socket.sent[0].data.source, 'x11::2');
});

test('queued pointer moves do not merge across sources and drag release returns to its original source', async () => {
    const f = fixture();
    await f.discover([display('x11::1'), display('x11::2')]);
    f.state.holdActions = true;
    f.sandbox.sendAction('mousemove', point(0.1)); await tick();
    f.sandbox.sendAction('mousemove', point(0.2));
    f.selectSource('x11::2');
    f.sandbox.sendAction('mousemove', point(0.3));
    for (let i = 0; i < 3; i++) {
        assert.ok(f.actions[i], 'one move from each queued target remains');
        f.actions[i].resolve(); await tick();
    }
    assert.deepEqual(f.actions.map(item => [item.data.source, item.data.x_percent]), [
        ['x11::1', 0.1], ['x11::1', 0.2], ['x11::2', 0.3]
    ]);
    f.state.holdActions = false;
    f.selectSource('x11::1');
    await f.sandbox.sendAction('mousedown', point(0.4));
    f.selectSource('x11::2');
    await f.sandbox.sendAction('mouseup', point(0.8));
    assert.equal(f.actions.at(-1).data.source, 'x11::1');
    assert.equal(f.actions.at(-1).data.action, 'mouseup');
});

test('a video disconnect drops queued keyboard and pointer waiters before input HTTP fallback', async () => {
    const f = fixture();
    await f.discover([display('x11::1')]);
    const video = await f.start();
    video.message({ type: 'capabilities', input_ws_path: '/ws/rdp/input' });
    const input = f.sockets.at(-1).open();
    input.message({ type: 'capabilities', input_ws: true, input_ack: true });
    for (let i=0; i<20; i++) f.sandbox.sendAction('text', { text: String(i) });
    await tick();
    f.sandbox.sendAction('click', point(.8));
    assert.equal(input.sent.length, 9, 'handshake plus eight unacknowledged events');
    video.close(); await tick();
    assert.equal(input.readyState, 3);
    await f.sandbox.sendAction('text', { text: 'during reconnect' });
    assert.deepEqual(f.actions, []);
    assert.equal(vm.runInContext('keyboardPending + pointerQueue.length + desktopInputWaiters.length + desktopInputAcks.size', f.sandbox), 0);
    await f.start(); await f.sandbox.sendAction('key', { key: 'Tab' });
    assert.deepEqual(f.actions.map(item => item.data.key), ['Tab']);
});

test('changing displays releases a pending HTTP press on its own display and discards other stale events', async () => {
    const f = fixture();
    await f.discover([display('x11::1'), display('x11::2')]);
    await f.start(); f.state.holdActions = true;
    f.sandbox.sendAction('mousedown', point(.1)); await tick();
    f.sandbox.sendAction('mousemove', point(.2)); f.sandbox.sendAction('key', { key: 'Escape' });
    await tick(); f.selectSource('x11::2'); await f.sandbox.updateRDPConfig('monitor');
    await f.sandbox.sendAction('click', point(.3));
    assert.equal(f.actions.length, 1);
    f.actions[0].resolve(); await tick();
    assert.deepEqual(f.actions.map(item => [item.data.action, item.data.source]), [['mousedown','x11::1'],['mouseup','x11::1']]);
    f.actions[1].resolve(); await tick();
    assert.equal(vm.runInContext('desktopHttpButtons.size + pointerButtons.size + desktopHttpPending', f.sandbox), 0);
    assert.equal(f.actions.length, 2);
});

test('HTTP cleanup tracks identical buttons independently on different sources', async () => {
    const f = fixture();
    for (const source of ['x11::1', 'x11::2'])
        await f.sandbox.sendDesktopAction({ monitor: 1, session_id: null, source, action: 'mousedown', button: 'left' });
    await f.sandbox.releaseDesktopHttpButtons();
    assert.deepEqual(f.actions.slice(2).map(item => [item.data.action, item.data.source]), [
        ['mouseup', 'x11::1'], ['mouseup', 'x11::2']
    ]);
});

test('clipboard reads and writes include opaque source and switching source cancels stale results', async () => {
    const f = fixture(), requests = [], writes = [];
    await f.discover([display('x11::1'), display('wayland:Việt & :2')]);
    const sync = f.sandbox.createDesktopClipboardSync({
        config: f.sandbox.getCurrentCfg, ready: () => true, receive: () => true, send: () => true,
        canWrite: () => true, status() {}, writeText: async text => writes.push(text),
        fetch(url, options) {
            return new Promise(resolve => requests.push({ url, options,
                resolve(text) { resolve({ status: 200, ok: true, json: async () => ({ text }) }); }
            }));
        }
    });
    sync.refresh();
    const [timerId, timer] = [...f.timers].find(([, value]) => value.delay === 1500);
    f.timers.delete(timerId); timer.fn(); await tick();
    assert.equal(new URL(requests[0].url, 'https://example.test').searchParams.get('source'), 'x11::1');
    f.selectSource('wayland:Việt & :2'); sync.refresh();
    assert.equal(requests[0].options.signal.aborted, true);
    requests[0].resolve('stale'); await tick();
    assert.deepEqual(writes, []);
    sync.write('clipboard 🎉'); await tick();
    assert.deepEqual(JSON.parse(requests[1].options.body), {
        monitor: 1, session_id: null, source: 'wayland:Việt & :2', text: 'clipboard 🎉'
    });
    requests[1].resolve(''); await tick(); sync.stop();
});
});
