// Shipped store + drawer in Chromium. Embedded file-page assets avoid the host's
// known HTTP navigation stall; APIs reach a real release and Python HTTP repo.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const decode = value => value.replace(/&#(x[0-9a-f]+|[0-9]+);/gi, (_, code) => String.fromCodePoint(code[0].toLowerCase() === 'x' ? parseInt(code.slice(1), 16) : Number(code))).replace(/&amp;/g, '&');
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) { if (await check()) return; await pause(25); }
    throw new Error('Timed out: ' + label);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'shutdown', 5000).catch(() => child.kill('SIGKILL'));
}
async function main() {
    assert.ok(process.argv[2], 'provide the freshly built release binary');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-store-browser-'));
    const throughRelay = process.argv.includes('--relay');
    let server, repository, relay, chrome, socket;
    try {
        const root = path.join(temporary, 'data'), repo = path.join(temporary, 'repository');
        await fs.mkdir(root); await fs.mkdir(repo);
        await fs.writeFile(path.join(root, 'config.json'), JSON.stringify({ host: '127.0.0.1', port: 0 }));
        const id = 'browser.store-module', hostile = 'Tiếng Việt \' " <img onerror=alert(1)> 😀';
        for (const version of ['1.0.0', '2.0.0']) await fs.writeFile(path.join(repo, version + '.json'), JSON.stringify({ id, name: hostile, version, html: '<p>Module GUI</p>', config: { message: 'default' } }));
        await fs.writeFile(path.join(repo, 'index.json'), JSON.stringify({ name: 'Kho tiếng Việt', modules: [{ id, name: hostile, description: 'Module <b>description</b>', versions: ['1.0.0', '2.0.0'].map(version => ({ version, url: version + '.json' })) }] }));
        const noIndexId = 'browser.no-index-module', noIndexName = 'Không index · GUI riêng 😀';
        const sourceRepo = path.join(repo, 'source-without-index'), sourceGUI = '<p>GUI tải riêng · Tiếng Việt 😀</p><input id="gui-message" data-module-config="message"><input id="gui-draft" value="draft"><button id="gui-save" onclick="moduleSaveConfig().then(()=>{document.getElementById(\'gui-saved\').textContent=\'saved\';})">Save</button><span id="gui-saved"></span>';
        await fs.mkdir(sourceRepo);
        await fs.writeFile(path.join(sourceRepo, 'manifest.json'), JSON.stringify({ id: noIndexId, name: noIndexName, version: '1.0.0', config: { message: 'GUI configuration default' }, ui: { fields: [{ key: 'message', label: 'Message', type: 'text' }] }, gui: { kind: 'HTML', embed_shell: false } }));
        await fs.writeFile(path.join(sourceRepo, 'gui.html'), sourceGUI);
        await assert.rejects(fs.stat(path.join(sourceRepo, 'index.json')), { code: 'ENOENT' });
        const qemuSource = path.resolve(__dirname, '../modules/qemu'), qemuRepo = path.join(repo, 'qemu');
        const qemuGUI = await fs.readFile(path.join(qemuSource, 'gui.html'));
        const qemuManifest = JSON.parse(await fs.readFile(path.join(qemuSource, 'manifest.json'), 'utf8'));
        await fs.mkdir(qemuRepo);
        await fs.writeFile(path.join(qemuRepo, 'manifest.json'), JSON.stringify(qemuManifest));
        await fs.writeFile(path.join(qemuRepo, 'gui.html'), qemuGUI);
        repository = spawn(process.env.PYTHON || 'python3', ['-u', '-m', 'http.server', '0', '--bind', '127.0.0.1', '--directory', repo], { stdio: ['ignore', 'pipe', 'pipe'] });
        let repoLogs = ''; repository.stdout.on('data', bytes => { repoLogs += bytes; }); repository.stderr.on('data', bytes => { repoLogs += bytes; });
        await until(() => /Serving HTTP on .* port (\d+)/.test(repoLogs), 'Python static repo');
        const repoUrl = 'http://127.0.0.1:' + repoLogs.match(/Serving HTTP on .* port (\d+)/)[1] + '/';
        const binary = path.resolve(process.argv[2]), password = 'temporary-store-browser-password';
        const setup = spawn(binary, ['--root', root, '--setpass', password], { cwd: temporary, stdio: 'pipe' });
        let setupErrors = ''; setup.stderr.on('data', bytes => { setupErrors += bytes; });
        assert.equal((await once(setup, 'exit'))[0], 0, setupErrors);
        let relayBase = '';
        if (throughRelay) {
            relay = spawn(binary, ['--root', path.join(temporary, 'relay'), '--relay', '--host', '127.0.0.1', '--port', '0'], { cwd: temporary, stdio: 'pipe' });
            let relayLogs = ''; relay.stdout.on('data', bytes => { relayLogs += bytes; }); relay.stderr.on('data', bytes => { relayLogs += bytes; });
            await until(() => /listening on (http:\/\/[^\s]+)/.test(relayLogs), 'relay server');
            relayBase = relayLogs.match(/listening on (http:\/\/[^\s]+)/)[1];
        }
        server = spawn(binary, ['--root', root, ...(throughRelay ? ['--outbound-only', '--server', relayBase] : [])], { cwd: temporary, stdio: 'pipe' });
        let serverLogs = ''; server.stdout.on('data', bytes => { serverLogs += bytes; }); server.stderr.on('data', bytes => { serverLogs += bytes; });
        let base, routePrefix = '';
        if (throughRelay) {
            let client;
            await until(async () => { client = (await (await fetch(relayBase + '/api/clients')).json()).clients.find(value => value.online); return !!client; }, 'outbound-only manager online');
            routePrefix = '/winmng/' + client.id + '/web'; base = relayBase + routePrefix;
        } else {
            await until(() => /listening on (http:\/\/[^\s]+)/.test(serverLogs), 'release server');
            base = serverLogs.match(/listening on (http:\/\/[^\s]+)/)[1];
        }
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual', body: new URLSearchParams({ password }) });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function request(url, options = {}) {
            const target = throughRelay && url.startsWith(routePrefix + '/') ? relayBase + url : base + url;
            const response = await fetch(target, { ...options, headers: { ...options.headers, cookie } });
            return { status: response.status, body: await response.text() };
        }
        async function inlineAssets(html) {
            const deferred = [];
            for (const match of [...html.matchAll(/<script\b([^>]*?)\bsrc="([^"]+)"[^>]*><\/script>/g)]) {
                const asset = await request(decode(match[2])); assert.equal(asset.status, 200, match[2]);
                const script = '<script>' + asset.body.replace(/<\/script/gi, '<\\/script') + '</script>';
                if (/\bdefer\b/.test(match[1])) { deferred.push(script); html = html.replace(match[0], ''); }
                else html = html.replace(match[0], () => script);
            }
            for (const match of [...html.matchAll(/<link\b[^>]*\brel="stylesheet"[^>]*\bhref="([^"]+)"[^>]*>/g)]) {
                const asset = await request(decode(match[1])); assert.equal(asset.status, 200, match[1]);
                html = html.replace(match[0], () => '<style>' + asset.body + '</style>');
            }
            return html.replace('</body>', deferred.join('\n') + '</body>');
        }
        const bridge = '<script>'
            + 'window.__fetches=[];window.__fetchLog=[];window.__fetchWaiters=new Map();let fetchId=0;window.__confirmations=[];window.confirm=value=>{__confirmations.push(value);return true;};'
            + 'window.fetch=(input,options={})=>new Promise((resolve,reject)=>{const id=++fetchId;__fetchWaiters.set(id,{resolve,reject});const abort=()=>{__fetchWaiters.delete(id);reject(new DOMException("Aborted","AbortError"));};options.signal?.addEventListener("abort",abort,{once:true});if(options.signal?.aborted){abort();return;}const item={id,url:typeof input==="string"?input:input.url,method:options.method||"GET",body:options.body||null};__fetches.push(item);__fetchLog.push(item);});'
            + 'window.__resolveFetch=(id,status,body)=>{const waiter=__fetchWaiters.get(id);if(!waiter)return;__fetchWaiters.delete(id);waiter.resolve(new Response(body,{status,headers:{"content-type":"application/json"}}));};'
            + '</script>';
        let html = (await request('/module_store')).body;
        assert.match(html, /Module Store/);
        html = (await inlineAssets(html)).replace('<head>', '<head>' + bridge);
        const page = path.join(temporary, 'store.html'); await fs.writeFile(page, html);
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', ['--headless=new', '--no-sandbox', '--allow-file-access-from-files', '--disable-gpu', '--disable-extensions', '--no-first-run', '--disable-dev-shm-usage', '--remote-debugging-port=0', '--user-data-dir=' + path.join(temporary, 'profile'), pathToFileURL(page).href], { stdio: ['ignore', 'ignore', 'pipe'] });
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
        async function pump() {
            const requests = await evaluate('window.__fetches?.splice(0)||[]');
            for (const item of requests) {
                const result = await request(item.url, { method: item.method, ...(item.body ? { body: item.body, headers: { 'content-type': 'application/json' } } : {}) });
                await evaluate('__resolveFetch(' + item.id + ',' + result.status + ',' + JSON.stringify(result.body) + ')');
            }
        }
        async function settled(check, label) {
            try { await until(async () => { await pump(); return evaluate(check); }, label); }
            catch (error) {
                console.error('Browser state:', await evaluate('(()=>{const f=document.getElementById("module-gui");let frame;try{frame={url:f?.contentWindow?.location.href,origin:f?.contentWindow?.location.origin,text:f?.contentDocument?.body?.textContent,value:f?.contentDocument?.getElementById("gui-message")?.value};}catch(error){frame={error:String(error)};}return{origin:location.origin,frame,errors:document.getElementById("module-status")?.textContent,requests:window.__fetchLog};})()'));
                throw error;
            }
        }
        const click = selector => evaluate('document.querySelector(' + JSON.stringify(selector) + ').click();true');
        const row = '#drawer-module-links [data-module-id="' + id + '"]';
        const version = value => evaluate('(()=>{const select=document.querySelector("#module-store-list select[data-store-action=version]");select.value=' + JSON.stringify(value) + ';select.dispatchEvent(new Event("change",{bubbles:true}));})();true');
        await settled('!!window.WinMNGNavigation && document.getElementById("modules-list").getAttribute("aria-busy")==="false"', 'store and drawer initialize');
        const builtins = await evaluate('Array.from(document.querySelectorAll(".drawer-links a[data-section]"),node=>node.dataset.section)');
        assert.ok(builtins.includes('shell') && builtins.includes('monitor') && builtins.includes('dashboard'));
        await click('#modules-tab-store');
        await evaluate('document.getElementById("module-store-search").value=' + JSON.stringify(repoUrl) + ';document.getElementById("module-store-search").dispatchEvent(new Event("input",{bubbles:true}));document.getElementById("module-store-search-form").requestSubmit();true');
        await settled('document.querySelectorAll("#module-store-list [data-store-action=version]").length===1', 'pasted repository URL fetches catalog');
        assert.ok((await evaluate('document.getElementById("module-store-list").textContent')).includes(hostile), 'hostile Unicode label appears literally');
        assert.equal(await evaluate('document.querySelectorAll("#module-store-list img").length'), 0, 'catalog labels never create HTML');
        await version('1.0.0'); await click('#module-store-list [data-store-action=install]');
        await settled('document.querySelector(' + JSON.stringify(row) + ')?.textContent.includes("1.0.0")', 'installed module becomes drawer tab');
        await settled('!document.querySelector("#module-store-list [data-store-action=version]").disabled', 'store install finishes refreshing');
        const manifestPath = path.join(root, 'modules', id, 'manifest.json');
        assert.equal(JSON.parse(await fs.readFile(manifestPath, 'utf8')).version, '1.0.0');
        const retained = '{"message":"Cấu hình giữ nguyên 😀"}';
        await fs.writeFile(path.join(root, 'modules', id, 'module_config.json'), retained);
        await fs.mkdir(path.join(root, 'modules', id, 'data')); await fs.writeFile(path.join(root, 'modules', id, 'data', 'giữ.txt'), 'dữ liệu riêng');
        await version('2.0.0'); await click('#module-store-list [data-store-action=install]');
        await settled('document.querySelector(' + JSON.stringify(row) + ')?.textContent.includes("2.0.0")', 'version update refreshes drawer');
        await settled('!document.querySelector("#module-store-list [data-store-action=version]").disabled', 'store update finishes refreshing');
        assert.equal(JSON.parse(await fs.readFile(manifestPath, 'utf8')).version, '2.0.0');
        assert.equal(await fs.readFile(path.join(root, 'modules', id, 'module_config.json'), 'utf8'), retained);
        assert.equal(await fs.readFile(path.join(root, 'modules', id, 'data', 'giữ.txt'), 'utf8'), 'dữ liệu riêng');
        const retainedId = 'retained-module';
        await fs.mkdir(path.join(root, 'modules', retainedId));
        await fs.writeFile(path.join(root, 'modules', retainedId, 'manifest.json'), JSON.stringify({ id: retainedId, name: 'Existing module', version: '1.0', html: '<p>Existing</p>' }));
        await evaluate('window.dispatchEvent(new Event("winmng:modules-changed"));true');
        await settled('document.getElementById("drawer-module-links").children.length===2', 'existing module appears alongside store module');
        await click('#drawer-toggle'); await pause(250);
        assert.ok((await evaluate('document.getElementById("drawer-module-links").textContent')).includes(hostile));
        assert.equal(await evaluate('document.querySelectorAll("#drawer-module-links img").length'), 0);
        const initialOrder = await evaluate('Array.from(document.getElementById("drawer-module-links").children,node=>node.dataset.moduleId)');
        assert.equal(await evaluate('document.querySelectorAll("#drawer-module-links button").length'), 0, 'module tabs are plain links without reorder or uninstall buttons');
        assert.equal(await evaluate('document.getElementById("drawer-module-add")'), null, 'Store remains the fixed builtin tab without a duplicate Add tabs link');
        await evaluate('document.querySelector("#drawer-module-links a").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowDown",bubbles:true}));true');
        assert.deepEqual(await evaluate('Array.from(document.getElementById("drawer-module-links").children,node=>node.dataset.moduleId)'), initialOrder, 'navigation keys cannot reorder fixed module tabs');
        await evaluate('window.dispatchEvent(new Event("winmng:modules-changed"));true');
        await settled('!document.getElementById("drawer-module-refresh").disabled', 'drawer refresh');
        assert.deepEqual(await evaluate('Array.from(document.getElementById("drawer-module-links").children,node=>node.dataset.moduleId)'), initialOrder, 'module positions remain fixed through refresh');
        const listFetches = await evaluate('__fetchLog.filter(item=>item.url.includes("/api/modules/list")).length');
        await evaluate('window.dispatchEvent(new PageTransitionEvent("pagehide",{persisted:true}));window.dispatchEvent(new PageTransitionEvent("pageshow",{persisted:true}));true');
        await settled('__fetchLog.filter(item=>item.url.includes("/api/modules/list")).length>=' + (listFetches + 2) + ' && !document.getElementById("drawer-module-refresh").disabled', 'history restoration refreshes both drawer and store');
        assert.deepEqual(await evaluate('Array.from(document.getElementById("drawer-module-links").children,node=>node.dataset.moduleId)'), initialOrder, 'history restoration retains fixed module positions');
        const handle = await evaluate('(()=>{const r=document.getElementById("drawer-resize").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()');
        await call('Input.dispatchMouseEvent', { type: 'mousePressed', button: 'left', clickCount: 1, ...handle });
        await call('Input.dispatchMouseEvent', { type: 'mouseMoved', button: 'left', buttons: 1, x: 520, y: handle.y });
        await call('Input.dispatchMouseEvent', { type: 'mouseReleased', button: 'left', clickCount: 1, x: 520, y: handle.y });
        assert.ok(Math.abs((await evaluate('document.getElementById("side-drawer").getBoundingClientRect().width')) - 520) <= 2, 'mouse drag changes drawer width');
        await call('Emulation.setDeviceMetricsOverride', { width: 320, height: 640, deviceScaleFactor: 1, mobile: true }); await pause(100);
        assert.ok((await evaluate('document.getElementById("side-drawer").getBoundingClientRect().right')) <= 321, 'drawer clamps within mobile viewport');
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
        const touchHandle = await evaluate('(()=>{const r=document.getElementById("drawer-resize").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()');
        await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, ...touchHandle }] });
        await call('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ id: 1, x: 250, y: touchHandle.y }] });
        await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
        assert.ok(Math.abs((await evaluate('document.getElementById("side-drawer").getBoundingClientRect().width')) - 250) <= 2, 'touch drag changes drawer width');
        await click('#drawer-toggle');
        await click('#module-store-list [data-store-action=uninstall]');
        await settled('!document.querySelector(' + JSON.stringify(row) + ') && document.getElementById("drawer-module-links").children.length===1 && !document.getElementById("module-store-fetch").disabled', 'Store uninstall removes selected module tab and finishes refreshing');
        await assert.rejects(fs.stat(path.join(root, 'modules', id)), { code: 'ENOENT' });
        assert.equal(JSON.parse(await fs.readFile(path.join(root, 'modules', retainedId, 'manifest.json'), 'utf8')).id, retainedId, 'uninstall retains unrelated installed module');
        assert.deepEqual(await evaluate('Array.from(document.querySelectorAll(".drawer-links a[data-section]"),node=>node.dataset.section)'), builtins, 'uninstall preserves all default tabs');
        assert.equal(await evaluate('__confirmations.length'), 1);
        const sourceURL = repoUrl + 'source-without-index/';
        const sourceCard = '#module-store-list article[data-module-id="' + noIndexId + '"]';
        const sourceRow = '#drawer-module-links [data-module-id="' + noIndexId + '"]';
        await evaluate('document.getElementById("module-store-search").value=' + JSON.stringify(sourceURL) + ';document.getElementById("module-store-search").dispatchEvent(new Event("input",{bubbles:true}));document.getElementById("module-store-search-form").requestSubmit();true');
        await settled('!!document.querySelector(' + JSON.stringify(sourceCard + ' [data-store-action=install]') + ') && !document.getElementById("module-store-fetch").disabled', 'UI browses source directory without index.json');
        assert.ok((await evaluate('document.querySelector(' + JSON.stringify(sourceCard) + ').textContent')).includes(noIndexName));
        await click(sourceCard + ' [data-store-action=install]');
        await settled('document.querySelector(' + JSON.stringify(sourceRow) + ')?.textContent.includes("1.0.0") && !document.querySelector(' + JSON.stringify(sourceCard + ' [data-store-action=version]') + ')?.disabled', 'no-index install adds drawer tab and refreshes store');
        assert.ok((await evaluate('document.querySelector(' + JSON.stringify(sourceRow) + ').textContent')).includes(noIndexName));
        assert.equal(await fs.readFile(path.join(root, 'modules', noIndexId, 'gui.html'), 'utf8'), sourceGUI, 'install includes external GUI file');
        const fragment = await request('/api/modules/gui_fragment?id=' + encodeURIComponent(noIndexId));
        assert.equal(fragment.status, 200);
        assert.equal(JSON.parse(fragment.body).fragment, sourceGUI, 'installed external GUI renders through real API');
        assert.ok(await evaluate('new URL(document.querySelector(' + JSON.stringify(sourceRow + ' a') + ').href,location.href).pathname.endsWith(' + JSON.stringify('/app_modules/' + noIndexId) + ')'), 'source module drawer link uses installed module route');
        await click(sourceCard + ' [data-store-action=uninstall]');
        await settled('!document.querySelector(' + JSON.stringify(sourceRow) + ') && document.getElementById("drawer-module-links").children.length===1 && !document.getElementById("module-store-fetch").disabled', 'no-index uninstall removes drawer tab');
        await assert.rejects(fs.stat(path.join(root, 'modules', noIndexId)), { code: 'ENOENT' });
        assert.equal(JSON.parse(await fs.readFile(path.join(root, 'modules', retainedId, 'manifest.json'), 'utf8')).id, retainedId, 'source uninstall preserves unrelated module');
        assert.equal(await evaluate('__confirmations.length'), 2);
        assert.deepEqual(errors, [], 'complete store and drawer have no browser exceptions');
        if (throughRelay) {
            assert.ok((await evaluate('__fetchLog.filter(item=>item.url.includes("/api/modules/"))')).every(item => item.url.startsWith(routePrefix + '/')), 'relay bootstrap scopes store/drawer API URLs');
            assert.ok(await evaluate('new URL(document.querySelector("#drawer-module-links a").href,location.href).pathname.startsWith(' + JSON.stringify(routePrefix + '/app_modules/') + ')'), 'dynamic module href keeps the relay client prefix');
        }
        // Use the same shipped pages and authenticated APIs for an installed
        // workspace. Only its URL/iframe transport is mapped onto local files
        // because this host intermittently stalls Chromium HTTP navigation.
        const installSource = await request('/api/modules/store/install', { method: 'POST', headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ url: sourceURL, id: noIndexId, version: '1.0.0', expected_version: null }) });
        assert.equal(installSource.status, 200, installSource.body);
        const frameFetchBridge = '<script>window.fetch=(input,options)=>window.parent.fetch(input,options);</script>';
        async function openWorkspace(moduleId) {
            const route = '/app_modules/' + encodeURIComponent(moduleId);
            const response = await request(route); assert.equal(response.status, 200, route);
            const frameResponse = await request(route + '/gui_frame');
            const frameFile = path.join(temporary, 'module-frame-' + moduleId + '.html');
            if (frameResponse.status === 200) await fs.writeFile(frameFile, (await inlineAssets(frameResponse.body)).replace('<head>', '<head>' + frameFetchBridge));
            const frameURL = pathToFileURL(frameFile).href;
            const fileOriginBridge = '<script>const nativePostMessage=Window.prototype.postMessage;Window.prototype.postMessage=function(message,origin,...rest){return nativePostMessage.call(this,message,origin==="null"?"*":origin,...rest);};const frameSrc=Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype,"src");Object.defineProperty(HTMLIFrameElement.prototype,"src",{get:frameSrc.get,set(value){return frameSrc.set.call(this,String(value).endsWith(' + JSON.stringify(route + '/gui_frame') + ')?' + JSON.stringify(frameURL) + ':value);}});</script>';
            let workspace = await inlineAssets(response.body);
            // Supply the real route to the navigation script while file: is
            // hosting the document; the links themselves remain unmodified.
            workspace = workspace.replace('const current = location.pathname', 'const current = ' + JSON.stringify(routePrefix + route));
            workspace = workspace.replace('<head>', '<head>' + bridge + fileOriginBridge);
            const file = path.join(temporary, 'workspace-' + moduleId + '.html');
            await fs.writeFile(file, workspace);
            await call('Page.navigate', { url: pathToFileURL(file).href });
            await settled('!!document.getElementById("module-name") && document.getElementById("module-name").textContent!=="Module" && !!window.WinMNGNavigation && !document.getElementById("drawer-module-refresh").disabled', 'installed workspace and drawer initialize');
            assert.equal(await evaluate('document.querySelectorAll(' + JSON.stringify('.module-detail [data-i18n="← Modules"]') + ').length'), 0, 'installed workspace has no return-to-Store button');
            return frameResponse;
        }
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 800, deviceScaleFactor: 1, mobile: false });
        await openWorkspace(noIndexId);
        assert.equal(await evaluate('document.querySelector(".nav-current-section").textContent'), noIndexName, 'installed module owns the navbar section');
        assert.equal(await evaluate('document.title'), 'WinMNG ' + noIndexName);
        assert.equal(await evaluate('document.getElementById("module-tab-interface").getAttribute("aria-selected")'), 'true', 'HTML module opens its interface first');
        assert.equal(await evaluate('document.getElementById("module-panel-overview").hidden'), true, 'configuration does not occupy the interface workspace');
        await settled('document.getElementById("module-gui").contentDocument?.getElementById("gui-message")?.value==="GUI configuration default"', 'actual external GUI receives saved configuration');
        assert.equal(await evaluate('document.querySelector(' + JSON.stringify(sourceRow + ' a') + ').getAttribute("aria-current")'), 'page', 'installed tab is active');
        assert.equal(await evaluate('document.querySelector("a[data-section=modules]").getAttribute("aria-current")'), null, 'Store is separate from an installed tab');
        assert.equal(await evaluate('document.getElementById("drawer-module-add")'), null, 'workspace uses the fixed Store navigation tab');
        assert.ok(await evaluate('new URL(document.querySelector("a[data-section=modules]").href,location.href).pathname.endsWith(' + JSON.stringify(routePrefix + '/module_store') + ')'), 'fixed Store tab keeps relay scope');
        const dimensions = () => evaluate('(()=>{const f=document.getElementById("module-gui").getBoundingClientRect(),p=document.getElementById("page-content").getBoundingClientRect();return{frame:f.width,page:p.width,height:f.height,right:f.right,viewport:innerWidth,overflow:document.documentElement.scrollWidth>innerWidth+1};})()');
        for (const metrics of [{ width: 1000, height: 800, mobile: false }, { width: 360, height: 740, mobile: true }]) {
            await call('Emulation.setDeviceMetricsOverride', { ...metrics, deviceScaleFactor: 1 }); await pause(100);
            const geometry = await dimensions();
            assert.ok(geometry.frame >= geometry.page - 30, 'GUI uses the full content width at ' + metrics.width + 'px: ' + JSON.stringify(geometry));
            assert.ok(geometry.height >= 240 && geometry.right <= geometry.viewport + 1 && !geometry.overflow, 'module interface fits desktop/mobile viewport: ' + JSON.stringify(geometry));
        }
        await evaluate('window.__frameBefore=document.getElementById("module-gui").contentWindow;__frameBefore.document.getElementById("gui-draft").value="keep iframe state 😀";__frameBefore.document.getElementById("gui-message").value="unsaved GUI field 😀";true');
        await click('#module-tab-overview');
        assert.equal(await evaluate('document.getElementById("module-panel-overview").hidden'), false);
        assert.equal(await evaluate('document.getElementById("module-field-message").value'), 'unsaved GUI field 😀', 'configuration form adopts the current GUI draft on entry');
        await evaluate('document.getElementById("module-field-message").value="configuration from tab 😀";document.getElementById("module-save").click();true');
        await settled('document.getElementById("module-gui").contentDocument.getElementById("gui-message").value==="configuration from tab 😀"', 'configuration tab saves through real server into same GUI');
        await click('#module-tab-interface');
        assert.ok(await evaluate('document.getElementById("module-gui").contentWindow===__frameBefore && __frameBefore.document.getElementById("gui-draft").value==="keep iframe state 😀"'), 'switching panels preserves the running iframe and unsaved GUI state');
        await evaluate('__frameBefore.document.getElementById("gui-message").value="saved from GUI 😀";__frameBefore.document.getElementById("gui-save").click();true');
        await settled('document.getElementById("module-gui").contentDocument.getElementById("gui-saved").textContent==="saved"', 'GUI save delegates to existing parent bridge');
        assert.equal(JSON.parse((await request('/api/modules/detail?id=' + encodeURIComponent(noIndexId))).body).config.message, 'saved from GUI 😀');
        const qemuInstall = await request('/api/modules/store/install', { method: 'POST', headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ url: repoUrl + 'qemu/', id: qemuManifest.id, version: qemuManifest.version, expected_version: null }) });
        assert.equal(qemuInstall.status, 200, qemuInstall.body);
        assert.deepEqual(await fs.readFile(path.join(root, 'modules', 'qemu', 'gui.html')), qemuGUI, 'QEMU source install includes its exact external GUI');
        const qemuFrame = await openWorkspace('qemu');
        assert.equal(qemuFrame.status, 200, 'installed QEMU GUI route returns HTTP 200');
        const qemuAliasFrame = await request('/module_store/qemu/gui_frame');
        assert.equal(qemuAliasFrame.status, 200, 'Store route alias also serves QEMU GUI');
        await settled('!!document.getElementById("module-gui").contentDocument?.getElementById("qemu-form") && document.getElementById("module-gui").contentDocument.querySelector("[data-module-config=ram]")?.value==="512"', 'source QEMU tab renders actual architecture/CPU/RAM settings');
        await settled('__fetchLog.some(item=>item.url.includes("/api/modules/qemu/status"))', 'QEMU GUI initialization reaches authenticated status endpoint');
        await click('#module-tab-overview');
        assert.ok(await evaluate('document.querySelectorAll("#module-fields input").length>=15'), 'QEMU Configuration tab contains its editable schema');
        assert.equal(await evaluate('document.getElementById("module-field-ram").value'), '512');
        await evaluate('document.getElementById("module-field-ram").value="768";document.getElementById("module-save").click();true');
        await settled('document.getElementById("module-gui").contentDocument.querySelector("[data-module-config=ram]").value==="768"', 'QEMU Configuration saves through the real API and updates its GUI');
        assert.equal(JSON.parse((await request('/api/modules/detail?id=qemu')).body).config.ram, 768, 'QEMU RAM persisted');
        await fs.rm(path.join(root, 'modules', 'qemu', 'gui.html'));
        const missingQEMU = JSON.parse((await request('/api/modules/detail?id=qemu')).body);
        assert.equal(missingQEMU.gui_available, false, 'missing installed GUI is reported before iframe navigation');
        assert.ok(typeof missingQEMU.gui_error === 'string' && missingQEMU.gui_error.length);
        await openWorkspace('qemu');
        assert.equal(await evaluate('document.getElementById("module-tab-interface").hidden'), true, 'missing QEMU GUI hides the broken interface tab');
        assert.equal(await evaluate('document.getElementById("module-tab-overview").getAttribute("aria-selected")'), 'true', 'missing QEMU GUI opens editable Configuration');
        assert.equal(await evaluate('document.getElementById("module-gui").getAttribute("src")'), null, 'missing QEMU GUI never navigates an iframe to a 404 page');
        assert.equal(await evaluate('document.getElementById("module-field-ram").value'), '768', 'saved QEMU configuration survives missing GUI');
        assert.ok(await evaluate('document.getElementById("module-status").textContent.length>0'), 'missing GUI has a visible repair explanation');
        await evaluate('document.getElementById("module-field-ram").value="896";document.getElementById("module-save").click();true');
        await settled('document.getElementById("module-status").textContent.includes("saved")', 'QEMU settings remain editable without external GUI');
        assert.equal(JSON.parse((await request('/api/modules/detail?id=qemu')).body).config.ram, 896, 'fallback settings persist through the real API');
        const noGUIId = 'browser.actions-only';
        await fs.mkdir(path.join(root, 'modules', noGUIId));
        await fs.writeFile(path.join(root, 'modules', noGUIId, 'manifest.json'), JSON.stringify({ id: noGUIId, name: 'Actions without GUI', version: '1.0', ui: { fields: [{ key: 'enabled', type: 'toggle', label: 'Enabled' }], actions: [{ id: 'native', label: 'Own native action', program: 'echo', args: ['ready'] }] } }));
        await openWorkspace(noGUIId);
        assert.equal(await evaluate('document.getElementById("module-tab-interface").hidden'), true, 'manifest without GUI omits empty interface tab');
        assert.equal(await evaluate('document.getElementById("module-tab-overview").getAttribute("aria-selected")'), 'true', 'manifest controls are the default when no GUI exists');
        assert.ok((await evaluate('document.getElementById("module-actions").textContent')).includes('Own native action'));
        assert.equal(await evaluate('document.querySelectorAll("#module-actions button").length'), 1, 'only manifest-defined actions appear');
        assert.deepEqual(errors, [], 'store and installed workspaces have no browser exceptions');
        assert.ok(repoLogs.includes('GET /index.json') && repoLogs.includes('GET /1.0.0.json') && repoLogs.includes('GET /2.0.0.json'), 'Python static repo served catalog and both versions');
        assert.ok(repoLogs.includes('GET /source-without-index/index.json') && repoLogs.includes('GET /source-without-index/manifest.json') && repoLogs.includes('GET /source-without-index/gui.html'), 'no-index UI workflow fetched manifest and external GUI');
        console.log('Module Store release Chromium passed (' + (throughRelay ? 'outbound relay' : 'direct') + '): URL catalog and no-index source/GUI, safe Unicode, version/data retention, fixed module tabs and Store uninstall, desktop/touch resize, full installed workspace, persistent iframe/configuration bridge, real source QEMU GUI/settings and missing-GUI recovery, and manifest-only action fallback.');
    } finally { socket?.close(); await stop(chrome); await stop(server); await stop(relay); await stop(repository); await fs.rm(temporary, { recursive: true, force: true }); }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
