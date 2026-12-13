// Actual release templates/assets in Chromium. Secure file fixtures avoid the
// host's HTTP navigation stall. Page JavaScript runs; API/WS transports are
// deliberately unavailable so this checks layout without creating PTYs/capture.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const decode = value => value.replace(/&#(x[0-9a-f]+|[0-9]+);/gi, (_, code) => String.fromCodePoint(code[0].toLowerCase() === 'x' ? parseInt(code.slice(1), 16) : Number(code))).replace(/&amp;/g, '&');
async function until(check, label, timeout = 15000) {
    const end = Date.now() + timeout;
    while (Date.now() < end) { if (await check()) return; await pause(30); }
    throw new Error('Timed out: ' + label);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'shutdown', 5000).catch(() => child.kill('SIGKILL'));
}
async function main() {
    assert.ok(process.argv[2], 'provide the freshly built release binary');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-mobile-layout-'));
    let server, chrome, socket;
    try {
        const binary = path.resolve(process.argv[2]), root = path.join(temporary, 'data');
        const password = 'temporary-mobile-layout-password';
        const setup = spawn(binary, ['--root', root, '--setpass', password], { cwd: temporary, stdio: 'pipe' });
        let setupErrors = ''; setup.stderr.on('data', bytes => { setupErrors += bytes; });
        assert.equal((await once(setup, 'exit'))[0], 0, setupErrors);
        server = spawn(binary, ['--root', root, '--host', '127.0.0.1', '--port', '0'], { cwd: temporary, stdio: 'pipe' });
        let logs = ''; server.stdout.on('data', bytes => { logs += bytes; }); server.stderr.on('data', bytes => { logs += bytes; });
        await until(() => /listening on (http:\/\/[^\s]+)/.test(logs), 'release server');
        const base = logs.match(/listening on (http:\/\/[^\s]+)/)[1];
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual', body: new URLSearchParams({ password }) });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0], assets = new Map();
        async function asset(url) {
            if (!assets.has(url)) {
                const response = await fetch(base + url, { headers: { cookie } });
                assert.equal(response.status, 200, url);
                assets.set(url, Buffer.from(await response.arrayBuffer()));
            }
            return assets.get(url);
        }
        const bridge = '<script>window.fetch=async()=>new Response(JSON.stringify({error:"Layout smoke: API unavailable"}),{status:503,headers:{"content-type":"application/json"}});'
            + 'window.WebSocket=class extends EventTarget{static CONNECTING=0;static OPEN=1;static CLOSING=2;static CLOSED=3;constructor(){super();this.readyState=0;}send(){}close(){this.readyState=3;}};</script>';
        const pages = [['dashboard', '/'], ['files', '/file_manager'], ['modules', '/module_store'], ['settings', '/settings'], ['monitor', '/monitor'], ['shell', '/shell']];
        for (const [name, route] of pages) {
            let html = (await asset(route)).toString();
            assert.match(html, /id="topNav"/, route);
            const deferred = [];
            for (const match of [...html.matchAll(/<script\b([^>]*?)\bsrc="([^"]+)"[^>]*><\/script>/g)]) {
                const source = (await asset(decode(match[2]))).toString();
                const script = '<script>' + source.replace(/<\/script/gi, '<\\/script') + '</script>';
                if (/\bdefer\b/.test(match[1])) { deferred.push(script); html = html.replace(match[0], ''); }
                else html = html.replace(match[0], () => script);
            }
            for (const match of [...html.matchAll(/<link\b[^>]*\brel="stylesheet"[^>]*\bhref="([^"]+)"[^>]*>/g)]) {
                const url = decode(match[1]);
                let css = (await asset(url)).toString();
                for (const font of [...css.matchAll(/url\((['"]?)([^)'"\s]+)\1\)/g)]) {
                    if (font[2].startsWith('data:')) continue;
                    const fontUrl = new URL(font[2], base + url).pathname;
                    const data = (await asset(fontUrl)).toString('base64');
                    css = css.replace(font[0], 'url(data:font/woff2;base64,' + data + ')');
                }
                html = html.replace(match[0], () => '<style>' + css + '</style>');
            }
            html = html.replace('<head>', '<head>' + bridge).replace('</body>', deferred.join('\n') + '</body>');
            await fs.writeFile(path.join(temporary, name + '.html'), html);
        }
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-extensions', '--no-first-run', '--disable-dev-shm-usage', '--remote-debugging-port=0', '--user-data-dir=' + path.join(temporary, 'profile'), 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
        let chromeLogs = ''; chrome.stderr.on('data', bytes => { chromeLogs += bytes; });
        await until(() => /DevTools listening on (ws:\/\/[^\s]+)/.test(chromeLogs), 'Chromium debugger');
        const debuggerUrl = chromeLogs.match(/DevTools listening on (ws:\/\/[^\s]+)/)[1];
        const targets = await (await fetch(debuggerUrl.replace('ws:', 'http:').split('/devtools/')[0] + '/json/list')).json();
        socket = new WebSocket(targets.find(target => target.type === 'page').webSocketDebuggerUrl); await once(socket, 'open');
        let nextId = 0; const pending = new Map(), errors = [], failures = [];
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data);
            if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
            const job = pending.get(message.id); if (!job) return; pending.delete(message.id);
            if (message.error) job.reject(new Error(message.error.message)); else job.resolve(message.result);
        });
        const call = (method, params = {}) => new Promise((resolve, reject) => {
            const id = ++nextId, timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 12000);
            pending.set(id, { resolve(value) { clearTimeout(timer); resolve(value); }, reject(error) { clearTimeout(timer); reject(error); } });
            socket.send(JSON.stringify({ id, method, params }));
        });
        const evaluate = async expression => {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        };
        await call('Runtime.enable'); await call('Page.enable');
        const check = (condition, message, label, geometry) => { if (!condition) failures.push(label + ': ' + message + ' ' + JSON.stringify(geometry)); };
        for (const [name] of pages) {
            const url = pathToFileURL(path.join(temporary, name + '.html')).href;
            await call('Page.navigate', { url });
            await until(() => evaluate('location.href===' + JSON.stringify(url) + ' && document.readyState==="complete" && !!document.getElementById("topNav")'), name + ' fixture');
            await evaluate('document.fonts.ready');
            for (const [width, height] of [[320, 640], [390, 844], [480, 720], [768, 1024], [844, 390], [1280, 800]]) {
                const mobile = width < 1000;
                await call('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile });
                await call('Emulation.setTouchEmulationEnabled', { enabled: mobile, maxTouchPoints: 5 });
                for (const language of ['en', 'vi']) {
                    for (const theme of ['light', 'dark']) {
                        await evaluate('window.WinMNGSettings.set({language:' + JSON.stringify(language) + '});window.WinMNGSettings.setTheme(' + JSON.stringify(theme) + ');window.scrollTo(0,0);typeof refreshMobileViewport==="function"&&refreshMobileViewport();typeof updateRemoteLayout==="function"&&updateRemoteLayout();true');
                        await pause(70);
                        const geometry = await evaluate('(()=>{const rect=e=>{const r=e.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height};},nav=document.getElementById("topNav"),main=document.getElementById("page-content");return {nav:rect(nav),main:rect(main),controls:[...nav.querySelectorAll("button,a")].map(rect),width:innerWidth,page:document.documentElement.scrollWidth,client:document.documentElement.clientWidth,fonts:document.fonts.status};})()');
                        const label = name + ' ' + width + 'x' + height + ' ' + language + ' ' + theme;
                        check(Math.abs(geometry.nav.top) <= 1, 'navbar must touch viewport top', label, geometry);
                        if (mobile) check(Math.abs(geometry.nav.left) <= 1 && Math.abs(geometry.nav.right - width) <= 1, 'navbar must span mobile viewport', label, geometry);
                        check(geometry.page <= width + 1 && geometry.width <= width + 1, 'page must not overflow horizontally', label, geometry);
                        check(geometry.main.top >= geometry.nav.bottom - 1, 'main must remain below navbar', label, geometry);
                        check(geometry.controls.every(rect => rect.left >= geometry.nav.left - 1 && rect.right <= geometry.nav.right + 1 && rect.top >= geometry.nav.top - 1 && rect.bottom <= geometry.nav.bottom + 1), 'navbar controls must fit', label, geometry);
                        if (language === 'vi' && theme === 'dark' && [320, 844].includes(width)) {
                            await evaluate('document.getElementById("drawer-toggle").click();true');
                            await pause(350);
                            const drawer = await evaluate('(()=>{const e=document.getElementById("side-drawer"),r=e.getBoundingClientRect(),c=e.querySelector(".close-btn").getBoundingClientRect();return {open:e.classList.contains("open"),inert:e.inert,hidden:e.getAttribute("aria-hidden"),left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height,closeTop:c.top,closeRight:c.right,closeBottom:c.bottom,scroll:e.scrollWidth,client:e.clientWidth};})()');
                            check(drawer.open && !drawer.inert && drawer.hidden === 'false', 'drawer must open', label, drawer);
                            check(drawer.left >= -1 && drawer.right <= width + 1 && drawer.top >= -1 && drawer.bottom <= height + 1 && drawer.scroll <= drawer.client + 1, 'drawer must fit visible viewport', label, drawer);
                            check(drawer.closeTop >= 0 && drawer.closeRight <= width && drawer.closeBottom <= height, 'drawer close control must be reachable', label, drawer);
                            await evaluate('document.querySelector("#side-drawer .close-btn").click();true');
                            check(await evaluate('!document.getElementById("side-drawer").classList.contains("open") && document.getElementById("side-drawer").inert && document.getElementById("drawer-toggle").getAttribute("aria-expanded")==="false"'), 'drawer must close', label, drawer);
                            await evaluate('document.querySelector(".nav-settings button").click();true');
                            const dialog = await evaluate('(()=>{const e=document.getElementById("settings-modal"),d=e.querySelector(".appearance-dialog"),r=d.getBoundingClientRect(),c=d.querySelector(".close-btn").getBoundingClientRect();return {visible:getComputedStyle(e).display!=="none",hidden:e.getAttribute("aria-hidden"),left:r.left,top:r.top,right:r.right,bottom:r.bottom,closeTop:c.top,closeRight:c.right,closeBottom:c.bottom,scroll:d.scrollWidth,client:d.clientWidth};})()');
                            check(dialog.visible && dialog.hidden === 'false', 'appearance dialog must open', label, dialog);
                            check(dialog.left >= -1 && dialog.right <= width + 1 && dialog.top >= -1 && dialog.bottom <= height + 1 && dialog.scroll <= dialog.client + 1, 'appearance dialog must fit visible viewport', label, dialog);
                            check(dialog.closeTop >= 0 && dialog.closeRight <= width && dialog.closeBottom <= height, 'appearance close control must be reachable', label, dialog);
                            await evaluate('document.querySelector("#settings-modal .close-btn").click();true');
                            check(await evaluate('getComputedStyle(document.getElementById("settings-modal")).display==="none" && document.getElementById("settings-modal").getAttribute("aria-hidden")==="true"'), 'appearance dialog must close', label, dialog);
                        }
                    }
                }
            }
        }
        assert.deepEqual(errors, [], 'actual page scripts have no Chromium exceptions');
        assert.deepEqual(failures, [], 'mobile layout regressions');
        console.log('Mobile layout Chromium passed: six authenticated release pages, actual embedded CSS/fonts/page scripts, 320/390/480/768/844/1280 widths, portrait/landscape, English/Vietnamese and light/dark; flush navbar, fitting controls, no overlap or horizontal page overflow, drawer/appearance open/close and fit. API/WS layout fixture does not test device keyboard or runtime protocols.');
    } finally {
        if (socket) socket.close();
        await stop(chrome); await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
