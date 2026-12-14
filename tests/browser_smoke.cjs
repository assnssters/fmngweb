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
        // Exercise Vietnamese readline input with a minimal service environment.
        if (process.platform === 'linux') {
            for (const key of ['LANG', 'LC_ALL', 'LC_CTYPE']) delete env[key];
        }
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
        async function touchAt(x, y) {
            await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y, id: 1 }] });
            await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
        }
        async function tap(selector) {
            const point = await evaluate(`(() => { const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; })()`);
            await touchAt(point.x, point.y);
        }
        await navigate('/login', '!!document.querySelector("input[name=password]")');
        await evaluate('document.querySelector("input[name=password]").value="password"; document.querySelector("form").requestSubmit(); true');
        await until(() => evaluate('location.pathname === "/"'), 'browser login');
        console.log('Browser login passed.');
        await until(() => evaluate('typeof renderCpuCores === "function" && !!chartInstances.cpuChart'), 'dashboard charts initialized');
        await until(() => evaluate('lastRichPayload?.cpu?.uptime_seconds >= 0 && document.getElementById("cpu-uptime").textContent === formatUptime(lastRichPayload.cpu.uptime_seconds)'), 'system uptime from native metrics');
        const manyCores = await evaluate(`(() => {
            document.getElementById('cpu-view-sel').value='logical'; toggleCpuView();
            const load=Array.from({length:4096},(_,i)=>i%101);
            renderCpuCores(load);
            const grid=document.getElementById('cpu-cores-grid'), first=grid.firstElementChild;
            for(let i=0;i<20;i++) renderCpuCores(load.map(value=>(value+i)%101));
            const stable=first===grid.firstElementChild;
            changeCorePage(10000);
            const result={count:grid.children.length,stable,range:document.getElementById('cpu-core-range').textContent,
                last:grid.lastElementChild.children[0].textContent,nextDisabled:document.getElementById('cpu-core-next').disabled};
            document.getElementById('cpu-view-sel').value='overall'; toggleCpuView();
            return result;
        })()`);
        assert.ok(manyCores.count <= 128 && manyCores.count > 0, 'many-core view bounds live DOM work');
        assert.equal(manyCores.stable, true, 'CPU load updates retain existing core cells');
        assert.match(manyCores.range, /4096/);
        assert.equal(manyCores.last, 'CPU 4095', 'all logical processors remain accessible');
        assert.equal(manyCores.nextDisabled, true);
        console.log('Task Manager many-core rendering and navigation passed.');
        // Use a deterministic 1,000-process snapshot to exercise scrolling on
        // hosts with few native processes. The fixture implements the HTTP
        // window contract, so returning/rendering the whole list cannot pass.
        await evaluate(`(() => {
            window.__nativeProcessFetch=window.fetch.bind(window);
            window.__processRequests=[]; window.__processDeferred=[]; window.__holdNextProcess=false;
            window.__processRows=Array.from({length:1000},(_,i)=>({pid:10000+i,name:'fixture-'+String(i).padStart(4,'0'),
                user:i%2?'test-user':'system',cpu:i%100,mem:(i%100)/10,status:'Running',exe:'/fixture/'+i}));
            window.fetch=(input,options)=>{
                const url=new URL(typeof input==='string'?input:input.url,location.href);
                if(url.pathname!=='/api/processes') return __nativeProcessFetch(input,options);
                const params=url.searchParams,limit=Math.max(1,Math.min(128,Number(params.get('limit')||20)));
                const q=(params.get('q')||'').toLowerCase(),filter=params.get('filter')||'all';
                const sort=params.get('sort')||'cpu',asc=params.get('order')==='asc';
                const rows=__processRows.filter(row=>(!q||row.name.includes(q)||row.user.includes(q)||String(row.pid)===q)&&
                    (filter==='all'||(filter==='system'?row.user==='system':row.user!=='system')));
                rows.sort((a,b)=>{const x=a[sort],y=b[sort];return (x<y?-1:x>y?1:0)*(asc?1:-1)||a.pid-b.pid;});
                const offset=Math.min(Number(params.get('offset')||0),Math.max(0,rows.length-limit));
                const start=Math.max(0,offset-limit),end=Math.min(rows.length,offset+limit*2);
                const payload={status:'ok',processes:rows.slice(start,end),total:rows.length,total_all:1000,
                    offset,limit,window_start:start,sampled_at:12345,restricted:false};
                __processRequests.push({url:url.href,offset,limit,count:payload.processes.length});
                const response=()=>new Response(JSON.stringify(payload),{status:200,headers:{'content-type':'application/json'}});
                if(__holdNextProcess){__holdNextProcess=false;return new Promise(resolve=>__processDeferred.push(()=>resolve(response())));}
                return Promise.resolve(response());
            };
            switchTab('procs',document.querySelector('[onclick*="procs"]'));
        })()`);
        await until(() => evaluate('__processRequests.length>0 && document.querySelectorAll("#proc-tbody .proc-row").length>0'), 'initial bounded process window');
        async function processTableState() {
            return evaluate(`(() => {
                const rows=[...document.querySelectorAll('#proc-tbody .proc-row')];
                const last=__processRequests.at(-1),wrap=document.querySelector('.table-wrap');
                return {request:last,requests:__processRequests.length,count:rows.length,pids:rows.map(row=>Number(row.children[1].textContent)),
                    cached:processCache?.rows.length||0,
                    top:parseFloat(document.getElementById('top-spacer')?.style.height||0),
                    bottom:parseFloat(document.getElementById('bottom-spacer')?.style.height||0),
                    scrollTop:wrap.scrollTop,scrollHeight:wrap.scrollHeight};
            })()`);
        }
        let processState = await processTableState();
        assert.ok(processState.count <= processState.request.limit, 'only visible process rows enter the DOM');
        assert.ok(processState.cached <= processState.request.limit*3, 'only three process windows are cached');
        assert.equal(processState.top, 0);
        assert.ok(processState.bottom > 0, 'unrendered rows retain scroll height');
        async function scrollProcesses(position) {
            const before = await evaluate('__processRequests.length');
            await evaluate(`(() => {const wrap=document.querySelector('.table-wrap');wrap.scrollTop=${position};wrap.dispatchEvent(new Event('scroll'));})()`);
            await until(async () => {
                const state = await processTableState();
                return state.requests > before && state.count > 0 && state.request.offset > 0;
            }, 'process scroll fetches a new bounded window');
            return processTableState();
        }
        processState = await scrollProcesses('400*40');
        assert.ok(processState.top > 0 && processState.bottom > 0, 'middle window has non-rendered rows on both sides');
        assert.ok(processState.count <= processState.request.limit);
        processState = await scrollProcesses('wrap.scrollHeight');
        await until(() => evaluate('document.getElementById("bottom-spacer")?.style.height === "0px"'), 'last process window reaches bottom');
        processState = await processTableState();
        assert.equal(processState.request.offset + processState.request.limit, 1000, 'server clamps the final process offset');
        assert.ok(processState.count <= processState.request.limit);
        assert.equal(await evaluate('__processRequests.every(request=>request.count<=request.limit*3)'), true, 'process responses contain at most three windows');
        await evaluate(`(() => {
            const search=document.getElementById('proc-search');search.value='fixture-0999';
            search.dispatchEvent(new Event('input',{bubbles:true}));
        })()`);
        await until(() => evaluate('document.querySelectorAll("#proc-tbody .proc-row").length === 1 && document.querySelector("#proc-tbody .proc-row .col-pid")?.textContent === "10999"'), 'process search runs on the server');
        assert.equal(await evaluate('new URL(__processRequests.at(-1).url).searchParams.get("q")'), 'fixture-0999');
        await evaluate('sortProc("pid"); true');
        await until(() => evaluate('new URL(__processRequests.at(-1).url).searchParams.get("sort") === "pid"'), 'process sort is sent to the server');
        await evaluate(`(() => {
            const filter=document.getElementById('proc-filter');filter.value='system';
            filter.dispatchEvent(new Event('change',{bubbles:true}));
        })()`);
        await until(() => evaluate('new URL(__processRequests.at(-1).url).searchParams.get("filter") === "system" && processCache?.total === 0'), 'process user filter is sent to the server');
        assert.equal(await evaluate('document.querySelectorAll("#proc-tbody .proc-row").length'), 0, 'filtered-out processes do not remain rendered');
        await evaluate(`(() => {
            const filter=document.getElementById('proc-filter');filter.value='user';
            filter.dispatchEvent(new Event('change',{bubbles:true}));
        })()`);
        await until(() => evaluate('document.querySelector("#proc-tbody .proc-row .col-pid")?.textContent === "10999"'), 'user process filter restores matching row');
        await until(() => evaluate('!processRequestInFlight && processFetchTimer === null'), 'sort request completes');
        await evaluate('window.__stableProcessRow=document.querySelector("#proc-tbody .proc-row");window.__beforeProcessRefresh=__processRequests.length;fetchProcesses();true');
        await until(() => evaluate('__processRequests.length>__beforeProcessRefresh && !processRequestInFlight && processFetchTimer === null'), 'forced process refresh completes');
        const stableRows = await evaluate(`(() => {
            const after=document.querySelector('#proc-tbody .proc-row');
            const calls=[];window.killProc=(...args)=>calls.push(args);
            after.querySelector('.btn-kill').click();
            return {stable:__stableProcessRow===after,calls};
        })()`);
        assert.equal(stableRows.stable, true, 'refresh reuses visible process row nodes');
        assert.deepEqual(stableRows.calls, [[10999, 'fixture-0999']], 'row actions retain the current PID and name');
        // A response can finish after fetch cancellation (for example while
        // JSON is queued). Deliberately ignore AbortSignal in the fixture;
        // only the latest queued viewport may commit after it finishes.
        await evaluate(`(() => {
            __holdNextProcess=true;
            document.getElementById('proc-filter').value='all';
            const search=document.getElementById('proc-search');search.value='fixture-0001';
            search.dispatchEvent(new Event('input',{bubbles:true}));
        })()`);
        await until(() => evaluate('__processDeferred.length === 1'), 'hold old process query');
        await evaluate(`(() => {
            window.__lateProcessRenders=[];
            window.__lateProcessObserver=new MutationObserver(()=>__lateProcessRenders.push(
                document.querySelector('#proc-tbody .proc-row .col-pid')?.textContent||''));
            __lateProcessObserver.observe(document.getElementById('proc-tbody'),{subtree:true,childList:true,characterData:true});
            const search=document.getElementById('proc-search');search.value='fixture-0002';
            search.dispatchEvent(new Event('input',{bubbles:true}));
        })()`);
        await until(() => evaluate('processWanted?.query.q === "fixture-0002"'), 'latest process query replaces pending viewport');
        await evaluate(`new Promise(resolve=>{
            __processDeferred.shift()();requestAnimationFrame(()=>requestAnimationFrame(resolve));
        })`);
        await until(() => evaluate('document.querySelector("#proc-tbody .proc-row .col-pid")?.textContent === "10002"'), 'latest process query renders');
        assert.equal(await evaluate('document.querySelector("#proc-tbody .proc-row .col-pid")?.textContent'), '10002', 'late process response cannot overwrite a newer search');
        assert.equal(await evaluate('__lateProcessRenders.includes("10001")'), false, 'outdated process response never enters the DOM');
        await evaluate('__lateProcessObserver.disconnect(); true');
        await evaluate('window.fetch=__nativeProcessFetch; true');
        console.log('Task Manager process windows: bounded network/DOM, initial/middle/end scrolling, server search/sort and stable row actions passed.');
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
        const modules = await api('/api/modules/list');
        assert.ok(Array.isArray(modules.modules));
        assert.ok(!modules.modules.some(item => item.id === 'demo_inline_gui'));
        await navigate('/settings', '!!document.getElementById("settings-language") && !!window.WinMNGSettings');
        assert.equal(await evaluate('document.documentElement.lang'), 'en', 'English is the default UI language');
        assert.equal(await evaluate('document.querySelector("#settings-terminal-scrollback, #settings-terminal-touch-mouse")'), null, 'fixed terminal behavior has no settings controls');
        await evaluate(`(() => {
            const language = document.getElementById('settings-language');
            language.value = 'vi'; language.dispatchEvent(new Event('change', { bubbles: true }));
            const font = document.getElementById('settings-terminal-font-size');
            font.value = '18'; font.dispatchEvent(new Event('input', { bubbles: true }));
        })()`);
        await until(() => evaluate('document.documentElement.lang === "vi" && WinMNGSettings.get().terminalFontSize === 18'), 'settings form applies immediately');
        await navigate('/settings', '!!window.WinMNGSettings && !!document.getElementById("settings-language")');
        assert.deepEqual(await evaluate('({ language: document.getElementById("settings-language").value, font: WinMNGSettings.get().terminalFontSize })'),
            { language: 'vi', font: 18 }, 'settings survive navigation');
        await evaluate('WinMNGSettings.set({language:"en"}); true');
        await navigate('/shell', 'typeof Terminal === "function" && typeof tabs !== "undefined" && Object.values(tabs).some(t => t.ws?.readyState === WebSocket.OPEN)');
        assert.equal(await evaluate('Object.values(tabs)[0].term.options.fontSize'), 18, 'terminal reads stored scale');
        await evaluate('WinMNGSettings.set({terminalScrollback:1,terminalTouchMouse:false});document.querySelector("[data-shell-create]").click();true');
        await until(() => evaluate('Object.values(tabs).length === 2 && activeTerminal()?.controlled && activeTerminal().participants === 1'), 'new ordinary terminal tab');
        assert.deepEqual(await evaluate('({type:activeTerminal().type,scrollback:activeTerminal().term.options.scrollback,admin:/admin/i.test(activeTerminal().name)})'),
            {type:'user',scrollback:3500,admin:false}, 'new tabs use ordinary labels and fixed scrollback despite old preference values');
        await evaluate('closeTab(activeTabId);true');
        await until(() => evaluate('Object.values(tabs).length === 1 && activeTerminal()?.ws?.readyState === WebSocket.OPEN'), 'test terminal tab closes cleanly');
        assert.equal(await evaluate('shellRequest("/api/shell/sessions").then(list => list.length)'), 1, 'sole owner closed the PTY');
        // Simulate another participant creating a session after page load.
        await evaluate(`(async () => {
            const s=await shellRequest('/api/shell/sessions',{method:'POST',headers:{'content-type':'application/json'},body:'{}'});
            window.sharedId=s.id;
            window.peer=new WebSocket(buildWsUrl('/ws/shell?sid='+sharedId));
            await new Promise((resolve,reject)=>{ peer.onopen=resolve; peer.onerror=reject; });
            return true;
        })()`);
        await tap('#tab-menu-toggle');
        await until(() => evaluate('!!document.querySelector("#tabMenuList .join-session")?.offsetWidth'), 'discover shared session without reloading');
        await tap('#tabMenuList .join-session');
        await until(() => evaluate('activeTerminal()?.sid === sharedId && activeTerminal().participants === 2 && !activeTerminal().controlled'), 'join as a second writer');
        await evaluate(`sendTerminalData(activeTerminal(), "printf '\\\\152oined-🎉\\\\n'\\r")`);
        await until(() => terminalHas('joined-🎉'), 'guest can type immediately');
        await tap('#tab-menu-toggle');
        await until(() => evaluate('document.querySelector("#tabMenuList .active .close-tab-btn")?.innerText === "Leave"'), 'leave control');
        await tap('#tabMenuList .active .close-tab-btn');
        await until(() => evaluate('Object.keys(tabs).length === 1 && !!document.querySelector("#tabMenuList .join-session")?.offsetWidth'), 'left session remains available');
        await tap('#tabMenuList .join-session');
        await until(() => terminalHas('joined-🎉'), 'rejoining a shared PTY restores its output');
        await evaluate('peer.close(); true');
        await until(() => evaluate('activeTerminal()?.controlled && Object.keys(tabs).length === 2'), 'remaining participant takes over');
        await evaluate(`sendTerminalData(activeTerminal(), "printf '\\\\162esume-🎉\\\\n'\\r")`);
        await until(() => terminalHas('resume-🎉'), 'UTF-8 line before disconnect');
        await evaluate('window.previousSocket=activeTerminal().ws; previousSocket.close(); true');
        await until(() => evaluate('activeTerminal().ws !== previousSocket && activeTerminal().controlled'), 'reconnected to existing PTY');
        const longLine = 'Tiếng Việt ' + 'data with spaces '.repeat(8) + '🎉';
        await evaluate(`sendTerminalData(activeTerminal(), "printf '\\\\n${longLine}\\\\n\\\\n\\\\146inal-🎉\\\\n'; exit\\r")`);
        await until(() => evaluate('activeTerminal()?.ended && document.getElementById("shell-control-state").textContent === "Session ended"'), 'natural exit stops reconnect attempts');
        assert.ok(await terminalHas('final-🎉'), 'final PTY output remains readable');
        assert.equal(await evaluate(`(() => {
            const b=activeTerminal().term.buffer.active;
            return Array.from({length:b.length},(_,i)=>b.getLine(i).translateToString(true)).filter(s=>s.includes('resume-🎉')).length;
        })()`), 1, 'a transient disconnect does not duplicate scrollback');
        // Capture writes inside the page so the smoke never changes the host clipboard.
        await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable:true, value:{
            async writeText(text) { window.copiedText = text; }
        }});true`);
        await tap('[aria-controls="copyModal"]');
        await until(() => evaluate('document.querySelector("#copyModal").open'), 'copy modal on ended tab');
        const output = await evaluate('document.querySelector("#copyTextarea").value');
        assert.ok(output.includes(longLine + '\n\nfinal-🎉'), 'wrapped text is joined while explicit newlines survive');
        assert.equal(await evaluate('document.querySelector("#copySelection").disabled'), true);
        await evaluate(`(() => {
            const box=document.querySelector('#copyTextarea'), start=box.value.lastIndexOf('final-🎉');
            box.setSelectionRange(start, start + 'final-🎉'.length);
        })()`);
        await until(() => evaluate('!document.querySelector("#copySelection").disabled'), 'selection action');
        await tap('#copySelection');
        await until(() => evaluate('window.copiedText === "final-🎉"'), 'copy selected Unicode only');
        await tap('#copyModal footer .secondary');
        await until(() => evaluate('window.copiedText === document.querySelector("#copyTextarea").value'), 'copy all text');
        await evaluate('navigator.clipboard.writeText=async()=>{throw new Error("denied")};true');
        await tap('#copySelection');
        await until(() => evaluate('document.querySelector("#copyStatus").textContent.includes("Ctrl+C")'), 'manual copy fallback');
        assert.equal(await evaluate('document.activeElement.value.slice(document.activeElement.selectionStart, document.activeElement.selectionEnd)'), 'final-🎉');
        await call('Input.dispatchKeyEvent', {type:'keyDown', key:'Escape', code:'Escape', windowsVirtualKeyCode:27});
        await call('Input.dispatchKeyEvent', {type:'keyUp', key:'Escape', code:'Escape', windowsVirtualKeyCode:27});
        await until(() => evaluate('!document.querySelector("#copyModal").open && !document.querySelector("#copyTextarea").value'), 'close and discard snapshot');
        await evaluate('delete navigator.clipboard');
        await evaluate('closeTab(activeTabId)');
        console.log('Shell discovery, guest input, leave/rejoin, promotion, reconnect, retained final output, copying wrapped lines, selection and manual fallback passed.');
        await evaluate('WinMNGSettings.set({terminalFontSize:14}); true');
        await until(() => evaluate('Object.values(tabs)[0].term.options.fontSize === 14'), 'terminal scale changes live');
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
        // Telex can commit each intermediate word without composition events.
        // Verify bytes read by both Bash/readline and the kernel's canonical
        // line editor; Unicode-only mocks cannot detect partial UTF-8 erasure.
        async function telexWord(prefix = '', suffix = '') {
            for (const word of ['ba', 'bá', 'bas', 'bash']) {
                await evaluate(`(() => {
                    const input=activeTerminal().inputBridge.input;
                    input.value=${JSON.stringify(prefix)}+${JSON.stringify(word)};
                    input.dispatchEvent(new InputEvent('input',{inputType:'insertReplacementText',bubbles:true}));
                })()`);
                await pause(40);
            }
            await evaluate(`(() => {
                const input=activeTerminal().inputBridge.input;
                input.value+=${JSON.stringify(suffix)};
                input.dispatchEvent(new InputEvent('input',{inputType:'insertText',bubbles:true}));
                input.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));
                input.dispatchEvent(new InputEvent('beforeinput',{inputType:'insertLineBreak',bubbles:true,cancelable:true}));
                input.dispatchEvent(new KeyboardEvent('keyup',{key:'Enter',bubbles:true}));
            })()`);
        }
        const telexReadline = path.join(temporary, 'telex-readline.txt');
        await telexWord("printf '%s' '", `' > '${telexReadline}'`);
        await until(async () => (await fs.readFile(telexReadline)).equals(Buffer.from('bash')), 'Telex replacements reach Bash as exact UTF-8');
        if (process.platform === 'linux') {
            const canonicalFile = path.join(temporary, 'telex-canonical.txt');
            const canonicalScript = path.join(temporary, 'telex-read.sh');
            await fs.writeFile(canonicalScript, `stty icanon -echo\nprintf '\\143anonical-telex-ready\\n'\nIFS= read -r word\nprintf '%s' "$word" > '${canonicalFile}'\nstty echo\n`);
            await evaluate(`activeTerminal().inputBridge.control(${JSON.stringify(`sh '${canonicalScript}'\r`)}); true`);
            await until(() => terminalHas('canonical-telex-ready'), 'canonical PTY reader starts');
            await telexWord();
            await until(async () => (await fs.readFile(canonicalFile)).equals(Buffer.from('bash')), 'Telex replacements reach canonical PTY reader as exact UTF-8');
        }
        console.log('Telex ba → bá → bas → bash passed through actual PTY input.');
        if (process.env.WINMNG_HTOP_SMOKE === '1') {
            await evaluate(`(() => {
                window.__htopWrites=0;
                activeTerminal().term.onWriteParsed(()=>__htopWrites++);
                activeTerminal().inputBridge.control('htop -d 100\\r');
            })()`);
            await until(() => evaluate('activeTerminal().term.buffer.active.type === "alternate" && activeTerminal().term.modes.mouseTrackingMode !== "none"'), 'actual htop interactive screen');
            await tap('[data-terminal-key="down"]');
            await tap('[data-terminal-key="up"]');
            const htopCell = await evaluate(`(() => {
                const tab=activeTerminal(),screen=tab.container.querySelector('.xterm-screen').getBoundingClientRect();
                // Stay above the function-key footer. Core count and htop's
                // header configuration vary, so no process name is assumed.
                return {x:screen.left+screen.width/2,y:screen.top+(tab.term.rows-3.5)*screen.height/tab.term.rows,writes:__htopWrites};
            })()`);
            await touchAt(htopCell.x, htopCell.y);
            await until(() => evaluate(`__htopWrites > ${htopCell.writes} && activeTerminal().ws.readyState === WebSocket.OPEN`), 'htop redraws after terminal interaction');
            assert.equal(await evaluate('document.activeElement === activeTerminal().inputBridge.input'), true, 'htop touch preserves keyboard focus');
            await evaluate('activeTerminal().inputBridge.control("q"); true');
            await until(() => evaluate('activeTerminal().term.buffer.active.type === "normal"'), 'htop exits back to shell');
            const htopMarker = path.join(temporary, 'htop-result.txt');
            const htopCommand = `printf 'htop-returned\\n' > '${htopMarker}'\r`;
            await evaluate(`activeTerminal().inputBridge.control(${JSON.stringify(htopCommand)}); true`);
            await until(async () => await fs.readFile(htopMarker, 'utf8') === 'htop-returned\n', 'shell remains usable after htop');
            console.log('Actual htop PTY: mobile arrow/touch interaction, redraw, exit and subsequent shell command passed.');
        }
        const holdSeed = `printf '\\150old-seed-%s\\n' ${Array.from({ length: 120 }, (_, i) => i + 1).join(' ')}\r`;
        await evaluate(`activeTerminal().inputBridge.control(${JSON.stringify(holdSeed)}); true`);
        function terminalHas(marker) {
            return evaluate(`(() => {
                const buffer=activeTerminal().term.buffer.active;
                for(let i=0;i<buffer.length;i++) if(buffer.getLine(i)?.translateToString(true).includes(${JSON.stringify(marker)})) return true;
                return false;
            })()`);
        }
        await until(() => terminalHas('hold-seed-120'), 'seed terminal scrollback');
        await evaluate('activeTerminal().term.scrollToBottom(); true');
        await until(() => evaluate('activeTerminal().term.buffer.active.viewportY === activeTerminal().term.buffer.active.baseY'), 'terminal initially follows output');
        await tap('[data-terminal-action="scroll-lock"]');
        const heldViewport = await evaluate('activeTerminal().term.buffer.active.viewportY');
        const holdOutput = `printf '\\150old-output-%s\\n' ${Array.from({ length: 40 }, (_, i) => i + 1).join(' ')}\r`;
        await evaluate(`activeTerminal().inputBridge.control(${JSON.stringify(holdOutput)}); true`);
        await until(() => terminalHas('hold-output-40'), 'PTY continues producing output while Hold is enabled');
        assert.equal(await evaluate('activeTerminal().term.buffer.active.viewportY'), heldViewport, 'Hold retains the visible lines when enabled at the live bottom');
        assert.equal(await evaluate('document.activeElement === activeTerminal().inputBridge.input'), true, 'Hold preserves IME focus');
        await tap('[data-terminal-action="scroll-lock"]');
        await until(() => evaluate('activeTerminal().term.buffer.active.viewportY === activeTerminal().term.buffer.active.baseY'), 'releasing Hold follows live output');
        // Headless Chromium cannot show a native Android IME. Shrink its
        // visual viewport while keeping the layout viewport unchanged, as an
        // overlay keyboard does, and check the actual rendered terminal bounds.
        await evaluate(`(() => {
            const viewport=window.visualViewport;
            Object.defineProperty(viewport,'height',{configurable:true,get:()=>480});
            Object.defineProperty(viewport,'offsetTop',{configurable:true,get:()=>24});
            viewport.dispatchEvent(new Event('resize'));
        })()`);
        await until(() => evaluate(`(() => {
            const wrapper=document.getElementById('terminals-wrapper').getBoundingClientRect();
            const bar=document.getElementById('mobileTerminalBar').getBoundingClientRect();
            const screen=activeTerminal().container.querySelector('.xterm-screen').getBoundingClientRect();
            return bar.height>0 && Math.abs(bar.bottom-504)<2 && wrapper.bottom<=bar.top+1 &&
                screen.bottom<=bar.top+1 && screen.height>50;
        })()`), 'terminal fits visual viewport above keyboard');
        await evaluate(`(() => {
            delete window.visualViewport.height; delete window.visualViewport.offsetTop;
            window.visualViewport.dispatchEvent(new Event('resize'));
        })()`);
        await call('Emulation.setDeviceMetricsOverride', { width: 844, height: 390, deviceScaleFactor: 2, mobile: true });
        await until(() => evaluate(`(() => {
            const bar=document.getElementById('mobileTerminalBar').getBoundingClientRect();
            const wrapper=document.getElementById('terminals-wrapper').getBoundingClientRect();
            return Math.abs(bar.width-visualViewport.width)<2 && wrapper.bottom<=bar.top+1;
        })()`), 'terminal and toolbar follow rotation');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await until(() => evaluate('Math.abs(document.getElementById("mobileTerminalBar").getBoundingClientRect().width-390)<2'), 'restore portrait viewport');
        // Intercept only user input so these protocol checks do not type
        // arbitrary escape sequences into the real shell. Resize still reaches
        // its PTY; the WebSocket and live session remain in use throughout.
        await evaluate(`(() => {
            const tab=activeTerminal();
            window.__terminalSent=[]; window.__terminalFocusCalls=0;
            window.__terminalSend=tab.ws.send.bind(tab.ws);
            tab.ws.send=data=>{if(typeof data==='string'&&data.startsWith('\\x01')) __terminalSend(data); else __terminalSent.push(data);};
            window.__terminalFocus=tab.inputBridge.focus.bind(tab.inputBridge);
            tab.inputBridge.focus=(...args)=>{__terminalFocusCalls++; return __terminalFocus(...args);};
            window.__terminalTabId=activeTabId;
            focusTerminal(tab,true); __terminalFocusCalls=0;
        })()`);
        for (const selector of ['[data-terminal-key="up"]', '[data-terminal-action="ctrl"]', '[data-terminal-action="alt"]', '[data-terminal-action="scroll-lock"]']) {
            await tap(selector);
            assert.equal(await evaluate('document.activeElement === activeTerminal().inputBridge.input'), true, `${selector} retains keyboard focus`);
        }
        const toolbarGap = await evaluate('(() => {const r=document.getElementById("mobileTerminalBar").getBoundingClientRect();return {x:r.left+2,y:r.top+2};})()');
        await touchAt(toolbarGap.x, toolbarGap.y);
        assert.equal(await evaluate('document.activeElement === activeTerminal().inputBridge.input'), true, 'toolbar padding also retains keyboard focus');
        assert.equal(await evaluate('__terminalFocusCalls'), 0, 'extra keys never refocus the IME');
        assert.equal(await evaluate('activeTabId === __terminalTabId && activeTerminal().ws.readyState === WebSocket.OPEN'), true, 'extra keys preserve the shell session');
        // Restore modifiers, then repeat without keyboard focus. Navigation
        // must not summon the IME when the user intentionally hid it.
        await tap('[data-terminal-action="ctrl"]');
        await tap('[data-terminal-action="alt"]');
        await tap('[data-terminal-action="scroll-lock"]');
        await evaluate('activeTerminal().inputBridge.input.blur(); __terminalFocusCalls=0; true');
        await tap('[data-terminal-key="down"]');
        assert.equal(await evaluate('document.activeElement === activeTerminal().inputBridge.input'), false, 'extra keys do not open hidden keyboard');
        assert.equal(await evaluate('__terminalFocusCalls'), 0);
        // Application cursor mode is what full-screen terminal programs use.
        // Verify the bytes sent by a real touch on the extra arrow button.
        await evaluate(`new Promise(resolve=>activeTerminal().term.write('\\x1b[?1h',resolve))`);
        await evaluate('__terminalSent.length=0; true');
        await tap('[data-terminal-key="up"]');
        assert.equal(await evaluate('__terminalSent.join("")'), '\x1bOA', 'application cursor Up uses SS3');
        await evaluate(`new Promise(resolve=>activeTerminal().term.write('\\x1b[?1l\\x1b[?1000h\\x1b[?1006h',resolve))`);
        await evaluate('__terminalSent.length=0; true');
        const cell = await evaluate(`(() => {
            const tab=activeTerminal(),screen=tab.container.querySelector('.xterm-screen').getBoundingClientRect();
            return {x:screen.left+screen.width/tab.term.cols*3.5,y:screen.top+screen.height/tab.term.rows*2.5};
        })()`);
        await touchAt(cell.x, cell.y);
        const mouse = await evaluate('__terminalSent.join("")');
        assert.match(mouse, /\x1b\[<0;4;3M/, 'TUI touch sends SGR mouse press at the correct cell');
        assert.match(mouse, /\x1b\[<0;4;3m/, 'TUI touch sends SGR mouse release');
        await evaluate(`new Promise(resolve=>activeTerminal().term.write('\\x1b[?1000l\\x1b[?1006l',resolve))`);
        await evaluate(`(() => {const tab=activeTerminal();tab.ws.send=__terminalSend;tab.inputBridge.focus=__terminalFocus;})()`);
        // Keep terminal WebSocket open while checking bounded server shutdown.
        const shutdownAt = Date.now();
        await stop(server);
        assert.ok(Date.now() - shutdownAt < 8000, 'server shutdown with open terminal');
        assert.equal(server.exitCode, 0, serverOutput);
        assert.deepEqual(scriptErrors, [], scriptErrors.join('\n'));
        console.log('Chromium mobile smoke passed: settings persistence/live scale, keyboard viewport/rotation, extra-key focus, TUI arrows/touch, Vietnamese IME, filenames and shutdown.');
    } finally {
        if (cdp) cdp.close();
        await stop(chrome);
        await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
