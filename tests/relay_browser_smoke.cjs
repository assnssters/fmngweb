// Real browser: relay Connect -> manager login -> embedded assets, APIs and WS.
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
        try { const result = await check(); if (result) return result; } catch (error) { lastError = error; }
        await pause(75);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'shutdown', 10000)
        .catch(() => child.kill('SIGKILL'));
}
async function main() {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-relay-browser-'));
    const binary = path.resolve(process.argv[2] || './winmng');
    const env = { ...process.env, HOME: temporary, USERPROFILE: temporary };
    delete env.DISPLAY;
    delete env.WAYLAND_DISPLAY;
    // Linux discovery scans X11/Wayland sockets even without DISPLAY and does
    // not restrict that scan to WINMNG_GPU_CARD. Select the Windows provider,
    // which has no Linux sources, using the existing provider filter. This
    // fixture tests empty-list routing/UI, not automatic hardware discovery,
    // and must not start a stream from an unrelated desktop on the build host.
    if (process.platform === 'linux') env.WINMNG_REMOTE_BACKEND = 'windows';
    delete env.HOST;
    delete env.PORT;
    const children = [];
    const outputs = [];
    let socket;
    let evaluateBrowser;
    try {
        function launch(args, program = binary) {
            const child = spawn(program, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
            children.push(child);
            const log = { text: '' };
            outputs.push(log);
            for (const stream of [child.stdout, child.stderr]) stream.on('data', chunk => { log.text += chunk; });
            return { child, log };
        }
        const relayRoot = path.join(temporary, 'relay'), managerRoot = path.join(temporary, 'manager');
        const setup = launch(['--root', managerRoot, '--setpass', 'relay-browser-password']);
        assert.equal((await once(setup.child, 'exit'))[0], 0);
        const relay = launch(['--root', relayRoot, '--relay', '--host', '127.0.0.1', '--port', '0']);
        const base = await until(() => relay.log.text.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'relay listen');
        const manager = launch(['--root', managerRoot, '--outbound-only', '--server', base]);
        const id = await until(async () => {
            const response = await fetch(base + '/api/clients');
            return (await response.json()).clients.find(client => client.online)?.id;
        }, 'outbound registration');
        assert.ok(!manager.log.text.includes('0.0.0.0:'), 'outbound manager has no public listener');
        const chrome = launch([
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run',
            '--disable-dev-shm-usage', '--remote-debugging-port=0',
            `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], process.env.CHROMIUM || 'google-chrome');
        const debuggerUrl = await until(() => chrome.log.text.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'browser debugger');
        const debuggerHttp = debuggerUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(debuggerHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl);
        await once(socket, 'open');
        const pending = new Map(), errors = [], failedRequests = [];
        let nextId = 0, metricsFrames = 0;
        function call(method, params = {}) {
            const id = ++nextId;
            return new Promise((resolve, reject) => {
                const timeout = setTimeout(() => { pending.delete(id); reject(new Error(`CDP timeout: ${method}`)); }, 20000);
                pending.set(id, {
                    resolve(value) { clearTimeout(timeout); resolve(value); },
                    reject(error) { clearTimeout(timeout); reject(error); }
                });
                socket.send(JSON.stringify({ id, method, params }));
            });
        }
        socket.addEventListener('message', event => {
            const data = JSON.parse(event.data);
            if (data.id) {
                const callback = pending.get(data.id);
                if (!callback) return;
                pending.delete(data.id);
                if (data.error) callback.reject(new Error(data.error.message));
                else callback.resolve(data.result);
            } else if (data.method === 'Runtime.exceptionThrown') {
                errors.push(data.params.exceptionDetails.exception?.description || data.params.exceptionDetails.text);
            } else if (data.method === 'Network.responseReceived' && data.params.response.status >= 400) {
                failedRequests.push(`${data.params.response.status} ${data.params.response.url}`);
            } else if (data.method === 'Network.webSocketFrameReceived' && data.params.response.payloadData.includes('"cpu"')) {
                metricsFrames++;
            }
        });
        async function evaluate(expression) {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        evaluateBrowser = evaluate;
        await call('Runtime.enable');
        await call('Page.enable');
        await call('Network.enable');
        await call('Page.navigate', { url: base + '/' });
        await until(() => evaluate('!!document.querySelector("#relay-clients a")'), 'web Connect link');
        await evaluate('document.querySelector("#relay-clients a").click();true');
        await until(() => evaluate('!!document.querySelector("input[name=password]")'), 'proxied login');
        assert.equal(await evaluate('location.pathname'), `/winmng/${id}/web/login`);
        await evaluate('document.querySelector("input[name=password]").value="relay-browser-password";document.querySelector("form").requestSubmit();true');
        await until(() => evaluate('location.pathname.endsWith("/web/")'), 'proxied login redirect');
        await until(() => metricsFrames > 0, 'real metrics WebSocket through outbound relay');
        assert.equal(await evaluate('(async()=>{const r=await fetch("/api/server/settings");return r.status;})()'), 200);
        const prefix = `/winmng/${id}/web`;
        const settingsScriptPath = await evaluate('(async()=>{const source=await (await fetch("/settings")).text();return new DOMParser().parseFromString(source,"text/html").querySelector("script[src*=settings]")?.getAttribute("src");})()');
        assert.equal(settingsScriptPath, prefix + '/static/settings.js', 'template-generated script URLs stay within the selected relay client');
        await call('Page.navigate', { url: base + prefix + '/settings' });
        await until(() => evaluate('!!window.WinMNGSettings && !!document.getElementById("settings-language")'), 'embedded settings page');
        await until(() => evaluate('!!document.querySelector("#settings-relay-admin")?.getAttribute("href")?.endsWith("/admin")'), 'relay admin entry at the end of settings');
        if (process.platform === 'linux') {
            assert.deepEqual(await evaluate('(async()=>{const response=await fetch("/api/monitor/list");if(!response.ok)throw new Error(await response.text());return response.json();})()'), [], 'fixture provider has no Linux display sources');
        }
        await call('Page.navigate', { url: base + prefix + '/monitor' });
        await until(() => evaluate('typeof startWebSocketRDP==="function" && document.getElementById("loading-txt").textContent.includes("No displays")'), 'remote page without a display');
        await pause(1700);
        assert.ok(!failedRequests.some(request => request.includes('/api/clipboard')), `clipboard error spam: ${failedRequests}`);
        const capabilities = await evaluate(`(async()=>{const response=await fetch('/api/rdp/capabilities');if(!response.ok)throw new Error(await response.text());return await response.json();})()`);
        assert.ok(!Object.hasOwn(capabilities, 'sessions'), 'virtual desktop creation is not advertised through relay');
        const browserCookies = await call('Network.getCookies', { urls: [base + prefix + '/monitor'] });
        const cookie = browserCookies.cookies.map(item => `${item.name}=${item.value}`).join('; ');
        for (const type of ['x11', 'wayland', 'other']) {
            const removed = await fetch(base + prefix + '/api/rdp/sessions', {
                method: 'POST', headers: { cookie, 'content-type': 'application/json' },
                body: JSON.stringify({ type, startup: 'exec unavailable-desktop' })
            });
            assert.equal(removed.status, 404, `${type} creation route is absent through relay`);
        }
        for (const [method, route] of [
            ['GET', '/api/rdp/sessions'], ['GET', '/api/rdp/sessions/removed'],
            ['DELETE', '/api/rdp/sessions/removed'], ['PUT', '/api/rdp/sessions/removed']
        ]) {
            const removed = await fetch(base + prefix + route, { method, headers: { cookie } });
            assert.equal(removed.status, 404, `${method} ${route} is absent through relay`);
        }
        assert.deepEqual(errors, [], 'no JavaScript errors in relay/login/dashboard/settings/remote');
        assert.deepEqual(failedRequests.filter(request => !request.endsWith('/favicon.ico')), [], 'assets and API routes resolve behind relay prefix');
        console.log('Relay browser smoke passed: web Connect, outbound-only login, embedded assets, metrics WebSocket, settings with relay admin entry, remote discovery without clipboard errors and absent virtual desktop creation routes.');
    } catch (error) {
        if (evaluateBrowser) {
            console.error(await evaluateBrowser('({url:location.href,title:document.title,text:document.body?.innerText.slice(0,2500),scripts:[...document.scripts].map(x=>x.src),settings:!!window.WinMNGSettings,remoteStart:typeof startWebSocketRDP,loading:document.getElementById("loading-txt")?.textContent,loadingStyle:document.getElementById("loading-txt")?.style.display,displays:[...(document.getElementById("setting-monitor")?.options||[])].map(option=>({value:option.value,text:option.textContent})),remoteStatus:document.getElementById("rdp-settings-status")?.textContent})').catch(() => 'Browser unavailable'));
        }
        console.error(outputs.map(log => log.text).join('\n'));
        throw error;
    } finally {
        if (socket) socket.close();
        await Promise.all(children.toReversed().map(stop));
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
