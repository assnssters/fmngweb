// Real MiniJinja + Chromium UI checks; starts only the Rust test renderer,
// a temporary fixture HTTP server and Chromium, never the winmng executable.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { sourceFixtures, publicAssetPath } = require('./ui_source_fixtures.cjs');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 12000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const value = await check(); if (value) return value; }
        catch (error) { lastError = error; }
        await pause(30);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}

async function main() {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-public-ui-'));
    let fixtures, server, chrome, socket;
    try {
        fixtures = await sourceFixtures();
        const html = {};
        for (const name of ['login', 'setup', 'wrong-password', 'error404', 'error500']) {
            html[name] = await fs.readFile(path.join(fixtures.directory, `${name}.html`), 'utf8');
            assert.doesNotMatch(html[name], /{%|{{/, `rendered ${name} has no unresolved template directives`);
        }
        server = http.createServer(async (request, response) => {
            const pathname = new URL(request.url, 'http://localhost').pathname;
            const asset = publicAssetPath(pathname);
            if (asset) {
                try {
                    const bytes = await fs.readFile(asset);
                    response.writeHead(200, { 'content-type': asset.endsWith('.js') ? 'text/javascript' : asset.endsWith('.css') ? 'text/css' : 'font/woff2' }).end(bytes);
                } catch (_) { response.writeHead(404).end(); }
                return;
            }
            const name = request.method === 'POST' ? 'wrong-password' : pathname.slice(1) || 'login';
            const status = name === 'error404' ? 404 : name === 'error500' ? 500 : 200;
            response.writeHead(status, { 'content-type': 'text/html' }).end(html[name] || html.error404);
        });
        server.listen(0, '127.0.0.1'); await once(server, 'listening');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run', '--disable-dev-shm-usage',
            '--remote-debugging-port=0', `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        let chromeOutput = '';
        chrome.stderr.on('data', chunk => { chromeOutput += chunk; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl); await once(socket, 'open');
        let nextId = 0;
        const pending = new Map(), errors = [];
        function call(method, params = {}) {
            const id = ++nextId;
            return new Promise((resolve, reject) => {
                const timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 12000);
                pending.set(id, { resolve(value) { clearTimeout(timer); resolve(value); }, reject(error) { clearTimeout(timer); reject(error); } });
                socket.send(JSON.stringify({ id, method, params }));
            });
        }
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data);
            if (message.id) {
                const entry = pending.get(message.id); if (!entry) return;
                pending.delete(message.id);
                if (message.error) entry.reject(new Error(message.error.message)); else entry.resolve(message.result);
            } else if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
        });
        async function evaluate(expression) {
            const result = await call('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        const base = `http://127.0.0.1:${server.address().port}`;
        async function navigate(name) {
            await call('Page.navigate', { url: `${base}/${name}` });
            await until(() => evaluate(`location.pathname===${JSON.stringify('/' + name)} && document.readyState==='complete' && !!window.WinMNGSettings && !!document.querySelector('.public-panel,.login-box')`), name);
            await evaluate('new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))');
        }
        async function layoutFits(width) {
            const box = await evaluate(`(() => { const r=document.querySelector('.public-main,.login-box').getBoundingClientRect();return {left:r.left,right:r.right,width:document.documentElement.scrollWidth,client:innerWidth};})()`);
            assert.ok(box.left >= -1 && box.right <= width + 1 && box.width <= width + 1, `public UI fits ${width}px: ${JSON.stringify(box)}`);
        }
        async function screenshot(name) {
            if (!process.env.UI_SCREENSHOT_DIR) return;
            await fs.mkdir(process.env.UI_SCREENSHOT_DIR, { recursive: true });
            const result = await call('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true });
            await fs.writeFile(path.join(process.env.UI_SCREENSHOT_DIR, name + '.png'), Buffer.from(result.data, 'base64'));
        }
        await call('Runtime.enable'); await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1365, height: 900, deviceScaleFactor: 1, mobile: false });
        await navigate('login'); await layoutFits(1365);
        assert.equal(await evaluate('document.getElementById("password").autocomplete'), 'current-password');
        assert.equal(await evaluate('document.querySelectorAll("#confirm-password").length'), 0);
        assert.equal(await evaluate('document.querySelectorAll(".public-hero,.public-panel,[data-password-toggle],#public-theme,.brand-mark").length'), 0, 'login keeps the original simple form');
        const formBox = await evaluate(`(() => {const r=document.querySelector('.login-box').getBoundingClientRect();return {width:r.width,x:r.x+r.width/2,y:r.y+r.height/2,background:getComputedStyle(document.body).backgroundColor,button:getComputedStyle(document.getElementById('login-submit')).backgroundColor};})()`);
        assert.equal(formBox.width, 350, 'original form retains its width and padding');
        assert.ok(Math.abs(formBox.x-1365/2)<1 && Math.abs(formBox.y-900/2)<1, 'original form remains centered');
        assert.equal(formBox.background, 'rgb(243, 244, 246)');
        assert.equal(formBox.button, 'rgb(75, 85, 99)');
        assert.equal(await evaluate('document.getElementById("password").placeholder'), 'Password...');
        assert.equal(await evaluate('document.getElementById("public-language").getBoundingClientRect().bottom < document.querySelector(".login-box").getBoundingClientRect().top'), true, 'language selector is above the form');
        await screenshot('login-desktop');
        await evaluate('WinMNGSettings.setTheme("dark");true');
        assert.equal(await evaluate('document.documentElement.classList.contains("dark-theme")'), true);
        await evaluate('new Promise(resolve=>setTimeout(resolve,350))');
        await screenshot('login-desktop-dark');
        await navigate('setup'); await layoutFits(1365);
        assert.equal(await evaluate('document.getElementById("password").autocomplete'), 'new-password');
        assert.equal(await evaluate('document.getElementById("confirm-password").required'), true);
        assert.equal(await evaluate('document.getElementById("password").minLength'), 8);
        await evaluate('WinMNGSettings.setTheme("light");true');
        await navigate('wrong-password');
        assert.match(await evaluate('document.getElementById("login-errors").textContent'), /Incorrect password/i);
        assert.equal(await evaluate('document.getElementById("login-errors").getAttribute("role")'), 'alert');
        assert.equal(await evaluate('document.getElementById("password").getAttribute("aria-invalid")'), 'true');
        assert.equal(await evaluate('document.getElementById("password").value'), '', 'wrong password is never echoed into the form');
        await evaluate(`document.getElementById('public-language').value='vi';document.getElementById('public-language').dispatchEvent(new Event('change'));true`);
        assert.match(await evaluate('document.getElementById("login-errors").textContent'), /Mật khẩu không đúng/);
        assert.equal(await evaluate('document.getElementById("password").placeholder'), 'Nhập mật khẩu...');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await navigate('wrong-password'); await layoutFits(390); await screenshot('login-mobile-wrong-password');
        await evaluate(`document.getElementById('password').value='test-password';const form=document.getElementById('login-form');const first=new Event('submit',{bubbles:true,cancelable:true});form.dispatchEvent(first);const second=new Event('submit',{bubbles:true,cancelable:true});form.dispatchEvent(second);window.__duplicateCancelled=second.defaultPrevented;true`);
        assert.equal(await evaluate('document.getElementById("login-submit").disabled && document.getElementById("login-form").getAttribute("aria-busy")==="true" && !document.getElementById("login-progress").hidden && __duplicateCancelled'), true, 'submit reports progress and suppresses duplicates');
        await evaluate('dispatchEvent(new PageTransitionEvent("pageshow"));true');
        assert.equal(await evaluate('document.getElementById("login-submit").disabled || !document.getElementById("login-progress").hidden'), false, 'back navigation restores form');
        for (const [name, status] of [['error404', '404'], ['error500', '500']]) {
            await navigate(name); await layoutFits(390);
            assert.equal(await evaluate('document.querySelector(".public-error-code").textContent.trim()'), status);
            assert.equal(await evaluate('document.querySelectorAll(".public-panel .public-primary-button[href]").length'), 1);
            assert.equal(await evaluate('!!window.__uiEscaped'), false, 'error content cannot execute script');
            assert.equal(await evaluate('document.querySelectorAll(".public-error-message script,.public-error-message img").length'), 0, 'error details render as text');
            await screenshot(name + '-mobile');
        }
        await call('Emulation.setDeviceMetricsOverride', { width: 320, height: 568, deviceScaleFactor: 1, mobile: true });
        await navigate('setup'); await layoutFits(320);
        await screenshot('login-mobile-setup');
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log('Public UI source Chromium smoke passed: original centered login form with top language selector, setup/errors, submit recovery, Vietnamese, light/dark, 1365/390/320px layouts. No winmng executable started.');
    } finally {
        socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM'); await Promise.race([once(chrome, 'exit'), pause(2000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) { chrome.kill('SIGKILL'); await once(chrome, 'exit'); }
        }
        if (server) await new Promise(resolve => server.close(resolve));
        await fixtures?.cleanup();
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
