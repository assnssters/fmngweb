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
// Runs in the page after the production pointerup handler. Capture the brief
// suppression state and retargeted click in that event, before CDP round trips
// or the automatic timeout can consume the compatibility-click window.
function observeToolbarOpening(point) {
    const state = () => ({ keyboard: remoteKeyboard.isOpen(), keys: remoteKeybar.hidden, zoom: viewControls.hidden,
        tools: document.getElementById('remote-tools-modal').style.display, fullscreen: !!document.fullscreenElement });
    window.__toolbarOpening = null;
    remoteToolbarHandle.addEventListener('pointerup', event => {
        const collapsed = remoteToolbarState.collapsed;
        const suppressed = remoteToolbarDock.classList.contains('toolbar-open-suppress');
        const button = document.elementFromPoint(point.x, point.y)?.closest('button');
        button?.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1, clientX: point.x, clientY: point.y }));
        window.__toolbarOpening = { trusted: event.isTrusted, collapsed, suppressed, retargeted: button?.id, afterClick: state() };
    }, { once: true });
    return state();
}
async function main() {
    if (!sourceAvailable('monitor.html')) {
        console.log('Remote controls source smoke skipped: monitor section not installed.');
        return;
    }
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-controls-source-'));
    let chrome, socket, server, fixtures;
    const apiRequests = [], settingsWrites = [];
    const defaultSettings = { backend: 'auto', allow_input: true, fps: 25, quality: 70, scale: 0.7,
        codec: 'jpeg', encoder: 'auto', preset: 'auto', fast_mode: false };
    let remoteSettings = { ...defaultSettings };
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
                apiRequests.push(request.url);
                if (pathname === '/api/rdp/settings' && request.method === 'PUT') {
                    let body = '';
                    for await (const part of request) body += part;
                    const patch = JSON.parse(body);
                    settingsWrites.push(patch);
                    remoteSettings = { ...remoteSettings, ...patch };
                }
                const value = pathname === '/api/monitor/list' ? []
                    : pathname === '/api/rdp/settings' ? remoteSettings : {};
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
        async function reload(check, label) {
            // The previous document can still satisfy the same initialization check.
            const origin = await evaluate('performance.timeOrigin');
            await call('Page.reload');
            await until(() => evaluate(`performance.timeOrigin !== ${origin} && (${check})`), label);
        }
        async function activate(selector, touch = false) {
            const point = await evaluate(`(async () => {
                const el = document.querySelector(${JSON.stringify(selector)});
                if (!el || el.disabled) return null;
                if (el.closest('#tool-body')) {
                    el.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});
                    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
                }
                const r = el.getBoundingClientRect(), x = r.x + r.width/2, y = r.y + r.height/2;
                return el.contains(document.elementFromPoint(x,y)) ? {x,y} : null;
            })()`);
            assert.ok(point, `visible, enabled and reachable: ${selector}`);
            if (touch) {
                await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, ...point }] });
                await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
            } else {
                for (const type of ['mousePressed', 'mouseReleased']) {
                    await call('Input.dispatchMouseEvent', { type, ...point, button: 'left', clickCount: 1 });
                }
            }
            await settle();
        }
        const tap = selector => activate(selector, true);
        async function panel(name, press = activate) {
            await press(`#tool-nav [data-panel="${name}"]`);
            assert.deepEqual(await evaluate(`(() => {
                const buttons = [...document.querySelectorAll('#tool-nav [data-panel]')];
                const selected = buttons.filter(b => b.getAttribute('aria-pressed') === 'true');
                const visible = buttons.filter(b => document.getElementById('tool-'+b.dataset.panel).getClientRects().length);
                return [selected, visible].map(group => group.map(b => b.dataset.panel));
            })()`), [[name], [name]], `only the ${name} panel is active and visible`);
        }
        async function pressKey(key, windowsVirtualKeyCode, modifiers = 0) {
            for (const type of ['keyDown', 'keyUp']) {
                await call('Input.dispatchKeyEvent', { type, key, code: key, windowsVirtualKeyCode, modifiers });
            }
        }
        async function dragHandle(x, y) {
            const start=await evaluate(`(() => {const r=document.getElementById('remote-toolbar-handle').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
            await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, x: start.x, y: start.y }] });
            for(let step=1;step<=8;step++) {
                await call('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ id: 1, x:start.x+(x-start.x)*step/8, y:start.y+(y-start.y)*step/8 }] });
            }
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
            const keyboard=new EventTarget();keyboard.boundingRect={x:0,y:innerHeight,width:innerWidth,height:0};keyboard.show=()=>{};
            keyboard.resize=(top,height,width=innerWidth)=>{keyboard.boundingRect={x:0,y:top,width,height};keyboard.dispatchEvent(new Event('geometrychange'));};
            Object.defineProperty(navigator,'virtualKeyboard',{value:keyboard});window.__testKeyboard=keyboard;
            window.__imeFocus=[];window.__lastInputGesture=null;
            for(const type of ['pointerup','click']) window.addEventListener(type,event=>{window.__lastInputGesture={type:event.type,trusted:event.isTrusted,active:navigator.userActivation.isActive};},true);
            const textareaFocus=HTMLTextAreaElement.prototype.focus;
            HTMLTextAreaElement.prototype.focus=function(...args){if(this.id==='hidden-input')window.__imeFocus.push({...window.__lastInputGesture,active:navigator.userActivation.isActive,editable:!this.readOnly});return textareaFocus.apply(this,args);};
            window.__remoteActions=[];const nativeFetch=fetch.bind(window);
            const savedConfig=location.search.startsWith('?saved=');
            if (location.search==='?read-only-view') {
                const write = Storage.prototype.setItem;
                Storage.prototype.setItem = function(key,value) {
                    if (key==='winmng.remote.view.v1') throw new DOMException('Read-only view', 'QuotaExceededError');
                    write.call(this,key,value);
                };
            } else if (location.search==='?blocked-storage') {
                Object.defineProperty(window,'localStorage',{get(){throw new DOMException('Storage blocked','SecurityError');}});
            }
            window.displayRequests=0;window.settingsReads=0;
            window.fetch=(input,options)=>{
                const url=new URL(typeof input==='string'?input:input.url,location.href);
                if(url.pathname==='/api/rdp/settings' && (options?.method||'GET')==='GET') window.settingsReads++;
                if(savedConfig && url.pathname==='/api/monitor/list') {
                    window.displayRequests++;
                    return new Promise(resolve=>{window.finishDisplays=()=>resolve(new Response('[{"monitor":1},{"monitor":2}]'));});
                }
                if(location.search==='?display-error' && url.pathname==='/api/monitor/list' && !window.retryDisplays)
                    return Promise.resolve(new Response('{"error":"Display service unavailable"}', {status:503}));
                if(url.pathname==='/api/monitor/action'){window.__remoteActions.push(JSON.parse(options.body));return Promise.resolve(new Response('{}',{headers:{'content-type':'application/json'}}));}
                return nativeFetch(input,options);
            };
            window.streamStarts=0;window.__remoteSockets=[];
            window.WebSocket=class {
                constructor(url){
                    this.url=url;this.readyState=0;this.sent=[];this.pixels=[];window.__remoteSockets.push(this);
                    if(new URL(url).pathname==='/ws/rdp') {window.streamStarts++;window.openStream=()=>this.open();}
                }
                open(){this.readyState=1;this.onopen?.();}
                send(data){
                    const message=JSON.parse(data);
                    this.sent.push(message);
                    if(message.type==='frame_ack') this.pixels.push([ctx.getImageData(0,0,1,1).data[0],ctx.getImageData(10,10,1,1).data[0]]);
                }
                close(){if (this.readyState!==3) {this.readyState=3;this.onclose?.();}}
            };
        })();` });
        const url = `http://127.0.0.1:${server.address().port}/monitor`;
        // The IME may open while discovery is pending. Only the first real
        // JPEG draw enables input, including after a switch or capture error.
        async function drawDesktop(width = 1600, height = 900) {
            await evaluate(`(async () => {
                const displays = document.getElementById('setting-monitor');
                if (!displays.options.length) {
                    const opt = new Option('Test display','local:1');
                    Object.assign(opt.dataset, {key:'local:1', monitorIdx:'1', sessionId:''});
                    displays.append(opt);
                }
                if (!rdpRunning) { await startWebSocketRDP(getCurrentCfg()); openStream(); }
                const source = document.createElement('canvas');
                source.width = ${width}; source.height = ${height};
                const jpeg = await new Promise(resolve => source.toBlob(resolve,'image/jpeg'));
                const data = new ArrayBuffer(16 + jpeg.size), view = new DataView(data);
                [0,0,source.width,source.height].forEach((n,i) => view.setInt32(i*4,n,true));
                new Uint8Array(data,16).set(new Uint8Array(await jpeg.arrayBuffer()));
                wsConn.onmessage({data});
            })()`);
            await until(() => evaluate('desktopFrameReady'), 'first JPEG draw before input');
        }
        await call('Page.navigate', { url });
        await until(() => evaluate('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning'), 'remote source initialization');
        await evaluate('__testViewport.resize(innerWidth,innerHeight);true');
        await settle();
        const geometry = () => evaluate(`(() => {
            const rect=id=>{const r=document.getElementById(id).getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height,bottom:r.bottom,right:r.right};};
            const keyRect=key=>{const r=document.querySelector('[data-remote-key="'+key+'"]').getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height};};
            const keyRows=[...new Set([...document.querySelectorAll('.remote-key')].map(key=>key.getBoundingClientRect().y))];
            const tool=document.querySelector('#floating-toolbar button').getBoundingClientRect();
            return {wrapper:rect('monitor-wrapper'),side:rect('remote-toolbar-dock'),handle:rect('remote-toolbar-handle'),viewport:rect('remote-viewport'),dock:rect('remote-controls'),toolbar:rect('floating-toolbar'),keys:rect('remote-keybar'),up:keyRect('ArrowUp'),down:keyRect('ArrowDown'),keyRows,tool:{width:tool.width,height:tool.height},pageWidth:document.documentElement.scrollWidth,focus:document.activeElement.id};
        })()`);
        let boxes = await geometry();
        assert.equal(boxes.keyRows.length, 2, 'shortcut keys use exactly two rows below the controls');
        assert.ok(boxes.keys.height >= 64 && boxes.keys.height <= 74, 'the two shortcut rows use their original compact size');
        assert.equal(boxes.up.x, boxes.down.x, 'Up stays directly above Down');
        assert.ok(boxes.up.y < boxes.down.y);
        assert.ok(Math.abs(boxes.tool.width - 41.6) < 0.1 && Math.abs(boxes.tool.height - 41.6) < 0.1, 'sidebar buttons are 30% larger than their original 32px size');
        assert.deepEqual(await evaluate('[...document.querySelectorAll("#floating-toolbar > button")].map(b=>b.id)'),
            ['remote-tools-btn', 'keyboard-btn', 'view-controls-btn', 'fs-btn', 'toggle-keybar-btn'], 'Tools is the first of exactly five dock buttons');
        assert.equal(await evaluate('document.querySelectorAll("#remote-tools-btn").length'), 1, 'the dock is the only Tools launcher');
        assert.equal(await evaluate('document.querySelectorAll("#remote-settings-btn,#rdp-settings-modal,#tutorial-modal,#tool-settings,#rdp-stream-stats,#rdp-settings-status,[id^=setting-clip-]").length'), 0,
            'no separate settings, tutorial, stream stats or duplicate clipboard controls remain');
        assert.deepEqual(await evaluate('[typeof toggleSettingsModalRDP,typeof toggleTutorialModal]'), ['undefined', 'undefined']);
        assert.ok(boxes.side.x <= 1 || boxes.side.right >= 389, 'sidebar attaches flush to a screen edge');
        assert.ok(boxes.toolbar.height > boxes.toolbar.width, 'five controls form a vertical sidebar');
        assert.equal(boxes.up.height, 30, 'only lower shortcut keys return to their original height');
        const keyStyle = await evaluate(`(() => {const style=getComputedStyle(document.querySelector('.remote-key'));return {minWidth:style.minWidth,fontSize:style.fontSize,padding:style.padding};})()`);
        assert.deepEqual(keyStyle, { minWidth: '28px', fontSize: '11px', padding: '3px 5px' }, 'lower keys restore their original dimensions');
        assert.deepEqual(await evaluate('[...document.querySelectorAll(".remote-key")].filter(key=>key.scrollWidth>key.clientWidth).map(key=>({key:key.textContent,width:key.clientWidth,content:key.scrollWidth}))'), [], 'key labels fit their buttons');
        assert.equal(boxes.dock.x, 12, 'left viewport gap is 12px');
        assert.equal(390 - boxes.dock.right, 12, 'right viewport gap is 12px');
        assert.ok(boxes.dock.y < boxes.viewport.bottom && boxes.dock.bottom <= boxes.viewport.bottom + 1, 'keybar overlays the bottom of the remote viewport');
        assert.equal(await evaluate('document.getElementById("setting-backend")===null'), true, 'backend selection is removed');
        assert.equal(await evaluate('document.getElementById("audio-btn")===null'), true, 'audio no longer adds a sixth sidebar button');
        const translucent=await evaluate(`(() => {const c=document.createElement('canvas');c.width=c.height=1;const ctx=c.getContext('2d');return ['remote-controls','floating-toolbar'].map(id=>{ctx.clearRect(0,0,1,1);ctx.fillStyle=getComputedStyle(document.getElementById(id)).backgroundColor;ctx.fillRect(0,0,1,1);return ctx.getImageData(0,0,1,1).data[3];});})()`);
        assert.ok(translucent.every(alpha=>alpha>0 && alpha<240), 'keybar and sidebar backgrounds are translucent');
        assert.ok(boxes.dock.right <= 391 && boxes.dock.bottom <= 845 && boxes.pageWidth <= 391, 'controls do not overflow the mobile page');
        assert.equal(await evaluate('document.querySelectorAll(".quick-tabs").length'), 0, 'header has no duplicate navigation row');
        assert.equal(await evaluate('hiddenInput.readOnly'), false, 'the remote IME target stays editable before user activation');
        assert.equal(await evaluate('!rdpRunning && document.getElementById("loading-txt").style.display!=="none"'), true, 'keyboard activation is tested while no display is available');
        assert.equal(await evaluate(`WinMNGSettings.set({language:'vi'}); document.getElementById('loading-txt').textContent`), 'Chưa có màn hình. Hãy mở desktop trên máy này.');
        assert.equal(await evaluate(`document.querySelector('label[for="setting-quality"] span').textContent`), 'Chất lượng JPEG');
        await evaluate(`WinMNGSettings.set({language:'en'});true`);
        await tap('#keyboard-btn');
        assert.equal(await evaluate('document.activeElement===hiddenInput && !hiddenInput.readOnly && remoteKeyboard.isOpen()'), true, 'trusted tap focuses editable input synchronously');
        assert.deepEqual(await evaluate('__imeFocus'), [{ type: 'pointerup', trusted: true, active: true, editable: true }], 'real browser focus runs within the trusted touch release that grants Android keyboard activation');
        await call('Input.insertText', { text: 'before capture' }); await settle();
        assert.deepEqual(await evaluate('__remoteActions'), [], 'IME input before discovery is discarded');
        await drawDesktop();
        await call('Input.insertText', { text: 'Việt 👩🏽‍💻' });
        await until(() => evaluate('__remoteActions.some(action=>action.action==="text"&&action.text==="Việt 👩🏽‍💻")'), 'trusted browser Unicode input reaches the remote');
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        boxes = await geometry();
        assert.ok(boxes.dock.bottom <= 501, 'all three controls rows stay above the simulated Android keyboard');
        assert.ok(boxes.wrapper.bottom <= 501 && boxes.side.bottom <= boxes.dock.y + 1, 'desktop and sidebar stay inside the visible area above the keyboard');
        assert.ok(boxes.viewport.height > 100, 'remote desktop remains usable above the keyboard');
        await tap('#keyboard-btn');
        assert.equal(await evaluate('remoteKeyboard.isOpen() || document.activeElement===hiddenInput'), false, 'touch release and its compatibility click close a confirmed keyboard once');
        await evaluate('__testViewport.resize(390,844);true'); await settle();
        await tap('#keyboard-btn');
        assert.equal(await evaluate('__imeFocus.length'), 2, 'one subsequent touch release refocuses once');
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        assert.equal(await evaluate(`(async () => {
            const displays=document.getElementById('setting-monitor');
            wsConn.onmessage({data:JSON.stringify({code:'capture_error',error:'Capture unavailable for keyboard regression'})});
            const error=loading.textContent;
            displays.replaceChildren();await startWebSocketRDP(getCurrentCfg());
            return error;
        })()`), 'Capture unavailable for keyboard regression');
        assert.equal(await evaluate('document.activeElement===hiddenInput && remoteKeyboard.isOpen()'), true, 'capture failure preserves the requested IME and its input focus');
        await drawDesktop();
        await evaluate('setZoom(1);true'); await settle();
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
        // Move the toolbar while collapsed and expanded, keeping its grip reachable.
        await evaluate('__testViewport.resize(390,844);true'); await settle();
        await tap('#toggle-keybar-btn');
        assert.equal(await evaluate('remoteKeybar.hidden'), true, 'sidebar toggles the shortcut overlay');
        await dragHandle(387,830);
        boxes = await geometry();
        assert.ok(Math.abs(boxes.side.right-390)<1, 'dragging horizontally attaches toolbar to the opposite edge');
        const lowBottom=boxes.side.bottom;
        await tap('#toggle-keybar-btn');
        boxes = await geometry();
        assert.ok(boxes.side.bottom <= boxes.dock.y+1 && boxes.side.bottom < lowBottom, 'opening shortcuts lifts a toolbar dragged to the bottom just above the overlay: '+JSON.stringify({side:boxes.side,dock:boxes.dock,lowBottom}));
        await tap('#remote-toolbar-handle');
        assert.equal(await evaluate('document.getElementById("remote-toolbar-handle").getAttribute("aria-expanded")'), 'false', 'grip collapses sidebar');
        assert.equal(await evaluate('document.getElementById("floating-toolbar").getClientRects().length'), 0, 'collapsed controls leave only the grip');
        await dragHandle(2,250);
        boxes = await geometry();
        assert.ok(boxes.handle.x<=1, 'collapsed grip can move back to the left edge');
        await tap('#remote-toolbar-handle');
        assert.equal(await evaluate('document.getElementById("floating-toolbar").getClientRects().length>0'), true, 'same grip reopens controls without another tab');
        // Real touch release changes the layout beneath the collapsed grip.
        // Chromium targets the grip's compatibility click; Android versions
        // that hit-test it again can target the newly exposed Zoom button.
        // Exercise both paths, then prove a fresh touch can use Zoom at once.
        for (const side of ['left', 'right']) {
            await evaluate(`remoteToolbarState.side=${JSON.stringify(side)};remoteToolbarState.position=0.5;remoteToolbarState.collapsed=true;positionRemoteToolbar();true`);
            await settle();
            const oldGrip = await evaluate(`(() => {const r=remoteToolbarHandle.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
            const beforeOpen = await evaluate(`(${observeToolbarOpening.toString()})(${JSON.stringify(oldGrip)})`);
            await tap('#remote-toolbar-handle');
            const opening = await evaluate('__toolbarOpening');
            assert.equal(opening?.trusted, true, 'opening observation runs in the trusted touch release');
            assert.equal(opening.collapsed, false, 'trusted touch opens the '+side+' sidebar once');
            assert.equal(opening.suppressed, true, 'opening suppresses the delayed button press paint');
            assert.equal(opening.retargeted, 'view-controls-btn', 'opening puts a control beneath the previous grip on the '+side);
            assert.deepEqual(opening.afterClick, beforeOpen, 'the retargeted click cannot activate a control during the opening event');
            assert.deepEqual(await evaluate('({keyboard:remoteKeyboard.isOpen(),keys:remoteKeybar.hidden,zoom:viewControls.hidden,tools:document.getElementById("remote-tools-modal").style.display,fullscreen:!!document.fullscreenElement})'), beforeOpen, 'opening never activates the newly exposed control');
            await tap('#view-controls-btn');
            assert.equal(await evaluate('remoteToolbarDock.classList.contains("toolbar-open-suppress")'), false, 'a fresh control tap restores normal button feedback');
            assert.equal(await evaluate('viewControls.hidden'), false, 'a fresh touch may use the sidebar immediately');
            await tap('#view-controls-btn');
        }
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        // Tools opens by touch, contains focus and fits a short visual viewport.
        await tap('#remote-tools-btn');
        assert.deepEqual(await evaluate(`[document.activeElement.id, document.querySelector('#tool-nav [aria-pressed=true]').dataset.panel,
            !!document.querySelector('#remote-tools-modal #tool-report').getClientRects().length]`), ['tool-close', 'session', true], 'Tools focuses Close and opens on Session');
        const panels = ['session', 'stream', 'screens', 'view', 'quick', 'media', 'clipboard', 'power'];
        if (sourceAvailable('file_manager.html')) panels.push('files');
        assert.deepEqual(await evaluate('[...document.querySelectorAll("#tool-nav button[data-panel]")].map(b=>b.dataset.panel).sort()'), panels.sort());
        await evaluate(`for (const options of [{isComposing:true},{keyCode:229}]) {
            document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,key:'Escape',...options}));
        }`);
        assert.equal(await evaluate('document.getElementById("remote-tools-modal").style.display'), 'flex', 'IME Escape and keyCode 229 keep Tools open');
        await panel('stream', tap);
        assert.equal(await evaluate('document.getElementById("setting-backend")===null'), true, 'no capture backend selector is offered');
        assert.equal(await evaluate('document.querySelector("#tool-stream").querySelectorAll("#setting-codec,#setting-encoder,#setting-preset,#rdp-codec-status").length'), 4, 'Stream contains codec choices and fallback status');
        assert.equal(await evaluate('document.getElementById("setting-decoder")'), null, 'obsolete decoder preferences are not exposed');
        assert.deepEqual(await evaluate('["setting-encoder-group","setting-preset-group"].map(id=>document.getElementById(id).style.display)'), ['none', 'none'], 'JPEG hides H264-specific choices');
        assert.equal(await evaluate(`document.querySelector('label[for="setting-quality"] span').textContent`), 'JPEG quality');
        await panel('screens', tap);
        await until(() => evaluate('!rdpRunning && !document.querySelector("#tool-screens #setting-monitor").options.length'), 'opening Tools refreshes the display list');
        assert.deepEqual(await evaluate('[...document.querySelectorAll(".rdp-display-row button")].map(b=>b.id)'), ['tool-rescan'], 'the display row has one refresh action');
        assert.equal(await evaluate('document.querySelector("#tool-screens .rdp-display-row span").getClientRects().length'), 1, 'empty display list has a visible label');
        assert.equal(await evaluate(`['tool-current','tool-cycle','tool-preview-options','tool-grid'].every(id => !document.getElementById(id).getClientRects().length)`),
            true, 'empty discovery shows one message and a single refresh action');
        assert.equal(await evaluate('document.querySelectorAll("#rdp-session-controls,#rdp-log-modal,#setting-startup,#setting-session-type").length'), 0, 'all virtual desktop creation and startup log UI is removed');
        for (const dark of [false, true]) {
            await evaluate(`document.body.classList.toggle('dark-theme',${dark});true`);
            await settle();
            const appearance = await evaluate(`(() => {
                const modal=document.getElementById('remote-tools-modal'),dialog=modal.querySelector('.rdp-dialog'),field=document.getElementById('setting-monitor');
                const style=getComputedStyle(dialog),r=dialog.getBoundingClientRect();
                const probe=document.createElement('div');probe.style.backgroundColor='var(--card-bg)';document.body.appendChild(probe);const expected=getComputedStyle(probe).backgroundColor;probe.remove();
                return {background:style.backgroundColor,expected,radius:style.borderRadius,bottom:r.bottom,top:r.top,fieldRadius:getComputedStyle(field).borderRadius};
            })()`);
            assert.equal(appearance.background, appearance.expected, 'dialog uses shared card theme');
            assert.equal(appearance.radius, '14px');
            assert.equal(appearance.fieldRadius, '4px');
            assert.ok(appearance.top >= 12 && appearance.bottom <= 489, 'Tools fits the visible area above the keyboard');
            if (process.env.REMOTE_DIALOG_SCREENSHOT && !dark) { const shot=await call('Page.captureScreenshot',{format:'png'});await fs.writeFile(process.env.REMOTE_DIALOG_SCREENSHOT,Buffer.from(shot.data,'base64')); }
        }
        const [first, last] = await evaluate(`(() => {
            const modal = document.getElementById('remote-tools-modal');
            const controls = [...modal.querySelectorAll('button,input,textarea,select,summary,[tabindex="0"]')]
                .filter(el => !el.disabled && el.tabIndex >= 0 && el.getClientRects().length);
            controls.at(-1).focus();
            return [controls[0].id, controls.at(-1).id];
        })()`);
        assert.ok(['setting-view-only','tool-close'].includes(first) && last && last !== first, 'the focus sequence starts in the Tools header');
        assert.equal(await evaluate('document.activeElement.id'), last);
        await pressKey('Tab', 9);
        assert.equal(await evaluate('document.activeElement.id'), first, 'Tab wraps to the first visible control');
        await pressKey('Tab', 9, 8);
        assert.equal(await evaluate('document.activeElement.id'), last, 'Shift+Tab wraps back without entering hidden panels');
        await panel('view', tap);
        await tap('details#tool-touch-help > summary');
        assert.equal(await evaluate(`!!document.querySelector('#tool-view details#tool-touch-help[open]') &&
            document.getElementById('remote-tools-modal').contains(document.activeElement)`), true, 'touch help expands inline and retains dialog focus');
        await pressKey('Escape', 27);
        assert.equal(await evaluate('document.getElementById("remote-tools-modal").style.display'), 'none', 'Escape closes Tools even with help expanded');
        await evaluate('document.body.classList.remove("dark-theme");true');
        // Change the preference through the real Quick panel on both sides of a reload.
        await tap('#remote-tools-btn');
        await panel('quick', tap);
        await tap('#setting-show-keybar');
        await tap('#tool-close');
        assert.equal(await evaluate('document.getElementById("remote-tools-modal").style.display'), 'none', 'touching Close dismisses Tools');
        assert.equal(await evaluate('document.getElementById("remote-keybar").hidden'), true);
        assert.equal(await evaluate('document.querySelectorAll("[data-remote-modifier][aria-pressed=true]").length'), 0, 'hiding the row releases sticky modifiers');
        const hiddenHeight = (await geometry()).viewport.height;
        await reload('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning', 'reload after hiding shortcut keys');
        assert.equal(await evaluate('document.getElementById("remote-keybar").hidden'), true, 'key row preference survives reload');
        await evaluate('__testViewport.resize(390,500);true'); await settle();
        await tap('#remote-tools-btn');
        await panel('quick', tap);
        assert.equal(await evaluate('document.querySelector("#tool-quick #setting-show-keybar").checked'), false, 'Quick reflects the saved keybar preference');
        await tap('#setting-show-keybar');
        await tap('#tool-close');
        assert.equal(await evaluate('remoteKeybar.hidden'), false);
        assert.ok((await geometry()).viewport.height <= hiddenHeight + 1, 'showing shortcut row retains the visible desktop bounds');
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
        // Real fullscreen plus both Android IME layout modes: viewport resize
        // and overlay geometry that leaves visualViewport unchanged.
        await call('Emulation.setDeviceMetricsOverride', { width:390,height:844,deviceScaleFactor:2,mobile:true });
        await drawDesktop(900, 1600);
        await evaluate('__testViewport.resize(390,844);remoteKeyboard.close();setZoom(1);true'); await settle();
        await tap('#fs-btn');
        await until(() => evaluate('document.fullscreenElement===document.getElementById("page-content") && document.fullscreenElement.contains(hiddenInput)'), 'actual remote fullscreen');
        await evaluate('__testViewport.resize(390,844);true'); await settle();
        await evaluate(`document.getElementById('toggle-keybar-btn').dispatchEvent(new MouseEvent('click', {bubbles:true, cancelable:true, detail:1}));true`);
        assert.equal(await evaluate('remoteKeybar.hidden'), false, 'fullscreen must ignore the same tap retargeted to the adjacent button');
        const fullCanvasHeight=await evaluate('canvas.getBoundingClientRect().height');
        await tap('#keyboard-btn');
        assert.equal(await evaluate('document.activeElement===hiddenInput && remoteKeyboard.isOpen()'), true, 'fullscreen keyboard focuses the input inside the fullscreen element');
        await evaluate('__testKeyboard.resize(500,344,390);true'); await settle(); boxes=await geometry();
        assert.ok(boxes.wrapper.bottom<=501 && boxes.dock.bottom<=501 && boxes.side.bottom<=boxes.dock.y+1, 'fullscreen wrapper, shortcut overlay and sidebar move above an overlay keyboard: '+JSON.stringify({boxes,visible:await evaluate('remoteVisibleBounds()'),style:await evaluate('({inline:document.getElementById("monitor-wrapper").style.cssText,computedHeight:getComputedStyle(document.getElementById("monitor-wrapper")).height})')}));
        assert.ok(await evaluate('canvas.getBoundingClientRect().height') < fullCanvasHeight-100, 'fit rescales desktop after fullscreen overlay keyboard opens');
        await call('Input.insertText', {text:'Fullscreen tiếng Việt 👩🏽‍💻'});
        await until(()=>evaluate('__remoteActions.some(action=>action.action==="text" && action.text==="Fullscreen tiếng Việt 👩🏽‍💻")'), 'fullscreen IME input');
        await evaluate('__testKeyboard.resize(844,0,390);__testViewport.resize(390,500);true'); await settle(); boxes=await geometry();
        assert.ok(boxes.wrapper.bottom<=501 && boxes.dock.bottom<=501, 'fullscreen follows viewport-resizing keyboard too');
        await evaluate('__testViewport.resize(281,260,30,40,1.5);true'); await settle(); boxes=await geometry();
        assert.ok(boxes.wrapper.x>=39 && boxes.wrapper.right<=322 && boxes.dock.bottom<=291, 'fullscreen follows zoomed visual viewport offsets above keyboard');
        await evaluate('document.exitFullscreen()');
        await until(()=>evaluate('!document.fullscreenElement'), 'exit fullscreen');
        // A physical mouse uses the trusted click path rather than touch release.
        await call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
        await call('Emulation.setTouchEmulationEnabled', { enabled: false });
        await reload('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning', 'desktop reload without displays');
        await settle();
        await activate('#keyboard-btn');
        assert.deepEqual(await evaluate('__imeFocus'), [{ type: 'click', trusted: true, active: true, editable: true }], 'physical mouse focuses the editable IME target in its trusted click');
        await drawDesktop();
        await call('Input.insertText', { text: 'Desktop tiếng Việt 👩🏽‍💻' });
        await until(() => evaluate('__remoteActions.some(action=>action.action==="text"&&action.text==="Desktop tiếng Việt 👩🏽‍💻")'), 'desktop Unicode input after first paint');
        // The cached scan is empty. A forced rescan discovers the fixture desktop.
        await activate('#remote-tools-btn');
        await until(() => evaluate('!rdpRunning && !document.getElementById("setting-monitor").options.length'), 'empty cached scan on desktop');
        await panel('screens');
        await evaluate(`(() => {
            const original = window.fetch;
            window.fetch = (path, options) => path === '/api/monitor/list?refresh=1'
                ? Promise.resolve(new Response('[{"monitor":1,"label":"Display 1"}]')) : original(path, options);
        })()`);
        await activate('#tool-rescan');
        await until(() => evaluate('rdpRunning && wsConn.readyState===0 && !document.getElementById("tool-rescan").disabled'), 'rescan discovers the new desktop');
        await panel('session');
        assert.equal(await evaluate('document.getElementById("remote-hud").hidden'), true, 'stats overlay starts hidden');
        await activate('#tool-hud');
        await evaluate(`(async () => {
            openStream();
            wsConn.onmessage({data:JSON.stringify({ type:'capabilities', frame_ack:true, frame_window:2 })});
            wsConn.onmessage({data:JSON.stringify({ type:'desktop_size', width:17, height:19 })});
            async function packet(x,y,w,h,color) {
                const source=document.createElement('canvas');source.width=w;source.height=h;
                const paint=source.getContext('2d');paint.fillStyle=color;paint.fillRect(0,0,w,h);
                const jpeg=await new Promise(resolve=>source.toBlob(resolve,'image/jpeg'));
                const data=new ArrayBuffer(16+jpeg.size),view=new DataView(data);
                [x,y,w,h].forEach((n,i)=>view.setInt32(i*4,n,true));
                new Uint8Array(data,16).set(new Uint8Array(await jpeg.arrayBuffer()));
                return data;
            }
            const packets=await Promise.all([packet(0,0,17,19,'white'),packet(7,8,6,5,'black')]);
            for(const data of packets){
                wsConn.onmessage({data:JSON.stringify({type:'desktop_format',codec:'jpeg',encoder:'builtin',preset:'auto'})});
                wsConn.onmessage({data});
            }
            return true;
        })()`);
        const report = await until(() => evaluate(`(() => {
            const report = document.getElementById('tool-report').textContent, hud = document.getElementById('remote-hud');
            return wsConn.sent.length === 3 && !hud.hidden && report.includes('17×19') && hud.textContent === report.split('\\n')[0] && report;
        })()`), 'two JPEG ACKs and matching live Session and HUD statistics');
        assert.deepEqual(await evaluate('wsConn.sent.map(m=>m.type || m.frame_window)'), [2, 'frame_ack', 'frame_ack']);
        assert.deepEqual(await evaluate('wsConn.pixels'), [[255,255],[255,0]], 'ACKs follow the full JPEG and the offset patch in order');
        assert.match(report, /^JPEG · \d+ FPS · \d+\.\d{2} Mb\/s · (?:\d+|—) ms\n17×19 · /);
        // A real Annex B access unit, generated with FFmpeg libx264 baseline
        // (one red 18x20 frame, SEI removed), exercises the actual browser decoder.
        const h264 = await evaluate(`(async () => {
            if (!desktopVideoAvailable()) return {available:false};
            const support=await VideoDecoder.isConfigSupported({codec:'avc1.42C00A',codedWidth:18,codedHeight:20,optimizeForLatency:true});
            const target=document.createElement('canvas'), paint=target.getContext('2d');
            let renderer;
            const result=await new Promise(resolve=>{
                renderer=createDesktopFrameRenderer(target,paint,()=>true,codec=>resolve({failed:codec}),codec=>resolve({codec,pixel:[...paint.getImageData(0,0,1,1).data],width:target.width,height:target.height}),()=>true);
                const raw=Uint8Array.from(atob('AAAAAQkQAAAAAWdCwAraJeInwEQAAAMABAAAAwAKPEiagAAAAAFozg/IAAABZYiEOhGKAAIY8cAAQPY4AAh5Sdde'), c=>c.charCodeAt(0));
                const data=new ArrayBuffer(16+raw.length),view=new DataView(data);
                [0,0,17,19].forEach((n,i)=>view.setInt32(i*4,n,true));new Uint8Array(data,16).set(raw);
                renderer.push({type:'desktop_format',codec:'h264',video_protocol:1,bitstream:'annexb',codec_string:'avc1.42C00A',width:17,height:19,coded_width:18,coded_height:20,stream_id:1,sequence:1,timestamp:1000,key:true,packet_bytes:data.byteLength});
                renderer.push(data);
            });
            renderer.stop();return {available:true,supported:support.supported,...result};
        })()`);
        if (h264.available && h264.supported) {
            assert.equal(h264.codec, 'h264', 'a supported real H264 frame must decode, not silently reconnect');
            assert.deepEqual([h264.width,h264.height], [17,19], 'even padding is cropped to visible dimensions');
            assert.ok(h264.pixel[0]>200 && h264.pixel[1]<40 && h264.pixel[2]<40, 'H264 paints actual red pixels');
        } else if (h264.available) assert.equal(h264.failed, 'h264', 'unsupported exact codec requests JPEG fallback');
        console.log('Browser H264 capability/actual decode:', h264);
        await panel('clipboard');
        await activate('#tool-paste');
        const clipboardPreferences = () => evaluate(`(() => {
            const saved = JSON.parse(localStorage.getItem(RDP_STORAGE_KEY));
            return [clipC2S, clipS2C, saved.clipC2S, saved.clipS2C];
        })()`);
        assert.deepEqual(await clipboardPreferences(), [true,false,true,false], 'Paste enables and saves only client-to-server sync');
        await activate('#tool-receive');
        assert.deepEqual(await clipboardPreferences(), [true,true,true,true], 'Receive independently enables and saves server-to-client sync');
        await panel('stream');
        await activate('.rdp-profiles [data-profile="smooth"]');
        assert.deepEqual(await evaluate('[wsConn.sent.at(-1).fps, document.querySelector(".rdp-profiles [aria-pressed=true]").dataset.profile]'), [60, 'smooth']);
        await evaluate(`const fps = document.getElementById('setting-fps'); fps.value=120; fps.dispatchEvent(new Event('change'));true`);
        assert.equal(await evaluate('wsConn.sent.at(-1).fps'), 120);
        await evaluate('remoteSave.then(()=>true)');
        await evaluate(`document.querySelector('#setting-monitor').replaceChildren(); startWebSocketRDP(getCurrentCfg())`);
        assert.deepEqual(await evaluate('[document.getElementById("tool-hud").checked,document.getElementById("remote-hud").hidden]'), [true,true], 'disconnect hides the HUD while keeping its preference');
        await panel('session');
        assert.doesNotMatch(await evaluate('document.getElementById("tool-report").textContent'), /17×19|JPEG/, 'Session clears stale display and codec information');
        for (const codec of ['raw', 'h264', 'jpeg']) {
            const saved = {codec,encoder:'h264_nvenc',preset:'p6',decoder:'prefer-hardware',monitorKey:'local:2',clipC2S:true,clipS2C:codec==='h264',resolution:'1280x720',showFps:codec==='jpeg'?'true':true};
            const view = { speed: '125', ...(codec === 'h264' ? { hud: false } : {}) };
            await evaluate(`localStorage.setItem(RDP_STORAGE_KEY,${JSON.stringify(JSON.stringify(saved))});
                localStorage.setItem('winmng.remote.view.v1',${JSON.stringify(JSON.stringify(view))});true`);
            await call('Page.navigate', {url:url+'?saved='+codec});
            await until(() => evaluate(`location.search==='?saved=${codec}' && !!window.finishDisplays && Object.hasOwn(remoteControls,'fast_mode')`), 'saved display discovery and complete settings GET');
            assert.deepEqual(await evaluate(`['fps','scale','quality'].map(name=>document.getElementById('val-'+name).textContent)`),
                [remoteSettings.fps, Math.round(remoteSettings.scale * 100), remoteSettings.quality].map(String),
                'server values update stream labels while display discovery is still pending');
            assert.deepEqual(await evaluate('JSON.parse(localStorage.getItem(RDP_STORAGE_KEY))'),
                {...(codec==='raw'?{}:{codec}),encoder:'h264_nvenc',preset:'p6',monitorKey:'local:2',clipC2S:true,clipS2C:saved.clipS2C,resolution:'1280x720'}, 'retain supported choices, remove obsolete fields and preserve local settings');
            assert.deepEqual(await evaluate(`[JSON.parse(localStorage.getItem('winmng.remote.view.v1')),document.getElementById('tool-hud').checked,document.getElementById('remote-hud').hidden]`),
                [codec === 'raw' ? { ...view, hud:true } : view, codec === 'raw', true], 'only an explicit FPS opt-in migrates, preserving any prior HUD choice and waiting for first draw');
            await activate('#remote-tools-btn');
            await panel('clipboard');
            assert.deepEqual(await evaluate('[document.querySelector("#tool-clipboard #tool-paste").checked,document.querySelector("#tool-clipboard #tool-receive").checked]'),
                [true, saved.clipS2C], 'Clipboard reflects both saved sync directions');
            assert.equal(await evaluate('document.getElementById("tool-rescan").disabled'), true, 'manual rescan waits for initial discovery');
            await panel('stream');
            await activate('.rdp-profiles [data-profile="smooth"]');
            await evaluate('remoteSave.then(()=>true)');
            assert.deepEqual(await evaluate('[displayRequests,settingsReads]'), [1,1], 'opening Tools reuses the initial display and settings requests');
            assert.equal(await evaluate('streamStarts'), 0, 'wait for the selected monitor');
            await evaluate('finishDisplays();true');
            await until(() => evaluate('!!window.openStream && !document.getElementById("tool-rescan").disabled'), 'saved display starts a stream');
            await evaluate(`const resolution=document.querySelector('#setting-resolution');resolution.value='854x480';resolution.dispatchEvent(new Event('change',{bubbles:true}));true`);
            await evaluate('openStream();true');
            assert.equal(await evaluate('streamStarts'), 1);
            const video = codec === 'h264' && await evaluate('desktopVideoAvailable()');
            assert.deepEqual(await evaluate('wsConn.sent'), [{codec:video?'h264':'jpeg',encoder:video?'h264_nvenc':'builtin',preset:video?'p6':'auto',fast_mode:false,monitor:2,session_id:null,
                ...(video?{video_protocol:1}:{}),fps:60,quality:65,scale:0.7,resolution:'854x480',frame_ack:true,frame_window:2}], 'the first handshake uses current codec capability, profile and resolution');
            assert.deepEqual(await evaluate('(()=>{const {monitorKey,clipC2S,clipS2C}=JSON.parse(localStorage.getItem(RDP_STORAGE_KEY));return [monitorKey,clipC2S,clipS2C];})()'),
                ['local:2',true,saved.clipS2C], 'stream settings preserve the display and both clipboard preferences');
        }
        // Tools owns the complete settings request and preserves all stream choices.
        remoteSettings = { ...defaultSettings, codec: 'h264', encoder: 'cpu', preset: 'veryslow', fast_mode: true };
        await evaluate('localStorage.removeItem(RDP_STORAGE_KEY);true');
        let writesBefore = settingsWrites.length;
        await call('Page.navigate', { url: url+'?settings-roundtrip' });
        await until(() => evaluate('location.search==="?settings-roundtrip" && !initialDiscovery'), 'server codec settings with no local overrides');
        await activate('#remote-tools-btn');
        await panel('stream');
        const expectedChoices = {codec:'h264',encoder:'cpu',preset:'veryslow',fast_mode:true};
        assert.deepEqual(await evaluate('getStreamChoices()'), expectedChoices, 'fresh browser inherits the complete server choices');
        assert.equal(settingsWrites.length, writesBefore, 'loading server choices does not PUT defaults back');
        for (const [name, value] of [['codec','jpeg'], ['codec','h264'], ['encoder','h264_nvenc'], ['preset','p6'], ['fast-mode',false], ['fast-mode',true]]) {
            writesBefore = settingsWrites.length;
            await evaluate(`(() => {
                const field=document.getElementById('setting-${name}');
                field.${name==='fast-mode'?'checked':'value'}=${JSON.stringify(value)};
                field.dispatchEvent(new Event('change',{bubbles:true}));return true;
            })()`);
            await until(() => settingsWrites.length === writesBefore+1, 'one settings PUT from '+name+' change');
            await evaluate('remoteSave.then(()=>true)');
            expectedChoices[name==='fast-mode'?'fast_mode':name] = value;
            assert.deepEqual(await evaluate('getStreamChoices()'), expectedChoices, 'a change and its full API response cannot reset this or another selection');
            assert.deepEqual(settingsWrites.at(-1), {fps:25,quality:70,scale:0.7,...expectedChoices}, 'real HTTP PUT includes each preferred setting but not input permission');
            assert.deepEqual(remoteSettings, {...defaultSettings,...expectedChoices}, 'test API really stores the whole request');
            assert.equal(await evaluate('remoteInputEnabled'), true, 'saving codec settings cannot change input permission');
        }
        assert.equal(await evaluate('document.getElementById("val-fast-mode").textContent'), 'On');
        const savedChoices = await evaluate('getStreamChoices()');
        // An upgraded server returning new defaults cannot overwrite this
        // browser's already saved H264/GPU/preset/Fast choices on reload.
        remoteSettings = { ...defaultSettings };
        writesBefore = settingsWrites.length;
        await reload('!initialDiscovery', 'local preferences against reset server defaults');
        assert.deepEqual(await evaluate('getStreamChoices()'), savedChoices);
        assert.equal(settingsWrites.length, writesBefore);
        remoteSettings = { ...defaultSettings, ...savedChoices };
        await evaluate('localStorage.removeItem(RDP_STORAGE_KEY);true');
        await reload('!initialDiscovery', 'persisted server settings in a fresh viewer');
        assert.deepEqual(await evaluate('getStreamChoices()'), savedChoices, 'server roundtrip restores all choices without local storage');
        assert.equal(await evaluate('localStorage.getItem(RDP_STORAGE_KEY)'), null, 'GET does not pin inherited server settings in local storage');
        assert.equal(settingsWrites.length, writesBefore);
        remoteSettings = { ...defaultSettings };
        // Discovered displays can share a monitor number. Keep their stable
        // source identity through DOM selection, refreshes and both transports.
        const firstSource = 'a'.repeat(64), secondSource = 'b'.repeat(64);
        const sourceKey = source => `source:${source}:monitor:1`;
        const sourceDisplays = [
            { source: firstSource, monitor: 1, backend: 'x11', display: ':1', label: '<img src=x onerror="window.__unsafeDisplay=true"> · X11 :1' },
            { source: secondSource, monitor: 1, backend: 'wayland', display: 'wayland-0', label: 'Wayland · Tiếng Việt 🎉' }
        ];
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
            if(location.search!=='?sources') return;
            window.__sourceDisplays=${JSON.stringify(sourceDisplays)};
            window.__sourceListRequests=[];window.__sourceClipboard=[];
            const original=window.fetch;
            window.fetch=(input,options={})=>{
                if(input==='/api/monitor/list' || input==='/api/monitor/list?refresh=1') {
                    window.__sourceListRequests.push(input);
                    return Promise.resolve(new Response(JSON.stringify(window.__sourceDisplays)));
                }
                const url=new URL(typeof input==='string'?input:input.url,location.href);
                if(url.pathname==='/api/clipboard') {
                    window.__sourceClipboard.push({url:url.pathname+url.search,body:options.body ? JSON.parse(options.body) : null});
                    return Promise.resolve(new Response('{"text":""}'));
                }
                return original(input,options);
            };
        })();` });
        await evaluate(`localStorage.setItem(RDP_STORAGE_KEY,JSON.stringify({codec:'jpeg',monitorKey:'local:1',clipC2S:true}));true`);
        await call('Page.navigate', { url: url+'?sources' });
        await until(() => evaluate('location.search==="?sources" && !initialDiscovery && streamStarts===1'), 'source discovery from legacy preferences');
        assert.deepEqual(await evaluate('[...document.getElementById("setting-monitor").options].map(opt=>({value:opt.value,source:opt.dataset.source,label:opt.textContent,children:opt.children.length}))'),
            sourceDisplays.map(display => ({ value: sourceKey(display.source), source: display.source, label: display.label, children: 0 })),
            'real option elements preserve distinct identities and render display labels as text');
        assert.equal(await evaluate('window.__unsafeDisplay===undefined'), true);
        assert.equal(await evaluate('getCurrentCfg().source'), firstSource);
        await evaluate('openStream();true');
        assert.deepEqual(await evaluate('[wsConn.sent[0].source,wsConn.sent[0].monitor,wsConn.sent[0].session_id]'), [firstSource,1,null]);
        await evaluate('(async()=>{__sourceDisplays.reverse();await refreshDisplays();return true;})()');
        assert.deepEqual(await evaluate('[getCurrentCfg().source,streamStarts]'), [firstSource,1], 'a reordered cached scan retains a migrated source before any preference save');
        assert.deepEqual(await evaluate('__sourceListRequests'), ['/api/monitor/list','/api/monitor/list']);
        await evaluate(`const sourceSelect=document.getElementById('setting-monitor');sourceSelect.value=${JSON.stringify(sourceKey(secondSource))};sourceSelect.dispatchEvent(new Event('change',{bubbles:true}));openStream();true`);
        assert.deepEqual(await evaluate('[wsConn.sent[0].source,JSON.parse(localStorage.getItem(RDP_STORAGE_KEY)).monitorKey,__remoteSockets[0].readyState]'),
            [secondSource,sourceKey(secondSource),3], 'the real monitor change handler saves the source and replaces the stream');
        await evaluate(`sendAction('text',{text:'before paint'});clipboardSync.write('before paint');true`);
        assert.deepEqual(await evaluate('[__remoteActions.length,__sourceClipboard.length]'), [0,0]);
        await drawDesktop();
        await evaluate(`(async()=>{await sendAction('text',{text:'Nguồn Wayland 🎉'});clipboardSync.write('Clipboard tiếng Việt');return true;})()`);
        await until(() => evaluate('__sourceClipboard.length===1'), 'source clipboard upload');
        assert.deepEqual(await evaluate('__remoteActions.at(-1)'), {action:'text',type:'mouse',monitor:1,session_id:null,source:secondSource,text:'Nguồn Wayland 🎉'});
        assert.deepEqual(await evaluate('__sourceClipboard[0]'), {url:'/api/clipboard',body:{monitor:1,session_id:null,source:secondSource,text:'Clipboard tiếng Việt'}});
        await evaluate(`(async()=>{
            wsConn.onmessage({data:JSON.stringify({type:'capabilities',input_ws_path:'/ws/rdp/input'})});
            const input=__remoteSockets.at(-1);input.open();
            input.onmessage({data:JSON.stringify({type:'capabilities',input_ws:true,input_ack:true})});
            await sendAction('key',{key:'Enter'});return true;
        })()`);
        assert.deepEqual(await evaluate('(()=>{const input=__remoteSockets.at(-1);return [new URL(input.url).pathname,input.sent[0].source,input.sent[1].data.source,input.sent[1].data.key,__remoteActions.length];})()'),
            ['/ws/rdp/input',secondSource,secondSource,'Enter',1], 'dedicated input handshake and action use the selected source');
        await evaluate(`(async()=>{
            __sourceDisplays=__sourceDisplays.filter(display=>display.source===${JSON.stringify(firstSource)});
            await refreshDisplays(document.getElementById('tool-rescan'));openStream();
            document.getElementById('setting-quality').value='81';await updateRDPConfig('quality');return true;
        })()`);
        assert.deepEqual(await evaluate('[__sourceListRequests.at(-1),wsConn.sent[0].source,wsConn.sent.at(-1).source,JSON.parse(localStorage.getItem(RDP_STORAGE_KEY)).monitorKey,document.getElementById("tool-rescan").disabled]'),
            ['/api/monitor/list?refresh=1',firstSource,firstSource,sourceKey(secondSource),false], 'forced refresh routes its temporary fallback while quality changes preserve the missing choice');
        await evaluate(`(async()=>{__sourceDisplays.push(${JSON.stringify(sourceDisplays[1])});await refreshDisplays();openStream();return true;})()`);
        assert.deepEqual(await evaluate('[wsConn.sent[0].source,document.getElementById("setting-monitor").value,__sourceListRequests.at(-1)]'),
            [secondSource,sourceKey(secondSource),'/api/monitor/list'], 'a cached scan restores the missing preferred source when it returns');
        await reload('!initialDiscovery && streamStarts===1 && __sourceListRequests.length===1', 'saved source after reload');
        await evaluate('openStream();true');
        assert.deepEqual(await evaluate('[getCurrentCfg().source,wsConn.sent[0].source,document.getElementById("setting-monitor").value]'),
            [secondSource,secondSource,sourceKey(secondSource)], 'source preference survives a real page reload and changed list order');
        await evaluate(`localStorage.removeItem(RDP_STORAGE_KEY);true`);
        await call('Page.navigate', {url: url+'?display-error'});
        await until(() => evaluate('rdpSwitchToken > 0 && !rdpRunning && loading.textContent === "Could not load displays."'), 'display discovery failure overlay');
        assert.deepEqual(await evaluate('[document.querySelector(".rdp-display-row span").textContent, document.querySelector("#tool-status").textContent]'), ['Could not load displays.', 'Display service unavailable']);
        await evaluate('window.retryDisplays=true;true');
        await activate('#remote-tools-btn');
        await until(() => evaluate('loading.textContent.startsWith("No displays available.")'), 'successful retry with no displays');
        assert.deepEqual(await evaluate('[document.querySelector(".rdp-display-row span").textContent, document.querySelector("#tool-status").textContent]'), ['No displays found', '']);
        await evaluate(`localStorage.removeItem('winmng.remote.view.v1');
            localStorage.setItem(RDP_STORAGE_KEY,JSON.stringify({decoder:'obsolete',showFps:true,clipC2S:true}));
            WinMNGSettings.set({language:'vi'});true`);
        await call('Page.navigate', { url: url+'?read-only-view' });
        await until(() => evaluate(`location.search==='?read-only-view' && !initialDiscovery`), 'read-only view preferences');
        assert.deepEqual(await evaluate(`[document.getElementById('tool-hud').checked,JSON.parse(localStorage.getItem(RDP_STORAGE_KEY))]`),
            [true,{showFps:true,clipC2S:true}], 'failed HUD write retains the old opt-in for the next visit');
        assert.equal(await evaluate(`document.querySelector('#tool-shortcuts button').textContent`), 'Sao chép');
        assert.equal(await evaluate(`WinMNGSettings.set({language:'en'});document.querySelector('#tool-shortcuts button').textContent`), 'Copy',
            'a viewer starting in Vietnamese can restore English shortcut names');
        await call('Page.navigate', { url: url+'?blocked-storage' });
        await until(() => evaluate(`location.search==='?blocked-storage' && !initialDiscovery`), 'blocked storage');
        await activate('#remote-tools-btn');
        assert.equal(await evaluate(`document.getElementById('tool-hud').checked`), false);
        await activate('#tool-hud');
        assert.deepEqual(await evaluate(`[document.getElementById('tool-hud').checked,document.getElementById('remote-hud').hidden]`),
            [true,true], 'HUD can be enabled in memory and still waits for a rendered frame');
        assert.deepEqual(errors, [], errors.join('\n'));
        assert.equal(apiRequests.some(url => /^\/api\/rdp\/(capabilities|codecs)/.test(url)), false, 'JPEG startup and settings skip codec discovery');
        assert.equal(apiRequests.some(url => /[?&]backend=/.test(url)), false, 'display discovery uses automatic capture');
        assert.equal(apiRequests.some(url => url.startsWith('/api/rdp/sessions')), false, 'page initialization and settings never call removed desktop session APIs');
        console.log('Remote controls source Chromium smoke passed for source selection/routing/refresh, JPEG frames, delta pixels, ACKs, stats, settings migration and HTTP roundtrip, IME focus, touch controls, keyboard layout, rotation and zoom.');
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
