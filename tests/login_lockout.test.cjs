const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const project = path.resolve(__dirname, '..');
const settingsSource = fs.readFileSync(path.join(project, 'static/settings.js'), 'utf8');
const publicSource = fs.readFileSync(path.join(project, 'src/ui/public.js'), 'utf8');
const loginHtml = fs.readFileSync(path.join(project, 'src/ui/login.html'), 'utf8');
const relayHtml = fs.readFileSync(path.join(project, 'src/ui/relay_admin.html'), 'utf8');
const relaySource = relayHtml.match(/<script>([\s\S]*?)<\/script>/)[1];
const lockedMessage = 'Too many incorrect passwords. Try again when the countdown ends.';
const tick = () => new Promise(resolve => setImmediate(resolve));
const response = (body, status = 200, headers = {}) => ({
    ok: status < 400, status, json: async () => body,
    headers: { get: name => Object.entries(headers).find(([key]) => key.toLowerCase() === name.toLowerCase())?.[1] ?? null }
});
const deferred = () => {
    let resolve;
    const promise = new Promise(done => { resolve = done; });
    return { promise, resolve };
};

function environment(kind, options = {}) {
    const nodes = new Map(), allNodes = [], events = new Map(), stored = new Map(), timers = new Map(), requests = [];
    let monotonic = 10000, wall = 1700000000000, nextTimer = 0;
    const listeners = (type, listener) => {
        if (!events.has(type)) events.set(type, []);
        events.get(type).push(listener);
    };
    const classList = () => {
        const values = new Set();
        return {
            add: value => values.add(value), remove: value => values.delete(value), contains: value => values.has(value),
            toggle(value, enabled = !values.has(value)) { if (enabled) values.add(value); else values.delete(value); }
        };
    };
    class Element {
        constructor(id = '', attributes = {}) {
            this.id = id;
            this.attributes = new Map(Object.entries(attributes));
            this.handlers = new Map();
            this.classList = classList();
            this.dataset = {};
            this.style = {};
            this.children = [];
            this.value = '';
            this.disabled = false;
            this.hidden = false;
            this._text = '';
            allNodes.push(this);
            if (id) nodes.set(id, this);
        }
        get textContent() { return this._text + this.children.map(child => child.textContent).join(''); }
        set textContent(value) { this._text = String(value); this.children = []; }
        set innerHTML(_) { throw new Error('Sign-in messages must never use HTML.'); }
        getAttribute(name) { return this.attributes.get(name) ?? null; }
        setAttribute(name, value) { this.attributes.set(name, String(value)); }
        removeAttribute(name) { this.attributes.delete(name); }
        matches(selector) {
            if (selector.startsWith('.')) return this.classList.contains(selector.slice(1));
            const match = selector.match(/^\[([^=\]]+)(?:=([^\]]+))?\]$/);
            return !!match && (match[2] ? this.getAttribute(match[1]) === match[2] : this.attributes.has(match[1]));
        }
        addEventListener(type, listener) {
            if (!this.handlers.has(type)) this.handlers.set(type, []);
            this.handlers.get(type).push(listener);
        }
        emit(type) {
            const event = { type, target: this, currentTarget: this, defaultPrevented: false,
                preventDefault() { this.defaultPrevented = true; } };
            event.completion = Promise.all((this.handlers.get(type) || []).map(listener => listener(event)));
            return event;
        }
        append(...children) { this.children.push(...children); }
        replaceChildren(...children) { this._text = ''; this.children = children; }
        querySelectorAll(selector) { return this.children.filter(child => child.matches(selector)); }
        querySelector() { return null; }
        focus() { document.activeElement = this; }
        submit() { throw new Error('Lock expiry must not submit the password automatically.'); }
        requestSubmit() { this.submit(); }
    }
    const element = (id, attributes) => new Element(id, attributes);
    const form = element('login-form', { 'data-retry-after': String(options.retryAfter || 0) });
    if (kind === 'manager') {
        element('login-submit', { 'data-i18n': 'Sign in' }).textContent = 'Sign in';
        element('password').value = 'local-unsent-password';
        element('login-progress').hidden = true;
        element('login-lockout').hidden = !options.retryAfter;
        element('public-language');
        element('public-theme');
        if (options.retryAfter) element('login-error', { 'data-i18n': lockedMessage }).textContent = lockedMessage;
    } else {
        for (const id of ['login-panel', 'admin-panel', 'login-notice', 'settings-form', 'settings-notice', 'protocol',
            'cert', 'key', 'save', 'machine-rows', 'machine-summary', 'machine-filter', 'relay-address', 'relay-detected',
            'relay-address-note', 'setup-host', 'cmd-ip-port', 'cmd-ip-only', 'setup-notice', 'relay-login-submit',
            'relay-login-lockout', 'admin-password', 'refresh-machines', 'logout']) element(id);
        nodes.get('admin-panel').classList.add('hidden');
        nodes.get('relay-login-lockout').hidden = true;
        nodes.get('admin-password').value = 'local-unsent-password';
    }
    const document = {
        documentElement: { lang: 'en', classList: classList() }, body: element('body'),
        getElementById: id => nodes.get(id) || null,
        querySelectorAll: selector => allNodes.filter(node => node.matches(selector)),
        addEventListener: (type, listener) => listeners('document:' + type, listener),
        createElement: () => new Element(), createDocumentFragment: () => new Element(),
        createTextNode: text => { const node = new Element(); node.textContent = text; return node; }
    };
    const storage = {
        getItem: key => stored.get(key) ?? null,
        setItem: (key, value) => stored.set(key, value), removeItem: key => stored.delete(key)
    };
    const fetcher = async (url, init) => {
        requests.push({ url, init });
        return options.fetch ? options.fetch(url, init) : response({ error: 'Not authenticated' }, 401);
    };
    const window = {
        history: { length: 1 }, localStorage: storage, fetch: fetcher,
        addEventListener: listeners,
        dispatchEvent(event) { for (const listener of events.get(event.type) || []) listener(event); }
    };
    if (options.performance !== false) window.performance = { now: () => monotonic };
    const context = vm.createContext({
        window, document, fetch: fetcher, addEventListener: listeners, localStorage: storage,
        location: { origin: 'https://relay.invalid' }, navigator: {},
        Date: class extends Date { static now() { return wall; } },
        CustomEvent: class { constructor(type, init) { this.type = type; this.detail = init?.detail; } },
        setTimeout(fn, delay) { timers.set(++nextTimer, { fn, at: monotonic + delay }); return nextTimer; },
        clearTimeout: id => timers.delete(id)
    });
    vm.runInContext(settingsSource, context);
    vm.runInContext(publicSource, context);
    if (kind === 'relay') vm.runInContext(relaySource, context);
    const advance = ms => {
        monotonic += ms;
        wall += ms;
        for (const [id, timer] of [...timers]) {
            if (timer.at <= monotonic && timers.delete(id)) timer.fn();
        }
    };
    return {
        nodes, form, stored, timers, requests, context, window, advance, ready: tick(),
        button: nodes.get(kind === 'manager' ? 'login-submit' : 'relay-login-submit'),
        status: nodes.get(kind === 'manager' ? 'login-lockout' : 'relay-login-lockout'),
        api: window.WinMNGSettings,
        submit: () => form.emit('submit'),
        page: type => window.dispatchEvent({ type, persisted: true }),
        jumpWallClock(ms) { wall += ms; },
        loginRequests: () => requests.filter(request => request.url === '/api/admin/login')
    };
}

test('login templates render a server-disabled submit and accessible countdown, sharing the relay helper', () => {
    assert.match(loginHtml, /retry_after\|default\(0\)/);
    assert.match(loginHtml, /data-retry-after="{{ login_retry_after }}"/);
    assert.match(loginHtml, /id="login-submit"[^\n]*if login_retry_after > 0 %} disabled/);
    assert.match(loginHtml, /id="login-lockout"[^\n]*role="status"[^\n]*aria-live="polite"/);
    assert.match(relayHtml, /src="\/static\/public\.js"/);
    assert.match(relayHtml, /id="relay-login-submit"[^\n]*aria-describedby="relay-login-lockout"/);
    assert.match(relayHtml, /id="relay-login-lockout"[^\n]*role="status"/);
});

test('manager countdown stays locked at 119 seconds, enables at 120 and never auto-submits', () => {
    const f = environment('manager', { retryAfter: 120 });
    assert.equal(f.button.disabled, true);
    assert.equal(f.status.textContent, 'Try again in 120 seconds.');
    assert.equal(f.submit().defaultPrevented, true);
    assert.equal(f.nodes.get('login-progress').hidden, true);
    assert.equal(f.form.getAttribute('aria-busy'), null);
    f.advance(1000);
    assert.equal(f.status.textContent, 'Try again in 119 seconds.');
    f.advance(118000);
    assert.equal(f.button.disabled, true);
    assert.equal(f.status.textContent, 'Try again in 1 second.');
    assert.equal(f.submit().defaultPrevented, true);
    f.advance(999);
    assert.equal(f.button.disabled, true);
    f.advance(1);
    assert.equal(f.button.disabled, false);
    assert.equal(f.status.textContent, 'You can try again now.');
    assert.equal(f.timers.size, 0);
    assert.equal(f.requests.length, 0);
    assert.equal(f.stored.size, 0);
    assert.equal(f.submit().defaultPrevented, false);
    assert.equal(f.button.disabled, true);
    assert.equal(f.form.getAttribute('aria-busy'), 'true');
    assert.equal(f.nodes.get('login-progress').hidden, false);
    assert.equal(f.submit().defaultPrevented, true, 'unlocked form still suppresses duplicate submits');
    f.page('pageshow');
    assert.equal(f.button.disabled, false);
    assert.equal(f.form.getAttribute('aria-busy'), null);
    assert.equal(f.nodes.get('login-progress').hidden, true);
});

test('pageshow and bfcache keep the manager deadline despite a wall-clock jump', () => {
    const f = environment('manager', { retryAfter: 120 });
    f.page('pageshow');
    assert.equal(f.button.disabled, true, 'initial pageshow must not enable a locked form');
    f.advance(119000);
    f.page('pagehide');
    assert.equal(f.timers.size, 0);
    f.advance(500);
    f.jumpWallClock(86400000);
    f.page('pageshow');
    assert.equal(f.button.disabled, true);
    assert.equal(f.status.textContent, 'Try again in 1 second.');
    assert.equal(f.timers.size, 1);
    assert.equal(f.submit().defaultPrevented, true);
    f.advance(500);
    assert.equal(f.button.disabled, false);
    assert.equal(f.timers.size, 0);
});

test('deadline falls back to Date.now when the monotonic browser clock is unavailable', () => {
    const f = environment('manager', { retryAfter: 120, performance: false });
    f.advance(119000);
    assert.equal(f.button.disabled, true);
    f.page('pageshow');
    assert.equal(f.button.disabled, true);
    f.advance(1000);
    assert.equal(f.button.disabled, false);
});

test('manager countdown, lock error and generic busy page translate without storing credentials or counters', () => {
    const f = environment('manager', { retryAfter: 120 });
    f.api.set({ language: 'vi' });
    assert.equal(f.status.textContent, 'Thử lại sau 120 giây.');
    assert.equal(f.nodes.get('login-error').textContent, 'Sai mật khẩu quá nhiều lần. Hãy thử lại khi hết thời gian đếm ngược.');
    assert.equal(f.api.t('There have been too many requests. Please wait before trying again.'), 'Có quá nhiều yêu cầu. Vui lòng chờ trước khi thử lại.');
    f.advance(1000);
    assert.equal(f.status.textContent, 'Thử lại sau 119 giây.');
    f.api.set({ language: 'en' });
    assert.equal(f.status.textContent, 'Try again in 119 seconds.');
    assert.equal(f.button.disabled, true);
    assert.equal(f.nodes.get('password').value, 'local-unsent-password');
    assert.deepEqual([...f.stored.keys()], ['winmng.settings']);
    assert.deepEqual(JSON.parse(f.stored.get('winmng.settings')), { language: 'en', terminalFontSize: 14 });
});

test('relay suppresses pending duplicates and generic busy 429 does not start a lock', async () => {
    const pending = deferred();
    const f = environment('relay', { fetch: url => url === '/api/admin/login' ? pending.promise : response({}, 401) });
    await f.ready;
    const first = f.submit();
    assert.equal(f.button.disabled, true);
    assert.equal(f.form.getAttribute('aria-busy'), 'true');
    await f.submit().completion;
    f.page('pageshow');
    f.api.set({ language: 'vi' });
    assert.equal(f.button.disabled, true, 'pageshow and translation preserve in-flight protection');
    assert.equal(f.loginRequests().length, 1);
    pending.resolve(response({ error: 'Login busy; retry shortly' }, 429, { 'Retry-After': '120' }));
    await first.completion;
    assert.equal(f.button.disabled, false);
    assert.equal(f.status.hidden, true);
    assert.equal(f.timers.size, 0);
    assert.equal(f.form.getAttribute('aria-busy'), null);
    assert.equal(f.nodes.get('login-notice').textContent, 'Login busy; retry shortly');
});

test('relay requires explicit boolean locked:true on 429 and renders hostile errors as text only', async () => {
    const hostile = '<img src=x onerror="globalThis.injected=true">';
    for (const [status, locked] of [[429, undefined], [429, false], [429, 'true'], [503, true]]) {
        const f = environment('relay', { fetch: url => url === '/api/admin/login'
            ? response({ error: hostile, locked, retry_after: 120 }, status, { 'Retry-After': '120' }) : response({}, 401) });
        await f.ready;
        await f.submit().completion;
        assert.equal(f.button.disabled, false);
        assert.equal(f.status.hidden, true);
        assert.equal(f.nodes.get('login-notice').textContent, hostile);
        assert.equal(f.context.injected, undefined);
        assert.equal(f.timers.size, 0);
        assert.equal(f.stored.size, 0);
    }
});

test('relay locked 429 counts down, translates, survives bfcache and accepts a new manual submit at deadline', async () => {
    let attempts = 0;
    const f = environment('relay', { fetch: url => url === '/api/admin/login'
        ? (++attempts === 1 ? response({ error: lockedMessage, locked: true, retry_after: 120 }, 429, { 'Retry-After': '120' })
            : response({ error: 'Wrong admin password.' }, 401)) : response({}, 401) });
    await f.ready;
    await f.submit().completion;
    assert.equal(f.button.disabled, true);
    assert.equal(f.status.textContent, 'Try again in 120 seconds.');
    assert.equal(f.nodes.get('login-notice').textContent, lockedMessage);
    f.page('pageshow');
    assert.equal(f.button.disabled, true);
    f.api.set({ language: 'vi' });
    assert.equal(f.status.textContent, 'Thử lại sau 120 giây.');
    assert.equal(f.nodes.get('login-notice').textContent, 'Sai mật khẩu quá nhiều lần. Hãy thử lại khi hết thời gian đếm ngược.');
    await f.submit().completion;
    assert.equal(f.loginRequests().length, 1);
    f.advance(1000);
    assert.equal(f.status.textContent, 'Thử lại sau 119 giây.');
    f.page('pagehide');
    assert.equal(f.timers.size, 0);
    f.advance(118000);
    f.page('pageshow');
    assert.equal(f.button.disabled, true);
    assert.equal(f.status.textContent, 'Thử lại sau 1 giây.');
    f.jumpWallClock(86400000);
    f.page('pageshow');
    assert.equal(f.button.disabled, true);
    f.advance(1000);
    assert.equal(f.button.disabled, false);
    assert.equal(f.status.textContent, 'Bạn có thể thử lại ngay bây giờ.');
    assert.equal(f.timers.size, 0);
    assert.equal(f.loginRequests().length, 1, 'expiry never resubmits a password');
    await f.submit().completion;
    assert.equal(f.loginRequests().length, 2);
    assert.equal(f.nodes.get('login-notice').textContent, 'Sai mật khẩu quản trị.');
    assert.equal(f.button.disabled, false);
    assert.equal(f.nodes.get('admin-password').value, 'local-unsent-password');
    assert.deepEqual([...f.stored.keys()], ['winmng.settings']);
});

test('relay uses bounded Retry-After seconds when locked JSON omits retry_after', async () => {
    const f = environment('relay', { fetch: url => url === '/api/admin/login'
        ? response({ error: lockedMessage, locked: true }, 429, { 'Retry-After': '119' }) : response({}, 401) });
    await f.ready;
    await f.submit().completion;
    assert.equal(f.status.textContent, 'Try again in 119 seconds.');
    f.advance(118000);
    assert.equal(f.button.disabled, true);
    f.advance(1000);
    assert.equal(f.button.disabled, false);
    assert.equal(f.loginRequests().length, 1);
});

test('a relay lock reply received after pagehide leaves timers stopped until pageshow', async () => {
    const pending = deferred();
    const f = environment('relay', { fetch: url => url === '/api/admin/login' ? pending.promise : response({}, 401) });
    await f.ready;
    const first = f.submit();
    f.page('pagehide');
    pending.resolve(response({ error: lockedMessage, locked: true, retry_after: 120 }, 429));
    await first.completion;
    assert.equal(f.button.disabled, true);
    assert.equal(f.timers.size, 0);
    f.advance(119000);
    f.page('pageshow');
    assert.equal(f.status.textContent, 'Try again in 1 second.');
    assert.equal(f.button.disabled, true);
    f.advance(1000);
    assert.equal(f.button.disabled, false);
    assert.equal(f.timers.size, 0);
});
