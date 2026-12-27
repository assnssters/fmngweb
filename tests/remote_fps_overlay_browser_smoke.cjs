// Source-only Chromium smoke: real JPEG/Image and H264/WebCodecs decoding and
// presentation, with stub HTTP/discovery/WebSocket peers. Cargo only renders
// the templates; native capture and authentication are
// covered separately by remote_connection_browser_smoke.cjs.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { sourceAvailable } = require('./source_paths.cjs');
const { publicAssetPath, sourceFixtures } = require('./ui_source_fixtures.cjs');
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
    if (!sourceAvailable('monitor.html')) { console.log('HUD source smoke skipped: monitor section not installed.'); return; }
    const temporaryBase = process.env.WINMNG_SMOKE_TMP || '/tmp/opencode';
    await fs.mkdir(temporaryBase, { recursive: true });
    const temporary = await fs.mkdtemp(path.join(temporaryBase, 'winmng-fps-source-'));
    let chrome, server, socket, evaluate, fixtures;
    const pending = new Map(), errors = [], settingsWrites = [];
    let chromeOutput = '';
    let settings = { backend: 'auto', allow_input: false, fps: 120, quality: 80, scale: 1,
        codec: 'jpeg', encoder: 'auto', preset: 'auto', fast_mode: false };
    try {
        fixtures = await sourceFixtures();
        const html = await fs.readFile(path.join(fixtures.directory, 'monitor.html'), 'utf8');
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
            const point = await evaluate(`(async()=>{
                const e=document.querySelector(${JSON.stringify(selector)});
                if(!e||e.disabled)return null;
                if(e.closest('#tool-body'))e.scrollIntoView({block:'center',behavior:'instant'});
                await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
                const r=e.getBoundingClientRect(),x=r.x+r.width/2,y=r.y+r.height/2;
                return e.contains(document.elementFromPoint(x,y)) ? {x,y} : null;
            })()`);
            assert.ok(point, `reachable control: ${selector}`);
            if (touch) {
                await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, ...point }] });
                await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
            } else for (const type of ['mousePressed', 'mouseReleased']) await call('Input.dispatchMouseEvent', { type, ...point, button: 'left', clickCount: 1 });
            await settle();
        }
        await call('Runtime.enable'); await call('Page.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 760, deviceScaleFactor: 1, mobile: false });
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(()=>{
            const nativeInterval=setInterval,nativeClear=clearInterval;
            window.__statsIntervals=new Set();window.__statsTicks=0;window.__quarterSecondTimers=0;
            window.setInterval=(fn,delay,...args)=>{
                if(delay===250)__quarterSecondTimers++;
                if(delay!==1000)return nativeInterval(fn,delay,...args);
                const id=nativeInterval(()=>{fn(...args);__statsTicks++;},delay);
                __statsIntervals.add(id);return id;
            };
            window.clearInterval=id=>{__statsIntervals.delete(id);nativeClear(id);};
            const store=Storage.prototype.setItem;window.__hudWrites=[];
            Storage.prototype.setItem=function(key,value){
                if(this===localStorage)__hudWrites.push(key);
                return store.call(this,key,value);
            };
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
        const ready = () => until(() => evaluate('!window.__reloading&&typeof initialDiscovery!=="undefined"&&!initialDiscovery&&wsConn?.readyState===1'), 'source monitor stream');
        const hudState = () => evaluate('[document.getElementById("tool-hud").checked,document.getElementById("remote-hud").hidden]');
        const fps = async codec => {
            const text = await evaluate('document.querySelector("#remote-hud:not([hidden])")?.textContent');
            if (!text) return null;
            const match = /^(JPEG|H\.264) · (\d+) FPS · \d+\.\d{2} Mb\/s · (?:—|\d+) ms$/.exec(text);
            assert.ok(match, `complete connection statistics: ${text}`);
            return match[1] === codec ? Number(match[2]) : null;
        };
        const active = codec => until(() => fps(codec), `visible measured ${codec} FPS`, 4000);
        const idle = codec => until(async () => await fps(codec) === 0, `idle ${codec} FPS becomes zero`, 4000);
        // With Tools closed, the renderer owns the only one-second interval.
        async function nextSample() {
            const tick = await evaluate('__statsTicks');
            await until(() => evaluate(`__statsTicks>${tick}`), 'next renderer statistics sample', 4000);
        }
        async function toggleHud(enabled, touch = false, label = 'Show connection stats') {
            const beforeWrites = settingsWrites.length;
            const traffic = () => evaluate('__fpsSockets.map(socket=>socket.sent.length)');
            const beforeMessages = await traffic();
            await activate('#remote-tools-btn', touch);
            assert.deepEqual(await evaluate(`(()=>{
                const toggle=document.querySelector('#remote-tools-modal #tool-session #tool-hud');
                return [!!toggle.getClientRects().length,toggle.checked,toggle.labels[0].textContent.trim()];
            })()`), [true, !enabled, label], 'Tools opens the Session panel with the localized HUD switch');
            await evaluate('__hudWrites.length=0');
            await activate('#tool-hud', touch); await activate('#tool-close', touch);
            assert.equal(await evaluate('document.getElementById("remote-tools-modal").getClientRects().length'), 0);
            assert.deepEqual(await evaluate('[...new Set(__hudWrites)]'), ['winmng.remote.view.v1'], 'the switch writes only the local view preferences');
            assert.equal(await evaluate('JSON.parse(localStorage.getItem("winmng.remote.view.v1")).hud'), enabled);
            assert.deepEqual(await hudState(), [enabled, !enabled]);
            assert.equal(settingsWrites.length, beforeWrites, 'the switch does not save server settings');
            assert.deepEqual(await traffic(), beforeMessages, 'the switch leaves the stream untouched');
        }
        async function checkPreferences() {
            assert.equal(await evaluate('__quarterSecondTimers'), 0, 'the HUD never starts a 250 ms timer');
            const config = await evaluate('JSON.parse(localStorage.getItem("rdp_config_v2")) || {}');
            const messages = await evaluate('__fpsSockets.flatMap(socket=>socket.sent)');
            for (const item of [config, ...messages, ...settingsWrites]) {
                assert.ok(!('hud' in item || 'showFps' in item || 'show_fps' in item), 'view preferences stay out of stream settings, WebSocket messages and PUTs');
            }
        }
        async function reload() {
            await checkPreferences();
            await evaluate('window.__reloading=true');
            await call('Page.reload'); await ready();
        }
        const ackCount = () => evaluate('wsConn.sent.filter(value=>value.type==="frame_ack").length');
        const pixel = () => evaluate('[...ctx.getImageData(0,0,1,1).data]');
        const paint = async color => {
            const before = await ackCount(); await evaluate(`__fpsPaint(${JSON.stringify(color)})`);
            await until(async () => await ackCount() === before + 1, 'real JPEG decode and draw acknowledgement');
        };
        await call('Page.navigate', { url }); await ready();
        assert.equal(await evaluate('document.querySelectorAll("#remote-settings-btn,#rdp-settings-modal,#setting-show-fps,#remote-fps-overlay,#rdp-stream-stats").length'), 0, 'the legacy settings dialog and FPS display are gone');
        assert.deepEqual(await evaluate('[...document.querySelectorAll("#floating-toolbar > button")].map(button=>button.id)'),
            ['remote-tools-btn', 'keyboard-btn', 'view-controls-btn', 'fs-btn', 'toggle-keybar-btn']);
        assert.equal(await evaluate(`['monitor','view-only','fps','quality','scale','resolution','codec','encoder','preset','fast-mode','turbo-mode']
            .every(name=>document.querySelector('#remote-tools-modal #setting-'+name))`), true, 'Tools contains the desktop and stream settings');
        assert.deepEqual(await evaluate('["auto","cpu","rust","libx264"].map(value=>document.querySelector(`#setting-encoder option[value="${value}"]`).textContent)'),
            ['Auto (Rust CPU, built-in)', 'CPU (Rust, built-in)', 'Rust (CPU, built-in)', 'FFmpeg / libx264 (optional)']);
        assert.deepEqual(await hudState(), [false, true]);
        await paint('#00ff00'); await settle();
        assert.ok((await pixel())[1] > 230, 'the production Image decoder paints real green JPEG pixels');
        assert.deepEqual(await hudState(), [false, true], 'drawing a frame does not opt in to the HUD');
        const geometry = () => evaluate(`['monitor-wrapper','remote-viewport','monitor-box'].map(id=>{const r=document.getElementById(id).getBoundingClientRect();return [r.x,r.y,r.width,r.height];})`);
        const beforeGeometry = await geometry(), timers = await evaluate('[...__statsIntervals]');
        assert.equal(timers.length, 1);
        await toggleHud(true);
        assert.deepEqual(await geometry(), beforeGeometry, 'the HUD causes no layout shift');
        assert.deepEqual(await evaluate('[...__statsIntervals]'), timers, 'the HUD shares the existing one-second sample');
        await nextSample(); await idle('JPEG');

        // Hold presentation callbacks while Chromium decodes two real tiles.
        // Release both draws into one native animation frame after a sample.
        const beforeTiles = await ackCount();
        await evaluate(`(async()=>{
            const tiles=await Promise.all([__fpsPacket(32,48,'#0000ff'),__fpsPacket(32,48,'#0000ff',32)]);
            const schedule=requestAnimationFrame,waiting=[];
            window.requestAnimationFrame=fn=>waiting.push(fn);
            window.__presentTiles=()=>{
                window.requestAnimationFrame=schedule;
                for(const fn of waiting)requestAnimationFrame(fn);
            };
            for(const data of tiles)wsConn.onmessage({data});
        })()`);
        await until(async () => await ackCount() === beforeTiles + 2, 'both JPEG tiles are acknowledged before presentation');
        assert.equal(await evaluate('[0,63].every(x=>ctx.getImageData(x,0,1,1).data[2]>230)'), true, 'both real blue JPEG tiles replace the green frame');
        await nextSample();
        assert.equal(await fps('JPEG'), 0, 'ACKs alone do not count as presented frames');
        await evaluate('__presentTiles()');
        assert.equal(await active('JPEG'), 1, 'two draws in one presentation contribute one displayed frame');
        await idle('JPEG');

        // Exercise real WebCodecs rather than treating receipt or ACKs as decode.
        const beforeH264 = await ackCount();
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
            assert.equal(await ackCount(), beforeH264 + 1, 'the H.264 draw is acknowledged');
            h264.fps = await active('H.264');
            assert.deepEqual(await evaluate('[document.getElementById("setting-quality").disabled,document.getElementById("setting-quality").value,document.getElementById("setting-fast-mode").checked,document.getElementById("rdp-quality-label").textContent]'), [false, '93', false, 'Video quality']);
            const h264Update = await evaluate('wsConn.sent.filter(value=>value.codec==="h264").at(-1)');
            assert.equal(h264Update.quality, 93); assert.equal(h264Update.fast_mode, false);
            assert.equal(h264Update.encoder, 'libx264');
            assert.equal(await evaluate('JSON.parse(localStorage.getItem(RDP_STORAGE_KEY)).encoder'), 'libx264');
            assert.equal(settingsWrites.at(-1).quality, 93); assert.equal(settingsWrites.at(-1).fast_mode, false);
            h264.pixel = await pixel();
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
            await idle('H.264');
            await evaluate('document.getElementById("setting-codec").value="jpeg";updateRDPConfig("codec")');
        }

        await paint('#00ff00'); await active('JPEG');
        const background = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        await fetch(browserHttp + '/json/activate/' + background.id);
        await until(() => evaluate('document.visibilityState==="hidden"'), 'real hidden document');
        assert.deepEqual(await hudState(), [true, true], 'the HUD hides with the tab');
        await paint('#0000ff');
        assert.deepEqual(await hudState(), [true, true], 'a hidden decode cannot revive the HUD');
        await call('Page.bringToFront');
        await until(() => evaluate('document.visibilityState==="visible"'), 'restored document');
        assert.equal(await fps('JPEG'), 0, 'the visible HUD starts a fresh sample at zero');
        await nextSample();
        assert.equal(await fps('JPEG'), 0, 'hidden decodes never enter the visible FPS count');
        await fetch(browserHttp + '/json/close/' + background.id);
        await paint('#00ff00'); await active('JPEG');

        const socketCount = await evaluate('__fpsSockets.length');
        await evaluate('wsConn.close();true');
        assert.deepEqual(await hudState(), [true, true], 'disconnect hides the HUD and preserves the preference');
        assert.equal(await evaluate('__statsIntervals.size'), 0, 'disconnect releases the renderer timer');
        await until(() => evaluate(`__fpsSockets.length===${socketCount + 1}&&wsConn.readyState===1`), 'normal two-second reconnect', 5000);
        assert.deepEqual(await hudState(), [true, true], 'the replacement socket awaits its first draw');
        await paint('#0000ff'); await active('JPEG');

        // Persist enabled state, then use real touch/fullscreen with a zoomed
        // desktop. The HUD stays above the shortcut row as the canvas pans.
        await reload();
        assert.deepEqual(await hudState(), [true, true], 'reload restores the switch and waits for a fresh frame');
        await call('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
        await call('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
        await paint('#00ff00'); await active('JPEG');
        assert.deepEqual(await hudState(), [true, false]);
        await evaluate('setZoom(3);remoteViewport.scrollLeft=80;remoteViewport.scrollTop=60;true'); await settle();
        assert.equal(await evaluate('remoteViewport.scrollLeft>0 && remoteViewport.scrollTop>0'), true, 'the zoomed desktop is panned');
        async function hudBounds() {
            const bounds = await evaluate(`(()=>{
                const hud=document.getElementById('remote-hud'),r=hud.getBoundingClientRect(),v=visualViewport;
                const w=document.getElementById('monitor-wrapper').getBoundingClientRect();
                const bar=document.getElementById('remote-controls').getBoundingClientRect();
                return {x:r.x,y:r.y,width:r.width,height:r.height,pointer:getComputedStyle(hud).pointerEvents,
                    gap:bar.top-r.bottom,inside:r.left>=Math.max(w.left,v.offsetLeft)&&r.top>=Math.max(w.top,v.offsetTop)
                        &&r.right<=Math.min(w.right,v.offsetLeft+v.width)&&r.bottom<=Math.min(w.bottom,v.offsetTop+v.height)};
            })()`);
            assert.ok(bounds.inside && bounds.gap >= 0 && bounds.gap < 32, `HUD stays visible just above shortcuts: ${JSON.stringify(bounds)}`);
            assert.ok(bounds.width > 0 && bounds.width <= 300 && bounds.height > 0 && bounds.height <= 44, 'compact mobile HUD');
            assert.equal(bounds.pointer, 'none');
            return bounds;
        }
        const bounds = await hudBounds();
        await evaluate('document.addEventListener("pointerdown",event=>{window.__hudTouchPassed=remoteViewport.contains(event.target);},{once:true,capture:true});true');
        await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ id: 1, x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 }] });
        await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
        assert.equal(await evaluate('window.__hudTouchPassed'), true, 'a touch through the HUD reaches the remote viewport');
        await activate('#fs-btn', true);
        await until(() => evaluate('document.fullscreenElement===document.getElementById("page-content")'), 'actual mobile remote fullscreen');
        await settle(); await hudBounds();
        assert.equal(await evaluate('document.fullscreenElement.contains(document.getElementById("remote-hud"))'), true);
        if (process.env.REMOTE_FPS_SCREENSHOT) {
            const shot = await call('Page.captureScreenshot', { format: 'png' });
            await fs.writeFile(process.env.REMOTE_FPS_SCREENSHOT, Buffer.from(shot.data, 'base64'));
        }
        await evaluate('document.exitFullscreen()');
        await until(() => evaluate('!document.fullscreenElement'), 'exit fullscreen');
        await evaluate('WinMNGSettings.set({language:"vi"});true'); await settle();
        await toggleHud(false, true, 'Hiện thống kê kết nối');
        await evaluate('WinMNGSettings.set({language:"en"});true');

        await reload(); await paint('#00ff00');
        assert.deepEqual(await hudState(), [false, true], 'disabled preference survives reload and first draw');
        await toggleHud(true, true);
        await evaluate('window.dispatchEvent(new PageTransitionEvent("pagehide"));true');
        assert.deepEqual(await hudState(), [true, true], 'pagehide hides an active HUD');
        assert.equal(await evaluate('__statsIntervals.size'), 0, 'pagehide releases the statistics timer');
        await checkPreferences();
        assert.deepEqual(errors, [], errors.join('\n'));
        console.log('HUD source Chromium smoke passed: real JPEG pixels, per-presentation and idle FPS, hidden tab/reconnect/cleanup, local persistence, no backend fields and mobile touch/zoom/fullscreen geometry.',
            h264.supported ? 'H.264 decode, color metadata and quality controls passed:' : 'H.264 decode skipped:', h264,
            'HTTP/WebSocket peers are stubbed; native encoder/capture/auth are covered separately.');
    } catch (error) {
        const page = evaluate && await evaluate(`({url:location.href,visibility:document.visibilityState,
            hud:document.getElementById('remote-hud')?.textContent,hidden:document.getElementById('remote-hud')?.hidden,
            enabled:document.getElementById('tool-hud')?.checked,stats:document.getElementById('tool-report')?.textContent,
            intervals:window.__statsIntervals?.size,loading:document.getElementById('loading-txt')?.textContent,
            sockets:window.__fpsSockets?.map(socket=>({state:socket.readyState,sent:socket.sent}))})`).catch(failure => ({ error: failure.message }));
        throw new Error(`${error.stack || error}\nPage: ${JSON.stringify(page)}\nJS errors: ${JSON.stringify(errors)}\nChromium: ${chromeOutput.slice(-4000)}`, { cause: error });
    } finally {
        for (const waiter of pending.values()) waiter.reject(new Error('Smoke finished'));
        pending.clear(); socket?.close();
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
