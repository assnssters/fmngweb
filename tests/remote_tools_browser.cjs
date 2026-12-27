// Invoked by the direct and relayed JPEG smokes after reconnect assertions.
// All files, both ends of clipboard sync, and the X11 display belong to that run.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');

module.exports = async function remoteToolsBrowser({ call, socket, evaluate, until, pause, videos, paint, visibleColor, snapshot, base, temporary, display }) {
    const page = (fn, ...args) => evaluate(`(${fn})(id => document.getElementById(id), ...${JSON.stringify(args)})`);
    const wait = (fn, label, ...args) => until(() => page(fn, ...args), label, 8000);
    async function click(selector) {
        const point = await page(async (id, selector) => {
            const el = document.querySelector(selector);
            if (!el || el.disabled || el.closest('[data-power], #tool-confirm')) return null;
            el.scrollIntoView({ block: 'center', behavior: 'instant' });
            // Let scroll and layout reach the compositor before CDP dispatches
            // a real pointer event (especially just after changing panels).
            await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            const r = el.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;
            return el.contains(document.elementFromPoint(x, y)) ? { x, y } : null;
        }, selector);
        assert.ok(point, `visible, enabled and reachable: ${selector}`);
        for (const type of ['mousePressed', 'mouseReleased']) {
            await call('Input.dispatchMouseEvent', { type, ...point, button: 'left', clickCount: 1 });
        }
    }
    const tool = name => click('#tool-' + name);
    async function panel(name) {
        if (await page(id => !id('remote-tools-modal').getClientRects().length)) await click('#remote-tools-btn');
        await click(`#tool-nav [data-panel="${name}"]`);
        assert.equal(await page((id, name) => id('tool-nav').querySelector('[aria-pressed=true]')?.dataset.panel === name &&
            !id('tool-' + name).hidden && id('remote-tools-modal').querySelectorAll('section:not([hidden])').length === 1, name), true, name);
    }
    // Refuse to open the preview grid or opt into clipboard/input if discovery
    // saw anything other than the Xvfb screen painted by this process.
    async function isolated() {
        const labels = await page(id => Array.from(id('setting-monitor').options, o => o.textContent));
        assert.equal(labels.length, 1, `isolate X11 discovery with bwrap; found ${labels.length} displays`);
        assert.ok([display, display + '.0'].some(d => labels[0].startsWith(`[X11 ${d}]`)), 'selected display must be our Xvfb');
    }
    await isolated();
    await call('Page.bringToFront');
    await call('Network.setBlockedURLs', { urls: ['*/api/rdp/power*'] });
    const downloads = path.join(temporary, 'downloads'), folder = path.join(temporary, 'Thư mục nhận');
    await fs.mkdir(downloads); await fs.mkdir(folder);
    await call('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: downloads, eventsEnabled: true });
    const prefix = new URL(base + '/').pathname.slice(0, -1);
    const routeOf = url => url.pathname.startsWith(prefix + '/') ? url.pathname.slice(prefix.length) : url.pathname;
    await page(() => {
        window.__downloadClicks = [];
        window.addEventListener('click', event => {
            const el = event.target;
            if (el.download || ['tool-png', 'tool-jpeg', 'tool-image', 'tool-save'].includes(el.id)) {
                window.__downloadClicks.push({ button: el.id, file: el.download, at: Math.round(performance.now()), focus: document.hasFocus(),
                    hidden: document.hidden, active: navigator.userActivation.isActive, prevented: event.defaultPrevented });
            }
        });
    });
    const posts = [], responses = [], dialogs = [], downloadEvents = [];
    async function download(pattern) {
        // Only watch disk while Chromium schedules canvas encoding. Continuous
        // debugger calls can starve idle work. The client times out at 10 s.
        try {
            return await until(async () => {
                const file = (await fs.readdir(downloads)).find(name => pattern.test(name.normalize('NFC')));
                if (file) return fs.readFile(path.join(downloads, file));
            }, `saved download ${pattern}`, 12500);
        } catch (error) {
            const files = await fs.readdir(downloads), clicks = await evaluate('window.__downloadClicks');
            throw new Error(`${error.message}; files: ${files.join(', ')}; clicks: ${JSON.stringify(clicks)}; downloads: ${downloadEvents.join(', ')}; requests: ${responses.map(r => r.url.pathname + ':' + r.status).join(', ')}`);
        }
    }
    const confirmation = `Replace matching files in this folder?\n${folder}\n1 files`;
    let chooser;
    const observe = event => {
        const { method, params } = JSON.parse(event.data);
        if (method === 'Network.requestWillBeSent' && params.request.method === 'POST') {
            const route = routeOf(new URL(params.request.url));
            posts.push({ route, body: route === '/api/clipboard' ? params.request.postData : null });
        } else if (method === 'Network.responseReceived') {
            responses.push({ url: new URL(params.response.url), status: params.response.status });
        } else if (method === 'Browser.downloadWillBegin' || method === 'Page.downloadWillBegin') downloadEvents.push(params.suggestedFilename);
        else if (method === 'Browser.downloadProgress' || method === 'Page.downloadProgress') downloadEvents.push(`${params.state}:${params.receivedBytes}`);
        else if (method === 'Page.fileChooserOpened') chooser = params;
        else if (method === 'Page.javascriptDialogOpening') {
            dialogs.push(params.message);
            // Only approve this one upload to our chosen temporary folder.
            const accept = !!chooser && params.type === 'confirm' && params.message === confirmation;
            call('Page.handleJavaScriptDialog', { accept }).catch(error => dialogs.push(error.message));
        }
    };
    socket.addEventListener('message', observe);
    const clipPosts = () => posts.filter(p => p.route === '/api/clipboard').map(p => JSON.parse(p.body).text);
    const powerDisabled = () => page(id => {
        const buttons = [...id('tool-power').querySelectorAll('[data-power]')];
        return buttons.length === 5 && buttons.every(b => b.disabled) && id('tool-confirm').hidden;
    });

    await panel('session');
    const report = await page(id => id('tool-report').textContent);
    assert.match(report, /JPEG .* FPS .* Mb\/s/); assert.match(report, /640×480/); assert.match(report, /[1-9]\d* frames · 1 retries/);
    await tool('probe');
    await wait(id => id('tool-encoders').textContent.includes('jpeg / builtin'), 'encoder capabilities');
    await tool('hud');
    await wait(id => !id('remote-hud').hidden && id('remote-hud').textContent.includes('JPEG'), 'live HUD');
    await tool('hud'); await tool('reset');
    assert.match(await page(id => id('tool-report').textContent), /· 0 frames · 0 retries/);
    const video = videos().at(-1), before = video.binary.length;
    const acks = () => video.sent.filter(f => f.value.type === 'frame_ack').length;
    const acknowledged = acks();
    await tool('refresh');
    await until(() => video.sent.some(f => f.value.type === 'refresh') && video.binary.length > before && acks() > acknowledged,
        'explicit refresh delivers and acknowledges an unchanged X11 frame on the same socket', 6000);
    assert.deepEqual(video.binary[before].rect, [0, 0, 640, 480]);
    assert.equal(videos().at(-1), video);

    await panel('view');
    await tool('sharp'); await tool('contrast');
    assert.deepEqual(await page(id => [id('screen-canvas').style.imageRendering, id('screen-canvas').style.filter]), ['pixelated', 'contrast(1.4)']);
    await tool('default-view');
    await evaluate('WinMNGSettings.set({language:"vi"});true');
    assert.deepEqual(await page(id => [id('tool-title').textContent, id('tool-refresh').textContent]), ['Công cụ', 'Lấy lại khung hình']);
    for (const [width, height, mobile] of [[320, 568, true], [640, 300, true], [1000, 760, false]]) {
        await call('Emulation.setDeviceMetricsOverride', { width, height, mobile, deviceScaleFactor: 1 });
        await wait((id, width, height) => {
            const modal = id('remote-tools-modal'), body = id('tool-body'), r = modal.querySelector('.rdp-dialog').getBoundingClientRect();
            return Math.abs(modal.clientWidth - width) < 2 && Math.abs(modal.clientHeight - height) < 2 &&
                r.left >= 0 && r.top >= 0 && r.right <= width + 1 && r.bottom <= height + 1 &&
                body.clientHeight > 40 && body.scrollWidth <= body.clientWidth + 1;
        }, `Vietnamese Tools fits ${width}×${height}`, width, height);
        await panel('session'); await panel('stream');
        assert.deepEqual(await page(id => [id('rdp-quality-label').textContent, id('val-quality').textContent,
            id('val-scale').textContent, id('val-fps').textContent, id('tool-body').scrollWidth <= id('tool-body').clientWidth + 1]),
            ['Chất lượng JPEG', ...await page(id => ['quality','scale','fps'].map(name => id('setting-' + name).value)), true]);
        await panel('view');
    }
    await evaluate('WinMNGSettings.set({language:"en"});true');
    await panel('screens');
    const preview = await wait(id => {
        const img = id('tool-grid').querySelector('[aria-current=true] img');
        if (!img?.naturalWidth) return;
        const c = document.createElement('canvas').getContext('2d');
        c.drawImage(img, 0, 0, 1, 1);
        return [img.naturalWidth, img.naturalHeight, ...c.getImageData(0, 0, 1, 1).data];
    }, 'decoded monitor preview');
    assert.deepEqual(preview.slice(0, 2), [128, 96]);
    assert.ok(preview[2] < 45 && preview[3] > 200 && preview[4] < 45, 'preview shows green Xvfb pixels');
    assert.ok(responses.some(r => r.url.pathname === prefix + '/api/rdp/screenshot' && r.url.searchParams.get('scale') === '0.2' && r.status === 200));
    await panel('quick');
    assert.equal(await page(id => id('tool-grid').childElementCount === 0 && id('tool-keys').childElementCount === 12 &&
        [...id('remote-tools-modal').querySelectorAll('[data-control]')].every(b => b.disabled)), true, 'view-only disables remote controls');
    assert.equal(await powerDisabled(), true);
    await panel('media');
    // Keep the real Chromium worker and image encoders. Observe successful
    // replies so a missing worker in the standalone binary or relay path does
    // not pass unnoticed by falling back to the slower canvas.toBlob.
    await page(() => {
        window.__snapshots = [];
        window.__nativeWorker = window.Worker;
        window.Worker = class extends window.Worker {
            constructor(url, ...options) {
                super(url, ...options);
                this.addEventListener('message', ({ data }) => {
                    window.__snapshots.push([new URL(url, location.href).pathname, data?.type]);
                }, { once: true });
            }
        };
    });
    const captureStarted = performance.now();
    await tool('png');
    const png = await download(/^Remote-Desktop-.*\.png$/);
    const pngSaved = performance.now();
    assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [640, 480]);
    await tool('jpeg');
    const jpeg = await download(/^Remote-Desktop-.*\.jpg$/);
    const jpegSaved = performance.now();
    assert.equal(jpeg.readUInt16BE(0), 0xffd8);
    assert.equal(jpeg.readUInt16BE(jpeg.length - 2), 0xffd9);
    await call('Browser.grantPermissions', { origin: new URL(base).origin, permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'] });
    await tool('image');
    await wait(id => id('tool-status').textContent === 'Image copied.', 'clipboard image write');
    const copied = await page(async (id, png, jpeg) => {
        const [item] = await navigator.clipboard.read();
        const blob = (encoded, type) => new Blob([Uint8Array.from(atob(encoded), c => c.charCodeAt(0))], { type });
        const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
        const images = [];
        for (const source of [blob(png, 'image/png'), blob(jpeg, 'image/jpeg'), await item.getType('image/png')]) {
            const bitmap = await createImageBitmap(source);
            try {
                // Sample the same area as visibleColor, away from the X11 cursor.
                ctx.drawImage(bitmap, 128, 96, 1, 1, 0, 0, 1, 1);
                images.push([bitmap.width, bitmap.height, ...ctx.getImageData(0, 0, 1, 1).data]);
            } finally { bitmap.close(); }
        }
        return images;
    }, png.toString('base64'), jpeg.toString('base64'));
    console.log(`PNG ${Math.round(pngSaved - captureStarted)} ms, JPEG ${Math.round(jpegSaved - pngSaved)} ms, clipboard and decode ${Math.round(performance.now() - jpegSaved)} ms.`);
    const snapshots = await page(() => {
        window.Worker = window.__nativeWorker;
        return window.__snapshots;
    });
    assert.deepEqual(snapshots, ['image/png', 'image/jpeg', 'image/png'].map(type => [prefix + '/static/remote-snapshot.js', type]));
    for (const [width, height, r, g, b, a] of copied) {
        assert.deepEqual([width, height], [640, 480]);
        assert.ok(r < 45 && g > 200 && b < 45 && a === 255, `expected green Xvfb desktop in all images: ${JSON.stringify(copied)}`);
    }
    await tool('record');
    await wait(id => id('tool-badge').textContent.startsWith('●') && !id('tool-save').disabled, 'recording badge');
    await paint('#0000ff'); await visibleColor(2);
    await tool('record-pause'); assert.match(await page(id => id('tool-badge').textContent), /^Ⅱ/);
    await tool('record-pause'); await paint('#00ff00'); await visibleColor(1);
    await wait(id => /00:00:0[1-9]/.test(id('tool-record-info').textContent), 'recorded at least one second');
    await tool('save');
    const recording = await download(/^Remote-Desktop-.*\.webm$/);
    assert.equal(recording.readUInt32BE(), 0x1a45dfa3, 'WebM header');
    assert.deepEqual(await page(async (id, data) => {
        const player = document.createElement('video');
        return new Promise((resolve, reject) => {
            player.onloadeddata = () => resolve([player.videoWidth, player.videoHeight]);
            player.onerror = () => reject(new Error('Saved WebM could not be decoded'));
            player.src = 'data:video/webm;base64,' + data;
        });
    }, recording.toString('base64')), [640, 480], 'saved screen recording decodes at native resolution');
    assert.equal(await page(id => id('tool-badge').textContent), '');

    const sample = 'Đọc.txt', bytes = 'Remote Tools · thử nghiệm\n';
    async function picker(button) {
        await tool(button);
        // The initial drives response updates the path field. Let it finish
        // before entering a directory, and wait for the lazy stylesheet.
        await wait(id => id('wm-file-picker')?.open && !!id('wm-file-picker-css')?.sheet &&
            id('wm-picker-status').textContent === 'Choose a drive or enter a server path.', 'read-only picker ready');
        assert.equal(await evaluate(`!!document.querySelector('#wm-picker-actions,#wm-picker-name-form,#wm-picker-upload-input')`), false);
        await page((id, folder) => { id('wm-picker-path').value = folder; }, folder);
        await click('#wm-picker-go');
        await wait((id, folder, sample) => id('wm-picker-path').value === folder &&
            id('wm-picker-list').firstElementChild?.dataset.path === folder + '/' + sample, 'temporary picker directory', folder, sample);
    }
    await panel('files');
    await fs.writeFile(path.join(folder, sample), bytes);
    await picker('download');
    await click('#wm-picker-list button[data-directory=false]'); await click('#wm-picker-select');
    await wait(id => !id('wm-file-picker'), 'view-only download selection confirmed');
    assert.equal((await download(/^Đọc\.txt$/)).toString(), bytes, 'view-only download through read-only picker');
    assert.equal(clipPosts().length, 0);
    await isolated();
    await click('#setting-view-only');
    await wait(id => !id('setting-view-only').checked && !id('setting-view-only').disabled && remoteInputEnabled &&
        desktopInputSocket?.readyState === 1, 'temporary manager accepts input');
    await tool('close'); await visibleColor(1); await isolated();
    await panel('clipboard');
    assert.equal(await powerDisabled(), true, 'power remains disabled with input enabled');
    assert.equal(await evaluate('!clipC2S && !clipS2C && !remoteTools.live && document.hasFocus()'), true);
    const manual = 'Remote · thủ công', live = 'Live · đồng bộ';
    await page((id, value) => { id('tool-text').value = value; id('tool-text').dispatchEvent(new Event('input')); }, manual);
    await tool('send'); await wait(id => id('tool-status').textContent === 'Sent.', 'manual clipboard sent');
    async function readRemote(text) {
        await tool('clear'); await tool('fetch');
        await wait((id, text) => id('tool-text').value === text, 'read remote clipboard back from X11', text);
    }
    await readRemote(manual);
    await page(() => navigator.clipboard.writeText('local baseline'));
    await tool('live'); await pause(1200);
    assert.deepEqual(clipPosts(), [manual], 'opt-in does not send existing clipboard text');
    assert.equal(await evaluate('remoteTools.live && !clipC2S'), true);
    await page((id, text) => navigator.clipboard.writeText(text), live);
    await until(() => clipPosts().includes(live) && responses.filter(r => r.url.pathname === prefix + '/api/clipboard' && r.status === 200).length === 3,
        'opt-in sends a local change with client paste sync off', 5000);
    await readRemote(live);
    await panel('files'); await picker('folder-select'); await click('#wm-picker-select');
    await wait((id, folder) => id('tool-folder').textContent === folder && !id('tool-upload').disabled, 'confirmed upload destination', folder);
    const upload = 'Tải lên.txt', local = path.join(temporary, upload);
    await fs.writeFile(local, bytes);
    await call('Page.setInterceptFileChooserDialog', { enabled: true });
    await tool('upload'); await until(() => chooser?.backendNodeId, 'native file chooser');
    await call('DOM.setFileInputFiles', { backendNodeId: chooser.backendNodeId, files: [local] });
    await until(() => dialogs.length, 'file upload confirmation', 3000);
    assert.equal(dialogs[0], confirmation);
    await wait(id => id('tool-upload-status').textContent.includes('1 / 1') && id('tool-progress').hidden, 'confirmed file upload');
    assert.equal(dialogs.length, 1); assert.equal(await fs.readFile(path.join(folder, upload), 'utf8'), bytes);
    assert.deepEqual(posts.filter(p => p.route.startsWith('/api/files/')).map(p => p.route).filter(r => r !== '/api/files/list'),
        ['/api/files/pick', '/api/files/pick', '/api/files/upload']);

    for (const [button, mode, color, channel] of [['pause', 'manual', '#0000ff', 2], ['privacy', 'private', '#00ff00', 1]]) {
        await panel('session');
        const previous = videos().at(-1), count = videos().length;
        await tool(button);
        await until(() => previous.closed && page((id, mode) => id('monitor-wrapper').dataset.paused === mode &&
            !id('remote-resume').hidden && !id('tool-live').checked && !rdpRunning && !desktopInputSocket, mode), `${mode} stops input, live sync and video`);
        await paint(color);
        const hidden = mode === 'private';
        assert.equal(await page(id => getComputedStyle(id('screen-canvas')).visibility === 'hidden'), hidden);
        if (hidden) assert.ok((await snapshot()).pixels.every(p => p.slice(0, 3).every(v => !v)), 'privacy clears local pixels');
        else assert.ok((await snapshot()).pixels.every(p => p[1] > 200), 'pause retains last frame');
        await click('#remote-resume'); await visibleColor(channel);
        assert.equal(videos().length, count + 1, 'resume opens a new stream');
        assert.equal(await page(id => id('remote-resume').hidden && !id('tool-live').checked), true);
    }
    assert.deepEqual(clipPosts(), [manual, live]);
    assert.ok(!posts.some(p => p.route === '/api/rdp/power'));
    const videoCount = videos().length;
    await wait(() => desktopInputSocket?.readyState === 1, 'control available after resume');
    assert.equal(await page(async () => (await fetch('/api/rdp/settings', {
        method:'PUT',headers:{'Content-Type':'application/json'},body:JSON.stringify({allow_input:false})
    })).status), 200);
    await wait(id => id('setting-view-only').checked && !remoteInputEnabled && !desktopInputSocket &&
        desktopFrameReady && rdpRunning, 'manager revoked control while viewing');
    await paint('#0000ff'); await visibleColor(2);
    assert.equal(videos().length, videoCount, 'the local video socket survives input revocation');

    // Invalidate the real session without navigating this viewer. An expired
    // lease closes its WebSocket just like a transport failure in the browser.
    for (const name of await fs.readdir(downloads)) {
        if (/^Remote-Desktop-.*\.webm$/.test(name)) await fs.unlink(path.join(downloads, name));
    }
    await panel('media'); await tool('record');
    await wait(id => /00:00:0[1-9]/.test(id('tool-record-info').textContent), 'recording before session expiry');
    await panel('files'); await tool('download');
    await wait(id => id('wm-file-picker')?.open, 'picker open during logout');
    await evaluate(`fetch('/logout', {redirect:'manual'}).then(r=>r.type)`);
    await until(() => videos().at(-1).closed, 'revoked desktop socket');
    await pause(2250);
    assert.equal(videos().length, videoCount, 'invalid sessions must stop the two-second reconnect loop');
    assert.ok(responses.some(r => r.url.pathname === prefix + '/api/rdp/settings' && r.status === 401), 'confirmed session loss');
    assert.equal(await page(id => !rdpRunning && !wsConn && !desktopFrameReady && !id('wm-file-picker') &&
        !id('remote-session-ended').hidden && id('remote-login').href), base + '/login');
    assert.ok((await snapshot()).pixels.every(p => p.slice(0, 3).every(v => !v)), 'session loss clears the last image');
    await page(() => WinMNGSettings.set({language:'vi'}));
    assert.equal(await page(id => id('remote-login').textContent), 'Đăng nhập lại');
    await click('#remote-save-recording');
    assert.equal((await download(/^Remote-Desktop-.*\.webm$/)).readUInt32BE(), 0x1a45dfa3, 'local recording can still be saved');
    await click('#remote-login');
    await wait(() => !!document.querySelector('input[name=password]'), 'sign back in to the same manager');
    socket.removeEventListener('message', observe);
};
