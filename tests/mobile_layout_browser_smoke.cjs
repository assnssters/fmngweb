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
        const tap = async selector => {
            const point = await evaluate('(()=>{const e=document.querySelector(' + JSON.stringify(selector) + '),r=e.getBoundingClientRect(),x=r.left+r.width/2,y=r.top+r.height/2;return {x,y,reachable:e.contains(document.elementFromPoint(x,y))};})()');
            assert.ok(point.reachable, selector + ' must be reachable by pointer');
            await call('Input.dispatchTouchEvent', { type:'touchStart', touchPoints:[{ x:point.x, y:point.y, radiusX:1, radiusY:1, force:1 }] });
            await call('Input.dispatchTouchEvent', { type:'touchEnd', touchPoints:[] });
        };
        await call('Runtime.enable'); await call('Page.enable');
        const check = (condition, message, label, geometry) => { if (!condition) failures.push(label + ': ' + message + ' ' + JSON.stringify(geometry)); };
        for (const [name] of pages) {
            const url = pathToFileURL(path.join(temporary, name + '.html')).href;
            await call('Page.navigate', { url });
            await until(() => evaluate('location.href===' + JSON.stringify(url) + ' && document.readyState==="complete" && !!document.getElementById("topNav")'), name + ' fixture');
            await evaluate('document.fonts.ready');
            if (name === 'files') {
                // The intentionally unavailable API raises a real file error
                // dialog; dismiss it before testing navigation hit targets.
                await until(() => evaluate('document.getElementById("messageModal").getAttribute("aria-hidden")==="false"'), 'expected file fixture error');
                await call('Input.dispatchKeyEvent', { type:'keyDown', key:'Escape' });
                await call('Input.dispatchKeyEvent', { type:'keyUp', key:'Escape' });
                assert.equal(await evaluate('document.getElementById("messageModal").getAttribute("aria-hidden")'), 'true');
            }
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
                            await tap('#drawer-toggle');
                            await pause(350);
                            const drawer = await evaluate('(()=>{const e=document.getElementById("side-drawer"),r=e.getBoundingClientRect(),c=e.querySelector(".close-btn").getBoundingClientRect();return {open:e.classList.contains("open"),inert:e.inert,hidden:e.getAttribute("aria-hidden"),left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height,closeTop:c.top,closeRight:c.right,closeBottom:c.bottom,scroll:e.scrollWidth,client:e.clientWidth};})()');
                            check(drawer.open && !drawer.inert && drawer.hidden === 'false', 'drawer must open', label, drawer);
                            check(drawer.left >= -1 && drawer.right <= width + 1 && drawer.top >= -1 && drawer.bottom <= height + 1 && drawer.scroll <= drawer.client + 1, 'drawer must fit visible viewport', label, drawer);
                            check(drawer.closeTop >= 0 && drawer.closeRight <= width && drawer.closeBottom <= height, 'drawer close control must be reachable', label, drawer);
                            await tap('#side-drawer .close-btn');
                            check(await evaluate('!document.getElementById("side-drawer").classList.contains("open") && document.getElementById("side-drawer").inert && document.getElementById("drawer-toggle").getAttribute("aria-expanded")==="false"'), 'drawer must close', label, drawer);
                            await pause(350);
                            await tap('.nav-settings button');
                            const dialog = await evaluate('(()=>{const e=document.getElementById("settings-modal"),d=e.querySelector(".appearance-dialog"),r=d.getBoundingClientRect(),c=d.querySelector(".close-btn").getBoundingClientRect();return {visible:getComputedStyle(e).display!=="none",hidden:e.getAttribute("aria-hidden"),left:r.left,top:r.top,right:r.right,bottom:r.bottom,closeTop:c.top,closeRight:c.right,closeBottom:c.bottom,scroll:d.scrollWidth,client:d.clientWidth};})()');
                            check(dialog.visible && dialog.hidden === 'false', 'appearance dialog must open', label, dialog);
                            check(dialog.left >= -1 && dialog.right <= width + 1 && dialog.top >= -1 && dialog.bottom <= height + 1 && dialog.scroll <= dialog.client + 1, 'appearance dialog must fit visible viewport', label, dialog);
                            check(dialog.closeTop >= 0 && dialog.closeRight <= width && dialog.closeBottom <= height, 'appearance close control must be reachable', label, dialog);
                            await tap('#settings-modal .close-btn');
                            check(await evaluate('getComputedStyle(document.getElementById("settings-modal")).display==="none" && document.getElementById("settings-modal").getAttribute("aria-hidden")==="true"'), 'appearance dialog must close', label, dialog);
                        }
                    }
                }
            }
            if (name === 'shell') {
                // Exercise the rendered shell and xterm while an overlay IME
                // changes the visible rectangle. This is synthetic geometry,
                // not a claim that headless Chromium shows an Android keyboard.
                await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
                await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
                await evaluate(`(() => {
                    window.__layoutViewport = { width:390, height:844, offsetTop:0, offsetLeft:0, scale:1 };
                    for (const key of Object.keys(__layoutViewport)) Object.defineProperty(visualViewport, key, { configurable:true, get:()=>__layoutViewport[key] });
                    attachTab('layout-fixture', 'user', 'Layout');
                    const tab=activeTerminal();
                    tab.controlled=true; tab.mobileInputMode=true; tab.inputBridge.input.readOnly=false;
                    updateTerminalControl(); refreshMobileViewport();
                    tab.inputBridge.focus();
                    return new Promise(resolve=>tab.term.write('Visible terminal layout fixture' + String.fromCharCode(13,10),resolve));
                })()`);
                const shellGeometry = async values => {
                    await evaluate('Object.assign(__layoutViewport,' + JSON.stringify(values) + ');visualViewport.dispatchEvent(new Event("resize"));visualViewport.dispatchEvent(new Event("scroll"));true');
                    await pause(100);
                    return evaluate(`(() => {
                        const rect=e=>{const r=e.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height};};
                        const tab=activeTerminal();
                        return { nav:rect(document.getElementById('topNav')), main:rect(document.getElementById('page-content')),
                            wrapper:rect(document.getElementById('terminals-wrapper')), screen:rect(tab.container.querySelector('.xterm-screen')),
                            bar:rect(document.getElementById('mobileTerminalBar')), cols:tab.term.cols, rows:tab.term.rows,
                            focused:document.activeElement===tab.inputBridge.input };
                    })()`);
                };
                const visibleShell = (geometry, viewport, label) => {
                    check(Math.abs(geometry.nav.top - viewport.offsetTop) <= 1, 'shell navbar follows visible top', label, geometry);
                    check(Math.abs(geometry.main.top - geometry.nav.bottom) <= 1, 'shell content starts directly below navbar', label, geometry);
                    check(Math.abs(geometry.bar.left - viewport.offsetLeft) <= 1 && Math.abs(geometry.bar.width - viewport.width) <= 1
                        && Math.abs(geometry.bar.bottom - viewport.offsetTop - viewport.height) <= 1, 'shortcuts span visible viewport above keyboard', label, geometry);
                    check(geometry.bar.height > 0 && geometry.screen.height > 50 && geometry.screen.bottom <= geometry.bar.top + 1
                        && geometry.wrapper.bottom <= geometry.bar.top + 1, 'terminal output remains above shortcuts', label, geometry);
                    check(geometry.focused, 'viewport changes preserve IME input focus', label, geometry);
                };
                visibleShell(await shellGeometry({}), { offsetTop:0, offsetLeft:0, width:390, height:844 }, 'shell portrait');
                const keyboard = await shellGeometry({ height:480, offsetTop:24 });
                visibleShell(keyboard, { offsetTop:24, offsetLeft:0, width:390, height:480 }, 'shell overlay keyboard');
                const zoom = await shellGeometry({ scale:2, width:195, height:240, offsetTop:80, offsetLeft:30 });
                check(zoom.cols === keyboard.cols && zoom.rows === keyboard.rows
                    && Math.abs(zoom.main.top - keyboard.main.top) <= 1 && Math.abs(zoom.main.height - keyboard.main.height) <= 1,
                    'pinch zoom preserves terminal grid and navbar layout', 'shell pinch zoom', zoom);
                check(Math.abs(zoom.bar.left - 30) <= 1 && Math.abs(zoom.bar.width - 195) <= 1 && Math.abs(zoom.bar.bottom - 320) <= 1
                    && zoom.focused, 'shortcuts follow zoomed viewport while preserving IME focus', 'shell pinch zoom', zoom);
                const pan = await shellGeometry({ offsetTop:110, offsetLeft:60 });
                check(pan.cols === keyboard.cols && pan.rows === keyboard.rows && Math.abs(pan.main.top - keyboard.main.top) <= 1
                    && Math.abs(pan.bar.left - 60) <= 1 && Math.abs(pan.bar.bottom - 350) <= 1 && pan.focused,
                    'viewport pan moves shortcuts without reflow or focus loss', 'shell zoom pan', pan);
                visibleShell(await shellGeometry({ scale:1, width:390, height:480, offsetTop:24, offsetLeft:0 }),
                    { offsetTop:24, offsetLeft:0, width:390, height:480 }, 'shell zoom reset');
                await call('Emulation.setDeviceMetricsOverride', { width: 844, height: 390, deviceScaleFactor: 1, mobile: true });
                visibleShell(await shellGeometry({ width:844, height:390, offsetTop:0 }),
                    { offsetTop:0, offsetLeft:0, width:844, height:390 }, 'shell rotation');
                await evaluate('for(const key of Object.keys(__layoutViewport))delete visualViewport[key];delete window.__layoutViewport;visualViewport.dispatchEvent(new Event("resize"));true');
                await tap('[aria-controls="copyModal"]');
                for (const [width, height] of [[844,390],[320,640]]) {
                    await call('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor:1, mobile:true });
                    await until(() => evaluate(`innerWidth===${width} && document.querySelector('#copyModal').open`), 'copy dialog after rotation');
                    const copy = await evaluate(`(() => {
                        const dialog=document.getElementById('copyModal'), box=dialog.getBoundingClientRect();
                        const reachable=[...dialog.querySelectorAll('button')].every(button=>{
                            const r=button.getBoundingClientRect();
                            return button.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2));
                        });
                        return {left:box.left,right:box.right,top:box.top,bottom:box.bottom,reachable,
                            overflow:dialog.scrollWidth-dialog.clientWidth,title:document.querySelector('#copyTitle').innerText};
                    })()`);
                    check(copy.reachable && copy.left>=0 && copy.right<=width && copy.top>=0 && copy.bottom<=height && copy.overflow<=1
                        && copy.title==='Nội dung terminal', 'copy controls must fit and overlay shortcuts', 'shell copy '+width, copy);
                }
                await tap('#copyModal header button');
            }
        }
        assert.deepEqual(errors, [], 'actual page scripts have no Chromium exceptions');
        assert.deepEqual(failures, [], 'mobile layout regressions');
        console.log('Mobile layout Chromium passed: six authenticated release pages, actual embedded CSS/fonts/page scripts, 320/390/480/768/844/1280 widths, portrait/landscape, English/Vietnamese and light/dark; flush navbar, fitting controls, no overlap or horizontal page overflow, drawer/appearance open/close and fit; rendered xterm/shortcuts fit synthetic keyboard, zoom/pan/reset and rotation with preserved focus. API/WS layout fixture does not test device keyboard or runtime protocols.');
    } finally {
        if (socket) socket.close();
        await stop(chrome); await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
