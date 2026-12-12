// Invoked by native_remote_smoke.cjs with NATIVE_REMOTE_WEBCODECS=1.
// Decode actual native socket payloads using Chromium and the shipped renderer.
// A local secure file page avoids depending on browser HTTP/proxy configuration.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 10000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const result = await check();
        if (result) return result;
        await pause(50);
    }
    throw new Error('Timed out: ' + label);
}

module.exports = async function verifyWebCodecs(samples, capability, html) {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-webcodecs-'));
    let chrome, socket;
    try {
        const section = (from, to) => {
            const start = html.indexOf(from), end = html.indexOf(to, start);
            assert.ok(start >= 0 && end > start, 'shipped client section exists');
            return html.slice(start, end);
        };
        const source = section('    let desktopCodecInfos =', '    async function updateRDPConfig()')
            + section('    function createDesktopFrameRenderer(', '    const AUDIO_SR =');
        const fields = '<select id="setting-codec"><option value="jpeg">JPEG</option><option value="raw">Raw</option><option value="h264">H264</option><option value="h265">H265</option><option value="av1">AV1</option></select>'
            + '<select id="setting-encoder"></select><select id="setting-preset"></select>'
            + '<select id="setting-decoder"><option value="no-preference">Auto</option></select>'
            + '<select id="setting-monitor"><option value="1" data-session-id="" data-monitor-idx="1">Monitor</option></select>'
            + '<select id="setting-resolution"><option value="auto">Auto</option></select>'
            + '<input id="setting-fps" value="10"><input id="setting-scale" value="100"><input id="setting-quality" value="70">'
            + '<input id="setting-clip-c2s" type="checkbox"><input id="setting-clip-s2c" type="checkbox">'
            + '<span id="rdp-codec-status"></span><canvas id="screen"></canvas>';
        const page = path.join(temporary, 'index.html');
        await fs.writeFile(page, '<!doctype html><html><body>' + fields + '<script>'
            + 'const RDP_STORAGE_KEY="rdp_config_v2";let clipC2S=false,clipS2C=false;'
            + 'window.reviewStarts=[];async function startWebSocketRDP(config){reviewStarts.push(config);}'
            + 'async function remoteJson(){return ' + JSON.stringify(capability) + ';}'
            + source + '</script></body></html>');
        chrome = spawn(process.env.CHROMIUM || 'google-chrome', [
            '--headless=new', '--no-sandbox', '--disable-gpu', '--disable-extensions', '--no-first-run',
            '--disable-dev-shm-usage', '--remote-debugging-port=0',
            '--user-data-dir=' + path.join(temporary, 'profile'), pathToFileURL(page).href
        ], { stdio: ['ignore', 'ignore', 'pipe'] });
        let logs = '';
        chrome.stderr.on('data', bytes => { logs += bytes; });
        const browserUrl = await until(() => logs.match(/DevTools listening on (ws:\/\/[^\s]+)/)?.[1], 'Chromium debugger');
        const base = browserUrl.replace('ws:', 'http:').split('/devtools/')[0];
        const targets = await (await fetch(base + '/json/list')).json();
        socket = new WebSocket(targets.find(target => target.type === 'page').webSocketDebuggerUrl);
        await once(socket, 'open');
        let nextId = 0;
        const pending = new Map();
        socket.addEventListener('message', event => {
            const message = JSON.parse(event.data), job = pending.get(message.id);
            if (!job) return;
            pending.delete(message.id);
            if (message.error) job.reject(new Error(message.error.message));
            else job.resolve(message.result);
        });
        const call = (method, params = {}) => new Promise((resolve, reject) => {
            const id = ++nextId;
            const timer = setTimeout(() => { pending.delete(id); reject(new Error('CDP timeout: ' + method)); }, 10000);
            pending.set(id, {
                resolve(value) { clearTimeout(timer); resolve(value); },
                reject(error) { clearTimeout(timer); reject(error); }
            });
            socket.send(JSON.stringify({ id, method, params }));
        });
        const evaluate = async expression => {
            const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
            if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
            return result.result.value;
        };
        await call('Runtime.enable');
        await until(() => evaluate('isSecureContext && typeof VideoDecoder === "function" && typeof createDesktopFrameRenderer === "function"'), 'secure WebCodecs client');
        await evaluate('loadDesktopCodecOptions();true');
        await until(() => evaluate('desktopCodecInfos.length > 0'), 'browser capability filtering');
        const compatible = await evaluate('desktopCodecInfos');
        for (const info of compatible) {
            const options = await evaluate('(async()=>{document.getElementById("setting-codec").value=' + JSON.stringify(info.codec) + ';await updateDesktopCodec("codec");document.getElementById("setting-encoder").value=' + JSON.stringify(info.encoder) + ';await updateDesktopCodec("encoder");return {encoder:getCurrentCfg().encoder,presets:[...document.getElementById("setting-preset").options].map(option=>option.value)};})()');
            assert.equal(options.encoder, info.encoder, info.encoder + ' can be explicitly selected in real DOM');
            assert.deepEqual(options.presets, ['auto', ...info.presets], info.encoder + ' exposes every advertised CPU/GPU preset');
        }
        const decoded = [], unavailable = [];
        for (const { codec, frames } of samples) {
            const selected = await evaluate('desktopCodecInfos.find(info => info.codec === ' + JSON.stringify(codec) + ' && info.encoder === ' + JSON.stringify(frames[0].format.encoder) + ') || null');
            if (!selected) { unavailable.push(codec); continue; }
            const choice = await evaluate('(async()=>{document.getElementById("setting-codec").value=' + JSON.stringify(codec) + ';await updateDesktopCodec("codec");return {encoders:[...document.getElementById("setting-encoder").options].map(o=>o.value),presets:[...document.getElementById("setting-preset").options].map(o=>o.value),config:getCurrentCfg()};})()');
            assert.ok(choice.encoders.includes(selected.encoder), codec + ' CPU encoder exists in real DOM');
            assert.deepEqual(choice.presets, ['auto', ...selected.presets], codec + ' advertises every encoder preset');
            const preset = frames[0].format.preset;
            const configured = await evaluate('(async()=>{document.getElementById("setting-preset").value=' + JSON.stringify(preset) + ';await updateDesktopCodec("preset");return {config:getCurrentCfg(),saved:JSON.parse(localStorage.getItem(RDP_STORAGE_KEY))};})()');
            assert.equal(configured.config.encoder, selected.encoder);
            assert.equal(configured.config.preset, preset);
            assert.equal(configured.saved.preset, preset);
            await evaluate('window.reviewResult={acks:0,failed:[],pixels:[]};window.reviewCanvas=document.getElementById("screen");window.reviewContext=reviewCanvas.getContext("2d",{willReadFrequently:true});window.reviewRenderer=createDesktopFrameRenderer(reviewCanvas,reviewContext,"no-preference",()=>true,codec=>reviewResult.failed.push(codec),()=>{reviewResult.acks++;reviewResult.pixels.push([...reviewContext.getImageData(10,10,1,1).data]);});reviewRenderer.push(JSON.stringify({type:"desktop_size",width:640,height:480}));true');
            for (const [index, frame] of frames.entries()) {
                await evaluate('reviewRenderer.push(' + JSON.stringify(JSON.stringify(frame.format)) + ');reviewRenderer.push(Uint8Array.from(atob(' + JSON.stringify(frame.packet.toString('base64')) + '),c=>c.charCodeAt(0)).buffer);true');
                await until(async () => {
                    const result = await evaluate('reviewResult');
                    assert.deepEqual(result.failed, [], codec + ' browser renderer must not fall back');
                    return result.acks === index + 1;
                }, codec + ' output acknowledgement');
                const displayed = await evaluate('({width:reviewCanvas.width,height:reviewCanvas.height,pixel:[...reviewContext.getImageData(10,10,1,1).data]})');
                assert.deepEqual([displayed.width, displayed.height], [640, 480], codec + ' sizes the canvas before drawing');
                assert.ok(displayed.pixel[1] > 180 && displayed.pixel[0] < 60 && displayed.pixel[2] < 60, codec + ' keeps each acknowledged frame visible');
            }
            const result = await evaluate('reviewRenderer.stop();reviewResult');
            assert.equal(result.acks, frames.length, codec + ' ACKs every native key/delta frame');
            for (const rgba of result.pixels) assert.ok(rgba[1] > 180 && rgba[0] < 60 && rgba[2] < 60, codec + ' actual green desktop pixel: ' + rgba);
            decoded.push(codec);
        }
        assert.ok(decoded.length > 0, 'at least one actual native codec decodes in Chromium');
        console.log('Real Chromium WebCodecs passed: ' + decoded.join(', ') + '; DOM encoder/preset selection, saved preferences, native key/delta pixels and per-frame ACKs. Browser unavailable: ' + (unavailable.join(', ') || 'none') + '.');
    } finally {
        socket?.close();
        if (chrome && chrome.exitCode === null && chrome.signalCode === null) {
            chrome.kill('SIGTERM');
            await until(() => chrome.exitCode !== null || chrome.signalCode !== null, 'Chromium shutdown', 5000).catch(() => chrome.kill('SIGKILL'));
        }
        await fs.rm(temporary, { recursive: true, force: true });
    }
};
