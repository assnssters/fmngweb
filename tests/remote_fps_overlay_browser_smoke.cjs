// Source-only Chromium smoke: real JPEG/Image and H264/WebCodecs decoding and
// presentation, with stub HTTP/discovery/WebSocket peers. No cargo, binary,
// native capture or authentication is exercised here; native integration is
// covered separately by remote_connection_browser_smoke.cjs.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { sourceAvailable, sourcePath } = require('./source_paths.cjs');
const { publicAssetPath } = require('./ui_source_fixtures.cjs');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 12000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { if (error instanceof assert.AssertionError) throw error; lastError = error; }
        await pause(25);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function main() {
    if (!sourceAvailable('monitor.html')) { console.log('FPS source smoke skipped: monitor section not installed.'); return; }
    const temporaryBase = process.env.WINMNG_SMOKE_TMP || '/tmp/opencode';
    await fs.mkdir(temporaryBase, { recursive: true });
    const temporary = await fs.mkdtemp(path.join(temporaryBase, 'winmng-fps-source-'));
    let chrome, server, socket, evaluate;
    const pending = new Map(), errors = [], settingsWrites = [];
    let chromeOutput = '';
    let settings = { backend: 'auto', allow_input: false, fps: 120, quality: 80, scale: 1,
        codec: 'jpeg', encoder: 'auto', preset: 'auto', fast_mode: false };
    try {
        const source = await fs.readFile(sourcePath('monitor.html'), 'utf8');
        const content = source.match(/{% block content %}([\s\S]*){% endblock %}/)?.[1];
        assert.ok(content && !/{[%{]/.test(content), 'the source section needs no template interpolation');
        // Only the base/document shell is reduced; monitor HTML/CSS/JS and its
        // shared settings/style assets are served unchanged from source.
        const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/static/style.css"><script src="/static/settings.js"></script></head><body class="index-body"><nav id="topNav" class="navbar" style="height:74px;box-sizing:border-box">WinMNG</nav><main id="page-content" class="container-full" tabindex="-1">${content}</main></body></html>`;
        server = http.createServer(async (request, response) => {
            try {
                const pathname = new URL(request.url, 'http://localhost').pathname;
                if (pathname.startsWith('/static/')) {
                    const file = publicAssetPath(pathname);
                    if (!file) { response.writeHead(404).end(); return; }
                    const bytes = await fs.readFile(file);
                    response.writeHead(200, { 'content-type': file.endsWith('.js') ? 'text/javascript' : 'text/css' }).end(bytes);
                } else if (pathname.startsWith('/api/')) {
                    if (pathname === '/api/rdp/settings' && request.method === 'PUT') {
                        let body = ''; for await (const part of request) body += part;
                        const patch = JSON.parse(body); settingsWrites.push(patch); settings = { ...settings, ...patch };
                    }
                    const value = pathname === '/api/monitor/list' ? [{ monitor: 1, label: 'Isolated FPS display' }]
                        : pathname === '/api/rdp/settings' ? settings : {};
                    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
                } else response.writeHead(200, { 'content-type': 'text/html' }).end(html);
            } catch (error) { response.writeHead(500).end(String(error)); }
        });
        server.listen(0, '127.0.0.1'); await once(server, 'listening');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run', '--disable-dev-shm-usage',
            '--disable-background-timer-throttling', '--remote-debugging-port=0', `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        chrome.stderr.on('data', bytes => { chromeOutput += bytes; });
        chrome.on('error', error => { chromeOutput += error.stack; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl); await once(socket, 'open');
        let nextId = 0;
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
                const waiter = pending.get(message.id); if (!waiter) return;
                pending.delete(message.id);
                if (message.error) waiter.reject(new Error(message.error.message)); else waiter.resolve(message.result);
            } else if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
        });
        evaluate = async expression => {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        };
        const settle = () => evaluate('new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))');
        async function activate(selector, touch = false) {
            const point = await evaluate(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});e.scrollIntoView({block:'nearest'});const r=e.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
            if (touch) {
                await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, ...point }] });
                await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
            } else for (const type of ['mousePressed', 'mouseReleased']) await call('Input.dispatchMouseEvent', { type, ...point, button: 'left', clickCount: 1 });
            await settle();
        }
        await call('Runtime.enable'); await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 760, deviceScaleFactor: 1, mobile: false });
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(()=>{
            const nativeInterval=setInterval,nativeClear=clearInterval;window.__fpsIntervals=new Set();
            window.setInterval=(fn,delay,...args)=>{const id=nativeInterval(fn,delay,...args);if(delay===250)__fpsIntervals.add(id);return id;};
            window.clearInterval=id=>{__fpsIntervals.delete(id);nativeClear(id);};
            window.__fpsVideoProbes=[];window.__fpsVideoConfigs=[];
            if(typeof VideoDecoder==='function'){
                const NativeVideoDecoder=VideoDecoder;
                window.VideoDecoder=class extends NativeVideoDecoder {
                    static isConfigSupported(config){__fpsVideoProbes.push(structuredClone(config));return NativeVideoDecoder.isConfigSupported(config);}
                    configure(config){__fpsVideoConfigs.push(structuredClone(config));return super.configure(config);}
                };
            }
            window.__fpsSockets=[];
            window.WebSocket=class {
                constructor(url){this.url=url;this.readyState=0;this.sent=[];__fpsSockets.push(this);queueMicrotask(()=>{this.readyState=1;this.onopen?.();});}
                send(data){const value=JSON.parse(data);this.sent.push(value);if(!this.started&&!value.type){this.started=true;queueMicrotask(()=>this.onmessage?.({data:JSON.stringify({type:'capabilities',frame_ack:true,frame_window:2})}));}}
                close(){if(this.readyState===3)return;this.readyState=3;this.onclose?.();}
            };
            window.__fpsPacket=async(width,height,color,x=0,y=0)=>{
                const source=document.createElement('canvas');source.width=width;source.height=height;
                const paint=source.getContext('2d');paint.fillStyle=color;paint.fillRect(0,0,width,height);
                const blob=await new Promise(resolve=>source.toBlob(resolve,'image/jpeg'));
                const data=new ArrayBuffer(16+blob.size),view=new DataView(data);
                [x,y,width,height].forEach((n,i)=>view.setInt32(i*4,n,true));new Uint8Array(data,16).set(new Uint8Array(await blob.arrayBuffer()));return data;
            };
            window.__fpsPaint=async(color,width=64,height=48)=>{
                const data=await __fpsPacket(width,height,color),connection=wsConn;
                connection.onmessage({data:JSON.stringify({type:'desktop_size',width,height})});
                connection.onmessage({data:JSON.stringify({type:'desktop_format',codec:'jpeg',encoder:'builtin',preset:'auto'})});
                connection.onmessage({data});return true;
            };
            // A fixed compressed libx264 sample exercises the actual browser
            // decode path with both legacy and native-shaped color metadata.
            // It is not a native encoder/capture fixture.
            window.__fpsH264=(nativeColor=false,sequence=1)=>{
                const raw=Uint8Array.from(atob('AAAAAQkQAAAAAWdCwAraJeInwEQAAAMABAAAAwAKPEiagAAAAAFozg/IAAABZYiEOhGKAAIY8cAAQPY4AAh5Sdde'),c=>c.charCodeAt(0));
                const data=new ArrayBuffer(16+raw.length),view=new DataView(data);[0,0,17,19].forEach((n,i)=>view.setInt32(i*4,n,true));new Uint8Array(data,16).set(raw);
                const color_space=nativeColor?{primaries:'smpte170m',transfer:'smpte170m',matrix:'smpte170m',fullRange:false}:undefined;
                wsConn.onmessage({data:JSON.stringify({type:'desktop_format',codec:'h264',encoder:nativeColor?'rust':'libx264',preset:nativeColor?'ultrafast':'auto',video_protocol:1,bitstream:'annexb',codec_string:'avc1.42C00A',width:17,height:19,coded_width:18,coded_height:20,stream_id:1,sequence,timestamp:sequence*1000,key:true,packet_bytes:data.byteLength,color_space})});
                wsConn.onmessage({data});return true;
            };
        })();` });
        const url = `http://127.0.0.1:${server.address().port}/monitor`;
        const ready = () => until(() => evaluate('typeof initialDiscovery!=="undefined"&&!initialDiscovery&&wsConn?.readyState===1'), 'source monitor stream');
        const fps = () => evaluate('parseInt(document.getElementById("remote-fps-overlay").textContent,10)');
        const idle = () => until(async () => await fps() === 0, 'idle FPS becomes zero', 3000);
        const ackCount = () => evaluate('wsConn.sent.filter(value=>value.type==="frame_ack").length');
        const pixel = () => evaluate('[...ctx.getImageData(0,0,1,1).data]');
        const paint = async color => {
            const before = await ackCount(); await evaluate(`__fpsPaint(${JSON.stringify(color)})`);
            await until(async () => await ackCount() === before + 1, 'real JPEG decode and draw acknowledgement');
        };
        await call('Page.navigate', { url }); await ready();
        assert.deepEqual(await evaluate('["auto","cpu","rust","libx264"].map(value=>document.querySelector(`#setting-encoder option[value="${value}"]`).textContent)'),
            ['Auto (Rust CPU, built-in)', 'CPU (Rust, built-in)', 'Rust (CPU, built-in)', 'FFmpeg / libx264 (optional)']);
        assert.deepEqual(await evaluate('[document.getElementById("remote-fps-overlay").hidden,document.getElementById("setting-show-fps").checked,__fpsIntervals.size]'), [true, false, 0]);
        await paint('#00ff00');
        assert.ok((await pixel())[1] > 230, 'the production Image decoder paints real green JPEG pixels');
        assert.equal(await fps(), 0, 'an off overlay does no FPS accounting');
        const geometry = () => evaluate(`['monitor-wrapper','remote-viewport','monitor-box'].map(id=>{const r=document.getElementById(id).getBoundingClientRect();return [r.x,r.y,r.width,r.height];})`);
        const beforeGeometry = await geometry(), beforeWrites = settingsWrites.length;
        const beforeMessages = await evaluate('wsConn.sent.length');
        await activate('#remote-settings-btn'); await activate('#setting-show-fps');
        await evaluate('toggleSettingsModalRDP();true'); await settle();
        assert.deepEqual(await geometry(), beforeGeometry, 'the absolute overlay causes no layout shift');
        assert.equal(settingsWrites.length, beforeWrites, 'the toggle does not save server settings');
        assert.equal(await evaluate('wsConn.sent.length'), beforeMessages, 'the toggle does not reconfigure or acknowledge the stream');
        assert.deepEqual(await evaluate('JSON.parse(localStorage.getItem(RDP_STORAGE_KEY))'), { showFps: true }, 'the toggle does not pin inherited stream defaults');
        assert.equal(await evaluate('__fpsIntervals.size'), 1);
        await paint('#0000ff');
        assert.ok((await pixel())[2] > 230, 'real blue JPEG replaces the green frame');
        await until(async () => await fps() > 0, 'visible measured JPEG FPS');
        const jpegFps = await fps();
        assert.ok(jpegFps >= 1 && jpegFps < 120, 'displayed FPS is measured, not the requested 120 FPS');
        await idle();

        // Exercise real WebCodecs rather than treating receipt or ACKs as decode.
        const h264 = await evaluate(`(async()=>{
            if(!desktopVideoAvailable())return {available:false};
            const support=await VideoDecoder.isConfigSupported({codec:'avc1.42C00A',codedWidth:18,codedHeight:20,optimizeForLatency:true});
            if(!support.supported)return {available:true,supported:false};
            document.getElementById('setting-codec').value='h264';await updateRDPConfig('codec');
            document.getElementById('setting-encoder').value='libx264';await updateRDPConfig('encoder');
            document.getElementById('setting-fast-mode').checked=true;await updateRDPConfig('fast_mode');
            document.getElementById('setting-quality').value='93';document.getElementById('setting-quality').dispatchEvent(new Event('change',{bubbles:true}));await remoteSave;
            __fpsH264();return {available:true,supported:true};
        })()`);
        if (h264.supported) {
            await until(async () => { const p = await pixel(); return p[0] > 200 && p[1] < 40 && p[2] < 40; }, 'real H264 decoder paints red pixels');
            await until(async () => await fps() > 0, 'real H264 decoder updates FPS');
            assert.deepEqual(await evaluate('[document.getElementById("setting-quality").disabled,document.getElementById("setting-quality").value,document.getElementById("setting-fast-mode").checked,document.getElementById("rdp-quality-label").textContent]'), [false, '93', false, 'Video quality']);
            const h264Update = await evaluate('wsConn.sent.filter(value=>value.codec==="h264").at(-1)');
            assert.equal(h264Update.quality, 93); assert.equal(h264Update.fast_mode, false);
            assert.equal(h264Update.encoder, 'libx264');
            assert.equal(await evaluate('JSON.parse(localStorage.getItem(RDP_STORAGE_KEY)).encoder'), 'libx264');
            assert.equal(settingsWrites.at(-1).quality, 93); assert.equal(settingsWrites.at(-1).fast_mode, false);
            h264.fps = await fps(); h264.pixel = await pixel();
            assert.equal(await evaluate('"colorSpace" in __fpsVideoConfigs.at(-1)'), false, 'legacy H264 keeps its existing bitstream color interpretation');
            const previousAck = await ackCount(), previousConfigs = await evaluate('__fpsVideoConfigs.length');
            await evaluate('document.getElementById("setting-encoder").value="rust";updateRDPConfig("encoder")');
            await evaluate('__fpsH264(true,2)');
            await until(async () => await ackCount() === previousAck + 1, 'real H264 decode with native BT.601 limited color metadata');
            const nativeColor = { primaries: 'smpte170m', transfer: 'smpte170m', matrix: 'smpte170m', fullRange: false };
            assert.equal(await evaluate('__fpsVideoConfigs.length'), previousConfigs + 1, 'a color identity change creates a fresh real decoder');
            assert.deepEqual(await evaluate('__fpsVideoProbes.at(-1).colorSpace'), nativeColor, 'the actual support probe receives the validated color configuration');
            assert.deepEqual(await evaluate('__fpsVideoConfigs.at(-1).colorSpace'), nativeColor, 'the actual decoder receives the same color configuration');
            h264.nativeColorPixel = await pixel();
            assert.ok(h264.nativeColorPixel[0] > 230 && h264.nativeColorPixel[1] < 10 && h264.nativeColorPixel[2] < 10, 'explicit limited BT.601 renders the red sample without a green tint');
            assert.equal(settingsWrites.at(-1).encoder, 'rust');
            await evaluate('document.getElementById("setting-codec").value="jpeg";updateRDPConfig("codec")');
            await idle();
        }

        await paint('#00ff00'); await until(async () => await fps() > 0, 'active FPS before tab switch');
        const background = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        await fetch(browserHttp + '/json/activate/' + background.id);
        await until(() => evaluate('document.visibilityState==="hidden"'), 'real hidden document');
        assert.deepEqual(await evaluate('[document.getElementById("remote-fps-overlay").textContent,__fpsIntervals.size]'), ['0 FPS', 0]);
        await paint('#0000ff');
        await call('Page.bringToFront');
        await until(() => evaluate('document.visibilityState==="visible"'), 'restored document');
        assert.deepEqual(await evaluate('[document.getElementById("remote-fps-overlay").textContent,__fpsIntervals.size]'), ['0 FPS', 1], 'hidden decoded frames are never reused in the visible FPS window');
        await fetch(browserHttp + '/json/close/' + background.id);
        await paint('#00ff00'); await until(async () => await fps() > 0, 'fresh FPS after tab restore');

        const socketCount = await evaluate('__fpsSockets.length');
        await evaluate('wsConn.close();true');
        assert.deepEqual(await evaluate('[document.getElementById("remote-fps-overlay").textContent,__fpsIntervals.size]'), ['0 FPS', 0]);
        await until(() => evaluate(`__fpsSockets.length===${socketCount + 1}&&wsConn.readyState===1`), 'normal two-second reconnect', 5000);
        assert.equal(await fps(), 0, 'a replacement socket starts with no displayed frames');
        await paint('#0000ff'); await until(async () => await fps() > 0, 'fresh decode after reconnect');

        // Persist enabled state, then use real touch/fullscreen with a zoomed
        // desktop. The overlay remains in the visible wrapper, not its canvas.
        await call('Page.reload'); await ready();
        assert.deepEqual(await evaluate('[document.getElementById("setting-show-fps").checked,document.getElementById("remote-fps-overlay").hidden,__fpsIntervals.size]'), [true, false, 1]);
        assert.equal(await fps(), 0);
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
        await paint('#00ff00');
        await evaluate('setZoom(3);remoteViewport.scrollLeft=80;remoteViewport.scrollTop=60;true'); await settle();
        const overlayBounds = () => evaluate(`(()=>{const r=document.getElementById('remote-fps-overlay').getBoundingClientRect(),w=document.getElementById('monitor-wrapper').getBoundingClientRect();return {x:r.x,y:r.y,right:r.right,bottom:r.bottom,width:r.width,height:r.height,wrapper:{x:w.x,y:w.y,right:w.right,bottom:w.bottom},pointer:getComputedStyle(document.getElementById('remote-fps-overlay')).pointerEvents};})()`);
        let bounds = await overlayBounds();
        assert.ok(bounds.x >= bounds.wrapper.x && bounds.y >= bounds.wrapper.y && bounds.right < bounds.wrapper.right && bounds.bottom < bounds.wrapper.bottom);
        assert.ok(bounds.width < 85 && bounds.height < 24, 'the FPS badge stays small on mobile');
        assert.equal(bounds.pointer, 'none');
        await evaluate('window.__fpsTouchTarget=null;document.addEventListener("pointerdown",event=>{window.__fpsTouchTarget=event.target.id;},{once:true,capture:true});true');
        await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 }] });
        await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
        assert.notEqual(await evaluate('__fpsTouchTarget'), 'remote-fps-overlay', 'the badge cannot steal a touch gesture');
        await activate('#fs-btn', true);
        await until(() => evaluate('document.fullscreenElement===document.getElementById("page-content")'), 'actual mobile remote fullscreen');
        await settle(); bounds = await overlayBounds();
        assert.ok(bounds.x >= bounds.wrapper.x && bounds.y >= bounds.wrapper.y && bounds.right < bounds.wrapper.right && bounds.bottom < bounds.wrapper.bottom);
        assert.equal(await evaluate('document.fullscreenElement.contains(document.getElementById("remote-fps-overlay"))'), true);
        if (process.env.REMOTE_FPS_SCREENSHOT) {
            const shot = await call('Page.captureScreenshot', { format: 'png' });
            await fs.writeFile(process.env.REMOTE_FPS_SCREENSHOT, Buffer.from(shot.data, 'base64'));
        }
        await evaluate('document.exitFullscreen()');
        await until(() => evaluate('!document.fullscreenElement'), 'exit fullscreen');
        await evaluate('WinMNGSettings.set({language:"vi"});true');
        assert.equal(await evaluate('document.querySelector("#setting-show-fps").closest("label").querySelector("span").textContent'), 'Hiện FPS');
        await evaluate('WinMNGSettings.set({language:"en"});true');

        const writesBeforeOff = settingsWrites.length;
        await evaluate('document.getElementById("setting-show-fps").checked=false;toggleDesktopFps();true');
        assert.deepEqual(await evaluate('[document.getElementById("remote-fps-overlay").hidden,__fpsIntervals.size]'), [true, 0]);
        assert.equal(settingsWrites.length, writesBeforeOff);
        await call('Page.reload'); await ready();
        assert.deepEqual(await evaluate('[document.getElementById("setting-show-fps").checked,document.getElementById("remote-fps-overlay").hidden,__fpsIntervals.size]'), [false, true, 0]);
        await evaluate('document.getElementById("setting-show-fps").checked=true;toggleDesktopFps();window.dispatchEvent(new PageTransitionEvent("pagehide"));true');
        assert.deepEqual(await evaluate('[document.getElementById("remote-fps-overlay").textContent,__fpsIntervals.size]'), ['0 FPS', 0], 'pagehide releases the FPS interval and pending work');
        assert.ok(settingsWrites.every(value => !('showFps' in value) && !('show_fps' in value)), 'browser-only preference never enters a settings PUT');
        assert.deepEqual(await evaluate('__fpsSockets.flatMap(socket=>socket.sent).filter(value=>"showFps" in value||"show_fps" in value)'), [], 'browser-only preference never enters a WebSocket message');
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log('FPS source Chromium smoke passed: real JPEG pixels/measured idle FPS, H264 decode:', h264,
            '; native-shaped color probe/configuration with real decode, hidden tab/reconnect/cleanup, local persistence, no backend fields, H264 quality disables Fast, and mobile touch/zoom/fullscreen geometry. HTTP/WebSocket peers are stubbed; native encoder/capture/auth are not tested.');
    } catch (error) {
        const page = evaluate && await evaluate('({url:location.href,visibility:document.visibilityState,fps:document.getElementById("remote-fps-overlay")?.textContent,enabled:document.getElementById("setting-show-fps")?.checked,intervals:window.__fpsIntervals?.size,loading:document.getElementById("loading-txt")?.textContent,sockets:window.__fpsSockets?.map(socket=>({state:socket.readyState,sent:socket.sent}))})').catch(failure => ({ error: failure.message }));
        throw new Error(`${error.stack || error}\nPage: ${JSON.stringify(page)}\nJS errors: ${JSON.stringify(errors)}\nChromium: ${chromeOutput.slice(-4000)}`, { cause: error });
    } finally {
        for (const waiter of pending.values()) waiter.reject(new Error('Smoke finished'));
        pending.clear(); socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM'); await Promise.race([once(chrome, 'exit'), pause(2000)]);
            if (chrome.exitCode === null && chrome.signalCode === null) { chrome.kill('SIGKILL'); await once(chrome, 'exit'); }
        }
        if (server) await new Promise(resolve => server.close(resolve));
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
