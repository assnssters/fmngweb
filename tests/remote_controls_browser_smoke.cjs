// Exercise source HTML/CSS in Chromium with stubbed APIs; never starts winmng.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { sourceFixtures, publicAssetPath } = require('./ui_source_fixtures.cjs');
const { sourceAvailable } = require('./source_paths.cjs');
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
    if (!sourceAvailable('monitor.html')) {
        console.log('Remote controls source smoke skipped: monitor section not installed.');
        return;
    }
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-controls-source-'));
    let chrome, socket, server, fixtures;
    const apiRequests = [];
    try {
        fixtures = await sourceFixtures();
        const html = await fs.readFile(path.join(fixtures.directory, 'monitor.html'), 'utf8');
        server = http.createServer(async (request, response) => {
            const pathname = new URL(request.url, 'http://localhost').pathname;
            if (pathname.startsWith('/static/')) {
                const file = publicAssetPath(pathname);
                if (!file) { response.writeHead(404).end(); return; }
                try {
                    const bytes = await fs.readFile(file);
                    const type = file.endsWith('.js') ? 'text/javascript' : file.endsWith('.css') ? 'text/css' : 'font/woff2';
                    response.writeHead(200, { 'content-type': type }).end(bytes);
                } catch (_) { response.writeHead(404).end(); }
            } else if (pathname.startsWith('/api/')) {
                apiRequests.push(pathname);
                const value = pathname === '/api/monitor/list' ? []
                    : pathname === '/api/rdp/settings' ? { backend: 'auto', allow_input: true, fps: 25, quality: 70, scale: 0.7 }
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
            window.__imeFocus=[];window.__lastInputGesture=null;
            for(const type of ['pointerup','click']) window.addEventListener(type,event=>{window.__lastInputGesture={type:event.type,trusted:event.isTrusted,active:navigator.userActivation.isActive};},true);
            const textareaFocus=HTMLTextAreaElement.prototype.focus;
            HTMLTextAreaElement.prototype.focus=function(...args){if(this.id==='hidden-input')window.__imeFocus.push({...window.__lastInputGesture,active:navigator.userActivation.isActive,editable:!this.readOnly});return textareaFocus.apply(this,args);};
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
        await evaluate('__testViewport.resize(innerWidth,innerHeight);true');
        await settle();
        const geometry = () => evaluate(`(() => {
            const rect=id=>{const r=document.getElementById(id).getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height,bottom:r.bottom,right:r.right};};
            const keyRect=key=>{const r=document.querySelector('[data-remote-key="'+key+'"]').getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height};};
            const keyRows=[...new Set([...document.querySelectorAll('.remote-key')].map(key=>key.getBoundingClientRect().y))];
            const tool=document.querySelector('#floating-toolbar button').getBoundingClientRect();
            return {viewport:rect('remote-viewport'),dock:rect('remote-controls'),toolbar:rect('floating-toolbar'),keys:rect('remote-keybar'),up:keyRect('ArrowUp'),down:keyRect('ArrowDown'),keyRows,tool:{width:tool.width,height:tool.height},pageWidth:document.documentElement.scrollWidth,focus:document.activeElement.id};
        })()`);
        let boxes = await geometry();
        assert.equal(boxes.keyRows.length, 2, 'shortcut keys use exactly two rows below the controls');
        assert.ok(boxes.keys.height >= 64 && boxes.keys.height <= 74, 'the two shortcut rows use their original compact size');
        assert.equal(boxes.up.x, boxes.down.x, 'Up stays directly above Down');
        assert.ok(boxes.up.y < boxes.down.y);
        assert.equal(boxes.tool.width, 45, 'toolbar buttons are 25% wider');
        assert.equal(boxes.tool.height, 37.5, 'toolbar buttons are 25% taller');
        assert.equal(boxes.up.height, 30, 'only lower shortcut keys return to their original height');
        const keyStyle = await evaluate(`(() => {const style=getComputedStyle(document.querySelector('.remote-key'));return {minWidth:style.minWidth,fontSize:style.fontSize,padding:style.padding};})()`);
        assert.deepEqual(keyStyle, { minWidth: '28px', fontSize: '11px', padding: '3px 5px' }, 'lower keys restore their original dimensions');
        assert.deepEqual(await evaluate('[...document.querySelectorAll(".remote-key")].filter(key=>key.scrollWidth>key.clientWidth).map(key=>({key:key.textContent,width:key.clientWidth,content:key.scrollWidth}))'), [], 'key labels fit their buttons');
        assert.equal(boxes.dock.x, 12, 'left viewport gap is 12px');
        assert.equal(390 - boxes.dock.right, 12, 'right viewport gap is 12px');
        assert.ok(boxes.dock.y >= boxes.viewport.bottom - 1, 'dock never overlays the remote desktop');
        assert.ok(boxes.dock.right <= 391 && boxes.dock.bottom <= 845 && boxes.pageWidth <= 391, 'controls do not overflow the mobile page');
        assert.equal(await evaluate('document.querySelectorAll(".quick-tabs").length'), 0, 'header has no duplicate navigation row');
        assert.equal(await evaluate('hiddenInput.readOnly'), false, 'the remote IME target stays editable before user activation');
        assert.equal(await evaluate('!rdpRunning && document.getElementById("loading-txt").style.display!=="none"'), true, 'keyboard activation is tested while no display is available');
        await tap('#keyboard-btn');
        assert.equal(await evaluate('document.activeElement===hiddenInput && !hiddenInput.readOnly && remoteKeyboard.isOpen()'), true, 'trusted tap focuses editable input synchronously');
        assert.deepEqual(await evaluate('__imeFocus'), [{ type: 'pointerup', trusted: true, active: true, editable: true }], 'real browser focus runs within the trusted touch release that grants Android keyboard activation');
        await call('Input.insertText', { text: 'Việt 👩🏽‍💻' });
        await until(() => evaluate('__remoteActions.some(action=>action.action==="text"&&action.text==="Việt 👩🏽‍💻")'), 'trusted browser Unicode input reaches the remote');
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        boxes = await geometry();
        assert.ok(boxes.dock.bottom <= 501, 'all three controls rows stay above the simulated Android keyboard');
        assert.ok(boxes.viewport.bottom <= boxes.dock.y + 1, 'remote desktop shrinks above all three rows');
        assert.ok(boxes.viewport.height > 100, 'remote desktop remains usable above the keyboard');
        await tap('#keyboard-btn');
        assert.equal(await evaluate('remoteKeyboard.isOpen() || document.activeElement===hiddenInput'), false, 'touch release and its compatibility click close a confirmed keyboard once');
        await evaluate('__testViewport.resize(390,844);true'); await settle();
        await tap('#keyboard-btn');
        assert.equal(await evaluate('__imeFocus.length'), 2, 'one subsequent touch release refocuses once');
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        await evaluate(`(() => {
            const renderer=createDesktopFrameRenderer(canvas,ctx,()=>true,()=>{});
            renderer.push(JSON.stringify({error:'Capture unavailable for keyboard regression'}));
            renderer.stop();
        })()`);
        assert.equal(await evaluate('document.activeElement===hiddenInput && remoteKeyboard.isOpen()'), true, 'capture failure preserves the requested IME and its input focus');
        await evaluate('canvas.width=1600;canvas.height=900;setZoom(1);document.getElementById("loading-txt").style.display="none";true'); await settle();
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
        await evaluate('document.getElementById("remote-keybar").scrollLeft=20;true');
        boxes = await geometry();
        assert.equal(boxes.up.x, boxes.down.x, 'Up and Down remain aligned after horizontal key scrolling');
        // All remote dialogs follow the common theme, contain focus and fit a short visual viewport.
        await evaluate('toggleSettingsModalRDP();true'); await settle();
        assert.equal(await evaluate('document.getElementById("rdp-settings-modal").contains(document.activeElement)'), true, 'settings receive focus');
        assert.equal(await evaluate('document.getElementById("setting-backend").value'), 'auto', 'capture backend retains its current selection');
        await evaluate(`const settings=document.getElementById('rdp-settings-modal');settings.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,key:'Escape',isComposing:true}));settings.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,key:'Escape',keyCode:229}));true`);
        assert.equal(await evaluate('document.getElementById("rdp-settings-modal").style.display'), 'flex', 'IME Escape and keyCode 229 keep settings open');
        assert.equal(await evaluate('document.querySelectorAll("#rdp-session-controls,#rdp-log-modal,#setting-startup,#setting-session-type").length'), 0, 'all virtual desktop creation and startup log UI is removed');
        for (const dark of [false, true]) {
            await evaluate(`document.body.classList.toggle('dark-theme',${dark});true`);
            await settle();
            const appearance = await evaluate(`(() => {
                const modal=document.getElementById('rdp-settings-modal'),dialog=modal.querySelector('.rdp-dialog'),field=document.getElementById('setting-backend');
                const style=getComputedStyle(dialog),r=dialog.getBoundingClientRect();
                const probe=document.createElement('div');probe.style.backgroundColor='var(--card-bg)';document.body.appendChild(probe);const expected=getComputedStyle(probe).backgroundColor;probe.remove();
                return {background:style.backgroundColor,expected,radius:style.borderRadius,bottom:r.bottom,top:r.top,fieldRadius:getComputedStyle(field).borderRadius};
            })()`);
            assert.equal(appearance.background, appearance.expected, 'dialog uses shared card theme');
            assert.equal(appearance.radius, '6px');
            assert.equal(appearance.fieldRadius, '4px');
            assert.ok(appearance.top >= 12 && appearance.bottom <= 489, 'settings fit the visible area above keyboard');
            if (process.env.REMOTE_DIALOG_SCREENSHOT && !dark) { const shot=await call('Page.captureScreenshot',{format:'png'});await fs.writeFile(process.env.REMOTE_DIALOG_SCREENSHOT,Buffer.from(shot.data,'base64')); }
        }
        await evaluate(`const buttons=document.getElementById('rdp-settings-modal').querySelectorAll('button');buttons[buttons.length-1].focus();true`);
        await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 });
        await call('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 });
        assert.equal(await evaluate('document.activeElement===document.querySelector("#rdp-settings-modal .close-btn")'), true, 'Tab wraps inside the dialog');
        await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
        await call('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
        assert.equal(await evaluate('document.getElementById("rdp-settings-modal").style.display'), 'none', 'Escape closes settings');
        await evaluate('toggleTutorialModal();true'); await settle();
        assert.equal(await evaluate('document.getElementById("tutorial-modal").contains(document.activeElement)'), true, 'help uses the same dialog focus behavior');
        await evaluate('toggleTutorialModal();document.body.classList.remove("dark-theme");true');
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
        assert.equal(boxes.dock.x, 12, 'landscape keeps the left 12px gap');
        assert.equal(844 - boxes.dock.right, 12, 'landscape keeps the right 12px gap');
        await evaluate('__testViewport.resize(281,260,30,40,1.5);true'); await settle(); boxes = await geometry();
        assert.ok(Math.abs(boxes.dock.x - 52) < 1 && Math.abs(boxes.dock.right - 309) < 1 && boxes.dock.bottom <= 291, 'dock keeps both 12px gaps across visual viewport offsets and zoom');
        await evaluate('document.getElementById("remote-keybar").scrollLeft=20;true');
        boxes = await geometry();
        assert.ok(await evaluate('document.getElementById("remote-keybar").scrollLeft>0'), 'narrow zoomed viewport scrolls the shortcut keys');
        assert.equal(boxes.up.x, boxes.down.x, 'Up stays directly above Down while horizontally scrolled');
        // A physical mouse uses the trusted click path rather than touch release.
        await call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
        await call('Emulation.setTouchEmulationEnabled', { enabled: false });
        await call('Page.reload');
        await until(() => evaluate('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning'), 'desktop reload without displays');
        await settle();
        const keyboardPoint=await evaluate(`(() => {const r=document.getElementById('keyboard-btn').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
        for (const type of ['mousePressed','mouseReleased']) await call('Input.dispatchMouseEvent', { type, x: keyboardPoint.x, y: keyboardPoint.y, button: 'left', clickCount: 1 });
        assert.deepEqual(await evaluate('__imeFocus'), [{ type: 'click', trusted: true, active: true, editable: true }], 'physical mouse focuses the editable IME target in its trusted click');
        await call('Input.insertText', { text: 'Desktop tiếng Việt 👩🏽‍💻' });
        await until(() => evaluate('__remoteActions.some(action=>action.action==="text"&&action.text==="Desktop tiếng Việt 👩🏽‍💻")'), 'desktop Unicode input without a captured screen');
        assert.deepEqual(errors, [], errors.join('\n'));
        assert.equal(apiRequests.some(url => url.startsWith('/api/rdp/sessions')), false, 'page initialization and settings never call removed desktop session APIs');
        console.log('Remote controls source Chromium smoke passed: trusted touch and desktop IME activation with Unicode input even without displays or after capture failure, one toggle per tap, compact lower keys, enlarged top controls, three rows, aligned Up/Down, 12px side gaps, removed desktop creation, themed dialogs/focus, sticky shortcuts, held-key cleanup, keyboard resize, rotation and zoom. Android OS keyboard itself requires a device.');
    } finally {
        await fixtures?.cleanup();
        socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM');
            await Promise.race([once(chrome, 'exit'), pause(2000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) { chrome.kill('SIGKILL'); await once(chrome, 'exit'); }
        }
        if (server) await new Promise(resolve => server.close(resolve));
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
