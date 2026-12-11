const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const test = require('node:test');

const source = fs.readFileSync(path.join(__dirname, '..', 'static/navigation.js'), 'utf8');
function fixture(current = '/shell', prefix = '', sections = ['/', '/shell', '/app_modules']) {
    const elements = new Map(), listeners = new Map(), themes = [];
    const document = {
        activeElement: null,
        getElementById: name => elements.get(name),
        querySelectorAll: () => links,
        addEventListener: (type, handler) => listeners.set(type, handler),
        documentElement: { classList: { contains: () => false } }
    };
    function element(name) {
        const classes = new Set();
        const item = {
            style: {}, attrs: {}, dataset: {}, handlers: {}, items: [],
            classList: {
                contains: name => classes.has(name),
                toggle(name, value) { if (value) classes.add(name); else classes.delete(name); }
            },
            setAttribute(name, value) { this.attrs[name] = value; },
            focus() { document.activeElement = this; },
            addEventListener(name, handler) { this.handlers[name] = handler; },
            querySelector(selector) { return this.items.find(item => item.close) || null; },
            querySelectorAll() { return this.items; },
            contains(item) { return this.items.includes(item); }
        };
        elements.set(name, item);
        return item;
    }
    const links = sections.map((route, index) => {
        const item = element('link-' + index);
        item.href = 'https://relay.invalid' + prefix + route;
        item.dataset.sectionPath = route;
        return item;
    });
    const drawer = element('side-drawer');
    const brand = element('brand'), close = element('drawer-close'); close.close = true;
    drawer.items = [brand, close, ...links];
    const overlay = element('drawer-overlay'), toggle = element('drawer-toggle');
    const appearance = element('settings-modal');
    const appearanceClose = element('appearance-close'); appearanceClose.close = true;
    const theme = element('theme-button');
    appearance.items = [appearanceClose, theme];
    const window = { WinMNGSettings: { registerTranslations() {}, setTheme: value => themes.push(value) } };
    vm.runInNewContext(source, {
        window, document, URL,
        location: { pathname: prefix + current, href: 'https://relay.invalid' + prefix + current }
    });
    function key(value, shiftKey = false) {
        const event = { key: value, shiftKey, preventDefault() { this.prevented = true; } };
        listeners.get('keydown')(event);
        return event;
    }
    return { document, window, links, drawer, overlay, toggle, appearance, appearanceClose, theme, themes, key, element };
}

test('dynamic navigation highlights nested feature routes under a relay prefix', () => {
    const state = fixture('/app_modules/an%20id/logs', '/winmng/client-id/web');
    assert.equal(state.links[0].attrs['aria-current'], undefined, 'home does not match every nested route');
    assert.equal(state.links[1].attrs['aria-current'], undefined);
    assert.equal(state.links[2].attrs['aria-current'], 'page');
    const adjacent = fixture('/shellfish', '/winmng/client-id/web');
    assert.equal(adjacent.links[1].attrs['aria-current'], undefined, 'partial path segments are not active sections');
});

test('navigation works with a removed section and with an empty feature registry', () => {
    const removed = fixture('/shell', '', ['/', '/app_modules']);
    assert.ok(removed.links.every(link => !link.attrs['aria-current']));
    const empty = fixture('/', '', []);
    empty.window.toggleDrawer();
    assert.equal(empty.drawer.inert, false);
    assert.equal(empty.toggle.attrs['aria-expanded'], 'true');
    empty.key('Escape');
    assert.equal(empty.drawer.inert, true);
    assert.equal(empty.document.activeElement, empty.toggle);
});

test('drawer traps forward and reverse Tab, handles focus escape and restores focus', () => {
    const state = fixture();
    state.window.toggleDrawer();
    assert.equal(state.drawer.attrs['aria-hidden'], 'false');
    assert.equal(state.overlay.classList.contains('show'), true);
    const first = state.drawer.items[0], last = state.drawer.items.at(-1);
    last.focus(); assert.equal(state.key('Tab').prevented, true); assert.equal(state.document.activeElement, first);
    first.focus(); state.key('Tab', true); assert.equal(state.document.activeElement, last);
    state.element('outside').focus(); state.key('Tab'); assert.equal(state.document.activeElement, first);
    assert.equal(state.key('Escape').prevented, true);
    assert.equal(state.drawer.attrs['aria-hidden'], 'true');
    assert.equal(state.toggle.attrs['aria-expanded'], 'false');
    assert.equal(state.document.activeElement, state.toggle);
});

test('appearance dialog traps focus, closes on backdrop and returns focus to its opener', () => {
    const state = fixture();
    const opener = state.element('appearance-opener'); opener.focus();
    state.window.toggleSettingsModal();
    assert.equal(state.appearance.style.display, 'block');
    assert.equal(state.appearance.attrs['aria-hidden'], 'false');
    assert.equal(state.document.activeElement, state.appearanceClose);
    state.theme.focus(); state.key('Tab'); assert.equal(state.document.activeElement, state.appearanceClose);
    state.appearanceClose.focus(); state.key('Tab', true); assert.equal(state.document.activeElement, state.theme);
    state.appearance.handlers.click({ target: state.appearance, currentTarget: state.appearance });
    assert.equal(state.appearance.style.display, 'none');
    assert.equal(state.document.activeElement, opener);
    state.window.toggleTheme(); assert.deepEqual(state.themes, ['dark']);
});
