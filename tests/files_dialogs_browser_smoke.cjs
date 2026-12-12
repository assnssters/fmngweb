// Real MiniJinja + Chromium checks with temporary API fixtures, no user data.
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
async function until(check, label) {
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; } catch {}
        await pause(30);
    }
    throw new Error('Timed out: ' + label);
}

async function main() {
    if (!sourceAvailable('file_manager.html')) {
        console.log('File dialogs source smoke skipped: files section not installed.');
        return;
    }
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-file-dialogs-'));
    const hostile = 'Tiếng Việt \' " <img src=x onerror="window.compromised=true">.txt';
    let fixtures, server, chrome, socket;
    try {
        fixtures = await sourceFixtures();
        const html = await fs.readFile(path.join(fixtures.directory, 'file_manager.html'), 'utf8');
        server = http.createServer(async (request, response) => {
            const url = new URL(request.url, 'http://localhost');
            const pathname = url.pathname;
            const asset = publicAssetPath(pathname);
            if (asset) {
                try {
                    const bytes = await fs.readFile(asset);
                    response.writeHead(200, { 'content-type': asset.endsWith('.js') ? 'text/javascript' : asset.endsWith('.css') ? 'text/css' : 'font/woff2' }).end(bytes);
                } catch { response.writeHead(404).end(); }
            } else if (pathname.startsWith('/api/')) {
                if (pathname === '/api/files/download') {
                    const disappearing = url.searchParams.get('path') === '/tmp/disappeared-after-check';
                    if (disappearing && request.method === 'HEAD') {
                        response.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="temporary.txt"' }).end();
                    } else {
                        response.writeHead(disappearing ? 404 : 403, { 'content-type': 'application/json' }).end(JSON.stringify({ error: disappearing ? 'File disappeared after download check' : 'Permission denied for special file' }));
                    }
                    return;
                }
                const value = pathname === '/api/files/drives' ? { drives: [] }
                    : pathname === '/api/files/archive/capabilities' ? { compress_formats: ['zip'] }
                        : pathname === '/api/files/properties' ? { properties: {
                            name: hostile, path: '/tmp/' + hostile, is_dir: false, size: 128,
                            created: 1, modified: 1, accessed: 1,
                            permissions: { mode: '0644', read: true, write: true, execute: false },
                            disk: { total: 8192, free: 4096 }
                        } } : { status: 'ok', items: [] };
                response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
            } else response.writeHead(200, { 'content-type': 'text/html' }).end(html);
        });
        server.listen(0, '127.0.0.1'); await once(server, 'listening');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run', '--disable-dev-shm-usage',
            '--remote-debugging-port=0', `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        let chromeOutput = '';
        chrome.stderr.on('data', chunk => { chromeOutput += chunk; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl); await once(socket, 'open');
        let nextId = 0;
        const pending = new Map(), errors = [];
        function call(method, params = {}) {
            const id = ++nextId;
            return new Promise((resolve, reject) => {
                const timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 15000);
                pending.set(id, { resolve(value) { clearTimeout(timer); resolve(value); }, reject(error) { clearTimeout(timer); reject(error); } });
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
            const result = await call('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        }
        async function key(key, modifiers = 0) {
            await call('Input.dispatchKeyEvent', { type: 'keyDown', key, modifiers });
            await call('Input.dispatchKeyEvent', { type: 'keyUp', key, modifiers });
        }
        async function fit(id, width, height, offsetLeft = 0, offsetTop = 0) {
            const box = await evaluate(`(() => { const e=document.querySelector('#${id} > div'),r=e.getBoundingClientRect(),s=getComputedStyle(e),footer=e.lastElementChild.getBoundingClientRect();return {x:r.x,y:r.y,right:r.right,bottom:r.bottom,radius:s.borderRadius,page:document.documentElement.scrollWidth,footer:footer.bottom};})()`);
            assert.ok(box.x >= offsetLeft + 11 && box.y >= offsetTop + 11 && box.right <= offsetLeft + width - 11 && box.bottom <= offsetTop + height - 11,
                `${id} fits ${width}x${height}: ${JSON.stringify(box)}`);
            assert.equal(box.radius, '6px');
            assert.ok(box.footer <= box.bottom + 1, `${id} keeps footer buttons visible: ${JSON.stringify(box)}`);
        }
        await call('Runtime.enable'); await call('Page.enable');
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
            const viewport = new EventTarget();
            Object.assign(viewport, {width: innerWidth, height: innerHeight, offsetLeft: 0, offsetTop: 0});
            viewport.resize = (width, height, offsetLeft = 0, offsetTop = 0) => {
                Object.assign(viewport, {width, height, offsetLeft, offsetTop});
                viewport.dispatchEvent(new Event('resize'));
            };
            Object.defineProperty(window, 'visualViewport', {value: viewport});
            window.__testViewport = viewport;
            window.addEventListener('resize', () => viewport.resize(innerWidth, innerHeight));
        })();` });
        await call('Emulation.setDeviceMetricsOverride', { width: 1365, height: 900, deviceScaleFactor: 1, mobile: false });
        await call('Page.navigate', { url: `http://127.0.0.1:${server.address().port}/file_manager` });
        await until(() => evaluate('document.readyState === "complete" && typeof openFileAction === "function" && !!window.WinMNGSettings'), 'file page');
        const pageUrl = await evaluate('location.href');
        await evaluate(`downloadFile('/tmp/forbidden-special-file');true`);
        await until(() => evaluate('document.getElementById("messageModal").style.display==="flex" && document.getElementById("messageModalBody").textContent.includes("Permission denied for special file")'), 'failed download shows server error in dialog');
        assert.equal(await evaluate('location.href'), pageUrl, 'download failures never navigate to a JSON page');
        await key('Escape');
        await evaluate(`downloadFile('/tmp/disappeared-after-check');true`);
        await until(() => evaluate('document.getElementById("messageModal").style.display==="flex" && document.getElementById("messageModalBody").textContent.includes("File disappeared after download check")'), 'download that disappears after HEAD still reports dialog');
        assert.equal(await evaluate('location.href'), pageUrl, 'late streamed-download failure leaves File Manager open');
        await key('Escape');
        await evaluate(`downloadFile('/tmp/known-device',false);true`);
        await until(() => evaluate('document.getElementById("messageModal").style.display==="flex" && document.getElementById("messageModalBody").textContent.includes("Not a regular file")'), 'known device is rejected by the file dialog');
        await key('Escape');
        await evaluate(`document.getElementById('current-path').focus();window.__opener=document.activeElement;renamePath(${JSON.stringify('/tmp/' + hostile)},${JSON.stringify(hostile)});true`);
        assert.equal(await evaluate('document.activeElement.id'), 'rename-input', 'rename focuses its input immediately');
        assert.equal(await evaluate('document.activeElement.value'), hostile, 'Unicode/quotes remain in rename value');
        await fit('actionModal', 1365, 900);
        await evaluate('fileDialogFocusables(document.getElementById("actionModal")).at(-1).focus();true');
        await key('Tab');
        assert.equal(await evaluate('document.activeElement===fileDialogFocusables(document.getElementById("actionModal"))[0]'), true, 'Tab wraps to first control');
        await key('Tab', 8);
        assert.equal(await evaluate('document.activeElement===fileDialogFocusables(document.getElementById("actionModal")).at(-1)'), true, 'Shift+Tab wraps to last control');
        await key('Escape');
        assert.equal(await evaluate('document.getElementById("actionModal").getAttribute("aria-hidden")==="true" && document.activeElement===__opener'), true, 'Escape closes and restores opener focus');
        await evaluate(`openFileAction(${JSON.stringify(hostile)},${JSON.stringify('/tmp/' + hostile)},128);true`);
        assert.equal(await evaluate('document.querySelectorAll("#confirmModal img").length'), 0, 'file action filename is escaped');
        await fit('confirmModal', 1365, 900);
        await key('Escape');
        await evaluate(`showProperties(${JSON.stringify('/tmp/' + hostile)});true`);
        await until(() => evaluate('document.getElementById("fileInfoModal").style.display==="flex"'), 'properties');
        assert.equal(await evaluate('document.getElementById("fi-name").textContent'), hostile);
        assert.equal(await evaluate('document.querySelectorAll("#fileInfoModal img").length'), 0, 'properties path is escaped');
        await fit('fileInfoModal', 1365, 900);
        await key('Escape');
        await evaluate(`Object.defineProperty(navigator,'clipboard',{value:undefined,configurable:true});openFileAction(${JSON.stringify(hostile)},${JSON.stringify('/tmp/' + hostile)},128);copyTextToClipboard(${JSON.stringify('/tmp/' + hostile)});true`);
        assert.equal(await evaluate('document.getElementById("messageModalPath").value'), '/tmp/' + hostile);
        assert.equal(await evaluate('document.activeElement.id'), 'messageModalPath', 'clipboard fallback selects a themed readonly field');
        await key('Escape'); await key('Escape');
        for (const [width, height] of [[390, 844], [320, 480], [280, 180]]) {
            await call('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: true });
            for (const theme of ['light', 'dark']) {
                await evaluate(`WinMNGSettings.setTheme(${JSON.stringify(theme)});WinMNGSettings.set({language:'vi'});showProperties('/tmp/test');true`);
                await until(() => evaluate('document.getElementById("fileInfoModal").style.display==="flex"'), 'mobile properties');
                await fit('fileInfoModal', width, height);
                await key('Escape');
                await evaluate(`currentPath='/tmp';createNewFile();true`);
                await fit('actionModal', width, height);
                await evaluate(`showFileMessage(${JSON.stringify(hostile)},${JSON.stringify('/tmp/' + hostile)});true`);
                await fit('messageModal', width, height);
                assert.equal(await evaluate('document.getElementById("messageModalBody").textContent'), hostile);
                assert.equal(await evaluate('document.activeElement.id'), 'messageModalPath');
                assert.equal(await evaluate('document.querySelectorAll("#messageModal img").length'), 0, 'message uses textContent');
                await key('Escape');
                assert.equal(await evaluate('document.activeElement.id'), 'new-filename-input', 'nested notice restores the action input');
                await key('Escape');
            }
        }
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
        await evaluate(`__testViewport.resize(390,844);currentPath='/tmp';createNewFile();__testViewport.resize(390,360);true`);
        await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
        await fit('actionModal', 390, 360);
        assert.equal(await evaluate('innerHeight'), 844, 'IME check leaves layout viewport unchanged');
        assert.equal(await evaluate('document.activeElement.id'), 'new-filename-input');
        await evaluate(`__testViewport.resize(300,240,30,90);true`);
        await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
        await fit('actionModal', 300, 240, 30, 90);
        await key('Escape');
        assert.equal(await evaluate('fileDialogViewportListening || fileDialogViewportFrame !== null'), false, 'closing all dialogs removes viewport listeners and pending frames');
        await evaluate(`__testViewport.resize(390,844);createNewFile();document.getElementById('new-filename-input').value='first.txt';window.__pendingWrite=null;const nativeFetch=fetch.bind(window);window.fetch=(url,options)=>url==='/api/files/write'?new Promise(resolve=>{window.__pendingWrite={resolve,options};}):nativeFetch(url,options);document.getElementById('actionModalNextBtn').click();document.getElementById('actionModalNextBtn').click();true`);
        assert.equal(await evaluate('document.getElementById("actionModalNextBtn").disabled && document.getElementById("actionModal").getAttribute("aria-busy")==="true"'), true, 'create disables Next while writing');
        await evaluate(`window.__write=__pendingWrite;closeActionModal();renamePath('/tmp/second.txt','second.txt');__write.resolve(new Response('{"status":"ok"}',{headers:{'content-type':'application/json'}}));true`);
        await evaluate('new Promise(resolve => setTimeout(resolve,20))');
        assert.equal(await evaluate('__write.options.signal.aborted'), true, 'cancel aborts the pending write');
        assert.equal(await evaluate('document.getElementById("actionModalTitle").textContent'), 'Đổi tên', 'stale create response cannot close the new dialog');
        assert.equal(await evaluate('document.getElementById("editorView").style.display'), '', 'stale create cannot open its editor');
        await key('Escape');
        assert.equal(await evaluate('!!window.compromised'), false);
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log('File dialogs Chromium smoke passed: failed and disappearing downloads stay in dialogs, theme, 1365/390/320/280px, short viewport scroll, rename/action/properties/notice, safe UTF-8, focus/Tab/Escape and copy fallback.');
    } finally {
        socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM'); await Promise.race([once(chrome, 'exit'), pause(2000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) { chrome.kill('SIGKILL'); await once(chrome, 'exit'); }
        }
        if (server) await new Promise(resolve => server.close(resolve));
        await fixtures?.cleanup();
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
