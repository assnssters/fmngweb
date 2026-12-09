// Real Chromium + native server smoke test; no npm dependencies.
// node tests/browser_smoke.cjs ./winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const project = path.resolve(__dirname, '..');
const binary = path.resolve(process.argv[2] || path.join(project, 'winmng'));
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { lastError = error; }
        await pause(100);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'process shutdown', 10000)
        .catch(() => child.kill('SIGKILL'));
}
async function main() {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-browser-'));
    let server, chrome, cdp;
    try {
        const isolated = path.join(temporary, 'bin');
        const home = path.join(temporary, 'home');
        const state = path.join(home, '.winmng');
        await fs.mkdir(isolated);
        await fs.mkdir(home);
        const standalone = path.join(isolated, process.platform === 'win32' ? 'winmng.exe' : 'winmng');
        await fs.copyFile(binary, standalone);
        await fs.chmod(standalone, 0o755);
        const env = { ...process.env, HOME: home, USERPROFILE: home };
        const setup = spawn(standalone, ['--setpass', 'password'], { cwd: isolated, env, stdio: 'pipe' });
        const [code] = await once(setup, 'exit');
        assert.equal(code, 0, 'password setup in isolated home');
        assert.ok((await fs.stat(path.join(state, 'pass.hash'))).isFile());
        const folder = path.join(temporary, 'Tiếng Việt \\ dấu nháy\'"');
        await fs.mkdir(folder);
        const filename = 'tệp <img src=x onerror=alert(1)> \\ : \'".txt';
        await fs.writeFile(path.join(folder, filename), 'Nội dung tiếng Việt');
        server = spawn(standalone, ['--host', '127.0.0.1', '--port', '0'],
            { cwd: isolated, env, stdio: ['ignore', 'pipe', 'pipe'] });
        let serverOutput = '';
        server.stdout.on('data', data => { serverOutput += data; });
        server.stderr.on('data', data => { serverOutput += data; });
        const base = await until(() => serverOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'server listen');
        assert.deepEqual(await fs.readdir(isolated), [path.basename(standalone)]);
        const stylesheet = await fetch(base + '/static/style.css');
        assert.equal(stylesheet.status, 200);
        assert.match(stylesheet.headers.get('content-type'), /text\/css/);
        assert.ok((await stylesheet.text()).startsWith(':root'));
        assert.ok((await fs.stat(path.join(state, 'modules/demo_inline_gui/module_config.json'))).isFile());
        console.log('Standalone executable and ~/.winmng initialization passed.');
        const version = spawn(process.env.CHROMIUM || 'chromium-browser', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run',
            '--disable-dev-shm-usage', '--remote-debugging-port=0',
            `--user-data-dir=${path.join(temporary, 'browser-profile')}`, 'about:blank'
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        chrome = version;
        let chromeOutput = '';
        chrome.stderr.on('data', data => { chromeOutput += data; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(`${browserHttp}/json/new?about:blank`, { method: 'PUT' })).json();
        const socket = new WebSocket(target.webSocketDebuggerUrl);
        await once(socket, 'open');
        cdp = socket;
        let nextId = 0;
        const pending = new Map();
        const scriptErrors = [];
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data);
            if (message.id) {
                const call = pending.get(message.id);
                if (!call) return;
                pending.delete(message.id);
                if (message.error) call.reject(new Error(message.error.message));
                else call.resolve(message.result);
            } else if (message.method === 'Runtime.exceptionThrown') {
                scriptErrors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
            } else if (message.method === 'Page.javascriptDialogOpening') {
                scriptErrors.push(`Browser dialog: ${message.params.message}`);
                call('Page.handleJavaScriptDialog', { accept: false }).catch(() => {});
            }
        });
        function call(method, params = {}) {
            const id = ++nextId;
            return new Promise((resolve, reject) => {
                const timer = setTimeout(() => { pending.delete(id); reject(new Error(`CDP timeout: ${method}`)); }, 20000);
                pending.set(id, {
                    resolve: value => { clearTimeout(timer); resolve(value); },
                    reject: error => { clearTimeout(timer); reject(error); }
                });
                socket.send(JSON.stringify({ id, method, params }));
            });
        }
        async function evaluate(expression) {
            const response = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (response.exceptionDetails) throw new Error(response.exceptionDetails.exception?.description || response.exceptionDetails.text);
            return response.result.value;
        }
        await call('Runtime.enable');
        await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
        async function navigate(route, ready) {
            await call('Page.navigate', { url: base + route });
            await until(() => evaluate(`location.pathname === ${JSON.stringify(route)} && (${ready})`), route);
        }
        await navigate('/login', '!!document.querySelector("input[name=password]")');
        await evaluate('document.querySelector("input[name=password]").value="password"; document.querySelector("form").requestSubmit(); true');
        await until(() => evaluate('location.pathname === "/"'), 'browser login');
        console.log('Browser login passed.');
        // Wait for the initial drive request too: otherwise its response can
        // overwrite the explicit directory navigation below.
        await navigate('/file_manager', 'document.readyState === "complete" && typeof loadFiles === "function" && !!document.querySelector("#file-list .fa-hdd")');
        await evaluate(`loadFiles(${JSON.stringify(folder)}); true`);
        try {
            await until(() => evaluate(`document.getElementById('current-path').value === ${JSON.stringify(folder)} && [...document.querySelectorAll('#file-list tr')].some(row => row.children[2]?.textContent === ${JSON.stringify(filename)})`), 'native Linux directory');
        } catch (error) {
            const diagnostics = await evaluate(`(async()=>({current:document.getElementById('current-path').value,rows:[...document.querySelectorAll('#file-list tr')].map(row=>row.children[2]?.textContent),response:await (await fetch('/api/files/list',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({path:${JSON.stringify(folder)}})})).text()}))()`);
            console.error('Native path diagnostics:', diagnostics, 'server output:', serverOutput);
            throw error;
        }
        assert.equal(await evaluate('document.querySelectorAll("#file-list img").length'), 0);
        console.log('Native Linux paths and exact filenames passed.');
        const cookie = (await call('Network.getCookies', { urls: [base] })).cookies
            .map(value => `${value.name}=${value.value}`).join('; ');
        async function api(route, value) {
            const response = await fetch(base + route, {
                method: value === undefined ? 'GET' : 'POST',
                headers: { cookie, 'content-type': 'application/json' },
                body: value === undefined ? undefined : JSON.stringify(value)
            });
            const result = await response.json();
            assert.ok(response.ok, `${route}: ${JSON.stringify(result)}`);
            return result;
        }
        await api('/api/modules/run', { id: 'demo_inline_gui' });
        await until(async () => (await api('/api/modules/logs?id=demo_inline_gui')).lines.some(line => line.includes('demo_inline_gui started')), 'native built-in module');
        await api('/api/modules/stop', { id: 'demo_inline_gui' });
        console.log('Native built-in module lifecycle passed.');
        await navigate('/shell', 'typeof Terminal === "function" && typeof tabs !== "undefined" && Object.values(tabs).some(t => t.ws?.readyState === WebSocket.OPEN)');
        const mobile = await evaluate('const t=Object.values(tabs)[0]; focusTerminal(t,true); ({readOnly:t.term.textarea.readOnly})');
        // The bridge exposes focus through the active element, without exposing
        // its private textarea implementation to the rest of the application.
        assert.equal(mobile.readOnly, true);
        assert.equal(await evaluate('document.activeElement.className'), 'terminal-mobile-input');
        const marker = path.join(temporary, 'terminal-result.txt');
        const commandPrefix = String.raw`printf '%s\n' '`;
        const commandSuffix = `' >> '${marker}'`;
        await evaluate(`(() => {
            const input=document.activeElement;
            input.value=${JSON.stringify(commandPrefix)};
            input.dispatchEvent(new InputEvent('input',{data:input.value,inputType:'insertText',bubbles:true}));
            input.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
            input.value=${JSON.stringify(commandPrefix + 'tieng Vieet')};
            input.dispatchEvent(new InputEvent('input',{data:'Vieet',inputType:'insertCompositionText',isComposing:true,bubbles:true}));
            input.value=${JSON.stringify(commandPrefix + 'tiếng Việt 😀')};
            input.dispatchEvent(new CompositionEvent('compositionend',{data:'tiếng Việt 😀',bubbles:true}));
        })()`);
        await until(() => evaluate(`Object.values(tabs)[0].inputBridge.commit()`), 'composition commit');
        await evaluate(`(() => {
            const input=document.activeElement;
            input.value += ${JSON.stringify(commandSuffix)};
            input.dispatchEvent(new InputEvent('input',{data:${JSON.stringify(commandSuffix)},inputType:'insertText',bubbles:true}));
            input.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));
            input.dispatchEvent(new InputEvent('beforeinput',{inputType:'insertLineBreak',bubbles:true,cancelable:true}));
        })()`);
        try {
            await until(async () => (await fs.readFile(marker, 'utf8')) === 'tiếng Việt 😀\n', 'mobile Vietnamese command');
        } catch (error) {
            const terminalDiagnostics = await evaluate(`(()=>{const t=Object.values(tabs)[0];return {input:t.inputBridge.input.value,ws:t.ws?.readyState,term:t.term.buffer.active.getLine(0)?.translateToString(true),tail:Array.from({length:Math.min(20,t.term.buffer.active.length)},(_,i)=>t.term.buffer.active.getLine(t.term.buffer.active.length-1-i)?.translateToString(true)).reverse()}})()`);
            console.error('Terminal diagnostics:', terminalDiagnostics);
            throw error;
        }
        // Keep terminal WebSocket open while checking bounded server shutdown.
        const shutdownAt = Date.now();
        await stop(server);
        assert.ok(Date.now() - shutdownAt < 8000, 'server shutdown with open terminal');
        assert.equal(server.exitCode, 0, serverOutput);
        assert.deepEqual(scriptErrors, [], scriptErrors.join('\n'));
        console.log('Chromium mobile smoke passed: login, native Linux filenames, built-in Rust module, Vietnamese IME terminal and shutdown.');
    } finally {
        if (cdp) cdp.close();
        await stop(chrome);
        await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
