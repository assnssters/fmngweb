const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const project = path.resolve(__dirname, '..');
const settingsSource = fs.readFileSync(path.join(project, 'static', 'settings.js'), 'utf8');
const settingsHtml = fs.readFileSync(path.join(project, 'src', 'features', 'settings', 'settings.html'), 'utf8');
const pageSource = settingsHtml.match(/<script>([\s\S]*?)<\/script>/)[1];

// Minimal DOM stub: only the handful of nodes and methods the settings page touches.
function environment(initial = {}) {
    const stored = new Map(Object.entries(initial));
    const classes = new Set();
    const nodes = [];
    const byId = new Map();
    const documentHandlers = new Map();
    const windowHandlers = new Map();

    const classList = {
        toggle(name, enabled) { if (enabled) classes.add(name); else classes.delete(name); },
        contains: name => classes.has(name)
    };

    function element(id, attributes = {}, textContent = '') {
        const attrs = new Map(Object.entries(attributes));
        const listeners = new Map();
        const node = {
            id, value: '', textContent, style: {},
            getAttribute: name => (attrs.has(name) ? attrs.get(name) : null),
            setAttribute(name, value) { attrs.set(name, String(value)); },
            matches(selector) {
                if (!selector.startsWith('[') || !selector.endsWith(']')) return false;
                return attrs.has(selector.slice(1, -1));
            },
            addEventListener(type, listener) { listeners.set(type, listener); },
            dispatch(type) { listeners.get(type)?.({ type, target: node }); }
        };
        nodes.push(node);
        if (id) byId.set(id, node);
        return node;
    }

    const label = element('settings-language-label', { 'data-i18n': 'settings.language' }, 'Language');
    element('settings-language-notice').hidden = true;
    element('settings-language');
    element('settings-theme');
    element('settings-terminal-font-size');
    element('settings-terminal-font-value');
    element('settings-terminal-preview');
    element('settings-save-status');
    element('settings-reset');

    const document = {
        documentElement: { lang: 'en', classList },
        body: { classList },
        getElementById: id => byId.get(id) || null,
        querySelectorAll: selector => nodes.filter(node => node.matches(selector)),
        addEventListener(type, listener) { documentHandlers.set('document:' + type, listener); }
    };
    const window = {
        localStorage: {
            getItem: key => (stored.has(key) ? stored.get(key) : null),
            setItem: (key, value) => stored.set(key, value)
        },
        addEventListener(type, listener) {
            if (!windowHandlers.has(type)) windowHandlers.set(type, []);
            windowHandlers.get(type).push(listener);
        },
        dispatchEvent(event) { for (const listener of windowHandlers.get(event.type) || []) listener(event); }
    };

    const context = vm.createContext({
        window, document,
        CustomEvent: class {
            constructor(type, options) { this.type = type; this.detail = options?.detail; }
        }
    });
    vm.runInContext(settingsSource, context);
    vm.runInContext(pageSource, context);
    return {
        api: window.WinMNGSettings, window, document, stored, classes, label,
        element: id => byId.get(id)
    };
}

test('language choice switches the settings page between English and Vietnamese and persists', () => {
    const page = environment();
    const language = page.element('settings-language');
    assert.equal(language.value, 'en');
    assert.equal(page.label.textContent, 'Language');

    language.value = 'vi';
    language.dispatch('change');
    assert.equal(page.api.get().language, 'vi');
    assert.equal(JSON.parse(page.stored.get('winmng.settings')).language, 'vi');
    assert.equal(page.document.documentElement.lang, 'vi');
    assert.equal(page.label.textContent, 'Ngôn ngữ');
    assert.equal(page.element('settings-save-status').textContent, 'Đã lưu tùy chọn.');

    const reloaded = environment(Object.fromEntries(page.stored));
    assert.equal(reloaded.element('settings-language').value, 'vi');
    assert.equal(reloaded.document.documentElement.lang, 'vi');
    reloaded.element('settings-language').value = 'en';
    reloaded.element('settings-language').dispatch('change');
    assert.equal(reloaded.label.textContent, 'Language');
});

test('switching language reveals a reload hint that reset hides again', () => {
    const page = environment();
    const notice = page.element('settings-language-notice');
    assert.equal(notice.hidden, true, 'no hint before the user changes anything');
    page.element('settings-language').value = 'vi';
    page.element('settings-language').dispatch('change');
    assert.equal(notice.hidden, false, 'page scripts only rebuild registered text on load');
    page.element('settings-reset').dispatch('click');
    assert.equal(notice.hidden, true);
});

test('theme choice toggles light and dark classes and persists independently of other preferences', () => {
    const page = environment();
    const theme = page.element('settings-theme');
    assert.equal(page.api.getTheme(), 'light');
    assert.ok(!page.classes.has('dark-theme'));

    theme.value = 'dark';
    theme.dispatch('change');
    assert.equal(page.api.getTheme(), 'dark');
    assert.equal(page.stored.get('theme'), 'dark');
    assert.ok(page.classes.has('dark-theme'));
    assert.equal(page.stored.has('winmng.settings'), false, 'theme is stored under its own key');

    const reloaded = environment(Object.fromEntries(page.stored));
    assert.equal(reloaded.api.getTheme(), 'dark');
    assert.equal(reloaded.element('settings-theme').value, 'dark');
    assert.ok(reloaded.classes.has('dark-theme'));

    reloaded.element('settings-theme').value = 'light';
    reloaded.element('settings-theme').dispatch('change');
    assert.equal(reloaded.api.getTheme(), 'light');
    assert.ok(!reloaded.classes.has('dark-theme'));
    assert.equal(reloaded.stored.get('theme'), 'light');
});

test('terminal font size updates the preview immediately, is bounded and survives a reload', () => {
    const page = environment();
    const font = page.element('settings-terminal-font-size');
    assert.equal(page.element('settings-terminal-font-value').textContent, '14 px');
    assert.equal(page.element('settings-terminal-preview').style.fontSize, '14px');

    font.value = '22';
    font.dispatch('input');
    assert.equal(page.api.get().terminalFontSize, 22);
    assert.equal(page.element('settings-terminal-font-value').textContent, '22 px');
    assert.equal(page.element('settings-terminal-preview').style.fontSize, '22px');
    assert.equal(JSON.parse(page.stored.get('winmng.settings')).terminalFontSize, 22);

    font.value = '99';
    font.dispatch('input');
    assert.equal(page.api.get().terminalFontSize, 32, 'font size is capped at the input maximum');
    assert.equal(page.element('settings-terminal-preview').style.fontSize, '32px');

    const reloaded = environment(Object.fromEntries(page.stored));
    assert.equal(String(reloaded.element('settings-terminal-font-size').value), '32');
    assert.equal(reloaded.element('settings-terminal-font-value').textContent, '32 px');
    assert.equal(reloaded.element('settings-terminal-preview').style.fontSize, '32px');
});

test('subscribe() re-renders the settings page controls and can be unsubscribed', () => {
    const page = environment();
    const seen = [];
    const unsubscribe = page.api.subscribe(value => { seen.push({ ...value }); value.terminalFontSize = -1; });

    page.api.set({ language: 'vi', terminalFontSize: 20 });
    assert.deepEqual(seen, [{ language: 'vi', terminalFontSize: 20 }]);
    assert.equal(page.api.get().terminalFontSize, 20, 'listeners receive an independent copy');
    assert.equal(page.element('settings-language').value, 'vi');
    assert.equal(String(page.element('settings-terminal-font-size').value), '20');
    assert.equal(page.element('settings-terminal-font-value').textContent, '20 px');
    assert.equal(page.element('settings-terminal-preview').style.fontSize, '20px');

    unsubscribe();
    page.api.set({ terminalFontSize: 24 });
    assert.equal(seen.length, 1, 'the removed listener is no longer called');
    assert.equal(page.element('settings-terminal-preview').style.fontSize, '24px', 'the page keeps rendering');
});

test('reset restores default language and font size while keeping the separately stored theme', () => {
    const page = environment({
        'winmng.settings': JSON.stringify({ language: 'vi', terminalFontSize: 26 }),
        theme: 'dark'
    });
    assert.equal(page.element('settings-language').value, 'vi');
    assert.equal(page.api.getTheme(), 'dark');

    page.element('settings-reset').dispatch('click');
    assert.deepEqual({ ...page.api.get() }, { language: 'en', terminalFontSize: 14 });
    assert.equal(page.element('settings-language').value, 'en');
    assert.equal(String(page.element('settings-terminal-font-size').value), '14');
    assert.equal(page.element('settings-terminal-font-value').textContent, '14 px');
    assert.equal(page.element('settings-terminal-preview').style.fontSize, '14px');
    assert.equal(page.element('settings-theme').value, 'dark');
    assert.equal(page.api.getTheme(), 'dark', 'reset only clears interface preferences');
    assert.deepEqual(JSON.parse(page.stored.get('winmng.settings')), { language: 'en', terminalFontSize: 14 });
    assert.equal(page.element('settings-save-status').textContent, 'Preferences saved.');
});

test('translation lookup falls back from Vietnamese to English and finally to the key', () => {
    const page = environment();
    page.api.registerTranslations({
        en: { 'only.english': 'English only' },
        vi: { 'only.vietnamese': 'Chỉ tiếng Việt' }
    });
    page.api.set({ language: 'vi' });
    assert.equal(page.api.t('only.vietnamese'), 'Chỉ tiếng Việt');
    assert.equal(page.api.t('only.english'), 'English only', 'missing Vietnamese entry falls back to English');
    assert.equal(page.api.t('missing.key'), 'missing.key', 'unknown keys are returned unchanged');
    assert.equal(page.api.t('missing.key', 'Fallback text'), 'Fallback text', 'explicit fallback wins over the key');

    page.api.set({ language: 'en' });
    assert.equal(page.api.t('only.vietnamese'), 'only.vietnamese');
});
