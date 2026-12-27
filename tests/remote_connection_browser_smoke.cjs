// Linux end-to-end Remote regression: embedded HTML, cookie login, real browser
// WebSockets, native X11 capture and the page's real decoder. No fetch, socket,
// display-list or renderer stubs. Requires Xvfb, xsetroot and Chromium (Node 22+).
// Both JPEG paths also test Remote Tools. Isolate X11 discovery and the clipboard:
// bwrap --bind / / --dev /dev --unshare-net --tmpfs /tmp --dir /tmp/opencode --tmpfs /run/user node tests/remote_connection_browser_smoke.cjs ./target/debug/winmng
// NATIVE_REMOTE_RELAY=1 runs the connection checks through an outbound relay.
// NATIVE_REMOTE_H264=1 verifies the built-in Rust H.264 path without FFmpeg.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let lastError;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { if (error instanceof assert.AssertionError) throw error; lastError = error; }
        await pause(25);
    }
    throw new Error(`Timed out: ${label}${lastError ? ` (${lastError.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'process shutdown', 5000)
        .catch(async () => {
            child.kill('SIGKILL');
            await until(() => child.exitCode !== null || child.signalCode !== null, 'forced process shutdown', 5000);
        });
}
async function run(program, args, options = {}, timeout = 20000) {
    const child = spawn(program, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
    let output = '', timer;
    child.stdout.on('data', bytes => { output += bytes; });
    child.stderr.on('data', bytes => { output += bytes; });
    const result = await Promise.race([
        once(child, 'exit'),
        new Promise((_, reject) => {
            timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error(`${program} timed out: ${output}`)); }, timeout);
        })
    ]).finally(() => clearTimeout(timer));
    assert.equal(result[0], 0, `${program}: ${output}`);
    return output;
}

async function main() {
    assert.equal(process.platform, 'linux', 'this smoke requires an isolated Linux Xvfb display');
    assert.ok(process.argv[2], 'provide a freshly built debug binary path');
    const temporaryBase = process.env.WINMNG_SMOKE_TMP || '/tmp/opencode';
    await fs.mkdir(temporaryBase, { recursive: true });
    const temporary = await fs.mkdtemp(path.join(temporaryBase, 'winmng-remote-connection-'));
    const viaRelay = process.env.NATIVE_REMOTE_RELAY === '1';
    const nativeH264 = process.env.NATIVE_REMOTE_H264 === '1';
    const expectedCodec = nativeH264 ? 'h264' : 'jpeg';
    let xvfb, server, relay, chrome, socket, evaluate;
    let settingsPuts = 0;
    let xvfbOutput = '', serverOutput = '', relayOutput = '', chromeOutput = '';
    const exceptions = [], consoleErrors = [], networkSockets = new Map(), pending = new Map();
    try {
        const home = path.join(temporary, 'home'), isolated = path.join(temporary, 'bin');
        const root = path.join(temporary, 'manager');
        await fs.mkdir(home); await fs.mkdir(isolated);
        // Running a copy with an empty cwd proves /monitor comes from the
        // executable, not source HTML or assets next to the original binary.
        const binary = path.join(isolated, 'winmng');
        await fs.copyFile(path.resolve(process.argv[2]), binary);
        await fs.chmod(binary, 0o755);
        xvfb = spawn('Xvfb', ['-displayfd', '1', '-screen', '0', '640x480x24', '-nolisten', 'tcp', '-noreset', '-ac'],
            { stdio: ['ignore', 'pipe', 'pipe'] });
        xvfb.stdout.on('data', bytes => { xvfbOutput += bytes; });
        xvfb.stderr.on('data', bytes => { xvfbOutput += bytes; });
        xvfb.on('error', error => { xvfbOutput += error.stack; });
        const display = ':' + await until(() => xvfbOutput.match(/^(\d+)\s/m)?.[1], 'isolated Xvfb display');
        const env = { ...process.env, HOME: home, USERPROFILE: home, DISPLAY: display,
            XAUTHORITY: '', XDG_RUNTIME_DIR: temporary, WINMNG_REMOTE_BACKEND: 'x11',
            WINMNG_RELAY_TOKEN: crypto.randomBytes(24).toString('hex') };
        for (const name of ['HOST', 'PORT', 'WAYLAND_DISPLAY', 'XDG_SESSION_TYPE', 'SWAYSOCK',
            'WINMNG_FFMPEG', 'WINMNG_FFMPEG_PATH']) delete env[name];
        // xsetroot can only paint our newly allocated display, never a user's
        // desktop. -noreset keeps the root color after this helper exits.
        const paint = color => run('xsetroot', ['-display', display, '-solid', color], { cwd: isolated, env });
        await paint('#00ff00');
        // Debug password setup can exceed 20 seconds on a busy build host;
        // keep this separate from the actual connection/reconnect deadlines.
        await run(binary, ['--root', root, '--setpass', 'remote-connection-test-password'], { cwd: isolated, env }, 120000);
        let relayBase;
        if (viaRelay) {
            relay = spawn(binary, ['--root', path.join(temporary, 'relay'), '--relay', '--host', '127.0.0.1', '--port', '0'],
                { cwd: isolated, env, stdio: ['ignore', 'pipe', 'pipe'] });
            relay.stdout.on('data', bytes => { relayOutput += bytes; });
            relay.stderr.on('data', bytes => { relayOutput += bytes; });
            relay.on('error', error => { relayOutput += error.stack; });
            relayBase = await until(() => relayOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'relay listen');
        }
        const args = ['--root', root, '--host', '127.0.0.1', '--port', '0', '--remote-backend', 'x11'];
        if (viaRelay) args.push('--outbound-only', '--server', relayBase);
        server = spawn(binary, args, { cwd: isolated, env, stdio: ['ignore', 'pipe', 'pipe'] });
        server.stdout.on('data', bytes => { serverOutput += bytes; });
        server.stderr.on('data', bytes => { serverOutput += bytes; });
        server.on('error', error => { serverOutput += error.stack; });
        let base;
        if (viaRelay) {
            await until(() => /outbound-only: private relay endpoint http:\/\/127\.0\.0\.1:/.test(serverOutput), 'private manager listen');
            const machine = await until(async () => {
                const response = await fetch(relayBase + '/api/clients', { signal: AbortSignal.timeout(5000) });
                assert.equal(response.status, 200);
                return (await response.json()).clients.find(client => client.online);
            }, 'outbound manager registered');
            base = relayBase + machine.connect_url.replace(/\/$/, '');
        } else base = await until(() => serverOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'manager listen');

        // Minimal build hosts can lack LANG. Chromium needs a UTF-8 filesystem
        // locale for Vietnamese file chooser paths and downloaded names.
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run',
            '--disable-dev-shm-usage', '--disable-background-timer-throttling',
            '--remote-debugging-port=0', `--user-data-dir=${path.join(temporary, 'profile')}`, 'about:blank'
        ], { cwd: isolated, env: { ...env, LANG: 'C.UTF-8', LC_ALL: 'C.UTF-8' }, stdio: ['ignore', 'ignore', 'pipe'] });
        chrome.stderr.on('data', bytes => { chromeOutput += bytes; });
        chrome.on('error', error => { chromeOutput += error.stack; });
        const browserUrl = await until(() => chromeOutput.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const browserHttp = browserUrl.replace(/^ws:/, 'http:').split('/devtools/')[0];
        const target = await (await fetch(browserHttp + '/json/new?about:blank', { method: 'PUT' })).json();
        socket = new WebSocket(target.webSocketDebuggerUrl);
        await once(socket, 'open');
        let nextId = 0;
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
            const message = JSON.parse(event.data), params = message.params;
            if (message.id) {
                const waiter = pending.get(message.id);
                if (!waiter) return;
                pending.delete(message.id);
                if (message.error) waiter.reject(new Error(message.error.message));
                else waiter.resolve(message.result);
                return;
            }
            if (message.method === 'Runtime.exceptionThrown') {
                exceptions.push(params.exceptionDetails.exception?.description || params.exceptionDetails.text);
            } else if (message.method === 'Runtime.consoleAPICalled' && params.type === 'error') {
                consoleErrors.push(params.args.map(arg => arg.description || arg.value).join(' '));
            } else if (message.method === 'Network.requestWillBeSent' && params.request.method === 'PUT'
                && new URL(params.request.url).pathname.endsWith('/api/rdp/settings')) {
                settingsPuts++;
            } else if (message.method === 'Network.webSocketCreated') {
                // Ignore unrelated dashboard metrics from the login redirect.
                if (!/\/ws\/rdp(?:\/input)?$/.test(new URL(params.url).pathname)) return;
                networkSockets.set(params.requestId, { id: params.requestId, url: params.url,
                    created: null, received: [], sent: [], binary: [], errors: [] });
            } else if (message.method?.startsWith('Network.webSocket')) {
                const record = networkSockets.get(params.requestId);
                if (!record) return;
                if (message.method === 'Network.webSocketWillSendHandshakeRequest') record.created = params.timestamp;
                else if (message.method === 'Network.webSocketHandshakeResponseReceived') record.status = params.response.status;
                else if (message.method === 'Network.webSocketClosed') record.closed = params.timestamp;
                else if (message.method === 'Network.webSocketFrameError') record.errors.push(params.errorMessage);
                else if (['Network.webSocketFrameReceived', 'Network.webSocketFrameSent'].includes(message.method)) {
                    const frame = params.response, received = message.method.endsWith('Received');
                    if (frame.opcode === 1) {
                        let value;
                        try { value = JSON.parse(frame.payloadData); } catch (_) { value = frame.payloadData.slice(0, 512); }
                        const list = received ? record.received : record.sent;
                        if (list.length < 256) list.push({ at: params.timestamp, value });
                    } else if (frame.opcode === 2 && received) {
                        const packet = Buffer.from(frame.payloadData, 'base64');
                        if (record.binary.length < 256) record.binary.push({ at: params.timestamp, bytes: packet.length,
                             jpeg: packet.length > 20 && packet.readUInt16BE(16) === 0xffd8,
                             annexb: packet.length > 20 && (packet.subarray(16, 20).equals(Buffer.from([0, 0, 0, 1])) || packet.subarray(16, 19).equals(Buffer.from([0, 0, 1]))),
                            rect: packet.length >= 16 ? [0, 4, 8, 12].map(offset => packet.readInt32LE(offset)) : [] });
                    } else if (frame.opcode === 8) {
                        const packet = Buffer.from(frame.payloadData, 'base64');
                        record[received ? 'receivedClose' : 'sentClose'] = { at: params.timestamp,
                            code: packet.length >= 2 ? packet.readUInt16BE(0) : null, reason: packet.subarray(2).toString('utf8') };
                    }
                }
            }
        });
        evaluate = async expression => {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        };
        await call('Runtime.enable'); await call('Page.enable'); await call('Network.enable');
        await call('Emulation.setDeviceMetricsOverride', { width: 1000, height: 760, deviceScaleFactor: 1, mobile: false });
        // Observe native sockets without replacing WebSocket or its methods.
        // CDP also records handshake/frame errors and close frames if a socket
        // fails before this observer can attach its close-event listener.
        await call('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
            window.__remoteConnectionEvents=[];
            const seen=new WeakSet(); let nextId=0;
            window.__observeRemoteConnection=setInterval(()=>{try {
                if(typeof wsConn==='undefined'||!wsConn||seen.has(wsConn))return;
                const socket=wsConn,id=++nextId;seen.add(socket);
                const log=(type,extra={})=>__remoteConnectionEvents.push({id,type,at:performance.now(),url:socket.url,...extra});
                log('observed',{readyState:socket.readyState});
                socket.addEventListener('open',()=>log('open'));
                socket.addEventListener('error',()=>log('error'));
                socket.addEventListener('close',event=>log('close',{code:event.code,reason:event.reason,wasClean:event.wasClean}));
            }catch(_){}},5);
        })();` });
        await call('Page.navigate', { url: base + '/login' });
        await until(() => evaluate('!!document.querySelector("input[name=password]")'), 'real login form');
        await evaluate('document.querySelector("input[name=password]").value="remote-connection-test-password";document.querySelector("form").requestSubmit();true');
        const loggedInPath = new URL(base + '/').pathname;
        await until(() => evaluate(`location.pathname===${JSON.stringify(loggedInPath)}`), 'cookie login redirect');
        const cookies = await call('Network.getCookies', { urls: [base + '/monitor'] });
        assert.ok(cookies.cookies.some(cookie => cookie.name === 'winmng_session' && cookie.httpOnly), 'real HttpOnly login cookie');
        // Shared server defaults intentionally override local scale/FPS. Set
        // those through the authenticated real API, not a fetch interception.
        const streamChoices = { codec: expectedCodec, encoder: nativeH264 ? 'rust' : 'auto', preset: 'low-latency', fast_mode: false };
        const settings = await evaluate(`(async()=>{
            const response=await fetch(${JSON.stringify(base + '/api/rdp/settings')},{method:'PUT',headers:{'content-type':'application/json'},
                body:JSON.stringify({allow_input:false,...${JSON.stringify(streamChoices)},fps:10,scale:1,quality:80})});
            if(!response.ok)throw new Error('Isolated Remote settings: '+response.status+' '+await response.text());
            return response.json();
        })()`);
        assert.equal(settings.scale, 1, 'isolated server uses native-size stream defaults');
        await evaluate(`localStorage.setItem('rdp_config_v2',JSON.stringify({...${JSON.stringify(streamChoices)},fps:'10',scale:'100',quality:'80',resolution:'auto',clipC2S:false,clipS2C:false}));true`);
        await call('Page.navigate', { url: base + '/monitor' });
        await until(() => evaluate('typeof getCurrentCfg==="function" && !!document.getElementById("screen-canvas")'), 'embedded /monitor');
        const videos = () => [...networkSockets.values()].filter(record => /\/ws\/rdp$/.test(new URL(record.url).pathname));
        const snapshot = () => evaluate(`(() => {
            const c=document.getElementById('screen-canvas'),l=document.getElementById('loading-txt');
            const pixels=c&&c.width&&c.height?[[.2,.2],[.8,.8]].map(([x,y])=>Array.from(c.getContext('2d').getImageData(Math.floor(c.width*x),Math.floor(c.height*y),1,1).data)):[];
            return {width:c?.width,height:c?.height,pixels,loading:l?.textContent,loadingVisible:l?getComputedStyle(l).display!=='none':null,
                readyState:typeof wsConn==='undefined'?null:wsConn?.readyState,running:typeof rdpRunning==='undefined'?null:rdpRunning,
                monitor:document.getElementById('setting-monitor')?.value};
        })()`);
        const isColor = (state, channel) => state.pixels.length === 2 && state.pixels.every(pixel =>
            pixel[channel] > 200 && pixel.slice(0, 3).every((value, index) => index === channel || value < 45));
        const visibleColor = channel => until(async () => {
            if (exceptions.length) throw new assert.AssertionError({ message: exceptions.join('\n') });
            const state = await snapshot();
            return state.readyState === 1 && !state.loadingVisible && isColor(state, channel) && state;
        }, `decoded ${channel === 1 ? 'green' : 'blue'} desktop with loading overlay hidden`);
        let state = await visibleColor(1);
        assert.deepEqual([state.width, state.height], [640, 480], 'first rendered frame is the isolated native desktop');
        assert.equal(videos().length, 1, 'first frame does not enter a reconnect loop');
        const first = videos()[0], monitor = state.monitor;
        assert.equal(first.status, 101, 'real browser WebSocket handshake');
        assert.ok(first.binary.length && first.binary.every(frame => nativeH264 ? frame.annexb && !frame.jpeg : frame.jpeg), 'real negotiated codec payloads reach Chromium');
        assert.ok(first.received.some(frame => frame.value.type === 'desktop_format' && frame.value.codec === expectedCodec
            && (!nativeH264 || frame.value.encoder === 'rust')), 'truthful native codec/encoder metadata');
        assert.ok(!first.received.some(frame => frame.value.type === 'codec_fallback'), 'the requested encoder must work, not silently fall back');
        await until(() => first.sent.some(frame => frame.value.type === 'frame_ack'), 'browser acknowledges a successfully decoded image');
        await evaluate('window.__originalDesktopSocket=wsConn;true');
        assert.equal(await evaluate('document.querySelectorAll("#remote-settings-btn,#rdp-settings-modal,#setting-show-fps,#remote-fps-overlay,#rdp-stream-stats").length'), 0, 'the embedded page has no legacy settings dialog or FPS badge');
        assert.deepEqual(await evaluate('[...document.querySelectorAll("#floating-toolbar > button")].map(button=>button.id)'),
            ['remote-tools-btn', 'keyboard-btn', 'view-controls-btn', 'fs-btn', 'toggle-keybar-btn']);
        const hudState = () => evaluate('[document.getElementById("tool-hud").checked,document.getElementById("remote-hud").hidden]');
        const hudFps = async () => {
            const line = await evaluate('document.querySelector("#remote-hud:not([hidden])")?.textContent');
            if (!line) return null;
            const match = /^(JPEG|H\.264) · (\d+) FPS · \d+\.\d{2} Mb\/s · (?:—|\d+) ms$/.exec(line);
            assert.ok(match, `complete connection statistics: ${line}`);
            assert.equal(match[1], nativeH264 ? 'H.264' : 'JPEG');
            return Number(match[2]);
        };
        async function toggleHud(enabled) {
            const sent = () => videos().flatMap(video => video.sent).filter(frame => frame.value.type !== 'desktop_ping').length;
            const before = [settingsPuts, sent()], config = await evaluate('localStorage.getItem("rdp_config_v2")');
            await evaluate('document.getElementById("remote-tools-btn").click()');
            assert.equal(await evaluate(`(() => {
                const toggle=document.querySelector('#remote-tools-modal #tool-session #tool-hud');
                return toggle.getClientRects().length && toggle.labels[0].textContent.trim();
            })()`), 'Show connection stats', 'the Tools sidebar button opens Session');
            await evaluate('document.getElementById("tool-hud").click();document.getElementById("tool-close").click()');
            assert.deepEqual(await hudState(), [enabled, !enabled]);
            assert.equal(await evaluate('document.getElementById("remote-tools-modal").getClientRects().length'), 0);
            assert.equal(await evaluate('JSON.parse(localStorage.getItem("winmng.remote.view.v1")).hud'), enabled);
            assert.equal(await evaluate('localStorage.getItem("rdp_config_v2")'), config, 'the HUD preserves existing stream choices');
            assert.deepEqual([settingsPuts, sent()], before, 'the local switch sends no settings PUT or video socket message');
        }
        assert.deepEqual(await hudState(), [false, true], 'connection statistics are opt-in even after the first draw');
        await toggleHud(true);
        assert.equal(await evaluate('getComputedStyle(document.getElementById("remote-hud")).pointerEvents'), 'none', 'the HUD passes desktop input through');
        await paint('#0000ff');
        await visibleColor(2);
        await until(() => first.binary.length >= 2 && first.sent.filter(frame => frame.value.type === 'frame_ack').length >= 2, 'real changed blue frame and ACK');
        const measured = await until(hudFps, 'HUD counts a decoded, drawn changed frame');
        assert.ok(measured < 10, `sparse changes produce a measured rate below the configured 10 FPS: ${measured}`);
        const beforeIdle = first.binary.length;
        // Exceeds the five-second backend frame-stall threshold. An unchanged,
        // acknowledged desktop is idle, not broken, and must retain its socket.
        await pause(6250);
        state = await snapshot();
        assert.ok(isColor(state, 2) && !state.loadingVisible, `idle desktop stays visible: ${JSON.stringify(state)}`);
        assert.equal(state.readyState, 1);
        assert.equal(videos().length, 1, 'idle desktop survives >5 seconds without reconnecting');
        assert.equal(first.binary.length, beforeIdle, 'idle capture does not manufacture repeat frames');
        assert.equal(await hudFps(), 0, 'the visible HUD reports zero FPS while idle');
        assert.equal(await evaluate('wsConn===window.__originalDesktopSocket'), true);

        if (nativeH264) {
            const latestFormat = () => first.received.filter(frame => frame.value.type === 'desktop_format').at(-1)?.value;
            let streamId = latestFormat().stream_id;
            for (const quality of [10, 100, 80]) {
                await evaluate(`document.getElementById('setting-quality').value=${quality};document.getElementById('setting-quality').dispatchEvent(new Event('change',{bubbles:true}));true`);
                await until(() => latestFormat().stream_id > streamId && latestFormat().key, 'quality-only update restarts with an independently decodable image');
                streamId = latestFormat().stream_id;
                await visibleColor(2);
                assert.equal(first.sent.at(-1).value.type === 'frame_ack' || first.sent.at(-1).value.quality === quality, true);
                assert.ok(first.sent.some(frame => frame.value.quality === quality && frame.value.fast_mode === false), 'actual quality slider value is sent on the existing stream');
            }
            assert.equal(videos().length, 1, 'quality changes do not reconnect the browser');
        }

        // Exercise actual scale/dimension changes before choosing a fixed
        // resolution ceiling; both controls must update the existing stream.
        await evaluate('document.getElementById("setting-scale").value="50";document.getElementById("setting-scale").dispatchEvent(new Event("change",{bubbles:true}));true');
        await until(async () => { const s = await snapshot(); return s.width === 320 && s.height === 240 && isColor(s, 2); }, 'live 50% scale frame');
        await evaluate('document.getElementById("setting-resolution").value="854x480";document.getElementById("setting-resolution").dispatchEvent(new Event("change",{bubbles:true}));true');
        await until(async () => { const s = await snapshot(); return s.width === 640 && s.height === 480 && isColor(s, 2) && !s.loadingVisible; }, 'live fixed resolution restores native desktop');
        assert.ok(first.sent.some(frame => frame.value.resolution === '854x480'), 'resolution update traverses the real socket');
        assert.equal(await evaluate('wsConn===window.__originalDesktopSocket'), true, 'resolution change retains the exact video socket');
        assert.equal((await snapshot()).monitor, monitor, 'resolution change keeps the selected monitor');
        assert.equal(videos().length, 1, 'settings do not reconnect the viewer');

        // Close only this viewer's real connection. Paint while disconnected so
        // stale canvas contents cannot masquerade as a recovered first frame.
        await evaluate('wsConn.close(1000,"Connection browser smoke reconnect");true');
        await until(() => first.closed && evaluate('wsConn.readyState===3 && getComputedStyle(document.getElementById("loading-txt")).display!=="none"'), 'explicit disconnect shows reconnect status');
        assert.deepEqual(await hudState(), [true, true], 'the HUD hides while disconnected');
        await paint('#00ff00');
        await until(() => videos().length === 2, 'automatic reconnect', 6000);
        const recovered = videos()[1];
        await until(() => recovered.created !== null, 'reconnect handshake timestamp');
        const reconnectMs = (recovered.created - first.closed) * 1000;
        assert.ok(reconnectMs >= 1750 && reconnectMs <= 4000, `reconnect waits about two seconds, not a tight loop: ${reconnectMs.toFixed(0)} ms`);
        state = await visibleColor(1);
        await until(() => recovered.binary.length && recovered.sent.some(frame => frame.value.type === 'frame_ack'), 'fresh first frame is decoded and acknowledged after reconnect');
        assert.deepEqual(recovered.binary[0].rect, [0, 0, 640, 480], 'reconnect starts with a complete first frame');
        assert.equal(nativeH264 ? recovered.binary[0].annexb : recovered.binary[0].jpeg, true);
        assert.deepEqual([state.width, state.height], [640, 480]);
        assert.equal((await snapshot()).monitor, monitor);
        await until(hudFps, 'the first presentation after reconnect contributes to the HUD', 4000);
        assert.deepEqual(await hudState(), [true, false], 'the HUD returns with the first frame after reconnect');
        assert.equal(await evaluate('wsConn!==window.__originalDesktopSocket && getCurrentCfg().resolution==="854x480"'), true, 'reconnect retains stream settings');
        // The shared Tools smoke exercises its own off → on → off sequence.
        await toggleHud(false);
        await pause(2250);
        assert.equal(videos().length, 2, 'recovered first frame does not trigger another reconnect');
        assert.ok(isColor(await snapshot(), 1));
        assert.deepEqual(exceptions, [], exceptions.join('\n'));
        assert.deepEqual(videos().flatMap(record => record.errors), [], 'no native WebSocket transport errors');
        const closeEvents = await evaluate('clearInterval(__observeRemoteConnection);__remoteConnectionEvents.filter(event=>event.type==="close")');
        assert.equal(closeEvents.length, 1, `only the explicit disconnect closes the viewer: ${JSON.stringify(closeEvents)}`);
        assert.ok(videos().every(record => !record.received.some(frame => frame.value.type === 'codec_fallback')), 'no codec fallback during scale/resolution/reconnect');
        console.log(`Remote connection Chromium smoke passed ${viaRelay ? 'through outbound relay' : 'directly'}: embedded cookie-authenticated /monitor, real X11 ${nativeH264 ? 'Rust H.264 without FFmpeg' : 'JPEG'} green→blue pixels, 6.25 s idle without reconnect, live scale/resolution on the same socket, and fresh green first frame after ${Math.round(reconnectMs)} ms reconnect. Close events: ${JSON.stringify(closeEvents)}`);
        if (!nativeH264) {
            await require('./remote_tools_browser.cjs')({ call, socket, evaluate, until, pause, videos, paint, visibleColor, snapshot, base, temporary, display });
            assert.deepEqual(exceptions, [], exceptions.join('\n'));
            assert.deepEqual(videos().flatMap(record => record.errors), [], 'no video socket errors during Tools checks');
            console.log(`Remote Tools Chromium passed ${viaRelay ? 'through outbound relay' : 'directly'}: refresh, Vietnamese responsive layout, X11 preview, WebM recording and PNG, view-only revocation, manual and live clipboard with clipC2S off, upload/download, pause and privacy.`);
        }
    } catch (error) {
        let page;
        if (evaluate) page = await evaluate(`({url:location.href,loading:document.getElementById('loading-txt')?.textContent,
            stats:document.getElementById('tool-report')?.textContent,events:window.__remoteConnectionEvents||[],
            hud:document.getElementById('remote-hud')?.textContent,hidden:document.getElementById('remote-hud')?.hidden,enabled:document.getElementById('tool-hud')?.checked,
            tools:['current','status','support','upload-status','clip-status'].map(id=>document.getElementById('tool-'+id)?.textContent),
            picker:document.getElementById('wm-picker-status')?.textContent,
            canvas:{width:document.getElementById('screen-canvas')?.width,height:document.getElementById('screen-canvas')?.height}})`).catch(failure => ({ diagnosticError: failure.message }));
        throw new Error(`${error.stack || error}\nPage diagnostics: ${JSON.stringify(page)}\nJavaScript exceptions: ${JSON.stringify(exceptions)}\nConsole errors: ${JSON.stringify(consoleErrors)}\nNative WebSockets: ${JSON.stringify([...networkSockets.values()])}\nManager output:\n${serverOutput.slice(-16000)}\nRelay output:\n${relayOutput.slice(-8000)}\nXvfb output:\n${xvfbOutput.slice(-2000)}\nChromium output:\n${chromeOutput.slice(-4000)}`, { cause: error });
    } finally {
        for (const waiter of pending.values()) waiter.reject(new Error('Smoke finished'));
        pending.clear();
        socket?.close();
        await stop(chrome); await stop(server); await stop(relay); await stop(xvfb);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
