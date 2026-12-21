// Optional binary argument checks actual release pages/assets in secure file
// fixtures; without it, use the source renderer and a fixture HTTP server.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { pathToFileURL } = require('node:url');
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
    let fixtures, server, manager, chrome, socket;
    try {
        const html = {};
        const release = !!process.argv[2];
        const pages = ['login', 'setup', 'wrong-password', 'error404', release ? 'error400' : 'error500'];
        if (release) {
            manager = spawn(path.resolve(process.argv[2]), ['--root', path.join(temporary, 'data'), '--host', '127.0.0.1', '--port', '0'], { cwd: temporary, stdio: 'pipe' });
            let logs = ''; manager.stdout.on('data', chunk => { logs += chunk; }); manager.stderr.on('data', chunk => { logs += chunk; });
            await until(() => /listening on (https?:\/\/[^\s]+)/.test(logs), 'release server');
            const base = logs.match(/listening on (https?:\/\/[^\s]+)/)[1];
            const setup = await fetch(base + '/login'); assert.equal(setup.status, 200); html.setup = await setup.text();
            const auth = await fetch(base + '/login', { method: 'POST', redirect: 'manual', body: new URLSearchParams({ password: 'temporary-public-ui', confirm_password: 'temporary-public-ui' }) });
            assert.ok([302, 303].includes(auth.status), 'temporary first-run password setup succeeds');
            const cookie = auth.headers.get('set-cookie').split(';')[0];
            html.login = await (await fetch(base + '/login')).text();
            html['wrong-password'] = await (await fetch(base + '/login', { method: 'POST', body: new URLSearchParams({ password: 'wrong-password' }) })).text();
            const missing = await fetch(base + '/__public_ui_missing', { headers: { cookie } }); assert.equal(missing.status, 404); html.error404 = await missing.text();
            const invalid = await fetch(base + '/login', { method: 'POST', headers: { accept: 'text/html' }, body: new URLSearchParams({ password: 'x'.repeat(4097) }) }); assert.equal(invalid.status, 400); html.error400 = await invalid.text();
            const assets = new Map();
            async function asset(url) {
                if (!assets.has(url)) { const response = await fetch(base + url); assert.equal(response.status, 200, url); assets.set(url, Buffer.from(await response.arrayBuffer())); }
                return assets.get(url);
            }
            const decode = value => value.replace(/&#(x[0-9a-f]+|[0-9]+);/gi, (_, code) => String.fromCodePoint(code[0].toLowerCase() === 'x' ? parseInt(code.slice(1), 16) : Number(code))).replace(/&amp;/g, '&');
            for (const name of pages) {
                let page = html[name]; const deferred = [];
                for (const match of [...page.matchAll(/<script\b([^>]*?)\bsrc="([^"]+)"[^>]*><\/script>/g)]) {
                    const script = '<script>' + (await asset(decode(match[2]))).toString().replace(/<\/script/gi, '<\\/script') + '</script>';
                    if (/\bdefer\b/.test(match[1])) { deferred.push(script); page = page.replace(match[0], ''); }
                    else page = page.replace(match[0], () => script);
                }
                for (const match of [...page.matchAll(/<link\b[^>]*\brel="stylesheet"[^>]*\bhref="([^"]+)"[^>]*>/g)]) {
                    const url = decode(match[1]); let css = (await asset(url)).toString();
                    for (const font of [...css.matchAll(/url\((['"]?)([^)'"\s]+)\1\)/g)]) {
                        if (!font[2].startsWith('data:')) css = css.replace(font[0], 'url(data:font/woff2;base64,' + (await asset(new URL(font[2], base + url).pathname)).toString('base64') + ')');
                    }
                    page = page.replace(match[0], () => '<style>' + css + '</style>');
                }
                await fs.writeFile(path.join(temporary, name + '.html'), page.replace('</body>', deferred.join('\n') + '</body>'));
            }
        } else {
            fixtures = await sourceFixtures();
            for (const name of pages) html[name] = await fs.readFile(path.join(fixtures.directory, `${name}.html`), 'utf8');
        }
        for (const name of pages) {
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
            // One file path keeps the browser's real storage shared between
            // fixtures, matching navigation between routes on one HTTP origin.
            if (release) await fs.copyFile(path.join(temporary, name + '.html'), path.join(temporary, 'page.html'));
            const url = release ? pathToFileURL(path.join(temporary, 'page.html')).href + '?page=' + name : `${base}/${name}`;
            await call('Page.navigate', { url });
            await until(() => evaluate(`location.href===${JSON.stringify(url)} && document.readyState==='complete' && !!window.WinMNGSettings && !!document.querySelector('.public-panel,.login-box')`), name);
            await evaluate('new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))');
        }
        async function clickTheme(touch = false) {
            const point = await evaluate(`(()=>{const e=document.getElementById('public-theme'),r=e.getBoundingClientRect(),x=r.left+r.width/2,y=r.top+r.height/2;return {x,y,reachable:e.contains(document.elementFromPoint(x,y))};})()`);
            assert.ok(point.reachable, 'theme button receives actual pointer input');
            if (touch) {
                await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: point.x, y: point.y }] });
                await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
            } else {
                await call('Input.dispatchMouseEvent', { type: 'mousePressed', x: point.x, y: point.y, button: 'left', clickCount: 1 });
                await call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: point.x, y: point.y, button: 'left', clickCount: 1 });
            }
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
        assert.equal(await evaluate('document.querySelectorAll(".login-preferences #public-theme[type=button]").length'), 1, 'login exposes a separate theme control');
        assert.equal(await evaluate('document.querySelectorAll(".public-hero,.public-panel,[data-password-toggle],.brand-mark").length'), 0, 'login keeps the original simple form');
        const formBox = await evaluate(`(() => {const r=document.querySelector('.login-box').getBoundingClientRect();return {width:r.width,x:r.x+r.width/2,y:r.y+r.height/2,background:getComputedStyle(document.body).backgroundColor,button:getComputedStyle(document.getElementById('login-submit')).backgroundColor};})()`);
        assert.equal(formBox.width, 350, 'original form retains its width and padding');
        assert.ok(Math.abs(formBox.x-1365/2)<1 && Math.abs(formBox.y-900/2)<1, 'original form remains centered');
        assert.equal(formBox.background, 'rgb(243, 244, 246)');
        assert.equal(formBox.button, 'rgb(75, 85, 99)');
        assert.equal(await evaluate('document.getElementById("password").placeholder'), 'Password...');
        assert.equal(await evaluate('document.querySelector(".login-preferences").getBoundingClientRect().top > document.querySelector(".login-box").getBoundingClientRect().bottom'), true, 'preferences are below the form');
        await screenshot('login-desktop');
        await clickTheme();
        assert.equal(await evaluate('document.documentElement.classList.contains("dark-theme")'), true);
        assert.equal(await evaluate('document.getElementById("public-theme").getAttribute("aria-pressed")'), 'true');
        await evaluate('document.getElementById("public-theme").focus();true');
        await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r', unmodifiedText: '\r' });
        await call('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
        assert.equal(await evaluate('WinMNGSettings.getTheme()'), 'light', 'keyboard activation toggles theme');
        await clickTheme();
        await evaluate('new Promise(resolve=>setTimeout(resolve,350))');
        await screenshot('login-desktop-dark');
        await navigate('setup'); await layoutFits(1365);
        assert.equal(await evaluate('WinMNGSettings.getTheme()'), 'dark', 'theme survives navigation');
        assert.equal(await evaluate('document.getElementById("password").autocomplete'), 'new-password');
        assert.equal(await evaluate('document.getElementById("confirm-password").required'), true);
        assert.equal(await evaluate('document.getElementById("password").hasAttribute("minlength")'), false, 'no password length minimum');
        assert.equal(await evaluate('document.getElementById("confirm-password").hasAttribute("minlength")'), false, 'no confirmation length minimum');
        await evaluate('WinMNGSettings.setTheme("light");true');
        await navigate('wrong-password');
        assert.match(await evaluate('document.getElementById("login-errors").textContent'), /Incorrect password/i);
        assert.equal(await evaluate('document.getElementById("login-errors").getAttribute("role")'), 'alert');
        assert.equal(await evaluate('document.getElementById("password").getAttribute("aria-invalid")'), 'true');
        assert.equal(await evaluate('document.getElementById("password").value'), '', 'wrong password is never echoed into the form');
        await evaluate('document.getElementById("public-language").focus();true');
        await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 });
        await call('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 });
        await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 });
        await call('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 });
        assert.equal(await evaluate('WinMNGSettings.get().language'), 'vi', 'keyboard selection changes language');
        assert.match(await evaluate('document.getElementById("login-errors").textContent'), /Mật khẩu không đúng/);
        assert.equal(await evaluate('document.getElementById("password").placeholder'), 'Nhập mật khẩu...');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await navigate('wrong-password'); await layoutFits(390); await screenshot('login-mobile-wrong-password');
        assert.equal(await evaluate('document.getElementById("public-language").value'), 'vi', 'language survives navigation');
        await evaluate(`document.getElementById('password').value='test-password';const form=document.getElementById('login-form');const first=new Event('submit',{bubbles:true,cancelable:true});form.dispatchEvent(first);const second=new Event('submit',{bubbles:true,cancelable:true});form.dispatchEvent(second);window.__duplicateCancelled=second.defaultPrevented;true`);
        assert.equal(await evaluate('document.getElementById("login-submit").disabled && document.getElementById("login-form").getAttribute("aria-busy")==="true" && !document.getElementById("login-progress").hidden && __duplicateCancelled'), true, 'submit reports progress and suppresses duplicates');
        await evaluate('dispatchEvent(new PageTransitionEvent("pageshow"));true');
        assert.equal(await evaluate('document.getElementById("login-submit").disabled || !document.getElementById("login-progress").hidden'), false, 'back navigation restores form');
        for (const [name, status] of [['error404', '404'], release ? ['error400', '400'] : ['error500', '500']]) {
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
        let layouts = 0;
        for (const name of ['login', 'setup', 'wrong-password']) {
            await navigate(name);
            for (const [width, height] of [[1365, 900], [390, 844], [320, 568], [844, 390], [568, 240], [320, 240]]) {
                const mobile = width < 1000;
                await call('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile });
                await call('Emulation.setTouchEmulationEnabled', { enabled: mobile, maxTouchPoints: 5 });
                for (const language of ['en', 'vi']) for (const theme of ['light', 'dark']) {
                    await evaluate('WinMNGSettings.set({language:' + JSON.stringify(language) + '});WinMNGSettings.setTheme(' + JSON.stringify(theme) + ');window.scrollTo(0,document.documentElement.scrollHeight);true');
                    const geometry = await evaluate(`(()=>{const f=document.querySelector('.login-box').getBoundingClientRect(),p=document.querySelector('.login-preferences').getBoundingClientRect();return {left:p.left,right:p.right,bottom:p.bottom,top:p.top,formBottom:f.bottom,formTop:f.top,formLeft:f.left,formRight:f.right,scroll:document.documentElement.scrollWidth,controls:[...document.querySelectorAll('.login-preferences button,.login-preferences select')].map(e=>{const r=e.getBoundingClientRect();return {w:r.width,h:r.height,reachable:e.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2))};})};})()`);
                    const label = name + ' ' + width + 'x' + height + ' ' + language + ' ' + theme;
                    assert.ok(geometry.left >= 0 && geometry.right <= width - 15 && geometry.right >= width - 17 && geometry.bottom <= height - 15 && geometry.bottom >= height - 17, label + ' bottom/right ' + JSON.stringify(geometry));
                    assert.ok(geometry.top >= geometry.formBottom + 15 && geometry.scroll <= width && geometry.formLeft >= 0 && geometry.formRight <= width, label + ' no overlap/overflow');
                    assert.ok(geometry.controls.every(e => e.w >= 44 && e.h >= 44 && e.reachable), label + ' reachable controls');
                    await evaluate('document.getElementById("password").value="giữ mật khẩu🔒";true');
                    await clickTheme(mobile);
                    assert.equal(await evaluate('WinMNGSettings.getTheme()'), theme === 'dark' ? 'light' : 'dark', label + ' actual theme toggle');
                    assert.equal(await evaluate('document.getElementById("password").value'), 'giữ mật khẩu🔒', label + ' password retained');
                    assert.equal(await evaluate('document.getElementById("login-submit").disabled'), false, label + ' theme does not submit');
                    layouts++;
                }
            }
        }
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log('Public UI Chromium smoke passed (' + (release ? 'release embedded pages/assets in file fixtures' : 'source HTTP fixtures') + '): ' + layouts + ' login/setup/error layouts, bottom-right language/theme controls, actual mouse/touch toggles, persistence, no form overlap, setup/errors and submit recovery. No physical Android keyboard tested.');
    } finally {
        socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM'); await Promise.race([once(chrome, 'exit'), pause(2000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) { chrome.kill('SIGKILL'); await once(chrome, 'exit'); }
        }
        if (server) await new Promise(resolve => server.close(resolve));
        if (manager && manager.exitCode === null && manager.signalCode === null) {
            manager.kill('SIGTERM'); await Promise.race([once(manager, 'exit'), pause(2000)]);
            if (manager.exitCode === null && manager.signalCode === null) { manager.kill('SIGKILL'); await once(manager, 'exit'); }
        }
        await fixtures?.cleanup();
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
