const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '..', 'static', 'settings.js'), 'utf8');

function environment(initial = {}, blocked = false, timers = { setTimeout, clearTimeout }) {
    const stored = new Map(Object.entries(initial));
    const handlers = new Map();
    const classes = new Set();
    const nodes = [];
    const document = {
        documentElement: { lang: 'en', classList: { toggle(name, enabled) { if (enabled) classes.add(name); else classes.delete(name); } } },
        body: { classList: { toggle() {} } },
        querySelectorAll(selector) { return nodes.filter(node => node.matches(selector)); },
        addEventListener(type, listener) { handlers.set(`document:${type}`, listener); }
    };
    const window = {
        localStorage: {
            getItem(key) { if (blocked) throw new Error('storage disabled'); return stored.get(key) ?? null; },
            setItem(key, value) { if (blocked) throw new Error('storage disabled'); stored.set(key, value); }
        },
        addEventListener(type, listener) { handlers.set(type, listener); },
        dispatchEvent(event) { handlers.get(event.type)?.(event); }
    };
    vm.runInNewContext(source, { window, document, AbortController, ...timers, CustomEvent: class {
        constructor(type, options) { this.type = type; this.detail = options.detail; }
    } });
    return { api: window.WinMNGSettings, window, stored, handlers, classes, nodes, document };
}

test('preferences persist and discard removed terminal options without changing language or font', () => {
    const { api, stored } = environment();
    assert.equal(api.get().language, 'en');
    api.set({ language: 'vi', terminalFontSize: 99, terminalScrollback: -20, terminalTouchMouse: false, unknown: 'discard' });
    assert.deepEqual(JSON.parse(stored.get('winmng.settings')), {
        language: 'vi', terminalFontSize: 32
    });
    api.set({ terminalFontSize: '18.4', terminalScrollback: 1000000 });
    assert.equal(api.get().terminalFontSize, 18);
    assert.equal(api.get().terminalScrollback, undefined);
    assert.equal(api.get().language, 'vi');
    assert.equal(api.get().terminalTouchMouse, undefined);
    const copy = api.get();
    copy.language = 'en';
    assert.equal(api.get().language, 'vi');
    const restarted = environment(Object.fromEntries(stored));
    assert.equal(restarted.api.get().terminalFontSize, 18);
    assert.equal(restarted.api.get().language, 'vi');
});

test('malformed or unavailable browser storage leaves safe working defaults', () => {
    for (const raw of ['{broken', 'null', '[]', '{"terminalFontSize":"Infinity","terminalScrollback":false}']) {
        const { api } = environment({ 'winmng.settings': raw });
        assert.equal(api.get().language, 'en');
        assert.equal(api.get().terminalFontSize, 14);
        assert.equal(api.get().terminalScrollback, undefined);
    }
    const { api } = environment({}, true);
    api.set({ terminalFontSize: 20, language: 'vi' });
    assert.equal(api.get().terminalFontSize, 20);
    assert.equal(api.get().language, 'vi');
});

test('saved terminal touch and scrollback overrides cannot disable fixed behavior', () => {
    const { api, stored } = environment({ 'winmng.settings': JSON.stringify({
        language: 'vi', terminalFontSize: 18, terminalScrollback: 0, terminalTouchMouse: false
    }) });
    assert.deepEqual(JSON.parse(JSON.stringify(api.get())), { language: 'vi', terminalFontSize: 18 });
    api.set({ terminalScrollback: 1000000, terminalTouchMouse: false });
    assert.deepEqual(JSON.parse(stored.get('winmng.settings')), { language: 'vi', terminalFontSize: 18 });
});

test('live subscriptions and cross-tab updates deliver independent settings objects', () => {
    const { api, stored, handlers } = environment();
    const seen = [];
    const unsubscribe = api.subscribe(value => { seen.push(value.terminalFontSize); value.terminalFontSize = -1; });
    api.set({ terminalFontSize: 19 });
    assert.equal(api.get().terminalFontSize, 19);
    stored.set('winmng.settings', JSON.stringify({ language: 'vi', terminalFontSize: 21 }));
    handlers.get('storage')({ key: 'winmng.settings' });
    assert.equal(api.get().language, 'vi');
    assert.equal(api.get().terminalFontSize, 21);
    unsubscribe();
    api.set({ terminalFontSize: 22 });
    assert.deepEqual(seen, [19, 21]);
});

test('language changes restore English and assign translations as text and attributes', () => {
    const { api, nodes, document } = environment();
    const attributes = new Map([['data-i18n', 'label'], ['title', 'Original title'], ['data-i18n-title', 'title']]);
    const node = {
        textContent: 'English label',
        matches(selector) { return attributes.has(selector.slice(1, -1)); },
        getAttribute(name) { return attributes.get(name) ?? null; },
        setAttribute(name, value) { attributes.set(name, value); },
        set innerHTML(_) { throw new Error('translations must never assign HTML'); }
    };
    nodes.push(node);
    api.registerTranslations({ vi: { label: '<img src=x onerror=alert(1)>', title: 'Tiêu đề' } });
    api.set({ language: 'vi' });
    assert.equal(document.documentElement.lang, 'vi');
    assert.equal(node.textContent, '<img src=x onerror=alert(1)>');
    assert.equal(attributes.get('title'), 'Tiêu đề');
    api.set({ language: 'en' });
    assert.equal(node.textContent, 'English label');
    assert.equal(attributes.get('title'), 'Original title');
});

test('existing dark theme persists independently of terminal preferences', () => {
    const { api, stored, classes } = environment({ theme: 'dark' });
    assert.equal(api.getTheme(), 'dark');
    assert.ok(classes.has('dark-theme'));
    api.set({ terminalFontSize: 18 });
    assert.equal(stored.get('theme'), 'dark');
    api.setTheme('light');
    assert.ok(!classes.has('dark-theme'));
    assert.equal(stored.get('theme'), 'light');
});

test('server transport settings use authenticated API and never cache certificate paths locally', async () => {
    const { api, window, stored } = environment();
    const requests = [];
    window.fetch = async (url, options) => {
        requests.push({ url, options });
        return { ok: true, json: async () => ({ http: { protocol: 'https', cert_path: 'tls/cert.pem', key_path: 'tls/key.pem' }, restart_required: true }) };
    };
    assert.equal((await api.loadServerSettings()).http.protocol, 'https');
    await api.saveServerSettings({ protocol: 'https', cert_path: 'tls/cert.pem', key_path: 'tls/key.pem', token: 'never-send' });
    assert.equal(requests[0].url, '/api/server/settings');
    assert.equal(requests[1].options.credentials, 'same-origin');
    assert.deepEqual(JSON.parse(requests[1].options.body), { http: { protocol: 'https', cert_path: 'tls/cert.pem', key_path: 'tls/key.pem' } });
    assert.ok(!JSON.stringify([...stored]).includes('key.pem'));
    window.fetch = async () => ({ ok: false, json: async () => ({ error: 'Invalid TLS certificate' }) });
    await assert.rejects(api.saveServerSettings({ protocol: 'https' }), /Invalid TLS certificate/);
});

test('automatic capture ignores legacy backend preferences and never sends or persists a browser backend', async () => {
    const { api, window, stored } = environment({ 'winmng.remoteDesktop': JSON.stringify({ backend: 'wayland', quality: 84 }) });
    const requests = [];
    window.fetch = async (url, options) => {
        requests.push({ url, options });
        return { ok: true, json: async () => ({ backend: options.method === 'PUT' ? 'gpu' : 'x11',
            default_xstartup: 'my-wayland-command', fps: 30, quality: 80, scale: 0.8, allow_input: true }) };
    };
    assert.equal(api.getRemoteDesktop().backend, 'auto');
    assert.equal(api.getRemoteDesktop().quality, 84, 'legacy preferences retain capture quality');
    assert.equal((await api.loadRemoteDesktop()).backend, 'auto');
    assert.equal(api.getRemoteDesktop().backend, 'auto', 'provider selection belongs to the server');
    assert.equal((await api.saveRemoteDesktop({ backend: 'gpu', quality: 90, unknown: 'discard' })).backend, 'auto');
    assert.equal(requests[1].url, '/api/rdp/settings');
    assert.equal(requests[1].options.credentials, 'same-origin');
    assert.deepEqual(JSON.parse(requests[1].options.body), { quality: 90 });
    assert.equal(Object.hasOwn(JSON.parse(stored.get('winmng.remoteDesktop')), 'backend'), false);
    const restarted = environment(Object.fromEntries(stored));
    assert.equal(restarted.api.getRemoteDesktop().backend, 'auto');
    assert.equal(restarted.api.getRemoteDesktop().default_xstartup, undefined);
    for (const backend of ['auto', 'x11', 'wayland', 'gpu', 'windows']) {
        assert.equal(api.setRemoteDesktop({ backend }).backend, 'auto');
    }
    assert.equal(api.setRemoteDesktop({ backend: 'unsupported' }).backend, 'auto');
    assert.equal(api.setRemoteDesktop({ backend: null }).backend, 'auto');
});

test('late Remote settings cannot overwrite a newer View only save or the next page load', async () => {
    const { api, window, stored } = environment();
    let finish;
    window.fetch = async (_, options) => ({ ok:true, json:() => options.method === 'PUT'
        ? { allow_input:false, fps:120 } : new Promise(resolve => { finish = resolve; }) });
    const loading = api.loadRemoteDesktop();
    await api.saveRemoteDesktop({ allow_input:false, fps:120 });
    finish({ allow_input:true, fps:25 });
    assert.equal((await loading).allow_input, false);
    const restored = environment(Object.fromEntries(stored)).api.getRemoteDesktop();
    assert.equal(restored.allow_input, false);
    assert.equal(restored.fps, 120);
});

test('a stuck Remote save releases the settings queue and keeps the last confirmed choice', async () => {
    const timers = new Set();
    const { api, window } = environment({}, false, {
        setTimeout(fn) { timers.add(fn); return fn; }, clearTimeout(fn) { timers.delete(fn); }
    });
    api.set({ language: 'vi' });
    window.fetch = (_, { signal }) => new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)));
    const save = api.saveRemoteDesktop({ allow_input: true });
    for (const expire of timers) expire();
    await assert.rejects(save, /Hãy thử lại/);
    assert.equal(timers.size, 0);
    assert.equal(api.getRemoteDesktop().allow_input, false);
    window.fetch = async () => ({ ok: true, json: async () => ({ allow_input: true }) });
    assert.equal((await api.saveRemoteDesktop({ allow_input: true })).allow_input, true);
    assert.equal(timers.size, 0);
});

test('obsolete virtual desktop startup values never enter capture settings API patches', async () => {
    const saved = { backend: 'wayland', default_xstartup: 'keep-user-configuration-on-server',
        fps: 30, quality: 80, scale: 0.8, allow_input: true };
    const { api, window, stored } = environment({ 'winmng.remoteDesktop': JSON.stringify(saved) });
    assert.equal(api.getRemoteDesktop().backend, 'auto', 'obsolete browser choices cannot force a capture provider');
    assert.equal(api.getRemoteDesktop().default_xstartup, undefined);
    const requests = [];
    window.fetch = async (url, options) => {
        requests.push({ url, options });
        return { ok: true, json: async () => ({ ...saved, backend: 'x11' }) };
    };
    const loaded = await api.loadRemoteDesktop();
    assert.equal(loaded.backend, 'auto');
    assert.equal(loaded.default_xstartup, undefined, 'legacy server fields are ignored by the client');
    await api.saveRemoteDesktop({ backend: 'gpu', quality: 85, default_xstartup: 'do-not-send' });
    assert.deepEqual(JSON.parse(requests[1].options.body), { quality: 85 }, 'quality update cannot rewrite legacy provider or startup config');
    assert.equal(Object.hasOwn(JSON.parse(stored.get('winmng.remoteDesktop')), 'backend'), false);
    assert.equal(JSON.parse(stored.get('winmng.remoteDesktop')).default_xstartup, undefined);
});
