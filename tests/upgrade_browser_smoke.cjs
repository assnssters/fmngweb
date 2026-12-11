// Real Chromium + a standalone release: offline assets, responsive lists and ZIP updates.
// CHROMIUM=google-chrome node tests/upgrade_browser_smoke.cjs ./target/release/winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = milliseconds => new Promise(resolve => setTimeout(resolve, milliseconds));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { lastError = error; }
        await pause(60);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'process shutdown', 5000)
        .catch(() => child.kill('SIGKILL'));
}
// Store-only UTF-8 ZIP fixtures avoid npm packages and host archive tools.
function zip(files) {
    let offset = 0;
    const local = [], central = [];
    for (const [filename, content] of Object.entries(files)) {
        const name = Buffer.from(filename), bytes = Buffer.from(content);
        let crc = 0xffffffff;
        for (const byte of bytes) {
            crc ^= byte;
            for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
        }
        crc = (crc ^ 0xffffffff) >>> 0;
        const header = Buffer.alloc(30);
        header.writeUInt32LE(0x04034b50); header.writeUInt16LE(20, 4);
        header.writeUInt16LE(0x800, 6); header.writeUInt32LE(crc, 14);
        header.writeUInt32LE(bytes.length, 18); header.writeUInt32LE(bytes.length, 22);
        header.writeUInt16LE(name.length, 26); local.push(header, name, bytes);
        const entry = Buffer.alloc(46);
        entry.writeUInt32LE(0x02014b50); entry.writeUInt16LE(20, 4); entry.writeUInt16LE(20, 6);
        entry.writeUInt16LE(0x800, 8); entry.writeUInt32LE(crc, 16);
        entry.writeUInt32LE(bytes.length, 20); entry.writeUInt32LE(bytes.length, 24);
        entry.writeUInt16LE(name.length, 28); entry.writeUInt32LE(offset, 42);
        central.push(entry, name); offset += header.length + name.length + bytes.length;
    }
    const directory = Buffer.concat(central), end = Buffer.alloc(22);
    end.writeUInt32LE(0x06054b50); end.writeUInt16LE(central.length / 2, 8);
    end.writeUInt16LE(central.length / 2, 10); end.writeUInt32LE(directory.length, 12);
    end.writeUInt32LE(offset, 16);
    return Buffer.concat([...local, directory, end]);
}

async function main() {
    assert.ok(process.argv[2], 'provide a freshly built binary');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-upgrade-browser-'));
    let server, chrome, socket, serverOutput = '';
    try {
        const isolated = path.join(temporary, 'bin'), home = path.join(temporary, 'home');
        const state = path.join(temporary, 'state'), folder = path.join(temporary, 'Thư mục 1000 tệp');
        await Promise.all([fs.mkdir(isolated), fs.mkdir(home), fs.mkdir(folder)]);
        const binary = path.join(isolated, process.platform === 'win32' ? 'winmng.exe' : 'winmng');
        await fs.copyFile(path.resolve(process.argv[2]), binary); await fs.chmod(binary, 0o755);
        const env = { ...process.env, HOME:home, USERPROFILE:home };
        const setup = spawn(binary, ['--root', state, '--setpass', 'upgrade-smoke-password'], { cwd:isolated, env, stdio:'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0, 'password setup uses isolated root');
        const passwordHash = await fs.readFile(path.join(state, 'pass.hash'));
        for (let batch = 0; batch < 10; batch++) {
            await Promise.all(Array.from({ length:100 }, (_, index) => {
                const number = batch * 100 + index;
                return fs.writeFile(path.join(folder, `tệp-${String(number).padStart(4, '0')}.txt`), `Nội dung ${number}\n`);
            }));
        }
        const id = 'browser_zip', name = 'Module Tiếng Việt <safe>';
        const manifest = version => ({ id, name, version, config:{ message:'default' },
            ui:{ fields:[{ key:'message', label:'Message', type:'text' }] },
            html:`<p id="fixture-gui">ZIP GUI ${version} · Tiếng Việt</p><input data-module-config="message">`
        });
        const firstZip = path.join(temporary, 'module tiếng Việt 1.zip');
        const secondZip = path.join(temporary, 'module tiếng Việt 2.zip');
        await fs.writeFile(firstZip, zip({ 'module/manifest.json':JSON.stringify(manifest('1.0')), 'module/data/ghi chú.txt':'default data' }));
        await fs.writeFile(secondZip, zip({ 'manifest.json':JSON.stringify(manifest('2.0')), 'module_config.json':'{"message":"must not replace"}',
            'data/ghi chú.txt':'must not replace data', 'payload.txt':'new package\n'.repeat(8000) }));
        server = spawn(binary, ['--root', state, '--host', '127.0.0.1', '--port', '0'], { cwd:isolated, env, stdio:'pipe' });
        server.stdout.on('data', data => { serverOutput += data; });
        server.stderr.on('data', data => { serverOutput += data; });
        const base = await until(() => serverOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'server listen');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', ['--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run',
            '--disable-dev-shm-usage', '--remote-debugging-port=0', `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'],
            { stdio:['ignore','ignore','pipe'] });
        let chromeOutput = '';
        chrome.stderr.on('data', data => { chromeOutput += data; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method:'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl); await once(socket, 'open');
        let nextId = 0;
        const pending = new Map(), scriptErrors = [], assetErrors = [], consoleErrors = [], externalRequests = [];
        const requests = new Map();
        function call(method, params = {}) {
            const callId = ++nextId;
            return new Promise((resolve, reject) => {
                const timer = setTimeout(() => { pending.delete(callId); reject(new Error('CDP timeout: ' + method)); }, 20000);
                pending.set(callId, { resolve(value) { clearTimeout(timer); resolve(value); }, reject(error) { clearTimeout(timer); reject(error); } });
                socket.send(JSON.stringify({ id:callId, method, params }));
            });
        }
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data), params = message.params;
            if (message.id) {
                const waiter = pending.get(message.id); if (!waiter) return;
                pending.delete(message.id);
                if (message.error) waiter.reject(new Error(message.error.message)); else waiter.resolve(message.result);
            } else if (message.method === 'Runtime.exceptionThrown') {
                scriptErrors.push(params.exceptionDetails.exception?.description || params.exceptionDetails.text);
            } else if (message.method === 'Runtime.consoleAPICalled' && params.type === 'error') {
                consoleErrors.push(params.args.map(arg => arg.value ?? arg.description ?? '').join(' '));
            } else if (message.method === 'Page.javascriptDialogOpening') {
                scriptErrors.push('Unexpected dialog: ' + params.message);
                call('Page.handleJavaScriptDialog', { accept:false }).catch(() => {});
            } else if (message.method === 'Network.requestWillBeSent') {
                requests.set(params.requestId, { url:params.request.url, type:params.type });
                if (/^https?:/.test(params.request.url) && !params.request.url.startsWith(base + '/')) externalRequests.push(params.request.url);
            } else if (message.method === 'Network.responseReceived' && ['Script','Stylesheet','Font'].includes(params.type) && params.response.status >= 400) {
                assetErrors.push(params.response.url + ': HTTP ' + params.response.status);
            } else if (message.method === 'Network.loadingFailed') {
                const request = requests.get(params.requestId);
                if (request && ['Script','Stylesheet','Font'].includes(request.type) && !params.canceled) assetErrors.push(request.url + ': ' + params.errorText);
            }
        });
        async function evaluate(expression) {
            const result = await call('Runtime.evaluate', { expression, awaitPromise:true, returnByValue:true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        async function navigate(route, ready) {
            await call('Page.navigate', { url:base + route });
            await until(() => evaluate(`location.pathname === ${JSON.stringify(route)} && (${ready})`), route);
        }
        async function settle() { await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))'); }
        async function tap(selector) {
            await evaluate(`document.querySelector(${JSON.stringify(selector)}).scrollIntoView({block:'nearest',inline:'nearest'});true`);
            const point = await evaluate(`(() => { const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x:r.x+r.width/2,y:r.y+r.height/2 }; })()`);
            await call('Input.dispatchTouchEvent', { type:'touchStart', touchPoints:[{ ...point, id:1 }] });
            await call('Input.dispatchTouchEvent', { type:'touchEnd', touchPoints:[] });
            await settle();
        }
        async function selectFile(selector, filename) {
            const document = await call('DOM.getDocument');
            const input = await call('DOM.querySelector', { nodeId:document.root.nodeId, selector });
            assert.ok(input.nodeId, 'file input exists: ' + selector);
            await call('DOM.setFileInputFiles', { nodeId:input.nodeId, files:[filename] });
        }
        async function activeNavigation(route) {
            assert.equal(await evaluate('document.querySelectorAll(".quick-tabs").length'), 0);
            assert.equal(await evaluate('document.querySelectorAll(".drawer-links a[aria-current=page]").length'), 1);
            assert.equal(await evaluate('new URL(document.querySelector(".drawer-links a[aria-current=page]").href).pathname'), route);
        }
        await call('Runtime.enable'); await call('Page.enable'); await call('Network.enable');
        await call('Network.setBlockedURLs', { urls:['https://*','http://cdn*'] });
        await call('Emulation.setDeviceMetricsOverride', { width:390, height:844, deviceScaleFactor:2, mobile:true });
        await call('Emulation.setTouchEmulationEnabled', { enabled:true, maxTouchPoints:5 });
        await navigate('/login', '!!document.querySelector("input[name=password]")');
        await evaluate('document.querySelector("input[name=password]").value="upgrade-smoke-password";document.querySelector("form").requestSubmit();true');
        await until(() => evaluate('location.pathname === "/" && !!chartInstances.cpuChart'), 'dashboard charts with external HTTPS blocked');
        await activeNavigation('/');
        assert.equal(await evaluate('document.getElementById("side-drawer").inert'), true);
        await tap('#drawer-toggle');
        assert.equal(await evaluate('document.getElementById("side-drawer").inert'), false);
        await call('Input.dispatchKeyEvent', { type:'keyDown', key:'Escape', code:'Escape' });
        await call('Input.dispatchKeyEvent', { type:'keyUp', key:'Escape', code:'Escape' });
        assert.equal(await evaluate('document.getElementById("side-drawer").inert && document.activeElement.id === "drawer-toggle"'), true);
        console.log('Offline dashboard, drawer navigation and drawer Escape/focus passed.');

        await navigate('/file_manager', 'document.readyState === "complete" && typeof loadFiles === "function"');
        await activeNavigation('/file_manager');
        await evaluate(`loadFiles(${JSON.stringify(folder)});true`);
        await until(() => evaluate('document.getElementById("file-list-status").textContent.includes("1000")'), '1000-file directory');
        assert.equal(await evaluate('document.querySelectorAll("#file-list .file-chk").length'), 200);
        const firstName = await evaluate('document.querySelector("#file-list tr").children[2].textContent.trim()');
        await tap('#file-page-next');
        assert.equal(await evaluate('document.querySelectorAll("#file-list .file-chk").length'), 200);
        assert.notEqual(await evaluate('document.querySelector("#file-list tr").children[2].textContent.trim()'), firstName);
        assert.match(await evaluate('document.getElementById("file-list-status").textContent'), /201.400 \/ 1000/);
        const editorFile = path.join(folder, 'tệp-0000.txt');
        await evaluate(`openEditor('tệp-0000.txt',${JSON.stringify(editorFile)},'edit');true`);
        await until(() => evaluate('typeof ace === "object" && getEditor().getValue() === "Nội dung 0\\n"'), 'Ace loads file without CDN');
        await settle();
        assert.equal(await evaluate('getEditor().session.getUseWorker()'), false);
        console.log('1000-file directory uses 200 DOM rows per page; bundled Ace opens UTF-8 files.');

        await navigate('/shell', 'typeof Terminal === "function" && Object.keys(tabs).length > 0');
        await activeNavigation('/shell');
        await until(() => evaluate('!!activeTerminal()?.ws && activeTerminal().ws.readyState === WebSocket.OPEN'), 'bundled xterm connects');
        await evaluate('sendTerminalData(activeTerminal(),' + JSON.stringify("printf 'UPGRADE_SHELL_OK\\n'\r") + ');true');
        await until(() => evaluate('(() => {const b=activeTerminal().term.buffer.active;for(let i=0;i<b.length;i++)if(b.getLine(i)?.translateToString().trim() === "UPGRADE_SHELL_OK")return true;return false;})()'), 'PTY output rendered')
            .catch(async error => {
                console.error('Terminal output:', await evaluate('(() => {const b=activeTerminal().term.buffer.active;return Array.from({length:b.length},(_,i)=>b.getLine(i)?.translateToString()).join("\\n");})()'));
                throw error;
            });
        assert.equal(await evaluate('document.documentElement.scrollWidth <= innerWidth + 1'), true, 'mobile shell stays within viewport');
        console.log('Bundled xterm/FitAddon and persistent PTY work with external HTTPS blocked.');

        await navigate('/app_modules', 'document.getElementById("modules-list")?.getAttribute("aria-busy") === "false"');
        await activeNavigation('/app_modules');
        assert.equal(await evaluate('document.getElementById("modules-panel-install").hidden'), true);
        await tap('#modules-tab-install');
        assert.equal(await evaluate('document.getElementById("modules-panel-installed").hidden'), true);
        await selectFile('#module-file', firstZip);
        const installState = await evaluate('(() => {document.getElementById("module-import").click();return {busy:document.getElementById("module-import").disabled,progress:!document.getElementById("module-import-progress").hidden};})()');
        assert.deepEqual(installState, { busy:true, progress:true });
        await until(() => evaluate(`location.pathname === '/app_modules/${id}' && document.getElementById('module-meta')?.textContent.includes('1.0')`), 'first ZIP install navigates to module');
        await activeNavigation('/app_modules');
        await until(() => evaluate('document.getElementById("module-gui")?.contentDocument?.getElementById("fixture-gui")?.textContent.includes("1.0")'), 'installed embedded GUI');
        assert.equal(await evaluate('document.getElementById("module-name").textContent'), name, 'module name renders as safe text');
        await evaluate('moduleSaveConfig({message:"Cấu hình riêng 🎉"})');
        const moduleDirectory = path.join(state, 'modules', id);
        await fs.writeFile(path.join(moduleDirectory, 'data', 'ghi chú.txt'), 'Dữ liệu riêng 🎉');
        const configBefore = await fs.readFile(path.join(moduleDirectory, 'module_config.json'));
        await evaluate('window.__originalGui=document.getElementById("module-gui").contentWindow;true');
        for (const tab of ['files','output','update','overview']) {
            await tap('#module-tab-' + tab);
            assert.equal(await evaluate(`document.getElementById('module-panel-${tab}').hidden`), false);
            assert.equal(await evaluate('document.getElementById("module-gui").contentWindow === __originalGui'), true, 'tab changes preserve GUI state');
        }
        await navigate('/app_modules', 'document.querySelectorAll(".module-card").length === 1');
        await evaluate('document.getElementById("module-search").value="no match";document.getElementById("module-search").dispatchEvent(new Event("input"));true');
        assert.equal(await evaluate('document.querySelectorAll(".module-card").length'), 0);
        await evaluate('document.getElementById("module-search").value="tiếng việt";document.getElementById("module-search").dispatchEvent(new Event("input"));document.getElementById("module-filter").value="running";document.getElementById("module-filter").dispatchEvent(new Event("change"));true');
        assert.equal(await evaluate('document.querySelectorAll(".module-card").length'), 0);
        await evaluate('document.getElementById("module-filter").value="stopped";document.getElementById("module-filter").dispatchEvent(new Event("change"));true');
        assert.equal(await evaluate('document.querySelectorAll(".module-card").length'), 1);
        await tap('.module-card');
        await until(() => evaluate(`location.pathname === '/app_modules/${id}' && document.getElementById('module-field-message')?.value === 'Cấu hình riêng 🎉'`), 'saved module config restored');
        await tap('#module-tab-update');
        await selectFile('#module-update-file', secondZip);
        const updateState = await evaluate('(() => {document.getElementById("module-update-submit").click();return {busy:document.getElementById("module-update-submit").disabled,progress:!document.getElementById("module-update-progress").hidden};})()');
        assert.deepEqual(updateState, { busy:true, progress:true });
        await until(() => evaluate('document.getElementById("module-update-status").textContent === "Update complete" && document.getElementById("module-meta").textContent.includes("2.0")'), 'ZIP update completes in same detail tab');
        assert.equal(await evaluate('document.getElementById("module-panel-update").hidden'), false);
        assert.equal(await evaluate('document.getElementById("module-update-submit").disabled'), false);
        if (process.env.UPGRADE_SCREENSHOT) {
            const filename = path.resolve(process.env.UPGRADE_SCREENSHOT);
            await fs.mkdir(path.dirname(filename), { recursive:true });
            const screenshot = await call('Page.captureScreenshot', { format:'png', captureBeyondViewport:false });
            await fs.writeFile(filename.replace(/(?:\.png)?$/i, '-update.png'), Buffer.from(screenshot.data, 'base64'));
        }
        await tap('#module-tab-overview');
        await until(() => evaluate('document.getElementById("module-gui").contentDocument?.getElementById("fixture-gui")?.textContent.includes("2.0")'), 'updated GUI reloaded');
        if (process.env.UPGRADE_SCREENSHOT) {
            await evaluate('window.scrollTo(0,0);true'); await settle();
            const screenshot = await call('Page.captureScreenshot', { format:'png', captureBeyondViewport:false });
            await fs.writeFile(path.resolve(process.env.UPGRADE_SCREENSHOT), Buffer.from(screenshot.data, 'base64'));
        }
        assert.equal(await evaluate('document.getElementById("module-field-message").value'), 'Cấu hình riêng 🎉');
        assert.deepEqual(await fs.readFile(path.join(moduleDirectory, 'module_config.json')), configBefore, 'ZIP update preserves exact saved configuration');
        assert.equal(await fs.readFile(path.join(moduleDirectory, 'data', 'ghi chú.txt'), 'utf8'), 'Dữ liệu riêng 🎉');
        assert.deepEqual(await fs.readFile(path.join(state, 'pass.hash')), passwordHash);
        assert.deepEqual(await fs.readdir(isolated), [path.basename(binary)], 'binary runs without adjacent client assets');
        await settle();
        assert.deepEqual(externalRequests, [], 'every UI asset is served by the local standalone binary');
        assert.deepEqual(assetErrors, [], 'no script, stylesheet or font request errors');
        assert.deepEqual(consoleErrors, [], 'no console errors');
        assert.deepEqual(scriptErrors, [], 'no JavaScript exceptions or blocking dialogs');
        console.log('Module install/search/filter, preserved GUI tabs and ZIP version 1→2 update retain config/data; no external assets or browser errors.');
    } catch (error) { console.error(serverOutput); throw error; }
    finally {
        if (socket) socket.close();
        await stop(chrome); await stop(server);
        await fs.rm(temporary, { recursive:true, force:true, maxRetries:10, retryDelay:100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
