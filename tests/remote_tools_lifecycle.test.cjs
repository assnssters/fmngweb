const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '../static/remote-tools.js'), 'utf8');
const tick = () => new Promise(resolve => setImmediate(resolve));

class Element extends EventTarget {
    children = []; dataset = {}; style = {}; classList = { toggle() {} };
    checked = false; textContent = ''; value = '';
    querySelectorAll() { return []; }
    setAttribute(name, value) { this[name] = value; }
    removeAttribute(name) { delete this[name]; }
    append(child) { this.children.push(child); }
    prepend(child) { this.children.unshift(child); }
    get firstElementChild() { return this.children[0]; }
    replaceChildren() { this.children = []; this.textContent = ''; }
    click() { if (!this.disabled) this.dispatchEvent(new Event('click')); }
    change(checked) { this.checked = checked; this.dispatchEvent(new Event('change')); }
}

function fixture(displays = ['A', 'B']) {
    const nodes = new Map(), timers = new Map(), urls = new Map();
    let next = 0;
    function id(name) {
        if (name === 'tool-files') return null;
        if (!nodes.has(name)) nodes.set(name, Object.assign(new Element(), { id: name }));
        return nodes.get(name);
    }
    const tool = name => id('tool-' + name);
    const nav = ['clipboard', 'screens'].map(panel => Object.assign(new Element(), { dataset: { panel } }));
    tool('nav').querySelectorAll = () => nav;
    id('remote-tools-modal').style.display = 'flex';
    const monitors = new Element();
    Object.defineProperty(monitors, 'selectedIndex', { get() { return this.options.findIndex(o => o.value === this.value); } });
    nodes.set('setting-monitor', monitors);
    const f = {
        tool, monitors, timers, urls, reads: [], writes: [], requests: [], locks: [], stops: 0, starts: 0,
        async hide(hidden) {
            document.hidden = hidden; document.dispatchEvent(new Event('visibilitychange')); await tick();
        },
        displays(...keys) {
            monitors.options = keys.map(source => ({ value: source, textContent: 'Display ' + source,
                dataset: { monitorIdx: '1', sessionId: '', source } }));
            if (monitors.selectedIndex < 0) monitors.value = keys[0] || '';
        },
        connect(key) {
            monitors.value = key; context.desktopFrameReady = false; f.tools.closed();
            context.desktopFrameReady = true; f.tools.rendered('jpeg', true);
        },
        async panel(name) { nav.find(b => b.dataset.panel === name).click(); await tick(); },
        tiles() { return tool('grid').children.map(b => [b.textContent, urls.get(b.firstElementChild.src)]); },
        async fire(ms) {
            const matches = [...timers].filter(([, t]) => t.ms === ms);
            assert.equal(matches.length, 1, `expected one ${ms} ms timer`);
            const [[key, timer]] = matches;
            timers.delete(key); timer.fn(); await tick();
        }
    };
    f.displays(...displays);
    const window = new EventTarget(), document = new EventTarget();
    window.createRemoteMedia = ({changed}) => {
        let pip = false;
        f.preview = active => { pip = active; changed(); };
        return { state: () => ({ elapsed: 0, pip }), disconnect() { if (pip) f.preview(false); } };
    };
    Object.assign(document, { hidden: false, hasFocus: () => true, getElementById: id, createElement: () => new Element() });
    const context = {
        window, document, AbortController, Blob, URLSearchParams, performance,
        canvas: new Element(), loading: new Element(), remoteCursor: new Element(), remoteText: key => key, remoteControls: {},
        requestAnimationFrame() { return 1; }, cancelAnimationFrame() {},
        wsConn: { readyState: 1 }, desktopFrameReady: false, remoteInputEnabled: true, leavingRemote: false, audioActive: false,
        clipC2S: false, clipS2C: false, startClipS2C() {}, applyDesktopVolume() {}, updateRDPConfig() {},
        closeDesktopStream() { f.stops++; context.desktopFrameReady = false; f.tools.closed(); },
        getCurrentCfg: () => ({}), startWebSocketRDP() { f.starts++; },
        remoteKeyboard: { close() {} }, scheduleRemoteLayout() {},
        onClipSettingChange() {},
        showRemoteTools(open) { id('remote-tools-modal').style.display = open ? 'flex' : 'none'; f.tools.dialog(open); },
        navigator: { wakeLock: { async request() {
            const lock = new EventTarget(); lock.releases = 0;
            lock.release = async () => { lock.releases++; lock.dispatchEvent(new Event('release')); };
            f.locks.push(lock); await f.pendingLock; return lock;
        } }, clipboard: {
            async writeText(text) { f.clip = text; },
            async readText() { f.reads.push(monitors.value); return f.clip; }
        } },
        clipboardSync: { write(text, live) { f.writes.push([monitors.value, text, live]); } },
        setTimeout(fn, ms) { timers.set(++next, { fn, ms }); return next; },
        clearTimeout(key) { timers.delete(key); }, clearInterval() {},
        async fetch(url, { signal }) {
            const source = new URL(url, 'https://example.test').searchParams.get('source');
            f.requests.push({ source, signal });
            return { ok: true, headers: { get: () => 'image/jpeg' },
                async blob() { await f.pendingBlob; return { source, size: 100 }; } };
        },
        URL: {
            createObjectURL(blob) { const url = 'blob:' + ++next; urls.set(url, blob.source); return url; },
            revokeObjectURL(url) { urls.delete(url); }
        }
    };
    vm.runInNewContext(source, context);
    f.tools = window.createRemoteTools();
    if (monitors.value) f.connect(monitors.value);
    return f;
}

test('closing Picture-in-Picture from a hidden tab respects background pause until foregrounded', async () => {
    const f = fixture(); f.tool('background').change(true); f.preview(true);
    await f.hide(true);
    assert.equal(f.stops, 0, 'the floating preview still needs the video');
    f.preview(false); await tick();
    assert.equal(f.tools.suspended, true);
    assert.equal(f.stops, 1);
    await f.hide(false);
    assert.equal(f.starts, 1); assert.equal(f.tools.suspended, false);
});

test('background pause acquires one wake lock on resume and releases a pending lock after re-hiding', async () => {
    const f = fixture(); f.tool('background').change(true); f.tool('awake').change(true); await tick();
    assert.equal(f.locks.length, 1);
    await f.hide(true); assert.equal(f.locks[0].releases, 1);
    let finish;
    f.pendingLock = new Promise(resolve => { finish = resolve; });
    await f.hide(false); assert.equal(f.locks.length, 2);
    await f.hide(true); finish(); await tick();
    assert.equal(f.locks[1].releases, 1);
    await f.hide(false); assert.equal(f.locks.length, 3);
    assert.equal(f.locks[2].releases, 0);
});

test('session shutdown releases a late wake lock and stops live clipboard and preview timers', async () => {
    const f = fixture();
    let grant, read;
    f.pendingLock = new Promise(resolve => { grant = resolve; });
    f.tool('awake').change(true);
    await f.panel('clipboard');
    f.clip = 'initial'; f.tool('live').change(true); await tick();
    f.clip = new Promise(resolve => { read = resolve; });
    await f.fire(1000);
    f.tool('preview-auto').checked = true; await f.panel('screens');
    assert.equal(f.locks.length, 1);
    assert.equal(f.urls.size, 2);
    assert.equal(f.timers.size, 2, 'pending read deadline and scheduled preview refresh');

    f.tools.shutdown();
    assert.equal(f.tools.live, false);
    assert.equal(f.tool('awake').checked, false);
    assert.equal(f.urls.size + f.timers.size, 0);
    read('changed before logout'); grant(); await tick();
    assert.equal(f.locks[0].releases, 1);
    assert.deepEqual(f.writes, []);
    assert.equal(f.timers.size, 0, 'permission results cannot restart sync');
});

test('copying through Tools before live opt-in does not send existing clipboard text', async () => {
    const f = fixture(); await f.panel('clipboard');
    f.tool('text').value = 'copied through Tools'; f.tool('copy').click(); await tick();
    assert.equal(f.clip, 'copied through Tools');
    f.clip = 'copied while sync was off'; f.tool('live').change(true); await tick();
    assert.deepEqual(f.writes, []);
    f.clip = 'new text 🎉'; await f.fire(1000);
    assert.deepEqual(f.writes, [['A', 'new text 🎉', true]]);
});

test('a pending read on A cannot block B or start a second poll when it settles', async () => {
    const f = fixture(); await f.panel('clipboard');
    let finish;
    f.clip = new Promise(resolve => { finish = resolve; });
    f.tool('live').change(true); await tick();
    assert.deepEqual(f.reads, ['A']);
    f.connect('B');
    assert.equal(f.tools.live, false);
    f.clip = 'B baseline'; f.tool('live').change(true); await tick();
    assert.deepEqual(f.reads, ['A', 'B']);
    f.clip = 'B edit'; await f.fire(1000);
    assert.deepEqual(f.writes, [['B', 'B edit', true]]);
    finish('late A'); await tick(); await f.fire(1000);
    assert.deepEqual(f.writes, [['B', 'B edit', true]]);
    f.tool('live').change(false);
    assert.equal(f.timers.size, 0);
});

test('discovery populates an already open preview grid without requiring auto refresh', async () => {
    const f = fixture([]); await f.panel('screens');
    assert.deepEqual(f.tiles(), []);
    f.displays('A', 'B'); f.tools.displaysChanged(); await tick();
    assert.deepEqual(f.tiles(), [['Display A', 'A'], ['Display B', 'B']]);
});

test('automatic preview refresh keeps labels, images and click targets together after reordering', async () => {
    const f = fixture(); f.tool('preview-auto').checked = true; await f.panel('screens');
    assert.deepEqual(f.tiles(), [['Display A', 'A'], ['Display B', 'B']]);
    // Change the list between polls without a separate discovery notification.
    f.displays('B', 'A'); await f.fire(5000);
    assert.deepEqual(f.tiles(), [['Display B', 'B'], ['Display A', 'A']]);
    f.tool('grid').children[0].click();
    assert.equal(f.monitors.value, 'B');
    assert.equal(f.urls.size + f.timers.size, 0);
});

test('refresh revokes replaced preview URLs and closing discards a late screenshot', async () => {
    const f = fixture(); f.tool('preview-auto').checked = true; await f.panel('screens');
    const old = [...f.urls.keys()];
    assert.equal(old.length, 2);
    await f.fire(5000);
    assert.equal(f.urls.size, 2);
    assert.ok(old.every(url => !f.urls.has(url)));
    let finish;
    f.pendingBlob = new Promise(resolve => { finish = resolve; });
    await f.fire(5000);
    const { signal } = f.requests.at(-1);
    assert.equal(signal.aborted, false);
    f.tool('close').click();
    assert.equal(signal.aborted, true);
    assert.equal(f.urls.size, 0);
    finish(); await tick();
    assert.deepEqual(f.tiles(), []);
    assert.equal(f.urls.size + f.timers.size, 0);
});
