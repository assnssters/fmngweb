// Trusted desktop Chromium mouse input against rendered source; APIs are
// intercepted so no capture or input reaches the host desktop.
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
        try { const value = await check(); if (value) return value; }
        catch (error) { lastError = error; }
        await pause(20);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function main() {
    if (!sourceAvailable('monitor.html')) {
        console.log('Remote PC mouse smoke skipped: monitor section not installed.');
        return;
    }
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-pc-mouse-'));
    let fixtures, server, chrome, socket;
    try {
        fixtures = await sourceFixtures();
        const html = await fs.readFile(path.join(fixtures.directory, 'monitor.html'), 'utf8');
        server = http.createServer(async (request, response) => {
            const pathname = new URL(request.url, 'http://localhost').pathname;
            if (pathname.startsWith('/static/')) {
                const file = publicAssetPath(pathname);
                if (!file) return response.writeHead(404).end();
                try {
                    const type = file.endsWith('.js') ? 'text/javascript' : file.endsWith('.css') ? 'text/css' : 'font/woff2';
                    response.writeHead(200, { 'content-type': type }).end(await fs.readFile(file));
                } catch (_) { response.writeHead(404).end(); }
            } else if (pathname.startsWith('/api/')) {
                const value = pathname === '/api/monitor/list' ? []
                    : pathname === '/api/rdp/settings' ? { backend: 'auto', allow_input: true, fps: 25, quality: 70, scale: 1 }
                        : pathname === '/api/rdp/capabilities' ? { platform: 'test' } : {};
                response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
            } else response.writeHead(200, { 'content-type': 'text/html' }).end(html);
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
        let nextId = 0;
        const pending = new Map(), errors = [];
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
                const waiter = pending.get(message.id); if (!waiter) return;
                pending.delete(message.id);
                if (message.error) waiter.reject(new Error(message.error.message)); else waiter.resolve(message.result);
            } else if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
        });
        async function evaluate(expression) {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        const settle = () => evaluate('new Promise(resolve => setTimeout(resolve,50))');
        const actions = () => evaluate('__remoteActions');
        const clear = async () => { await settle(); await evaluate('__remoteActions.length=0;true'); };
        const rect = () => evaluate('(()=>{const r=img.getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height};})()');
        const mouse = (type, x, y, button = 'none', buttons = 0, clickCount = 0, extra = {}) => call('Input.dispatchMouseEvent', { type, x, y, button, buttons, clickCount, ...extra });
        const buttonsOnly = list => list.filter(item => item.action === 'mousedown' || item.action === 'mouseup').map(item => [item.action, item.button]);
        await call('Runtime.enable'); await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
            const nativeFetch=fetch.bind(window);window.__remoteActions=[];
            window.fetch=(input,options)=>{
                const url=new URL(typeof input==='string'?input:input.url,location.href);
                if(url.pathname==='/api/monitor/action'){window.__remoteActions.push(JSON.parse(options.body));return Promise.resolve(new Response('{}',{headers:{'content-type':'application/json'}}));}
                return nativeFetch(input,options);
            };
        })();` });
        await call('Page.navigate', { url: `http://127.0.0.1:${server.address().port}/monitor` });
        await until(() => evaluate('typeof desktopTouch!=="undefined" && rdpSwitchToken>0 && !rdpRunning'), 'remote source initialization');
        await evaluate("canvas.width=1600;canvas.height=900;desktopFrameReady=true;document.getElementById('loading-txt').style.display='none';setZoom(1);true");
        await settle();
        let box = await rect();
        const point = (x, y) => ({ x: box.x + box.width * x, y: box.y + box.height * y });
        const start = point(.22, .38), end = point(.61, .62);
        assert.equal(await evaluate(`document.elementFromPoint(${start.x},${start.y})?.id`), 'interaction-layer', 'physical mouse reaches the remote surface');

        await clear();
        await mouse('mouseMoved', start.x, start.y);
        await until(async () => (await actions()).some(item => item.action === 'mousemove'), 'hover reaches remote');
        let packets = await actions();
        assert.ok(Math.abs(packets.at(-1).x_percent - .22) < .002 && Math.abs(packets.at(-1).y_percent - .38) < .002, 'hover uses rendered remote geometry');
        assert.ok(packets.every(item => item.type === 'mouse'), 'PC events use native mouse rather than touch injection');

        for (const [button, mask] of [['left', 1], ['right', 2], ['middle', 4]]) {
            await clear();
            await mouse('mousePressed', start.x, start.y, button, mask, 1);
            await until(async () => (await actions()).some(item => item.action === 'mousedown'), `${button} press sent before release`);
            await mouse('mouseReleased', start.x, start.y, button, 0, 1); await settle();
            assert.deepEqual(buttonsOnly(await actions()), [['mousedown', button], ['mouseup', button]], `${button} click has one native press and release`);
        }

        await clear();
        for (const count of [1, 2]) {
            await mouse('mousePressed', start.x, start.y, 'left', 1, count);
            await mouse('mouseReleased', start.x, start.y, 'left', 0, count);
        }
        await settle();
        assert.deepEqual(buttonsOnly(await actions()), [['mousedown', 'left'], ['mouseup', 'left'], ['mousedown', 'left'], ['mouseup', 'left']], 'desktop double click preserves both native clicks');

        await clear();
        await mouse('mousePressed', start.x, start.y, 'left', 1, 1);
        await mouse('mouseMoved', end.x, end.y, 'left', 1);
        await mouse('mouseReleased', end.x, end.y, 'left', 0, 1); await settle();
        packets = await actions();
        const down = packets.find(item => item.action === 'mousedown'), up = packets.find(item => item.action === 'mouseup');
        assert.ok(Math.abs(down.x_percent - .22) < .002 && Math.abs(down.y_percent - .38) < .002, 'fast drag starts at original pressed cell');
        assert.ok(Math.abs(up.x_percent - .61) < .002 && Math.abs(up.y_percent - .62) < .002, 'fast drag releases at destination');

        await clear();
        await mouse('mousePressed', start.x, start.y, 'left', 1, 1);
        await mouse('mousePressed', start.x, start.y, 'right', 3, 1);
        await mouse('mousePressed', start.x, start.y, 'middle', 7, 1);
        await mouse('mouseReleased', end.x, end.y, 'right', 5, 1);
        await mouse('mouseReleased', end.x, end.y, 'left', 4, 1);
        await mouse('mouseReleased', end.x, end.y, 'middle', 0, 1); await settle();
        assert.deepEqual(buttonsOnly(await actions()), [
            ['mousedown', 'left'], ['mousedown', 'right'], ['mousedown', 'middle'],
            ['mouseup', 'right'], ['mouseup', 'left'], ['mouseup', 'middle']
        ], 'chorded left/right/middle presses and intermediate releases stay balanced');

        await clear();
        await mouse('mousePressed', start.x, start.y, 'left', 1, 1);
        await mouse('mouseMoved', 2, 2, 'left', 1);
        await mouse('mouseReleased', 2, 2, 'left', 0, 1); await settle();
        packets = await actions();
        assert.deepEqual(buttonsOnly(packets), [['mousedown', 'left'], ['mouseup', 'left']], 'pointer capture releases outside the remote surface');
        assert.ok(packets.every(item => item.x_percent >= 0 && item.x_percent <= 1 && item.y_percent >= 0 && item.y_percent <= 1), 'captured coordinates remain clamped to desktop');

        await clear();
        await mouse('mousePressed', start.x, start.y, 'left', 1, 1);
        await mouse('mousePressed', start.x, start.y, 'right', 3, 1);
        await evaluate("window.dispatchEvent(new Event('blur'));true"); await settle();
        await mouse('mouseReleased', start.x, start.y, 'right', 1, 1);
        await mouse('mouseReleased', start.x, start.y, 'left', 0, 1); await settle();
        assert.deepEqual(buttonsOnly(await actions()), [['mousedown', 'left'], ['mousedown', 'right'], ['mouseup', 'left'], ['mouseup', 'right']], 'losing window focus releases each held remote button once');

        await clear();
        await mouse('mouseMoved', start.x, start.y);
        await mouse('mouseWheel', start.x, start.y, 'none', 0, 0, { deltaX: 0, deltaY: 80 });
        await until(async () => (await actions()).some(item => item.action === 'scroll'), 'desktop wheel scroll');
        assert.equal((await actions()).find(item => item.action === 'scroll').delta, -240, 'physical wheel sends the correct remote direction');
        await clear();
        await mouse('mouseWheel', start.x, start.y, 'none', 0, 0, { deltaX: 0, deltaY: -80, modifiers: 2 }); await settle();
        assert.equal((await actions()).filter(item => item.action === 'scroll').length, 0, 'Ctrl + wheel zooms locally without remote scrolling');
        assert.ok(await evaluate('zoomLevel>1'), 'Ctrl + wheel increases zoom');
        box = await rect();
        const zoomPoint = point(.45, .45);
        await clear(); await mouse('mouseMoved', zoomPoint.x, zoomPoint.y); await settle();
        packets = await actions();
        assert.ok(Math.abs(packets.at(-1).x_percent - .45) < .003 && Math.abs(packets.at(-1).y_percent - .45) < .003, 'pointer maps correctly after zoom');
        assert.deepEqual(errors, [], 'desktop mouse path causes no browser exceptions');
        console.log('Remote PC mouse Chromium smoke passed: hover, immediate left/right/middle, double click, original drag position, three-button chords, outside capture, blur cleanup, wheel and zoom coordinates. Host desktop never receives input.');
    } finally {
        socket?.close();
        if (chrome && chrome.exitCode === null) {
            chrome.kill('SIGTERM');
            await Promise.race([once(chrome, 'exit'), pause(4000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) chrome.kill('SIGKILL');
        }
        if (server) await new Promise(resolve => server.close(resolve));
        await fixtures?.cleanup();
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
