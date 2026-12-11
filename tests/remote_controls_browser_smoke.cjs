// Exercise source HTML/CSS in Chromium with stubbed APIs; never starts winmng.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const project = path.resolve(__dirname, '..');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 12000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { lastError = error; }
        await pause(30);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function main() {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-controls-source-'));
    let chrome, socket, server;
    try {
        const [base, monitor] = await Promise.all(['base.html', 'monitor.html'].map(file => fs.readFile(path.join(project, file), 'utf8')));
        const content = monitor.slice(monitor.indexOf('{% block content %}') + '{% block content %}'.length, monitor.lastIndexOf('{% endblock %}'));
        const html = base.replace(/{% block title %}[\s\S]*?{% endblock %}/, 'Remote controls source smoke')
            .replace(/{% block container_class %}[\s\S]*?{% endblock %}/, 'container-full')
            .replace(/{% block content %}[\s\S]*?{% endblock %}/, () => content)
            .replace(/{{\s*url_for\('static',\s*filename='([^']+)'\)\s*}}/g, '/static/$1');
        server = http.createServer(async (request, response) => {
            const pathname = new URL(request.url, 'http://localhost').pathname;
            if (pathname.startsWith('/static/')) {
                const file = path.join(project, pathname);
                if (!file.startsWith(path.join(project, 'static') + path.sep)) { response.writeHead(404).end(); return; }
                try {
                    const bytes = await fs.readFile(file);
                    const type = file.endsWith('.js') ? 'text/javascript' : file.endsWith('.css') ? 'text/css' : 'font/woff2';
                    response.writeHead(200, { 'content-type': type }).end(bytes);
                } catch (_) { response.writeHead(404).end(); }
            } else if (pathname.startsWith('/api/')) {
                const value = pathname === '/api/monitor/list' || pathname === '/api/rdp/sessions' ? []
                    : pathname === '/api/rdp/settings' ? { backend: 'auto', allow_input: true, default_xstartup: 'xterm', fps: 25, quality: 70, scale: 0.7 }
                        : pathname === '/api/rdp/capabilities' ? { platform: 'test' } : {};
                response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
            } else { response.writeHead(200, { 'content-type': 'text/html' }).end(html); }
        });
        server.listen(0, '127.0.0.1'); await once(server, 'listening');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run', '--disable-dev-shm-usage',
            '--remote-debugging-port=0', `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        let output = '';
        chrome.stderr.on('data', data => { output += data; });
        const browserUrl = await until(() => output.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl); await once(socket, 'open');
        const pending = new Map(), errors = [];
        let nextId = 0;
        function call(method, params = {}) {
            const id = ++nextId;
            return new Promise((resolve, reject) => {
                const timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 12000);
                pending.set(id, {
                    resolve(value) { clearTimeout(timer); resolve(value); },
                    reject(error) { clearTimeout(timer); reject(error); }
                });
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
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        const settle = () => evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
        async function tap(selector) {
            const point = await evaluate(`(() => {const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
            await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, x: point.x, y: point.y }] });
            await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
            await settle();
        }
        await call('Runtime.enable'); await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
            const viewport=new EventTarget();Object.assign(viewport,{width:innerWidth,height:innerHeight,offsetTop:0,offsetLeft:0,scale:1});
            viewport.resize=(width,height,offsetTop=0,offsetLeft=0,scale=1)=>{Object.assign(viewport,{width,height,offsetTop,offsetLeft,scale});viewport.dispatchEvent(new Event('resize'));};
            Object.defineProperty(window,'visualViewport',{value:viewport});window.__testViewport=viewport;
            window.__remoteActions=[];const nativeFetch=fetch.bind(window);
            window.fetch=(input,options)=>{
                const url=new URL(typeof input==='string'?input:input.url,location.href);
                if(url.pathname==='/api/monitor/action'){window.__remoteActions.push(JSON.parse(options.body));return Promise.resolve(new Response('{}',{headers:{'content-type':'application/json'}}));}
                return nativeFetch(input,options);
            };
        })();` });
        const url = `http://127.0.0.1:${server.address().port}/monitor`;
        await call('Page.navigate', { url });
        await until(() => evaluate('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning'), 'remote source initialization');
        await evaluate('__testViewport.resize(innerWidth,innerHeight);canvas.width=1600;canvas.height=900;setZoom(1);document.getElementById("loading-txt").style.display="none";true');
        await settle();
        const geometry = () => evaluate(`(() => {
            const rect=id=>{const r=document.getElementById(id).getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height,bottom:r.bottom,right:r.right};};
            return {viewport:rect('remote-viewport'),dock:rect('remote-controls'),toolbar:rect('floating-toolbar'),keys:rect('remote-keybar'),pageWidth:document.documentElement.scrollWidth,focus:document.activeElement.id};
        })()`);
        let boxes = await geometry();
        assert.ok(boxes.toolbar.height <= 50, 'upper control row stays compact');
        assert.ok(boxes.keys.height <= 48, 'lower shortcut row stays compact');
        assert.ok(boxes.dock.y >= boxes.viewport.bottom - 1, 'dock never overlays the remote desktop');
        assert.ok(boxes.dock.right <= 391 && boxes.dock.bottom <= 845 && boxes.pageWidth <= 391, 'controls do not overflow the mobile page');
        assert.equal(await evaluate('document.querySelectorAll(".quick-tabs").length'), 0, 'header has no duplicate navigation row');
        await tap('#keyboard-btn');
        assert.equal(await evaluate('document.activeElement===hiddenInput && !hiddenInput.readOnly && remoteKeyboard.isOpen()'), true, 'trusted tap focuses editable input synchronously');
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        boxes = await geometry();
        assert.ok(boxes.dock.bottom <= 501, 'both controls rows stay above the simulated Android keyboard');
        assert.ok(boxes.viewport.bottom <= boxes.dock.y + 1, 'remote desktop shrinks above both rows');
        assert.ok(boxes.viewport.height > 100, 'remote desktop remains usable above the keyboard');
        if (process.env.REMOTE_SCREENSHOT) { const shot=await call('Page.captureScreenshot',{format:'png'});await fs.writeFile(process.env.REMOTE_SCREENSHOT,Buffer.from(shot.data,'base64')); }
        await tap('[data-remote-modifier="ctrlKey"]');
        await tap('[data-remote-modifier="altKey"]');
        assert.equal(await evaluate('document.activeElement===hiddenInput && remoteKeyboard.isOpen()'), true, 'shortcut taps preserve IME focus');
        await tap('#view-controls-btn'); await tap('#zoom-in-btn'); await tap('#view-controls-btn');
        assert.equal(await evaluate('document.activeElement===hiddenInput && remoteKeyboard.isOpen()'), true, 'upper controls and zoom preserve IME focus');
        assert.equal(await evaluate('document.querySelectorAll("[data-remote-modifier][aria-pressed=true]").length'), 2, 'latched modifiers show pressed states');
        await evaluate(`hiddenInput.value='x';hiddenInput.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertText',data:'x'}));true`);
        await until(() => evaluate('__remoteActions.some(action=>action.action==="key"&&action.key==="x"&&action.ctrlKey&&action.altKey)'), 'mobile input-only Ctrl+Alt shortcut');
        await evaluate('remoteKeyboard.close();true');
        await tap('[data-remote-modifier="ctrlKey"]');
        assert.equal(await evaluate('document.activeElement===hiddenInput || remoteKeyboard.isOpen()'), false, 'shortcut taps never open a dismissed keyboard');
        // Navigation repeats only while a real pointer is held, and stops on cancellation.
        const arrowPoint=await evaluate(`(() => {const button=document.querySelector('[data-remote-key="ArrowLeft"]');button.scrollIntoView({block:'nearest',inline:'center'});const r=button.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
        await evaluate('__remoteActions.length=0;true');
        await call('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{id:1,x:arrowPoint.x,y:arrowPoint.y}]});
        await pause(650);
        await call('Input.dispatchTouchEvent',{type:'touchEnd',touchPoints:[]});
        await pause(80);
        const repeats=await evaluate('__remoteActions.filter(action=>action.key==="ArrowLeft").length');
        assert.ok(repeats>=3,'held navigation repeats');
        await pause(180);
        assert.equal(await evaluate('__remoteActions.filter(action=>action.key==="ArrowLeft").length'),repeats,'releasing navigation cancels repetition');
        await evaluate('__remoteActions.length=0;true');
        await call('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{id:1,x:arrowPoint.x,y:arrowPoint.y}]});
        await pause(450);
        await call('Input.dispatchTouchEvent',{type:'touchCancel',touchPoints:[]});
        await pause(80);
        const cancelled=await evaluate('__remoteActions.length');
        await pause(180);
        assert.equal(await evaluate('__remoteActions.length'),cancelled,'cancelled navigation releases its repeat timer');
        // Persist preference using its real settings change handler.
        await evaluate(`const setting=document.getElementById('setting-show-keybar');setting.checked=false;setting.dispatchEvent(new Event('change',{bubbles:true}));true`);
        await settle();
        assert.equal(await evaluate('document.getElementById("remote-keybar").hidden'), true);
        assert.equal(await evaluate('document.querySelectorAll("[data-remote-modifier][aria-pressed=true]").length'), 0, 'hiding the row releases sticky modifiers');
        const hiddenHeight = (await geometry()).viewport.height;
        await call('Page.reload');
        await until(() => evaluate('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning'), 'reload');
        assert.equal(await evaluate('document.getElementById("remote-keybar").hidden'), true, 'key row preference survives reload');
        await evaluate(`const setting=document.getElementById('setting-show-keybar');setting.checked=true;setting.dispatchEvent(new Event('change',{bubbles:true}));__testViewport.resize(390,500);true`);
        await settle();
        assert.ok((await geometry()).viewport.height < hiddenHeight + 1, 'showing shortcut row reserves desktop space');
        await evaluate('__testViewport.resize(844,390);true');
        await call('Emulation.setDeviceMetricsOverride', { width: 844, height: 390, deviceScaleFactor: 2, mobile: true });
        await settle(); boxes = await geometry();
        assert.ok(boxes.dock.right <= 845 && boxes.dock.bottom <= 391, 'dock follows landscape rotation');
        await evaluate('__testViewport.resize(281,260,30,40,1.5);true'); await settle(); boxes = await geometry();
        assert.ok(boxes.dock.x >= 39 && boxes.dock.right <= 322 && boxes.dock.bottom <= 291, 'dock follows visual viewport offsets and zoom');
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log('Remote controls source Chromium smoke passed: compact dock, keyboard focus, sticky shortcuts, held-key cleanup, settings persistence, keyboard resize, rotation and viewport zoom. Android OS keyboard itself requires a device.');
    } finally {
        socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM');
            await Promise.race([once(chrome, 'exit'), pause(2000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) { chrome.kill('SIGKILL'); await once(chrome, 'exit'); }
        }
        if (server) await new Promise(resolve => server.close(resolve));
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
