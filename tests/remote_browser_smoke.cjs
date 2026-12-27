// Fresh standalone binary + real Chromium gestures; host input stays isolated.
// CHROMIUM=google-chrome node tests/remote_browser_smoke.cjs ./winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { lastError = error; }
        await pause(50);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'process shutdown', 5000)
        .catch(() => child.kill('SIGKILL'));
}
async function main() {
    assert.ok(process.argv[2], 'provide a freshly built binary path');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-remote-browser-'));
    let server, chrome, socket;
    try {
        const home = path.join(temporary, 'home'), isolated = path.join(temporary, 'bin');
        await fs.mkdir(home);
        await fs.mkdir(isolated);
        const binary = path.join(isolated, process.platform === 'win32' ? 'winmng.exe' : 'winmng');
        await fs.copyFile(path.resolve(process.argv[2]), binary);
        await fs.chmod(binary, 0o755);
        const env = { ...process.env, HOME: home, USERPROFILE: home };
        const setup = spawn(binary, ['--setpass', 'remote-smoke-password'], { cwd: isolated, env, stdio: 'ignore' });
        assert.equal((await once(setup, 'exit'))[0], 0, 'isolated password setup');
        let output = '';
        server = spawn(binary, ['--host', '127.0.0.1', '--port', '0'], { cwd: isolated, env, stdio: 'pipe' });
        server.stdout.on('data', data => { output += data; });
        server.stderr.on('data', data => { output += data; });
        const base = await until(() => output.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'server listen');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run',
            '--disable-dev-shm-usage', '--remote-debugging-port=0',
            `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        let chromeOutput = '';
        chrome.stderr.on('data', data => { chromeOutput += data; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl);
        await once(socket, 'open');
        let nextId = 0;
        const pending = new Map(), errors = [];
        function call(method, params = {}) {
            const id = ++nextId;
            return new Promise((resolve, reject) => {
                const timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 20000);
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
                const waiter = pending.get(message.id);
                if (!waiter) return;
                pending.delete(message.id);
                if (message.error) waiter.reject(new Error(message.error.message));
                else waiter.resolve(message.result);
            } else if (message.method === 'Runtime.exceptionThrown') {
                errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
            }
        });
        async function evaluate(expression) {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        async function settle() { await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))'); }
        async function touches(type, points) {
            await call('Input.dispatchTouchEvent', { type, touchPoints: points.map(([id, x, y]) => ({ id, x, y })) });
        }
        async function tap(selector) {
            const point = await evaluate(`(() => {const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
            await touches('touchStart', [[1, point.x, point.y]]);
            await touches('touchEnd', []);
            await settle();
        }
        await call('Runtime.enable');
        await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
        // Capture input at the HTTP boundary; never inject into the host desktop.
        // An empty monitor list prevents capturing any host display during smoke.
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
            const nativeFetch=window.fetch.bind(window); window.__remoteActions=[]; window.__formatRequests=[];
            window.fetch=(input,options)=>{
                const url=new URL(typeof input==='string'?input:input.url,location.href);
                if(['/api/rdp/capabilities','/api/rdp/codecs'].includes(url.pathname)) window.__formatRequests.push(url.pathname);
                if(url.pathname==='/api/monitor/list') return Promise.resolve(new Response('[]',{headers:{'content-type':'application/json'}}));
                if(url.pathname==='/api/monitor/action') {window.__remoteActions.push(JSON.parse(options.body));return Promise.resolve(new Response('{}',{headers:{'content-type':'application/json'}}));}
                return nativeFetch(input,options);
            };
        })();` });
        await call('Page.navigate', { url: base + '/login' });
        await until(() => evaluate('!!document.querySelector("input[name=password]")'), 'login form');
        await evaluate('document.querySelector("input[name=password]").value="remote-smoke-password";document.querySelector("form").requestSubmit();true');
        await until(() => evaluate('location.pathname==="/"'), 'login');
        await evaluate(`localStorage.setItem('rdp_config_v2', JSON.stringify({codec:'raw',encoder:'auto',decoder:'prefer-hardware',preset:'auto',clipC2S:true}));true`);
        await call('Page.navigate', { url: base + '/monitor' });
        await until(() => evaluate('typeof createDesktopTouchController==="function" && !!document.getElementById("view-controls-btn")'), 'embedded remote client');
        // Settings and monitor discovery finish asynchronously after the page
        // script exists. Wait for the intercepted empty monitor list to reach
        // its idle state before replacing that overlay with our canvas fixture.
        await until(() => evaluate('rdpSwitchToken > 0 && !rdpRunning && document.getElementById("loading-txt").textContent === remoteText("No displays available. Start a desktop on this machine.")'), 'isolated monitor discovery settled');
        assert.deepEqual(await evaluate('JSON.parse(localStorage.getItem(RDP_STORAGE_KEY))'),
            {encoder:'auto',preset:'auto',clipC2S:true}, 'obsolete Raw/decoder preferences are removed without inventing locally saved defaults');
        assert.deepEqual(await evaluate('__formatRequests'), [], 'embedded viewer skips codec discovery');
        assert.equal(await evaluate('document.querySelectorAll("#setting-codec,#setting-encoder,#setting-preset").length'), 3);
        assert.equal(await evaluate('document.getElementById("setting-decoder")'), null);
        assert.deepEqual(await evaluate('(({codec,encoder,preset})=>[codec,encoder,preset])(desktopWireConfig(getCurrentCfg()))'), ['jpeg','builtin','auto']);
        // The fresh manager starts in View only. Use the real toggle only after
        // the empty display list and intercepted input endpoint are in place.
        assert.equal(await evaluate('remoteInputEnabled'), false);
        await evaluate('document.getElementById("setting-view-only").click()');
        await until(() => evaluate('remoteInputEnabled && !document.getElementById("setting-view-only").disabled'), 'control enabled on the isolated manager');
        await evaluate(`(() => {
            canvas.width=1600;canvas.height=900;desktopFrameReady=true;
            ctx.fillStyle='#182438';ctx.fillRect(0,0,1600,900);
            ctx.strokeStyle='#344860';ctx.lineWidth=2;
            for(let x=0;x<1600;x+=100){ctx.beginPath();ctx.moveTo(x,0);ctx.lineTo(x,900);ctx.stroke();}
            for(let y=0;y<900;y+=100){ctx.beginPath();ctx.moveTo(0,y);ctx.lineTo(1600,y);ctx.stroke();}
            ctx.fillStyle='#d8e4ef';ctx.font='32px sans-serif';ctx.fillText('Remote gesture smoke · 1600 × 900',60,80);
            document.getElementById('loading-txt').style.display='none';setZoom(1);
        })()`);
        await settle();
        const read = expression => evaluate(`(() => {${expression}})()`);
        const layout = () => read(`const rect=element=>{const r=element.getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height,right:r.right,bottom:r.bottom};};return {v:rect(remoteViewport),t:rect(document.getElementById('floating-toolbar')),dock:rect(document.getElementById('remote-toolbar-dock')),keys:rect(document.getElementById('remote-controls')),c:rect(canvas),pageWidth:document.documentElement.scrollWidth,windowWidth:innerWidth};`);
        let boxes = await layout();
        // The toolbar includes its border/padding around the 41.6px buttons.
        assert.ok(boxes.t.width >= 49 && boxes.t.width <= 54 && boxes.t.height > boxes.t.width * 4, 'five enlarged controls form a vertical sidebar');
        assert.equal(await evaluate('document.querySelectorAll("#floating-toolbar > button").length'), 5, 'sidebar has exactly five action buttons');
        assert.equal(await evaluate('document.getElementById("setting-backend")'), null, 'capture provider is detected automatically without a selector');
        assert.ok(Math.abs(boxes.dock.right - boxes.v.right) <= 1, 'sidebar touches the right screen edge');
        assert.ok(boxes.t.x + boxes.t.width <= 391, 'sidebar stays on screen');
        assert.ok(boxes.keys.y < boxes.v.bottom && boxes.keys.bottom <= boxes.v.bottom + 1, 'shortcut rows overlay the desktop at the visible bottom');
        const transparent = await evaluate(`(() => {const alpha=id=>{const color=getComputedStyle(document.getElementById(id)).backgroundColor;return color.includes('/')?parseFloat(color.split('/')[1]):color.startsWith('rgba(')?parseFloat(color.split(',')[3]):1;};return {toolbar:alpha('floating-toolbar'),keys:alpha('remote-controls')};})()`);
        assert.ok(transparent.toolbar > 0 && transparent.toolbar < 1 && transparent.keys > 0 && transparent.keys < 1, 'both control surfaces let desktop content show through');
        await tap('#remote-toolbar-handle');
        assert.equal(await evaluate('document.getElementById("remote-toolbar-handle").getAttribute("aria-expanded")'), 'false', 'handle collapses the sidebar');
        await tap('#remote-toolbar-handle');
        assert.equal(await evaluate('document.getElementById("remote-toolbar-handle").getAttribute("aria-expanded")'), 'true', 'the exposed edge handle reopens the sidebar');
        const cancelHandle=await read('const r=document.getElementById("remote-toolbar-handle").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};');
        await touches('touchStart', [[1, cancelHandle.x, cancelHandle.y]]);
        await touches('touchCancel', []);await settle();
        assert.equal(await evaluate('document.getElementById("remote-toolbar-handle").getAttribute("aria-expanded")'), 'true', 'cancelling an edge handle gesture does not collapse controls');
        assert.equal(await evaluate('document.getElementById("remote-toolbar-dock").classList.contains("dragging")'), false, 'cancelled handle releases its drag state');
        await tap('#toggle-keybar-btn');
        assert.equal(await evaluate('document.getElementById("remote-keybar").hidden'), true, 'sidebar button hides the shortcut overlay');
        const handlePoint=await read('const r=document.getElementById("remote-toolbar-handle").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};');
        await touches('touchStart', [[1, handlePoint.x, handlePoint.y]]);
        await touches('touchMove', [[1, 4, 820]]);
        await touches('touchEnd', []);await settle();
        assert.equal(await evaluate('document.getElementById("remote-toolbar-dock").dataset.side'), 'left', 'dragging the handle across the screen docks it to the left');
        boxes=await layout();
        assert.ok(Math.abs(boxes.dock.x - boxes.v.x) <= 1, 'left sidebar is flush with the viewport edge');
        const bottomToolbar=boxes.dock.bottom;
        await tap('#toggle-keybar-btn');boxes=await layout();
        assert.equal(await evaluate('document.getElementById("remote-keybar").hidden'), false);
        assert.ok(boxes.dock.bottom <= boxes.keys.y + 1 && boxes.dock.bottom < bottomToolbar - 20, 'showing shortcut keys lifts a sidebar placed at the bottom just above them');
        // Keep controls away from the native gesture samples below.
        const restoreHandle=await read('const r=document.getElementById("remote-toolbar-handle").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};');
        await touches('touchStart', [[1, restoreHandle.x, restoreHandle.y]]);
        await touches('touchMove', [[1, 386, boxes.v.y + 55]]);
        await touches('touchEnd', []);await settle();
        boxes=await layout();
        assert.ok(boxes.pageWidth <= boxes.windowWidth + 1, 'no horizontal page overflow');
        assert.equal(await evaluate('document.getElementById("remote-view-controls").hidden'), true);
        const x = boxes.v.x + boxes.v.width * 0.4, y = boxes.v.y + boxes.v.height * 0.5;
        await evaluate('__remoteActions.length=0;true');
        await touches('touchStart', [[1, x, y]]);
        await touches('touchMove', [[1, x + 30, y + 10]]);
        await touches('touchEnd', []);
        await settle();
        const moved = await evaluate('__remoteActions.filter(item=>item.action==="mousemove").at(-1)');
        assert.ok(moved && moved.x_percent > 0.5 && moved.y_percent > 0.5, 'one-finger drag moves relative cursor');
        await evaluate('__remoteActions.length=0;true');
        await touches('touchStart', [[1, x - 40, y + 30]]);
        await touches('touchEnd', []);
        await settle();
        assert.deepEqual(await evaluate('__remoteActions'), [], 'single tap defers its click while a second contact can still turn it into a drag');
        assert.equal(await evaluate('remoteTools.relaxedTap'), true, 'mobile defaults to the extended double-tap window');
        await until(() => evaluate('__remoteActions.length > 0'), 'single tap commits after the double-tap window');
        let actions = await evaluate('__remoteActions');
        assert.deepEqual(actions.map(item => item.action), ['click'], 'an independent single tap still clicks exactly once');
        const click = actions[0];
        assert.equal(click?.button, 'left');
        assert.ok(Math.abs(click.x_percent - moved.x_percent) < 0.001, 'tap clicks retained cursor');
        assert.ok(Math.abs(click.y_percent - moved.y_percent) < 0.001, 'tap preserves retained cursor height');
        await pause(500); await settle();
        assert.deepEqual(await evaluate('__remoteActions'), actions, 'single tap has no trailing duplicate click');
        // A quick second lift commits both clicks together, not a drag or a
        // new tentative tap whose timer could fire during the next gesture.
        await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
        await touches('touchStart', [[1, x, y]]); await touches('touchEnd', []);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'first quick tap sends no precursor click');
        await touches('touchStart', [[1, x, y]]);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'second quick contact suspends the tentative click');
        await touches('touchEnd', []); await settle();
        actions = await evaluate('__remoteActions');
        assert.deepEqual(actions.map(item => [item.action, item.button]), [['click', 'left'], ['click', 'left']], 'quick double-tap commits both clicks on the second lift, without waiting for another timer');
        assert.ok(actions.every(item => Math.abs(item.x_percent - moved.x_percent) < .001 && Math.abs(item.y_percent - moved.y_percent) < .001), 'double-tap keeps the retained cursor');
        await pause(500); await settle();
        assert.deepEqual(await evaluate('__remoteActions'), actions, 'quick double-tap leaves no trailing click timer');
        await evaluate('__remoteActions.length=0;true');
        await touches('touchStart', [[1, x - 40, y], [2, x + 40, y]]);
        await touches('touchEnd', []);
        await settle();
        actions = await evaluate('__remoteActions');
        assert.deepEqual(actions.filter(item => item.action === 'click').map(item => item.button), ['right']);
        await tap('#view-controls-btn');
        assert.equal(await evaluate('document.getElementById("view-controls-btn").getAttribute("aria-expanded")'), 'true');
        assert.equal(await evaluate('document.getElementById("zoom-slider").max'), '600', 'mobile zoom range extends to 600%');
        await evaluate('document.getElementById("zoom-slider").value="600";document.getElementById("zoom-slider").dispatchEvent(new Event("input",{bubbles:true}));true');
        await settle();
        assert.equal(await evaluate('zoomLevel'), 6, 'slider reaches the new maximum');
        assert.equal(await evaluate('document.getElementById("zoom-in-btn").disabled'), true);
        await tap('#zoom-out-btn');
        assert.equal(await evaluate('zoomLevel'), 5.75, 'zoom-out remains usable at the maximum');
        await tap('#zoom-in-btn');
        assert.equal(await evaluate('zoomLevel'), 6, 'zoom-in reaches the same maximum');
        await evaluate('setZoom(20);true');
        assert.equal(await evaluate('zoomLevel'), 6, 'all zoom paths share the bounded limit');
        await evaluate('document.getElementById("zoom-slider").value="173";document.getElementById("zoom-slider").dispatchEvent(new Event("input",{bubbles:true}));true');
        await settle();
        assert.ok(Math.abs(await evaluate('zoomLevel') - 1.73) < 0.001, 'range supports one percent zoom steps');
        if (process.env.REMOTE_SCREENSHOT) {
            const screenshot = await call('Page.captureScreenshot', { format: 'png' });
            await fs.writeFile(process.env.REMOTE_SCREENSHOT, Buffer.from(screenshot.data, 'base64'));
        }
        await tap('#view-controls-btn');
        await evaluate('__remoteActions.length=0;true');
        // Parallel movement continues to scroll the remote at zoom > 1.
        await touches('touchStart', [[1, x - 40, y + 30], [2, x + 40, y + 30]]);
        for (let i = 1; i <= 8; i++) await touches('touchMove', [[1, x - 40, y + 30 - i * 6], [2, x + 40, y + 30 - i * 6]]);
        await touches('touchEnd', []);
        await settle();
        actions = await evaluate('__remoteActions');
        assert.ok(actions.some(item => item.action === 'scroll'), 'two fingers scroll while zoomed');
        assert.equal(actions.filter(item => item.action === 'click').length, 0);
        // Real devices report asynchronous contact updates. A diagonal pair
        // must not lock into pinch when only the first finger moves initially.
        for (const direction of [-1, 1]) {
            await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
            const before = await evaluate('zoomLevel');
            await touches('touchStart', [[1, x - 40, y - 40], [2, x + 40, y + 40]]);
            await touches('touchMove', [[1, x - 40, y - 40 + 20 * direction], [2, x + 40, y + 40]]);
            await touches('touchMove', [[2, x + 40, y + 40 + 12 * direction], [1, x - 40, y - 40 + 20 * direction]]);
            await touches('touchEnd', []);
            await settle();
            actions = await evaluate('__remoteActions');
            assert.ok(actions.some(item => item.action === 'scroll' && item.delta * direction > 0), 'uneven short two-finger swipe scrolls in its direction');
            assert.equal(actions.filter(item => item.action === 'click').length, 0);
            assert.equal(await evaluate('zoomLevel'), before, 'uneven fingers never change local zoom');
            assert.equal(actions[0]?.action, 'mousemove', 'scroll starts by locating the retained cursor on the remote host');
            assert.equal(actions.filter(item => item.action === 'mousemove').length, 1, 'scroll movement does not defeat queue coalescing');
        }
        for (const dy of [-10, 10]) {
            await evaluate('__remoteActions.length=0;true');
            await touches('touchStart', [[1, x - 40, y], [2, x + 40, y]]);
            await touches('touchMove', [[1, x - 40, y + dy], [2, x + 40, y + dy]]);
            await touches('touchEnd', []); await settle();
            actions = await evaluate('__remoteActions');
            assert.ok(actions.some(item => item.action === 'scroll' && item.delta * dy > 0), '10px scroll is not discarded on lift');
            assert.equal(actions.filter(item => item.action === 'click').length, 0);
        }
        for (const direction of [-1, 1]) {
            await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
            const before = await evaluate('zoomLevel');
            await touches('touchStart', [[1, x, y - 50], [2, x, y + 50]]);
            await touches('touchMove', [[1, x, y - 50 + direction * 28], [2, x, y + 50]]);
            await touches('touchMove', [[1, x, y - 50 + direction * 28], [2, x, y + 50 + direction * 28]]);
            await touches('touchEnd', []); await settle();
            actions = await evaluate('__remoteActions');
            assert.ok(actions.some(item => item.action === 'scroll' && item.delta * direction > 0), 'large leading sample remains a two-finger scroll');
            assert.equal(await evaluate('zoomLevel'), before, 'leading finger does not flash pinch zoom');
        }
        await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
        await touches('touchStart', [[1, x - 40, y]]); await touches('touchEnd', []);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'precursor tap remains tentative before a two-finger join');
        await touches('touchStart', [[1, x - 40, y]]);
        await touches('touchStart', [[1, x - 40, y], [2, x + 40, y]]);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'joining second finger suppresses the precursor left click and drag hold');
        await touches('touchMove', [[1, x - 40, y + 6], [2, x + 40, y + 6]]);
        await touches('touchEnd', []); await settle();
        await pause(500); await settle();
        assert.deepEqual((await evaluate('__remoteActions')).map(item => [item.action, item.button]), [['click', 'right']], 'two-finger jitter stays a right click with no delayed precursor left click');
        // A genuine double-tap/hold must press at the original remote location,
        // including a little jitter during the first tap and a slow second tap.
        await evaluate('desktopTouch.cancel();desktopTouch.sync({x_percent:.4,y_percent:.4});__remoteActions.length=0;true');
        await touches('touchStart', [[1, x, y]]);
        for (let index = 0; index < 8; index++) await touches('touchMove', [[1, x + (index % 2 ? 0 : 2), y]]);
        await touches('touchEnd', []); await settle();
        assert.deepEqual(await evaluate('__remoteActions'), [], 'jitter-safe first tap sends nothing before a second contact');
        await pause(250);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'first click is still tentative before the slow second tap starts');
        await touches('touchStart', [[1, x + 28, y]]);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'second contact does not flush the first click during the hold grace');
        await until(() => evaluate('__remoteActions.some(item=>item.action==="mousedown")'), 'second contact presses while held, before movement');
        await pause(200);
        assert.deepEqual((await evaluate('__remoteActions')).map(item => item.action), ['mousedown'], 'holding past the original tap deadline never emits a precursor click');
        await touches('touchMove', [[1, x + 32, y]]);
        await until(() => evaluate('__remoteActions.some(item=>item.action==="mousemove")'), 'small drag movement is delivered while the finger is down');
        await touches('touchMove', [[1, x + 48, y + 6]]);
        await touches('touchEnd', []); await settle();
        await pause(500); await settle();
        actions = await evaluate('__remoteActions');
        assert.deepEqual(actions.filter(item => item.action !== 'mousemove').map(item => item.action), ['mousedown', 'mouseup'], 'drag emits only press/moves/release, including 500 ms after lift');
        assert.equal(actions[0]?.action, 'mousedown', 'drag presses before any relative move');
        assert.ok(Math.abs(actions.find(item => item.action === 'mousedown').x_percent - .4) < .001, 'drag press is not displaced by first-tap jitter');
        assert.ok(actions.at(-1).action === 'mouseup' && actions.at(-1).x_percent > .4, 'drag releases at its final relative position');
        // Cancellation after a stationary second tap must also release, and a
        // later independent contact must not inherit a held mouse button.
        await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
        await touches('touchStart', [[1, x, y]]); await touches('touchEnd', []);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'first tap has not clicked before a cancelled hold');
        await touches('touchStart', [[1, x, y]]);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'cancel sample begins its second hold without a click');
        await until(() => evaluate('__remoteActions.some(item=>item.action==="mousedown")'), 'held second tap presses before cancellation');
        assert.deepEqual((await evaluate('__remoteActions')).map(item => item.action), ['mousedown'], 'stationary hold presses without a precursor click');
        await touches('touchCancel', []); await settle();
        await pause(500); await settle();
        actions = await evaluate('__remoteActions');
        assert.deepEqual(actions.map(item => item.action), ['mousedown', 'mouseup'], 'cancel releases exactly once with no click before, during or 500 ms later');
        for (const [label, cancel] of [
            ['cancel', 'desktopTouch.cancel()'],
            ['blur', 'window.dispatchEvent(new Event("blur"))'],
            ['sync', 'desktopTouch.sync({x_percent:.4,y_percent:.4})']
        ]) {
            await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
            await touches('touchStart', [[1, x, y]]); await touches('touchEnd', []);
            assert.deepEqual(await evaluate('__remoteActions'), [], `${label}: first tap is still tentative`);
            await evaluate(cancel);
            await pause(500); await settle();
            assert.deepEqual(await evaluate('__remoteActions'), [], `${label} drops the tentative single tap instead of committing a delayed click`);
        }
        // A contact starting on a toolbar button is not part of the desktop
        // gesture, even though TouchEvent.touches includes both contacts.
        await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
        const toolbarContact = await read('const r=document.getElementById("view-controls-btn").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};');
        await touches('touchStart', [[1, x, y]]);
        await touches('touchStart', [[1, x, y], [2, toolbarContact.x, toolbarContact.y]]);
        await touches('touchMove', [[1, x + 20, y + 15], [2, toolbarContact.x, toolbarContact.y]]);
        await touches('touchCancel', []); await settle();
        actions = await evaluate('__remoteActions');
        assert.ok(actions.some(item => item.action === 'mousemove'), 'surface finger retains relative movement with a foreign toolbar contact');
        assert.equal(actions.filter(item => ['scroll', 'click', 'mousedown'].includes(item.action)).length, 0, 'foreign contact cannot cause scroll, click, or drag');
        // A stream/target change during the hold grace must not let its timer
        // press into the next display. Remaining contacts stay suppressed.
        await evaluate('desktopTouch.cancel();__remoteActions.length=0;true');
        await touches('touchStart', [[1, x, y]]); await touches('touchEnd', []);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'stream switch sample has no precursor click');
        await touches('touchStart', [[1, x, y]]);
        assert.deepEqual(await evaluate('__remoteActions'), [], 'stream switch begins during the tentative second hold');
        await evaluate('startWebSocketRDP(getCurrentCfg()).then(()=>{desktopFrameReady=true;document.getElementById("loading-txt").style.display="none";})');
        await pause(180);
        await touches('touchMove', [[1, x + 25, y]]);
        await touches('touchEnd', []); await settle();
        await pause(500); await settle();
        assert.deepEqual(await evaluate('__remoteActions'), [], 'stream switch drops both tentative taps and old finger movement without any trailing click');
        const zoomBefore = await evaluate('zoomLevel');
        await evaluate('__remoteActions.length=0;true');
        await touches('touchStart', [[1, x - 30, y], [2, x + 30, y]]);
        for (let i = 1; i <= 16; i++) await touches('touchMove', [[1, x - 30 - i, y], [2, x + 30 + i, y]]);
        await touches('touchEnd', []);
        await settle();
        assert.ok(await evaluate('zoomLevel') > zoomBefore + 0.2, 'gradual native pinch zooms');
        assert.equal((await evaluate('__remoteActions')).filter(item => ['scroll', 'click'].includes(item.action)).length, 0);
        await evaluate('setZoom(1.4);__remoteActions.length=0;true');
        await settle();
        await call('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY: -3, modifiers: 2 });
        await settle();
        const wheelZoom = await evaluate('zoomLevel');
        assert.ok(wheelZoom > 1.4 && wheelZoom < 1.43, 'Ctrl + fine wheel smoothly adjusts local zoom');
        assert.equal((await evaluate('__remoteActions')).filter(item => item.action === 'scroll').length, 0, 'zoom wheel never scrolls remote');
        await call('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY: 60, modifiers: 0 });
        await settle();
        await call('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: 0, deltaY: 60, modifiers: 0 });
        await until(async () => (await evaluate('__remoteActions')).some(item => item.action === 'scroll'), 'ordinary wheel deltas accumulate into remote scroll');
        // Compare desktop coordinates below an off-center zoom anchor.
        await evaluate('setZoom(2);true');
        await settle();
        const anchored = await read(`const v=remoteViewport.getBoundingClientRect(),r=canvas.getBoundingClientRect(),p={x:v.width*.6,y:v.height*.5};const before=(v.left+p.x-r.left)/r.width;setZoom(2.437,p);return {before,p};`);
        await settle();
        const after = await read(`const v=remoteViewport.getBoundingClientRect(),r=canvas.getBoundingClientRect();return (v.left+${anchored.p.x}-r.left)/r.width;`);
        assert.ok(Math.abs(after - anchored.before) < 0.003, 'zoom preserves off-center content anchor');
        assert.ok(Math.abs(await evaluate('zoomLevel') - 2.437) < 0.0001, 'pinch scale retains fractional precision');
        // Following the remote pointer to its lower edge must pan the desktop
        // above the transparent shortcut overlay rather than leave it covered.
        await evaluate('setZoom(4);desktopTouch.sync({x_percent:.5,y_percent:.99});true');await settle();
        boxes=await layout();
        const edgeX=boxes.v.x+boxes.v.width*.55,edgeY=boxes.v.y+Math.min(100,(boxes.keys.y-boxes.v.y)*.35);
        await touches('touchStart', [[1, edgeX, edgeY]]);
        await touches('touchMove', [[1, edgeX, edgeY + 45]]);
        await touches('touchEnd', []);await settle();
        boxes=await layout();
        assert.ok(Math.abs((await evaluate('desktopTouch.position()')).y-1)<.001, 'touch cursor reaches the bottom remote row');
        assert.ok(boxes.c.bottom <= boxes.keys.y + 1, 'remote screen bottom can be reached above shortcut keys');
        assert.ok(boxes.c.bottom >= boxes.keys.y - 60, 'bottom pan retains the last desktop rows in the usable viewport');
        await tap('#view-controls-btn');
        await tap('#zoom-reset-btn');
        assert.equal(await evaluate('zoomLevel'), 1, 'Fit resets zoom');
        await tap('#view-controls-btn');
        await evaluate('desktopTouch.sync({x_percent:1,y_percent:1});true');
        await settle();
        const fitOverflow = await read('return {width:remoteViewport.clientWidth,scrollWidth:remoteViewport.scrollWidth,height:remoteViewport.clientHeight,scrollHeight:remoteViewport.scrollHeight};');
        assert.ok(fitOverflow.scrollWidth <= fitOverflow.width + 1 && fitOverflow.scrollHeight <= fitOverflow.height + 1, 'cursor at desktop edge cannot create fit overflow');
        await call('Emulation.setDeviceMetricsOverride', { width: 844, height: 390, deviceScaleFactor: 2, mobile: true });
        await pause(150);
        await settle();
        boxes = await layout();
        assert.ok(boxes.t.x + boxes.t.width <= 845, 'dock follows rotation');
        assert.ok(boxes.c.width <= boxes.v.width + 1 && boxes.c.height <= boxes.v.height + 1, 'Fit respects landscape viewport');
        assert.ok(boxes.pageWidth <= boxes.windowWidth + 1);
        const mx = boxes.c.x + boxes.c.width * 0.4, my = boxes.c.y + boxes.c.height * 0.5;
        assert.equal(await evaluate(`document.elementFromPoint(${mx},${my})?.id`), 'interaction-layer', 'native mouse targets the remote input surface');
        await evaluate('__remoteActions.length=0;true');
        await call('Input.dispatchMouseEvent', { type: 'mousePressed', x: mx, y: my, button: 'left', buttons: 1, clickCount: 1 });
        await call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: mx + 25, y: my + 5, button: 'left', buttons: 1 });
        await settle();
        assert.ok((await evaluate('__remoteActions')).some(item => item.action === 'mousedown'), 'native mouse drag starts');
        await evaluate('img.dispatchEvent(new PointerEvent("lostpointercapture",{pointerType:"mouse",pointerId:1,isPrimary:true}));true');
        await settle();
        await call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: mx + 25, y: my + 5, button: 'left', buttons: 0, clickCount: 1 });
        actions = await evaluate('__remoteActions');
        assert.equal(actions.filter(item => item.action === 'mouseup').length, 1, 'lost mouse capture releases button exactly once');
        // Delay acknowledgements without touching any desktop. Verify the
        // embedded client pipelines a bounded burst on a high-latency link.
        const inputPipeline = await evaluate(`(async () => {
            const sent=[],started=performance.now();let pending=0,peak=0;
            const mock={readyState:1,bufferedAmount:0,close(){this.readyState=3;},send(packet){
                const message=JSON.parse(packet);sent.push(message);peak=Math.max(peak,++pending);
                setTimeout(()=>{pending--;acknowledgeDesktopInput({id:message.id,ok:true});},80);
            }};
            configureDesktopInputSocket(mock,getCurrentCfg());
            await Promise.all(Array.from({length:24},(_,index)=>sendAction('text',{text:String(index)})));
            while(pending)await new Promise(resolve=>setTimeout(resolve,5));
            clearDesktopInputSocket(mock);
            return {peak,elapsed:performance.now()-started,text:sent.map(message=>message.data.text)};
        })()`);
        assert.equal(inputPipeline.peak, 8, 'slow-link input fills exactly eight outstanding slots');
        assert.deepEqual(inputPipeline.text, Array.from({ length: 24 }, (_, index) => String(index)), 'all text reaches the wire in order');
        // Model a remote input worker that executes one action every 250 ms.
        // Real browser pointer events keep arriving faster than that worker.
        // Once the hand stops, the remote cursor must converge quickly instead
        // of walking through a backlog of obsolete positions.
        await evaluate(`(() => {
            const state=window.__slowPointer={queued:[],applied:[],sent:[],working:false,pending:0,peak:0};
            function work(){
                if(state.working||!state.queued.length)return;
                state.working=true;const message=state.queued.shift();
                setTimeout(()=>{
                    state.applied.push({...message.data,at:performance.now()});state.pending--;
                    acknowledgeDesktopInput({id:message.id,ok:true});state.working=false;work();
                },250);
            }
            const mock=state.socket={readyState:1,bufferedAmount:0,close(){this.readyState=3;},send(packet){
                const message=JSON.parse(packet);state.sent.push(message.data);state.queued.push(message);
                state.peak=Math.max(state.peak,++state.pending);work();
            }};
            configureDesktopInputSocket(mock,getCurrentCfg());
        })()`);
        const pointerY = boxes.c.y + boxes.c.height * .4;
        for (let i = 0; i < 26; i++) {
            await call('Input.dispatchMouseEvent', {
                type: 'mouseMoved', x: boxes.c.x + boxes.c.width * (.08 + i * .032), y: pointerY, buttons: 0
            });
            if (i < 25) await pause(35);
        }
        // The last movement deliberately arrives inside the normal throttle
        // interval. The final location must still be delivered.
        const finalX = boxes.c.x + boxes.c.width * .93;
        await call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: finalX, y: pointerY, buttons: 0 });
        await evaluate('window.__slowPointer.stoppedAt=performance.now();true');
        await until(() => evaluate(`__slowPointer.applied.some(item=>item.action==='mousemove'&&Math.abs(item.x_percent-.93)<.015)`), 'slow-link pointer reaches final hand position', 850);
        const slowPointer = await evaluate(`(() => {
            const state=__slowPointer,last=state.applied.findLast(item=>item.action==='mousemove'&&Math.abs(item.x_percent-.93)<.015);
            clearDesktopInputSocket(state.socket);
            return {elapsed:last.at-state.stoppedAt,peak:state.peak,applied:state.applied.length,sent:state.sent.length};
        })()`);
        assert.ok(slowPointer.elapsed < 750, `latest pointer target converges after hand stops: ${JSON.stringify(slowPointer)}`);
        assert.equal(slowPointer.peak, 1, 'obsolete cursor positions cannot build a wire backlog');
        if (process.env.REMOTE_SCREENSHOT) {
            const screenshot = await call('Page.captureScreenshot', { format: 'png' });
            await fs.writeFile(process.env.REMOTE_SCREENSHOT.replace(/\.png$/i, '') + '-landscape.png', Buffer.from(screenshot.data, 'base64'));
        }
        await call('Emulation.setDeviceMetricsOverride', { width: 280, height: 180, deviceScaleFactor: 1, mobile: true });
        await settle();await evaluate('setZoom(1);true');await settle();boxes=await layout();
        assert.ok(boxes.dock.x >= boxes.v.x - 1 && boxes.dock.right <= boxes.v.right + 1, 'sidebar stays on the narrow 280px screen');
        assert.ok(boxes.dock.y >= boxes.v.y - 1 && boxes.dock.bottom <= boxes.keys.y + 1, 'short screen clamps and scrolls the sidebar above shortcut keys');
        assert.ok(boxes.keys.y >= boxes.v.y - 1 && boxes.keys.bottom <= boxes.v.bottom + 1, 'both shortcut rows remain inside a 180px tall viewport');
        assert.ok(boxes.pageWidth <= boxes.windowWidth + 1, 'small viewport keeps the page within screen width');
        // Back/forward cache restores an existing document after pagehide has
        // closed all sockets. Simulate that lifecycle even when CDP disables caching.
        await evaluate(`window.__beforeRestore=true;
            window.dispatchEvent(new PageTransitionEvent('pagehide',{persisted:true}));
            window.dispatchEvent(new PageTransitionEvent('pageshow',{persisted:true}));true`);
        await until(() => evaluate('!window.__beforeRestore && !leavingRemote && !initialDiscovery && remoteInputEnabled && rdpSwitchToken>0'), 'Remote restarts discovery and restores confirmed controls after cached navigation', 5000);
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log(`Remote Chromium smoke passed: sidebar/keybar, relative cursor, deferred single/quick double-tap, short/staggered two-finger scroll, click-free held drag/cancel and tentative-tap invalidation with 500 ms ghost checks, toolbar-contact isolation, 600% zoom, pinch/wheel/anchor/Fit/rotation and 24 input events at 80 ms RTT in ${Math.round(inputPipeline.elapsed)} ms (eight in flight); slow pointer converged in ${Math.round(slowPointer.elapsed)} ms with ${slowPointer.sent} transmitted positions. Host desktop input is stubbed.`);
    } finally {
        socket?.close();
        await stop(chrome);
        await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
