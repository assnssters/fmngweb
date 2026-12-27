// Complete shipped client in Chromium. Inline its own assets into a secure
// file page; authenticated settings GET/PUT still reach BINARY with temp data.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const decodeAttribute = value => value.replace(/&#(x[0-9a-f]+|[0-9]+);/gi, (_, code) => String.fromCodePoint(code[0].toLowerCase() === 'x' ? parseInt(code.slice(1), 16) : Number(code))).replace(/&amp;/g, '&');
async function until(check, label, timeout = 12000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        if (await check()) return;
        await pause(30);
    }
    throw new Error('Timed out: ' + label);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'child shutdown', 5000).catch(() => child.kill('SIGKILL'));
}
async function main() {
    assert.ok(process.argv[2], 'provide the winmng binary path');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-view-only-'));
    let server, chrome, socket;
    try {
        const root = path.join(temporary, 'data');
        await fs.mkdir(root);
        await fs.writeFile(path.join(root, 'config.json'), JSON.stringify({ host: '127.0.0.1', port: 0 }));
        const executable = path.resolve(process.argv[2]), password = 'view-only-smoke-temporary';
        const setup = spawn(executable, ['--root', root, '--setpass', password], { cwd: temporary, stdio: 'pipe' });
        let setupErrors = '';
        setup.stderr.on('data', bytes => { setupErrors += bytes; });
        assert.equal((await once(setup, 'exit'))[0], 0, setupErrors);
        server = spawn(executable, ['--root', root], { cwd: temporary, stdio: 'pipe' });
        let logs = '';
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        await until(() => /listening on (http:\/\/[^\s]+)/.test(logs), 'temporary server');
        const base = logs.match(/listening on (http:\/\/[^\s]+)/)[1];
        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: new URLSearchParams({ password })
        });
        assert.ok([302, 303].includes(login.status), 'temporary password logs in');
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function request(url, options = {}) {
            const response = await fetch(base + url, { ...options, headers: { ...options.headers, cookie } });
            return { status: response.status, body: await response.text() };
        }
        let html = (await request('/monitor')).body;
        assert.match(html, /id="setting-view-only"/, 'View only is embedded in the supplied binary');
        assert.doesNotMatch(html, /id="(?:setting-allow-input|remote-settings-btn|rdp-settings-modal|tutorial-modal)"/, 'old switch and separate settings dialogs are removed');
        for (const match of [...html.matchAll(/<script\b[^>]*\bsrc="([^"]+)"[^>]*><\/script>/g)]) {
            const asset = await request(decodeAttribute(match[1]));
            assert.equal(asset.status, 200, match[1]);
            html = html.replace(match[0], () => '<script>' + asset.body.replace(/<\/script/gi, '<\\/script') + '</script>');
        }
        for (const match of [...html.matchAll(/<link\b[^>]*\brel="stylesheet"[^>]*\bhref="([^"]+)"[^>]*>/g)]) {
            const asset = await request(decodeAttribute(match[1]));
            assert.equal(asset.status, 200, match[1]);
            html = html.replace(match[0], () => '<style>' + asset.body + '</style>');
        }
        const bridge = '<script>'
            + 'window.__fetches=[];window.__fetchLog=[];window.__fetchWaiters=new Map();let fetchId=0;'
            + 'window.fetch=(input,options={})=>new Promise((resolve,reject)=>{'
            + 'const request={id:++fetchId,url:typeof input==="string"?input:input.url,method:options.method||"GET",body:options.body||null};'
            + '__fetches.push(request);__fetchLog.push(request);__fetchWaiters.set(request.id,{resolve,reject});'
            + 'options.signal?.addEventListener("abort",()=>{__fetchWaiters.delete(request.id);reject(new DOMException("Aborted","AbortError"));},{once:true});});'
            + 'window.__resolveFetch=(id,status,body)=>{const waiter=__fetchWaiters.get(id);if(!waiter)return;__fetchWaiters.delete(id);waiter.resolve(new Response(body,{status,headers:{"content-type":"application/json"}}));};'
            + '</script>';
        html = html.replace('<head>', '<head>' + bridge);
        const page = path.join(temporary, 'monitor.html');
        await fs.writeFile(page, html);
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--disable-extensions', '--no-first-run',
            '--disable-dev-shm-usage', '--remote-debugging-port=0',
            '--user-data-dir=' + path.join(temporary, 'profile'), pathToFileURL(page).href
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        let chromeLogs = '';
        chrome.stderr.on('data', bytes => { chromeLogs += bytes; });
        await until(() => /DevTools listening on (ws:\/\/[^\s]+)/.test(chromeLogs), 'Chromium debugger');
        const debuggerUrl = chromeLogs.match(/DevTools listening on (ws:\/\/[^\s]+)/)[1];
        const targets = await (await fetch(debuggerUrl.replace('ws:', 'http:').split('/devtools/')[0] + '/json/list')).json();
        socket = new WebSocket(targets.find(target => target.type === 'page').webSocketDebuggerUrl);
        await once(socket, 'open');
        let nextId = 0;
        const pending = new Map(), errors = [];
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data);
            if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
            const job = pending.get(message.id);
            if (!job) return;
            pending.delete(message.id);
            if (message.error) job.reject(new Error(message.error.message)); else job.resolve(message.result);
        });
        const call = (method, params = {}) => new Promise((resolve, reject) => {
            const id = ++nextId;
            const timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 12000);
            pending.set(id, {
                resolve(value) { clearTimeout(timer); resolve(value); }, reject(error) { clearTimeout(timer); reject(error); }
            });
            socket.send(JSON.stringify({ id, method, params }));
        });
        const evaluate = async expression => {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        };
        await call('Runtime.enable');
        await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 800, deviceScaleFactor: 1, mobile: false });
        let failSave = false, failedReleases = 0;
        async function pump() {
            const requests = await evaluate('window.__fetches?.splice(0)||[]');
            for (const item of requests) {
                let result;
                if (item.url === '/api/rdp/settings') {
                    if (failSave && item.method === 'PUT') result = { status: 500, body: JSON.stringify({ error: 'Injected settings failure' }) };
                    else result = await request(item.url, { method: item.method, headers: { 'content-type': 'application/json' }, ...(item.body ? { body: item.body } : {}) });
                } else if (item.url === '/api/monitor/list') result = { status: 200, body: '[]' };
                else if (item.url === '/api/rdp/capabilities') result = { status: 200, body: '{"codecs":[]}' };
                else if (item.url === '/api/monitor/action') {
                    const action = JSON.parse(item.body).action;
                    result = action === 'mouseup' && failedReleases-- > 0
                        ? { status: 503, body: '{"error":"Injected release failure"}' }
                        : { status: 200, body: '{}' };
                    failedReleases = Math.max(0, failedReleases);
                }
                else throw new Error('Unexpected browser API request: ' + item.url);
                await evaluate('__resolveFetch(' + item.id + ',' + result.status + ',' + JSON.stringify(result.body) + ')');
            }
        }
        async function settled(check, label) {
            await until(async () => { await pump(); return evaluate(check); }, label);
        }
        await settled('typeof remoteKeyboard!=="undefined" && rdpSwitchToken>0 && !rdpRunning', 'complete embedded client initialization');
        const state = () => evaluate(`(() => {
            const button = document.getElementById('setting-view-only'), cursor = document.getElementById('remote-cursor');
            const style = getComputedStyle(cursor), slash = getComputedStyle(cursor,'::after');
            const status = document.querySelector('#remote-tools-modal #tool-status');
            return {
                checked:button.checked, disabled:button.disabled, role:button.getAttribute('role'), enabled:remoteInputEnabled,
                width:parseFloat(style.width), height:parseFloat(style.height), visibility:style.visibility,
                slash:{content:slash.content,width:parseFloat(slash.width),height:parseFloat(slash.height),top:parseFloat(slash.top),transform:slash.transform},
                status:status.textContent, statusVisible:!!status.getClientRects().length
            };
        })()`);
        let current = await state();
        assert.deepEqual([current.checked, current.enabled, current.role], [true, false, 'switch'], 'default config means View only enabled');
        assert.deepEqual([current.width, current.height], [12, 16], 'view-only cursor is smaller than control cursor');
        assert.notEqual(current.slash.content, 'none', 'view-only cursor contains a marker');
        assert.ok(current.slash.width > 0 && current.slash.height > 0 && current.slash.top >= current.height - 1 && current.slash.transform !== 'none', 'small diagonal slash sits below cursor');
        const pointFor = selector => evaluate(`(() => {
            const el = document.querySelector(${JSON.stringify(selector)});
            if (!el || el.disabled) return null;
            const r = el.getBoundingClientRect(), x = r.x+r.width/2, y = r.y+r.height/2;
            return el.contains(document.elementFromPoint(x,y)) ? {x,y} : null;
        })()`);
        const click = async selector => {
            // Changing panels can move the whole dialog as its height changes.
            await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
            const point = await pointFor(selector);
            assert.ok(point, `visible, enabled and reachable: ${selector}`);
            await call('Input.dispatchMouseEvent', { type: 'mousePressed', button: 'left', clickCount: 1, ...point });
            await call('Input.dispatchMouseEvent', { type: 'mouseReleased', button: 'left', clickCount: 1, ...point });
        };
        async function openTools() {
            const start = await evaluate('__fetchLog.length');
            await click('#remote-tools-btn');
            await settled('__fetches.length===0 && __fetchWaiters.size===0', 'Tools refresh');
            assert.equal(await evaluate('document.activeElement.id'), 'tool-close', 'Tools focuses Close on open');
            assert.deepEqual(await evaluate(`__fetchLog.slice(${start}).filter(r=>r.method==='GET').map(r=>r.url).sort()`),
                ['/api/monitor/list','/api/rdp/settings'], 'each open refreshes displays and input permission once');
        }
        async function closeTools() {
            await click('#tool-close');
            assert.equal(await evaluate('document.getElementById("remote-tools-modal").getClientRects().length'), 0, 'Close dismisses Tools');
        }
        await openTools();
        const panels = await evaluate('[...document.querySelectorAll("#tool-nav [data-panel]")].map(b=>b.dataset.panel)');
        assert.ok(panels.includes('session') && panels.includes('stream') && panels.includes('clipboard'));
        for (const panel of panels) {
            await click(`#tool-nav [data-panel="${panel}"]`);
            assert.equal(await evaluate('document.querySelector("#tool-nav [aria-pressed=true]").dataset.panel'), panel);
            assert.ok(await pointFor('#remote-tools-modal .rdp-dialog-header #setting-view-only[role=switch]'), `View only is reachable from ${panel}`);
        }
        await click('#tool-nav [data-panel="stream"]');
        await click('#setting-view-only');
        current = await state();
        assert.equal(current.disabled, true, 'switch cannot submit twice during save');
        assert.equal(current.enabled, false, 'input remains blocked while server permission changes');
        await settled('!document.getElementById("setting-view-only").disabled', 'allow input save');
        current = await state();
        assert.deepEqual([current.checked, current.enabled], [false, true]);
        assert.deepEqual([current.width, current.height], [17, 23], 'control cursor returns to original dimensions');
        assert.equal(JSON.parse((await request('/api/rdp/settings')).body).allow_input, true, 'View only off persists allow_input:true');
        await closeTools();
        await evaluate('canvas.width=640;canvas.height=480;desktopFrameReady=true;document.getElementById("loading-txt").style.display="none";setZoom(1);true');
        const surface = await evaluate('(()=>{const r=interactionLayer.getBoundingClientRect();return {x:r.x+r.width*.4,y:r.y+r.height*.4};})()');
        await call('Input.dispatchMouseEvent', { type: 'mouseMoved', ...surface });
        assert.equal((await state()).visibility, 'hidden', 'desktop control mode uses the normal system cursor');
        await settled('__fetches.length===0', 'allowed pointer fixture');
        await openTools();
        await click('#tool-nav [data-panel="clipboard"]');
        await click('#setting-view-only');
        assert.equal((await state()).enabled, false, 'View only immediately stops input before save response');
        await settled('!document.getElementById("setting-view-only").disabled', 'View only save');
        assert.equal(JSON.parse((await request('/api/rdp/settings')).body).allow_input, false, 'View only on persists allow_input:false');
        assert.equal((await request('/api/monitor/action', {method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({action:'key',key:'Enter',monitor:1})})).status, 403, 'actual binary rejects remote input when View only is enabled');
        await closeTools();
        await evaluate('desktopFrameReady=true;__fetchLog.length=0;true');
        await call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: surface.x + 20, y: surface.y + 20 });
        current = await state();
        assert.deepEqual([current.visibility, current.width, current.height], ['visible', 12, 16], 'mouse displays the small slashed view-only cursor');
        await call('Input.dispatchMouseEvent', { type: 'mouseMoved', pointerType: 'pen', x: surface.x + 30, y: surface.y + 25 });
        assert.equal((await state()).visibility, 'visible', 'pen hover also reveals the view-only cursor');
        await call('Input.dispatchMouseEvent', { type: 'mousePressed', button: 'left', clickCount: 1, x: surface.x + 20, y: surface.y + 20 });
        await call('Input.dispatchMouseEvent', { type: 'mouseReleased', button: 'left', clickCount: 1, x: surface.x + 20, y: surface.y + 20 });
        await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
        await call('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
        await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, ...surface }] });
        await call('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ id: 1, x: surface.x + 35, y: surface.y + 10 }] });
        await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
        current = await state();
        assert.deepEqual([current.visibility, current.width, current.height], ['visible', 12, 16], 'touch retains the small slashed cursor');
        await pause(100);
        assert.deepEqual(await evaluate('__fetchLog.filter(item=>item.url==="/api/monitor/action")'), [], 'view-only mouse, touch and keyboard never reach input transport');
        await evaluate('clipC2S=true;document.getElementById("setting-monitor").appendChild(new Option("Fixture","local:1"));clipboardSync.write("View only clipboard must stay local");true');
        await pause(50);
        assert.deepEqual(await evaluate('__fetchLog.filter(item=>item.url==="/api/clipboard")'), [], 'view-only blocks client clipboard writes while preserving user clipboard preference');
        const zoomBefore = await evaluate('zoomLevel');
        await evaluate('setZoom(zoomLevel*1.25);true');
        assert.ok((await evaluate('zoomLevel')) > zoomBefore, 'View only retains local zoom controls');
        failSave = true;
        await openTools();
        await click('#setting-view-only');
        await settled('!document.getElementById("setting-view-only").disabled', 'failed save handled');
        current = await state();
        assert.deepEqual([current.checked, current.enabled], [true, false], 'failed save restores confirmed View only state');
        assert.equal(current.statusVisible, true, 'save errors are visible in Tools');
        assert.match(current.status, /Injected settings failure/);
        assert.equal(JSON.parse((await request('/api/rdp/settings')).body).allow_input, false, 'failed save keeps persisted permission');
        failSave = false;
        await click('#setting-view-only');
        await settled('!document.getElementById("setting-view-only").disabled', 're-enable control for cleanup regression');
        const press = async () => {
            await evaluate('desktopFrameReady=true;sendAction("mousedown",{button:"left",x_percent:.4,y_percent:.4});true');
            await settled('desktopHttpPending===0', 'HTTP press finishes');
        };
        await press();
        failedReleases = 1;
        await evaluate('sendAction("mouseup",{button:"left",x_percent:.4,y_percent:.4});true');
        // Answer only the original request. Leave the automatic retry pending
        // so that View only has to wait for it before changing the permission.
        await pump();
        const pendingRelease = '__fetches.some(r=>r.url==="/api/monitor/action" && JSON.parse(r.body).action==="mouseup")';
        await until(() => evaluate(pendingRelease), 'automatic release retry');
        assert.deepEqual(await evaluate('[desktopHttpButtons.size,desktopHttpPending]'), [1, 1], 'unconfirmed release remains tracked');
        failedReleases = 1;
        await click('#setting-view-only');
        assert.equal(await evaluate('__fetches.some(r=>r.method==="PUT")'), false, 'permission save waits for release');
        await settled('!document.getElementById("setting-view-only").disabled', 'cleanup transient failure and retry');
        const drag = await evaluate('__fetchLog.filter(r=>r.url==="/api/monitor/action").map(r=>JSON.parse(r.body)).slice(-4)');
        assert.deepEqual(drag.map(item => item.action), ['mousedown', 'mouseup', 'mouseup', 'mouseup']);
        assert.ok(Number.isSafeInteger(drag[0].drag_id) && drag.every(item => item.drag_id === drag[0].drag_id));
        assert.ok(drag.slice(2).every(item => !('x_percent' in item || 'y_percent' in item)), 'retry releases in place');
        assert.equal(await evaluate('desktopHttpButtons.size'), 0, 'confirmed cleanup clears tracked press');
        assert.equal(JSON.parse((await request('/api/rdp/settings')).body).allow_input, false);
        await click('#setting-view-only');
        await settled('!document.getElementById("setting-view-only").disabled', 're-enable for persistent cleanup failure');
        await press();
        failedReleases = 3;
        const writesBeforeFailure = await evaluate('__fetchLog.filter(r=>r.method==="PUT").length');
        await click('#setting-view-only');
        await settled('!document.getElementById("setting-view-only").disabled', 'persistent cleanup failure rollback');
        current = await state();
        assert.deepEqual([current.checked, current.enabled], [false, true], 'failed release restores confirmed control mode');
        assert.equal(current.statusVisible, true, 'release errors are visible in Tools');
        assert.match(current.status, /release remote mouse/);
        assert.equal(await evaluate('__fetchLog.filter(r=>r.method==="PUT").length'), writesBeforeFailure, 'failed cleanup prevents a permission write');
        assert.equal(JSON.parse((await request('/api/rdp/settings')).body).allow_input, true, 'failed cleanup never disables server input');
        await click('#setting-view-only');
        await settled('!document.getElementById("setting-view-only").disabled', 'cleanup retry after rollback');
        assert.equal(await evaluate('desktopHttpButtons.size'), 0);
        assert.equal(JSON.parse((await request('/api/rdp/settings')).body).allow_input, false);
        assert.deepEqual(errors, [], 'complete shipped client has no uncaught browser exception');
        console.log('View only Chromium passed: embedded Tools header, real persisted inverse settings, pending/failure states, slashed mouse/touch cursor and blocked pointer/keyboard input.');
    } finally {
        socket?.close();
        await stop(chrome);
        await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
