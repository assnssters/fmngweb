// Full shipped settings client in Chromium with authenticated release APIs.
// An isolated file page avoids this host's known HTTP Page.navigate stall.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const decodeAttribute = value => value.replace(/&#(x[0-9a-f]+|[0-9]+);/gi, (_, code) => String.fromCodePoint(code[0].toLowerCase() === 'x' ? parseInt(code.slice(1), 16) : Number(code))).replace(/&amp;/g, '&');
async function until(check, label, timeout = 15000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) { if (await check()) return; await pause(25); }
    throw new Error('Timed out: ' + label);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'child shutdown', 5000).catch(() => child.kill('SIGKILL'));
}
async function main() {
    assert.ok(process.argv[2], 'provide the release binary path');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-picker-'));
    const throughRelay = process.argv.includes('--relay');
    let server, relay, chrome, socket;
    try {
        const root = path.join(temporary, 'data'), files = path.join(temporary, 'files');
        const hostile = 'Tiếng Việt \' " <img onerror=alert(1)>.txt', folder = 'Thư mục tiếng Việt';
        await fs.mkdir(root); await fs.mkdir(files); await fs.mkdir(path.join(files, folder));
        await fs.writeFile(path.join(files, hostile), 'untouched file contents');
        await fs.writeFile(path.join(files, 'plain.txt'), 'plain');
        await fs.writeFile(path.join(root, 'config.json'), JSON.stringify({ host: '127.0.0.1', port: 0 }));
        const executable = path.resolve(process.argv[2]), password = 'temporary-file-picker-smoke';
        const setup = spawn(executable, ['--root', root, '--setpass', password], { cwd: temporary, stdio: 'pipe' });
        let setupErrors = ''; setup.stderr.on('data', bytes => { setupErrors += bytes; });
        assert.equal((await once(setup, 'exit'))[0], 0, setupErrors);
        let relayBase = '';
        if (throughRelay) {
            relay = spawn(executable, ['--root', path.join(temporary, 'relay'), '--relay', '--host', '127.0.0.1', '--port', '0'], { cwd: temporary, stdio: 'pipe' });
            let relayLogs = ''; relay.stdout.on('data', bytes => { relayLogs += bytes; }); relay.stderr.on('data', bytes => { relayLogs += bytes; });
            await until(() => /listening on (http:\/\/[^\s]+)/.test(relayLogs), 'temporary relay');
            relayBase = relayLogs.match(/listening on (http:\/\/[^\s]+)/)[1];
        }
        server = spawn(executable, ['--root', root, ...(throughRelay ? ['--outbound-only', '--server', relayBase] : [])], { cwd: temporary, stdio: 'pipe' });
        let logs = ''; server.stdout.on('data', bytes => { logs += bytes; }); server.stderr.on('data', bytes => { logs += bytes; });
        let base, routePrefix = '';
        if (throughRelay) {
            let client;
            await until(async () => { client = (await (await fetch(relayBase + '/api/clients')).json()).clients.find(value => value.online); return !!client; }, 'outbound-only manager online');
            routePrefix = '/winmng/' + client.id + '/web'; base = relayBase + routePrefix;
        } else {
            await until(() => /listening on (http:\/\/[^\s]+)/.test(logs), 'temporary release server');
            base = logs.match(/listening on (http:\/\/[^\s]+)/)[1];
        }
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: new URLSearchParams({ password }) });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        for (const [route, values] of [
            ['/api/files/pick', { path: files, mode: 'directory' }],
            ['/api/files/create', { path: files, name: 'unauthenticated.txt', kind: 'file' }]
        ]) {
            const response = await fetch(base + route, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(values) });
            assert.equal(response.status, 401, 'picker endpoint requires authentication: ' + route);
        }
        async function request(url, options = {}) {
            const target = throughRelay && url.startsWith('/') && !url.startsWith(routePrefix + '/') ? base + url : new URL(url, base);
            const response = await fetch(target, { ...options, headers: { ...options.headers, cookie } });
            return { status: response.status, body: await response.text() };
        }
        let html = (await request('/settings')).body;
        assert.match(html, /file-picker\.js/, 'standalone release loads shared picker');
        const pickerSource = (await request('/static/file-picker.js')).body;
        const pickerStyle = (await request('/static/file-picker.css')).body;
        const duplicate = await request('/api/files/create', {method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({path:files,name:hostile,kind:'file'})});
        assert.ok(duplicate.status >= 400, 'create refuses an existing file');
        assert.equal(await fs.readFile(path.join(files, hostile), 'utf8'), 'untouched file contents');
        for (const match of [...html.matchAll(/<script\b[^>]*\bsrc="([^"]+)"[^>]*><\/script>/g)]) {
            const asset = await request(decodeAttribute(match[1])); assert.equal(asset.status, 200, match[1]);
            html = html.replace(match[0], () => '<script>' + asset.body.replace(/<\/script/gi, '<\\/script') + '</script>');
        }
        for (const match of [...html.matchAll(/<link\b[^>]*\brel="stylesheet"[^>]*\bhref="([^"]+)"[^>]*>/g)]) {
            const asset = await request(decodeAttribute(match[1])); assert.equal(asset.status, 200, match[1]);
            html = html.replace(match[0], () => '<style>' + asset.body + '</style>');
        }
        const bridge = '<script>'
            + 'window.__fetches=[];window.__fetchLog=[];window.__fetchWaiters=new Map();let fetchId=0;'
            + 'window.fetch=(input,options={})=>new Promise((resolve,reject)=>{const id=++fetchId;let aborted=false;'
            + '__fetchWaiters.set(id,{resolve,reject});const abort=()=>{aborted=true;__fetchWaiters.delete(id);reject(new DOMException("Aborted","AbortError"));};'
            + 'options.signal?.addEventListener("abort",abort,{once:true});if(options.signal?.aborted){abort();return;}'
            + '(async()=>{let body=options.body||null;if(body instanceof FormData){const entries=[];for(const [key,value] of body){entries.push(typeof value==="string"?{key,text:value}:{key,name:value.name,type:value.type,bytes:Array.from(new Uint8Array(await value.arrayBuffer()))});}body={entries};}'
            + 'if(aborted)return;const item={id,url:typeof input==="string"?input:input.url,method:options.method||"GET",body};__fetches.push(item);__fetchLog.push(item);})().catch(reject);});'
            + 'window.__resolveFetch=(id,status,body)=>{const waiter=__fetchWaiters.get(id);if(!waiter)return;__fetchWaiters.delete(id);waiter.resolve(new Response(body,{status,headers:{"content-type":"application/json"}}));};'
            + '(()=>{const viewport=new EventTarget();Object.assign(viewport,{width:innerWidth,height:innerHeight,offsetLeft:0,offsetTop:0});viewport.resize=(width,height,offsetLeft=0,offsetTop=0)=>{Object.assign(viewport,{width,height,offsetLeft,offsetTop});viewport.dispatchEvent(new Event("resize"));};Object.defineProperty(window,"visualViewport",{value:viewport});window.__testViewport=viewport;window.addEventListener("resize",()=>viewport.resize(innerWidth,innerHeight));})();'
            + '</script>';
        html = html.replace('<head>', '<head>' + bridge + '<style>' + pickerStyle + '</style><link id="wm-file-picker-css">');
        const page = path.join(temporary, 'settings.html'); await fs.writeFile(page, html);
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-extensions', '--no-first-run', '--disable-dev-shm-usage', '--remote-debugging-port=0', '--user-data-dir=' + path.join(temporary, 'profile'), pathToFileURL(page).href], { stdio: ['ignore', 'ignore', 'pipe'] });
        let chromeLogs = ''; chrome.stderr.on('data', bytes => { chromeLogs += bytes; });
        await until(() => /DevTools listening on (ws:\/\/[^\s]+)/.test(chromeLogs), 'Chromium debugger');
        const debuggerUrl = chromeLogs.match(/DevTools listening on (ws:\/\/[^\s]+)/)[1];
        const targets = await (await fetch(debuggerUrl.replace('ws:', 'http:').split('/devtools/')[0] + '/json/list')).json();
        socket = new WebSocket(targets.find(target => target.type === 'page').webSocketDebuggerUrl); await once(socket, 'open');
        let nextId = 0; const pending = new Map(), errors = [];
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data);
            if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
            const job = pending.get(message.id); if (!job) return; pending.delete(message.id);
            if (message.error) job.reject(new Error(message.error.message)); else job.resolve(message.result);
        });
        const call = (method, params = {}) => new Promise((resolve, reject) => {
            const id = ++nextId, timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 12000);
            pending.set(id, { resolve(value) { clearTimeout(timer); resolve(value); }, reject(error) { clearTimeout(timer); reject(error); } });
            socket.send(JSON.stringify({ id, method, params }));
        });
        const evaluate = async expression => {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        };
        await call('Runtime.enable'); await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 800, deviceScaleFactor: 1, mobile: false });
        let holdList = null, held = [];
        async function pump() {
            const requests = await evaluate('window.__fetches?.splice(0)||[]');
            for (const item of requests) {
                if (item.url.endsWith('/api/files/list') && holdList && JSON.parse(item.body).path === holdList) { held.push(item); continue; }
                await forward(item);
            }
        }
        async function forward(item) {
            const options = { method: item.method };
            if (item.body?.entries) {
                const form = new FormData();
                for (const entry of item.body.entries) entry.text !== undefined ? form.append(entry.key, entry.text) : form.append(entry.key, new Blob([new Uint8Array(entry.bytes)], { type: entry.type }), entry.name);
                options.body = form;
            } else if (item.body) { options.body = item.body; options.headers = { 'content-type': 'application/json' }; }
            const response = await request(item.url, options);
            await evaluate('__resolveFetch(' + item.id + ',' + response.status + ',' + JSON.stringify(response.body) + ')');
        }
        async function settled(check, label) { await until(async () => { await pump(); return evaluate(check); }, label); }
        const click = selector => evaluate('document.querySelector(' + JSON.stringify(selector) + ').click();true');
        const exists = selector => '!!document.querySelector(' + JSON.stringify(selector) + ')';
        const row = target => '#wm-picker-list button[data-path=' + JSON.stringify(target) + ']';
        const choose = target => click(row(target));
        const start = async (mode = 'any', initialPath = files) => {
            await evaluate('window.__result="pending";window.__pickError="";WinMNGFiles.pick(' + JSON.stringify({ mode, path: initialPath }) + ').then(value=>{__result=value},error=>{__pickError=error.message});true');
            await settled('document.getElementById("wm-picker-path")?.value===' + JSON.stringify(initialPath), 'initial picker directory');
            await settled('!document.getElementById("wm-picker-go").disabled', 'picker load finishes');
        };
        await settled('!!window.WinMNGFiles && !document.getElementById("settings-server-save").disabled', 'complete shipped settings page');
        for (let index = 0; index < 205; index++) await fs.writeFile(path.join(files, 'page-' + String(index).padStart(3, '0') + '.txt'), 'paging');
        await start('file');
        assert.equal(await evaluate('document.getElementById("wm-picker-list").children.length'), 100, 'large directories bound rendered rows');
        await click('#wm-picker-next');
        assert.equal(await evaluate('document.getElementById("wm-picker-page").textContent'), '2 / 3');
        await click('#wm-picker-next'); await choose(path.join(files, 'page-204.txt'));
        await click('#wm-picker-prev');
        assert.equal(await evaluate('document.getElementById("wm-picker-selection").textContent'), 'Select: page-204.txt', 'paging preserves selected file');
        await click('#wm-picker-select'); await settled('__result!=="pending"', 'selection from another page resolves');
        assert.equal((await evaluate('__result')).path, path.join(files, 'page-204.txt'));
        for (let index = 0; index < 205; index++) await fs.unlink(path.join(files, 'page-' + String(index).padStart(3, '0') + '.txt'));
        await start('file');
        assert.equal(await evaluate('document.querySelectorAll("#wm-file-picker img").length'), 0, 'hostile filenames are text, never HTML');
        await choose(path.join(files, hostile));
        assert.match(await evaluate('document.getElementById("wm-picker-selection").textContent'), /Tiếng Việt/);
        assert.equal(await evaluate('__result'), 'pending', 'row click waits for explicit Select');
        await click('#wm-picker-select'); await settled('__result!=="pending"', 'file Select resolves');
        assert.deepEqual(await evaluate('__result'), { path: path.join(files, hostile), name: hostile, isDirectory: false });
        assert.equal(await fs.readFile(path.join(files, hostile), 'utf8'), 'untouched file contents');
        await start('directory');
        assert.equal(await evaluate('document.querySelector(' + JSON.stringify(row(path.join(files, hostile))) + ').disabled'), true, 'directory mode disables regular file selection');
        await choose(path.join(files, folder));
        await settled('document.getElementById("wm-picker-path").value===' + JSON.stringify(path.join(files, folder)), 'directory row navigates');
        await click('#wm-picker-select'); await settled('__result!=="pending"', 'directory Select resolves');
        assert.deepEqual(await evaluate('__result'), { path: path.join(files, folder), name: folder, isDirectory: true });
        await start(); await click('#wm-picker-cancel');
        assert.equal(await evaluate('__result'), null, 'Cancel resolves null');
        await evaluate('window.__abortController=new AbortController();window.__result="pending";WinMNGFiles.pick({path:' + JSON.stringify(files) + ',signal:__abortController.signal}).then(value=>{__result=value});__abortController.abort();true');
        await settled('__result===null && !document.getElementById("wm-file-picker")', 'caller abort closes picker');
        await start();
        await evaluate('document.getElementById("wm-picker-path").dispatchEvent(new CompositionEvent("compositionstart",{bubbles:true,data:"đ"}));document.getElementById("wm-file-picker").dispatchEvent(new Event("cancel",{cancelable:true}));true');
        assert.equal(await evaluate('__result'), 'pending', 'native dialog cancel preserves active composition');
        await evaluate('document.getElementById("wm-picker-path").dispatchEvent(new CompositionEvent("compositionend",{bubbles:true,data:"đ"}));document.getElementById("wm-file-picker").dispatchEvent(new Event("cancel",{cancelable:true}));true');
        await settled('__result===null', 'native cancel after composition cancels picker');
        await start();
        await evaluate('window.__concurrent="pending";WinMNGFiles.pick().then(()=>{__concurrent="resolved"},()=>{__concurrent="rejected"});true');
        await settled('__concurrent!=="pending"', 'concurrent picker is bounded'); assert.equal(await evaluate('__concurrent'), 'rejected');
        await click('#wm-picker-cancel'); await start();
        async function nameAction(button, name) {
            await click(button);
            await evaluate('document.getElementById("wm-picker-name").value=' + JSON.stringify(name) + ';document.getElementById("wm-picker-name-form").requestSubmit();true');
        }
        const createdFile = 'Tệp mới có dấu.txt', createdFolder = 'Folder mới';
        holdList = files;
        await nameAction('#wm-picker-create-file', createdFile);
        await until(async () => { await pump(); return held.length > 0; }, 'mutation refresh is held');
        assert.equal(await evaluate('document.getElementById("wm-picker-go").disabled && document.getElementById("wm-picker-path").disabled && document.getElementById("wm-picker-create-file").disabled && !document.getElementById("wm-picker-cancel").disabled'), true, 'refresh stays busy while Cancel remains available');
        holdList = null; for (const item of held.splice(0)) await forward(item);
        await settled(exists(row(path.join(files, createdFile))), 'create file updates listing');
        assert.equal(await fs.readFile(path.join(files, createdFile), 'utf8'), '');
        await choose(path.join(files, createdFile)); await click('#wm-picker-rename');
        await choose(path.join(files, 'plain.txt'));
        assert.equal(await evaluate('document.getElementById("wm-picker-name-form").hidden'), true, 'changing selection hides a stale rename form');
        await evaluate('document.getElementById("wm-picker-name").value="wrong-target.txt";document.getElementById("wm-picker-name-form").requestSubmit();true');
        await pump();
        assert.equal(await fs.readFile(path.join(files, 'plain.txt'), 'utf8'), 'plain', 'a hidden stale rename cannot rename another row');
        assert.equal((await fs.stat(path.join(files, createdFile))).isFile(), true);
        await nameAction('#wm-picker-create-directory', createdFolder);
        await settled('document.getElementById("wm-picker-path").value===' + JSON.stringify(path.join(files, createdFolder)), 'create directory enters folder');
        await click('#wm-picker-up');
        await settled(exists(row(path.join(files, createdFile))), 'up returns to created file');
        assert.equal((await fs.stat(path.join(files, createdFolder))).isDirectory(), true);
        await choose(path.join(files, createdFile)); await nameAction('#wm-picker-rename', '  Renamed có dấu.txt  ');
        await settled(exists(row(path.join(files, 'Renamed có dấu.txt'))), 'rename updates listing');
        assert.equal((await fs.stat(path.join(files, 'Renamed có dấu.txt'))).isFile(), true);
        assert.equal(await evaluate('document.getElementById("wm-picker-selection").textContent'), 'Select: Renamed có dấu.txt', 'selection label uses the actual server filename after rename normalization');
        await evaluate('(()=>{const data=new DataTransfer();data.items.add(new File(["Upload tiếng Việt"],"Upload mới.txt",{type:"text/plain"}));const input=document.getElementById("wm-picker-upload-input");input.files=data.files;input.dispatchEvent(new Event("change",{bubbles:true}));})();true');
        await settled(exists(row(path.join(files, 'Upload mới.txt'))), 'upload updates listing');
        assert.equal(await fs.readFile(path.join(files, 'Upload mới.txt'), 'utf8'), 'Upload tiếng Việt');
        await click('#wm-picker-cancel');
        for (const [width, height] of [[390, 844], [320, 480], [280, 180]]) {
            await call('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: true }); await start();
            await evaluate('WinMNGSettings.setTheme("dark");WinMNGSettings.set({language:"vi"});__testViewport.resize(' + width + ',' + height + ');true'); await pause(50);
            const box = await evaluate('(()=>{const r=document.getElementById("wm-file-picker").getBoundingClientRect();return{x:r.x,y:r.y,right:r.right,bottom:r.bottom};})()');
            assert.ok(box.x >= -1 && box.y >= -1 && box.right <= width + 1 && box.bottom <= height + 1, 'picker fits ' + width + 'x' + height + ': ' + JSON.stringify(box));
            assert.ok(await evaluate('document.getElementById("wm-picker-select").getBoundingClientRect().bottom') <= height + 1, 'Select remains visible');
            await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape' }); await settled('__result===null', 'Escape cancels');
        }
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true }); await start();
        await evaluate('__testViewport.resize(300,240,30,90);true'); await pause(50);
        const keyboardBox = await evaluate('(()=>{const r=document.getElementById("wm-file-picker").getBoundingClientRect();return{x:r.x,y:r.y,right:r.right,bottom:r.bottom};})()');
        assert.ok(keyboardBox.x >= 29 && keyboardBox.y >= 89 && keyboardBox.right <= 331 && keyboardBox.bottom <= 331, 'dialog follows visual viewport above keyboard: ' + JSON.stringify(keyboardBox));
        await click('#wm-picker-cancel');
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 800, deviceScaleFactor: 1, mobile: false }); await evaluate('__testViewport.resize(1000,800);true');
        await start(); holdList = path.join(files, folder); await choose(holdList); await pump();
        await click('#wm-picker-cancel'); holdList = null; for (const item of held.splice(0)) await forward(item);
        await pause(50); assert.equal(await evaluate('__result'), null, 'late aborted load cannot reopen canceled picker');
        await start(); await choose(path.join(files, 'plain.txt')); await fs.unlink(path.join(files, 'plain.txt'));
        await click('#wm-picker-select'); await pump(); await pause(50);
        assert.equal(await evaluate('__result'), 'pending', 'missing file is revalidated before returning'); await click('#wm-picker-cancel');
        await evaluate('window.__frame=document.createElement("iframe");document.body.appendChild(__frame);__frame.contentDocument.open();__frame.contentDocument.write(' + JSON.stringify('<script>' + pickerSource.replace(/<\/script/gi, '<\\/script') + '</script>') + ');__frame.contentDocument.close();true');
        await until(() => evaluate('!!__frame.contentWindow.WinMNGFiles'), 'module iframe shared API');
        await evaluate('__frame.contentWindow.WinMNGFiles.pick(' + JSON.stringify({ mode: 'file', path: files }) + ').then(value=>{window.__iframeResult=value});true');
        await settled(exists(row(path.join(files, hostile))), 'iframe opens parent picker'); await choose(path.join(files, hostile)); await click('#wm-picker-select');
        await settled('!!window.__iframeResult', 'iframe receives confirmed path'); assert.equal(await evaluate('__iframeResult.path'), path.join(files, hostile));
        assert.deepEqual(errors, [], 'complete shipped client has no uncaught browser exception');
        if (throughRelay) assert.ok((await evaluate('__fetchLog.filter(item=>item.url.includes("/api/files/"))')).every(item => item.url.startsWith(routePrefix + '/')), 'relay bootstrap scopes picker requests');
        console.log('File picker release Chromium passed (' + (throughRelay ? 'outbound relay' : 'direct') + '): explicit file/folder selection, cancel/concurrency, safe Unicode, create/rename/upload real API, mobile/IME viewport, canceled loads, revalidation and iframe delegation.');
    } finally { socket?.close(); await stop(chrome); await stop(server); await stop(relay); await fs.rm(temporary, { recursive: true, force: true }); }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
