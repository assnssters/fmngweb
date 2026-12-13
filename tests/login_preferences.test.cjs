const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const project = path.resolve(__dirname, '..');
const settingsSource = fs.readFileSync(path.join(project, 'static/settings.js'), 'utf8');
const publicSource = fs.readFileSync(path.join(project, 'src/ui/public.js'), 'utf8');

function environment(initial = {}, blocked = false) {
    const stored = new Map(Object.entries(initial));
    const handlers = new Map();
    const classes = new Set();
    const nodes = [];
    const makeNode = (id, attributes = {}) => {
        const attrs = new Map(Object.entries(attributes));
        const listeners = new Map();
        const node = {
            id, value: '', textContent: '',
            getAttribute: name => attrs.get(name) ?? null,
            setAttribute: (name, value) => attrs.set(name, String(value)),
            removeAttribute: name => attrs.delete(name),
            matches: selector => selector.startsWith('[') && attrs.has(selector.slice(1, -1)),
            addEventListener(type, listener) { listeners.set(type, listener); },
            dispatch(type) { listeners.get(type)?.({ type, target: node }); },
            querySelector() { return null; },
            set innerHTML(_) { throw new Error('preferences must use text or attributes'); }
        };
        nodes.push(node);
        return node;
    };
    const language = makeNode('public-language', {
        'aria-label': 'Language', 'data-i18n-aria-label': 'public.language'
    });
    const theme = makeNode('public-theme', {
        'aria-label': 'Switch light or dark theme', 'data-i18n-aria-label': 'public.theme',
        title: 'Switch light or dark theme', 'data-i18n-title': 'public.theme', 'aria-pressed': 'false'
    });
    const password = makeNode('password'); password.value = 'unsent-local-password';
    const confirmation = makeNode('confirm-password'); confirmation.value = password.value;
    const document = {
        documentElement: { lang: 'en', classList: {
            toggle(name, enabled) { if (enabled) classes.add(name); else classes.delete(name); },
            contains: name => classes.has(name)
        } },
        body: { classList: { toggle() {} } },
        getElementById: id => nodes.find(node => node.id === id) || null,
        querySelectorAll: selector => nodes.filter(node => node.matches(selector)),
        addEventListener(type, listener) { handlers.set('document:' + type, listener); }
    };
    const window = {
        history: { length: 1 },
        localStorage: {
            getItem(key) { if (blocked) throw new Error('storage disabled'); return stored.get(key) ?? null; },
            setItem(key, value) { if (blocked) throw new Error('storage disabled'); stored.set(key, value); }
        },
        addEventListener(type, listener) {
            if (!handlers.has(type)) handlers.set(type, []);
            handlers.get(type).push(listener);
        },
        dispatchEvent(event) { for (const listener of handlers.get(event.type) || []) listener(event); }
    };
    const context = vm.createContext({ window, document, CustomEvent: class {
        constructor(type, options) { this.type = type; this.detail = options.detail; }
    } });
    vm.runInContext(settingsSource, context);
    vm.runInContext(publicSource, context);
    return { api: window.WinMNGSettings, window, document, stored, classes, language, theme, password, confirmation };
}

test('login theme control restores saved choice and toggles both ways without losing the form values', () => {
    const state = environment({ theme: 'dark' });
    assert.equal(state.theme.getAttribute('aria-pressed'), 'true');
    assert.ok(state.classes.has('dark-theme'));
    state.theme.dispatch('click');
    assert.equal(state.api.getTheme(), 'light');
    assert.equal(state.stored.get('theme'), 'light');
    assert.equal(state.theme.getAttribute('aria-pressed'), 'false');
    assert.ok(!state.classes.has('dark-theme'));
    state.theme.dispatch('click');
    assert.equal(state.api.getTheme(), 'dark');
    assert.equal(state.theme.getAttribute('aria-pressed'), 'true');
    assert.equal(state.password.value, 'unsent-local-password');
    assert.equal(state.confirmation.value, state.password.value);
    const reloaded = environment(Object.fromEntries(state.stored));
    assert.equal(reloaded.api.getTheme(), 'dark');
    assert.equal(reloaded.theme.getAttribute('aria-pressed'), 'true');
});

test('login theme control follows API and cross-tab changes, including cleared storage', () => {
    const state = environment();
    state.api.setTheme('dark');
    assert.equal(state.theme.getAttribute('aria-pressed'), 'true');
    state.stored.set('theme', 'light');
    state.window.dispatchEvent({ type: 'storage', key: 'theme' });
    assert.equal(state.theme.getAttribute('aria-pressed'), 'false');
    assert.ok(!state.classes.has('dark-theme'));
    state.stored.set('theme', 'dark');
    state.window.dispatchEvent({ type: 'storage', key: 'theme' });
    assert.equal(state.theme.getAttribute('aria-pressed'), 'true');
    state.stored.clear();
    state.window.dispatchEvent({ type: 'storage', key: null });
    assert.equal(state.theme.getAttribute('aria-pressed'), 'false');
    assert.equal(state.api.getTheme(), 'light');
});

test('login language and translated theme labels persist independently of theme and password fields', () => {
    const state = environment({ theme: 'dark' });
    state.language.value = 'vi'; state.language.dispatch('change');
    assert.equal(state.document.documentElement.lang, 'vi');
    assert.equal(state.language.getAttribute('aria-label'), 'Ngôn ngữ');
    assert.equal(state.theme.getAttribute('aria-label'), 'Chuyển chủ đề sáng hoặc tối');
    assert.equal(state.theme.getAttribute('title'), 'Chuyển chủ đề sáng hoặc tối');
    assert.equal(state.api.getTheme(), 'dark');
    const reloaded = environment(Object.fromEntries(state.stored));
    assert.equal(reloaded.language.value, 'vi');
    assert.equal(reloaded.theme.getAttribute('aria-pressed'), 'true');
    state.api.set({ language: 'en' });
    assert.equal(state.language.value, 'en');
    assert.equal(state.theme.getAttribute('aria-label'), 'Switch light or dark theme');
    assert.equal(state.password.value, 'unsent-local-password');
    assert.equal(state.confirmation.value, state.password.value);
    assert.ok(!JSON.stringify([...state.stored]).includes(state.password.value), 'password never enters preference storage');
});

test('login preferences still work when browser storage is unavailable', () => {
    const state = environment({}, true);
    state.theme.dispatch('click');
    assert.equal(state.api.getTheme(), 'dark');
    assert.equal(state.theme.getAttribute('aria-pressed'), 'true');
    state.language.value = 'vi'; state.language.dispatch('change');
    assert.equal(state.api.get().language, 'vi');
    assert.equal(state.theme.getAttribute('aria-label'), 'Chuyển chủ đề sáng hoặc tối');
    assert.equal(state.password.value, 'unsent-local-password');
    assert.equal(state.stored.size, 0);
});
