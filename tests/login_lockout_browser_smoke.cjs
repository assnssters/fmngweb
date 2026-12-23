// Real Chromium + existing native binary; no npm dependencies or shortened server timers.
// TMPDIR=/tmp/opencode CHROMIUM=/usr/bin/google-chrome node tests/login_lockout_browser_smoke.cjs ./target/debug/winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { performance } = require('node:perf_hooks');

const binary = path.resolve(process.argv[2] || path.join(__dirname, '../target/debug/winmng'));
const password = 'browser-lockout-correct';
const wrongPassword = 'browser-lockout-wrong';
const lockMessage = 'Too many incorrect passwords. Try again when the countdown ends.';
const lockMessageVi = 'Sai mật khẩu quá nhiều lần. Hãy thử lại khi hết thời gian đếm ngược.';
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

async function until(check, label, timeout = 15000) {
    const deadline = performance.now() + timeout;
    let lastError;
    while (performance.now() < deadline) {
        try { const value = await check(); if (value) return value; }
        catch (error) { lastError = error; }
        await pause(40);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}

async function stop(child) {
    // A failed spawn has no PID and will never emit 'exit'.
    if (!child.pid || child.exitCode !== null || child.signalCode !== null) return;
    const closed = once(child, 'close');
    const force = setTimeout(() => child.kill('SIGKILL'), 5000);
    force.unref();
    child.kill('SIGTERM');
    try { await closed; } finally { clearTimeout(force); }
}

function header(response, name) {
    return Object.entries(response.headers).find(([key]) => key.toLowerCase() === name.toLowerCase())?.[1];
}

async function connect(browserHttp) {
    const response = await fetch(browserHttp + '/json/new?about:blank', {
        method: 'PUT', signal: AbortSignal.timeout(10000)
    });
    assert.equal(response.status, 200, 'create Chromium target');
    const target = await response.json();
    const socket = new WebSocket(target.webSocketDebuggerUrl);
    await once(socket, 'open');
    let nextId = 0, budgetExpirations = 0;
    const pending = new Map(), byId = new Map(), requests = [], paused = [], errors = [];
    function call(method, params = {}) {
        const id = ++nextId;
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                pending.delete(id);
                reject(new Error('CDP timeout: ' + method));
            }, 15000);
            pending.set(id, {
                resolve(value) { clearTimeout(timer); resolve(value); },
                reject(error) { clearTimeout(timer); reject(error); }
            });
            socket.send(JSON.stringify({ id, method, params }));
        });
    }
    socket.addEventListener('message', event => {
        const message = JSON.parse(event.data), params = message.params;
        if (message.id) {
            const entry = pending.get(message.id);
            if (!entry) return;
            pending.delete(message.id);
            if (message.error) entry.reject(Object.assign(new Error(message.error.message), { code: message.error.code }));
            else entry.resolve(message.result);
        } else if (message.method === 'Network.requestWillBeSent') {
            // Do not retain request bodies/credentials in diagnostics.
            const request = { id: params.requestId, url: params.request.url, method: params.request.method };
            requests.push(request);
            byId.set(request.id, request);
        } else if (message.method === 'Network.responseReceived') {
            const request = byId.get(params.requestId);
            if (request) request.response = params.response;
        } else if (message.method === 'Network.loadingFinished') {
            const request = byId.get(params.requestId);
            if (request) request.finished = true;
        } else if (message.method === 'Fetch.requestPaused') paused.push(params);
        else if (message.method === 'Emulation.virtualTimeBudgetExpired') budgetExpirations++;
        else if (message.method === 'Runtime.exceptionThrown') {
            errors.push(params.exceptionDetails.exception?.description || params.exceptionDetails.text);
        }
    });
    socket.addEventListener('close', () => {
        for (const entry of pending.values()) entry.reject(new Error('Chromium debugger closed'));
        pending.clear();
    });
    async function evaluate(expression) {
        const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
        if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
        return result.result.value;
    }
    async function advanceVirtual(milliseconds, policy = 'advance') {
        const previous = budgetExpirations;
        await call('Emulation.setVirtualTimePolicy', {
            policy, budget: milliseconds, maxVirtualTimeTaskStarvationCount: 10000
        });
        await until(() => budgetExpirations > previous, 'browser virtual-time budget');
    }
    await Promise.all([call('Runtime.enable'), call('Page.enable'), call('Network.enable')]);
    await call('Network.setCacheDisabled', { cacheDisabled: true });
    await call('Page.bringToFront');
    return { socket, call, evaluate, advanceVirtual, requests, paused, errors };
}

async function checkPage(cdp, kind) {
    const { call, requests } = cdp;
    let phase = 'initial navigation';
    let virtualTime = false;
    async function evaluate(expression) {
        try { return await cdp.evaluate(expression); }
        catch (error) { throw new Error(`${kind.name} (${phase}): ${error.message}`, { cause: error }); }
    }
    const posts = () => requests.filter(request => request.method === 'POST' && request.url === kind.postUrl);
    const snapshot = () => evaluate(`(() => {
        const form = document.getElementById('login-form');
        const button = document.getElementById(${JSON.stringify(kind.button)});
        const status = document.getElementById(${JSON.stringify(kind.status)});
        const input = document.getElementById(${JSON.stringify(kind.input)});
        const error = document.getElementById(${JSON.stringify(kind.error)});
        return {
            disabled: button.disabled, busy: form.getAttribute('aria-busy'),
            text: status.textContent.trim(), hidden: status.hidden,
            seconds: Number(status.textContent.match(/\\d+/)?.[0] || 0),
            role: status.getAttribute('role'), live: status.getAttribute('aria-live'),
            retry: Number(form.getAttribute('data-retry-after')),
            error: error?.textContent.trim() || '', value: input.value,
            panelHidden: document.getElementById('admin-panel')?.classList.contains('hidden') ?? true
        };
    })()`);
    async function ready() {
        await until(() => evaluate(`document.readyState === 'complete' && !!window.WinMNGSettings &&
            !!window.WinMNGLoginLockout && !!document.getElementById(${JSON.stringify(kind.button)}) &&
            document.getElementById('login-form').getAttribute('aria-busy') !== 'true'`), kind.name + ' ready');
    }
    async function completed(request) {
        await until(() => request.response && request.finished, kind.name + ' response');
        await ready();
        return request;
    }
    async function documentRequest(action) {
        const previous = requests.length;
        await action();
        const request = await until(() => requests.slice(previous).find(item => item.method === 'GET' && item.url === kind.pageUrl), kind.name + ' document');
        return completed(request);
    }
    async function submit(value, duplicate = false) {
        const previous = posts().length;
        const observed = await evaluate(`(() => {
            const form = document.getElementById('login-form'), cancelled = [];
            document.getElementById(${JSON.stringify(kind.input)}).value = ${JSON.stringify(value)};
            const observe = event => cancelled.push(event.defaultPrevented);
            form.addEventListener('submit', observe);
            form.requestSubmit();
            ${duplicate ? 'form.requestSubmit();' : ''}
            form.removeEventListener('submit', observe);
            return { cancelled, disabled: document.getElementById(${JSON.stringify(kind.button)}).disabled,
                busy: form.getAttribute('aria-busy') };
        })()`);
        assert.equal(observed.disabled, true, kind.name + ' disables pending submit');
        assert.equal(observed.busy, 'true', kind.name + ' marks pending submit');
        if (duplicate) assert.deepEqual(observed.cancelled, kind.manager ? [false, true] : [true, true]);
        // An exhausted CDP budget pauses navigation/fetch tasks too. Give the
        // real manual retry a bounded budget, pausing the clock during network
        // I/O; never let virtual time run freely into the new lock deadline.
        if (virtualTime) await cdp.advanceVirtual(1000, 'pauseIfNetworkFetchesPending');
        const request = await until(() => posts()[previous], kind.name + ' login request');
        return { request, previous };
    }
    async function responseBody(request) {
        const result = await call('Network.getResponseBody', { requestId: request.id });
        return result.base64Encoded ? Buffer.from(result.body, 'base64').toString() : result.body;
    }
    async function locked(request, first = false) {
        assert.equal(request.response.status, 429, kind.name + ' is server locked');
        const seconds = Number(header(request.response, 'retry-after'));
        assert.ok(Number.isInteger(seconds) && seconds >= 1 && seconds <= 120, 'bounded Retry-After');
        if (first) assert.equal(seconds, 120, kind.name + ' fifth failure starts full lock');
        assert.equal(header(request.response, 'set-cookie'), undefined, 'lock never creates a session');
        const body = await responseBody(request);
        if (kind.manager) {
            assert.match(body, /<button\b[^>]*\bid="login-submit"[^>]*\sdisabled(?:[\s=>])/,
                'manager submit is disabled in actual server HTML before JavaScript');
            assert.match(body, new RegExp('data-retry-after="' + seconds + '"'));
            assert.ok(!body.includes(password) && !body.includes(wrongPassword), 'server never echoes passwords');
        } else {
            const data = JSON.parse(body);
            assert.equal(data.locked, true);
            assert.equal(data.retry_after, seconds);
            assert.equal(data.error, lockMessage);
        }
        const state = await snapshot();
        assert.equal(state.disabled, true);
        assert.equal(state.busy, null);
        assert.equal(state.hidden, false);
        assert.equal(state.role, 'status');
        assert.equal(state.live, 'polite');
        assert.ok(state.seconds >= 1 && state.seconds <= seconds, 'visible retry count');
        assert.match(state.text, /^Try again in \d+ seconds?\.$/);
        assert.equal(state.error, lockMessage);
        assert.equal(state.panelHidden, true);
        if (kind.manager) assert.equal(state.retry, seconds);
    }
    async function preferencesOnly() {
        const stored = await evaluate(`({ local: Object.fromEntries(Object.keys(localStorage).map(key => [key, localStorage.getItem(key)])),
            session: Object.keys(sessionStorage) })`);
        assert.deepEqual(stored, {
            local: { 'winmng.settings': JSON.stringify({ language: 'en', terminalFontSize: 14 }) }, session: []
        }, kind.name + ' stores only language/font preferences, never credentials or counters');
        const cookies = await call('Network.getCookies', { urls: [kind.pageUrl] });
        assert.deepEqual(cookies.cookies, [], kind.name + ' has no authentication cookie');
    }
    async function lifecycleAndDuplicates() {
        const previous = posts().length;
        const originalUrl = await evaluate('location.href');
        await evaluate(`dispatchEvent(new PageTransitionEvent('pagehide', { persisted: true }));
            dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
            dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
            history.pushState({ lockoutSmoke: true }, '', '?lockout-smoke'); history.back(); true`);
        await until(() => evaluate('location.href === ' + JSON.stringify(originalUrl)), kind.name + ' same-document history back');
        const cancelled = await evaluate(`(() => {
            const form = document.getElementById('login-form'), cancelled = [];
            const observe = event => cancelled.push(event.defaultPrevented);
            form.addEventListener('submit', observe);
            form.requestSubmit(); form.requestSubmit();
            form.removeEventListener('submit', observe);
            return cancelled;
        })()`);
        assert.deepEqual(cancelled, [true, true], kind.name + ' rejects locked form submissions');
        await pause(150);
        assert.equal(posts().length, previous, kind.name + ' lifecycle/duplicates send no login requests');
        const state = await snapshot();
        assert.equal(state.disabled, true, kind.name + ' pageshow/history cannot unlock');
        assert.equal(state.busy, null);
    }

    const initial = await documentRequest(() => call('Page.navigate', { url: kind.pageUrl }));
    assert.equal(initial.response.status, 200);
    assert.equal((await snapshot()).disabled, false);
    for (let attempt = 1; attempt <= 5; attempt++) {
        phase = 'manual failure ' + attempt;
        // Hold the first real request, not a fake response, to deterministically
        // exercise in-flight duplicate suppression even on a very fast machine.
        if (attempt === 1) await call('Fetch.enable', { patterns: [{ urlPattern: kind.postUrl, requestStage: 'Request' }] });
        const { request, previous } = await submit(wrongPassword, attempt === 1);
        if (attempt === 1) {
            await until(() => cdp.paused.length === 1, kind.name + ' paused real login');
            await pause(150);
            assert.equal(cdp.paused.length, 1, kind.name + ' only one in-flight request');
            assert.equal(posts().length, previous + 1);
            // submit() already captured the pending DOM synchronously. Avoid
            // evaluating the old document while its navigation is intercepted:
            // Chromium can defer Runtime.evaluate until that navigation resumes.
            await call('Fetch.continueRequest', { requestId: cdp.paused[0].requestId });
            await call('Fetch.disable');
        }
        await completed(request);
        assert.equal(posts().length, previous + 1, kind.name + ' sends one POST per manual attempt');
        if (attempt < 5) {
            assert.equal(request.response.status, kind.manager ? 200 : 401, kind.name + ' ordinary failure ' + attempt);
            assert.equal(header(request.response, 'retry-after'), undefined);
            const state = await snapshot();
            assert.equal(state.disabled, false);
            assert.equal(state.hidden, true);
            assert.match(state.error, kind.manager ? /Incorrect password\./ : /Wrong admin password\./);
        } else await locked(request, true);
    }
    const realLockStarted = performance.now();
    phase = 'locked translations and lifecycle';
    await evaluate(`document.getElementById(${JSON.stringify(kind.input)}).value = ${JSON.stringify(password)}; true`);
    // Manager has a visible language control; relay admin uses the same public
    // settings API but has no language picker of its own.
    for (const language of ['vi', 'en']) {
        await evaluate(kind.manager ? `(() => {
            const select = document.getElementById('public-language'); select.value = ${JSON.stringify(language)};
            select.dispatchEvent(new Event('change', { bubbles: true }));
        })()` : `WinMNGSettings.set({ language: ${JSON.stringify(language)} }); true`);
        const state = await snapshot();
        assert.match(state.text, language === 'vi' ? /^Thử lại sau \d+ giây\.$/ : /^Try again in \d+ seconds?\.$/);
        assert.equal(state.error, language === 'vi' ? lockMessageVi : lockMessage);
        assert.equal(state.disabled, true);
        assert.equal(state.value, password, 'translation preserves the unsent password');
    }
    await lifecycleAndDuplicates();
    assert.equal((await snapshot()).value, password, 'language/history never changes the unsent input');
    await preferencesOnly();

    phase = 'reload';
    const beforeReload = posts().length;
    const reloaded = await documentRequest(() => call('Page.reload', { ignoreCache: true }));
    assert.equal(posts().length, beforeReload, kind.name + ' reload never resubmits a password');
    assert.equal((await snapshot()).value, '', kind.name + ' reload does not restore credentials');
    if (kind.manager) await locked(reloaded);
    else {
        assert.equal(reloaded.response.status, 200);
        // Relay GET /admin does not publish the IP lock, and the deadline must
        // not be persisted. A new manual submit must rediscover the real lock.
        const { request } = await submit(password);
        await completed(request);
        await locked(request);
    }
    await evaluate(`document.getElementById(${JSON.stringify(kind.input)}).value = ${JSON.stringify(password)}; true`);
    await lifecycleAndDuplicates();
    await preferencesOnly();
    phase = 'real countdown tick';
    const beforeTick = await snapshot(), beforeExpiryPosts = posts().length;
    await pause(1100);
    const ticked = await until(async () => {
        const state = await snapshot(); return state.seconds < beforeTick.seconds && state;
    }, kind.name + ' real browser countdown tick', 3000);
    assert.equal(ticked.disabled, true);
    assert.ok(ticked.seconds > 0);
    assert.equal(posts().length, beforeExpiryPosts, 'countdown never automatically submits');

    phase = 'virtual UI deadline';
    try { await call('Emulation.setVirtualTimePolicy', { policy: 'pause' }); }
    catch (error) {
        if (error.code !== -32601 && !/not supported|unsupported|wasn't found/i.test(error.message)) throw error;
        console.log(`${kind.name}: PASS (real countdown tick, 1..4 ordinary failures, fifth 429, EN/VI, reload, lifecycle, duplicates, preferences only). Virtual time unsupported; UI expiry not exercised.`);
        return false;
    }
    virtualTime = true;
    const frozen = await snapshot();
    assert.ok(frozen.seconds > 1, 'test reaches virtual time well before real lock expiry');
    await cdp.advanceVirtual((frozen.seconds - 1) * 1000);
    const lastSecond = await snapshot();
    assert.equal(lastSecond.seconds, 1);
    assert.equal(lastSecond.disabled, true);
    assert.equal(lastSecond.text, 'Try again in 1 second.');
    assert.equal(posts().length, beforeExpiryPosts);
    await cdp.advanceVirtual(1000);
    const expired = await snapshot();
    assert.equal(expired.disabled, false, 'browser deadline enables manual submit');
    assert.equal(expired.text, 'You can try again now.');
    assert.equal(expired.value, password, 'expiry leaves the unsent password unchanged');
    await pause(150);
    assert.equal(posts().length, beforeExpiryPosts, 'virtual expiry does not auto-resubmit');
    await preferencesOnly();
    assert.ok(performance.now() - realLockStarted < 110000, 'server deadline has not elapsed in real time');
    phase = 'manual retry after virtual UI deadline';
    const { request } = await submit(password);
    await completed(request);
    await locked(request);
    assert.equal(posts().length, beforeExpiryPosts + 1);
    await preferencesOnly();
    assert.deepEqual(cdp.errors, [], kind.name + ' has no uncaught browser exceptions');
    console.log(`${kind.name}: PASS (1..4 ordinary failures, fifth 429${kind.manager ? '/server-disabled HTML' : '/locked JSON'}, EN/VI, reload, pageshow/history, duplicate requests, real tick, virtual UI expiry without resubmit, manual correct password still 429, preferences only).`);
    return true;
}

async function main() {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-login-lockout-browser-'));
    const children = [], connections = [];
    const env = { ...process.env, HOME: temporary, USERPROFILE: temporary };
    function start(executable, args, browser = false) {
        const child = spawn(executable, args, { cwd: temporary, env, stdio: ['ignore', browser ? 'ignore' : 'pipe', 'pipe'] });
        child.output = '';
        child.on('error', error => { child.spawnError = error; });
        for (const stream of [child.stdout, child.stderr]) {
            stream?.on('data', bytes => { child.output = (child.output + bytes).slice(-131072); });
        }
        children.push(child);
        return child;
    }
    function live(child) {
        if (child.spawnError) throw child.spawnError;
        assert.equal(child.exitCode, null, 'child remains running');
        assert.equal(child.signalCode, null, 'child was not killed');
    }
    try {
        const roots = ['manager', 'relay'].map(name => path.join(temporary, name));
        await Promise.all(roots.map(async root => {
            await fs.mkdir(root);
            const setup = start(binary, ['--root', root, '--setpass', password]);
            const [code] = await once(setup, 'exit');
            assert.equal(code, 0, 'temporary password setup');
        }));
        const bases = await Promise.all(roots.map(async (root, index) => {
            const child = start(binary, ['--root', root, ...(index ? ['--relay'] : []), '--host', '127.0.0.1', '--port', '0']);
            return until(() => { live(child); return child.output.match(/listening on (http:\/\/[^\s]+)/)?.[1]; }, 'temporary server listen');
        }));
        for (const base of bases) assert.equal(new URL(base).hostname, '127.0.0.1');
        const chrome = start(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run', '--disable-dev-shm-usage',
            '--disable-background-networking', '--disable-sync', '--remote-debugging-port=0',
            `--user-data-dir=${path.join(temporary, 'browser-profile')}`, 'about:blank'
        ], true);
        const browserUrl = await until(() => { live(chrome); return chrome.output.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1]; }, 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const kinds = [
            { name: 'manager', manager: true, pageUrl: bases[0] + '/login', postUrl: bases[0] + '/login',
                button: 'login-submit', status: 'login-lockout', input: 'password', error: 'login-errors' },
            { name: 'relay admin', manager: false, pageUrl: bases[1] + '/admin', postUrl: bases[1] + '/api/admin/login',
                button: 'relay-login-submit', status: 'relay-login-lockout', input: 'admin-password', error: 'login-notice' }
        ];
        const virtualResults = [];
        for (const kind of kinds) {
            const cdp = await connect(browserHttp);
            connections.push(cdp);
            if (connections.length === 1) console.log('Browser: ' + (await cdp.call('Browser.getVersion')).product);
            virtualResults.push(await checkPage(cdp, kind));
            assert.deepEqual(cdp.errors, [], kind.name + ' has no uncaught browser exceptions');
        }
        console.log(`Login lockout Chromium smoke passed. Virtual UI expiry: ${virtualResults.filter(Boolean).length}/2. Real 120-second server expiry, cross-relay manager routing, genuine bfcache restores and physical devices are not covered here; no app code or server clock was changed.`);
    } catch (error) {
        for (const child of children) if (child.output) console.error(child.output);
        throw error;
    } finally {
        for (const cdp of connections) cdp.socket.close();
        await Promise.all(children.map(stop));
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
