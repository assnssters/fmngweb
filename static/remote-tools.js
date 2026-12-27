// Loaded only by the embedded Monitor page. Reuse that page's selected target,
// renderer, ordered input channel, clipboard queue and settings writers.
window.WinMNGSettings?.registerTranslations({ vi: {
    'Session': 'Phiên', 'Stream': 'Luồng hình', 'View': 'Hiển thị', 'Displays': 'Màn hình', 'Shortcuts': 'Phím tắt',
    'JPEG (built-in)': 'JPEG (tích hợp)', 'Auto GPU': 'Tự chọn GPU', 'Low latency': 'Độ trễ thấp',
    'Capture': 'Chụp và ghi', 'Clipboard': 'Khay nhớ tạm', 'Files': 'Tệp', 'Power': 'Nguồn',
    'Bitrate': 'Tốc độ truyền dữ liệu', 'frames': 'khung hình', 'retries': 'lần kết nối lại',
    'Last frame': 'Khung hình gần nhất', 'Pause stream': 'Tạm dừng truyền', 'Hide locally': 'Ẩn trên thiết bị này',
    'Refresh frame': 'Lấy lại khung hình', 'Reconnect': 'Kết nối lại', 'Resume': 'Tiếp tục',
    'Copy report': 'Sao chép báo cáo', 'Reset counters': 'Đặt lại bộ đếm', 'Check encoders': 'Kiểm tra trình mã hóa',
    'Show connection stats': 'Hiện thống kê kết nối', 'Pause when tab is hidden': 'Tạm dừng khi ẩn thẻ',
    'Keep screen awake': 'Giữ màn hình sáng', 'Screen wake lock unavailable.': 'Không thể giữ màn hình sáng.',
    'Frames in flight': 'Số khung hình chờ xác nhận', 'Automatic': 'Tự động',
    'GPU availability is checked when streaming starts.': 'Khả năng dùng GPU được kiểm tra khi bắt đầu truyền.',
    'Fit width': 'Vừa chiều rộng', 'Fit height': 'Vừa chiều cao', 'Actual pixels': 'Kích thước gốc',
    'Center view': 'Căn giữa', 'Find pointer': 'Tìm con trỏ', 'Sharp pixels': 'Hiện rõ từng điểm ảnh',
    'High contrast': 'Tương phản cao', 'Large touch pointer': 'Phóng to con trỏ cảm ứng', 'Follow pointer': 'Theo con trỏ',
    'Reverse scrolling': 'Đảo chiều cuộn', 'More time for double-tap (420 ms)': 'Thêm thời gian chạm đúp (420 ms)',
    'Touch speed': 'Tốc độ con trỏ cảm ứng', 'Audio volume': 'Âm lượng', 'Reset view': 'Đặt lại hiển thị',
    'Previous display': 'Màn hình trước', 'Next display': 'Màn hình sau', 'Previous page': 'Trang trước', 'Next page': 'Trang sau',
    'Refresh previews every 5 seconds': 'Cập nhật ảnh xem trước mỗi 5 giây', 'Preview unavailable': 'Không có ảnh xem trước',
    'Copy': 'Sao chép', 'Paste': 'Dán', 'Cut': 'Cắt', 'Select all': 'Chọn tất cả', 'Undo': 'Hoàn tác',
    'Redo': 'Làm lại', 'Find': 'Tìm', 'Save': 'Lưu', 'Type on the remote desktop': 'Nhập trên máy từ xa',
    'Send text': 'Gửi văn bản', 'Enter 1–4096 bytes of text.': 'Nhập văn bản từ 1 đến 4096 byte.',
    'Save PNG': 'Lưu PNG', 'Save JPEG': 'Lưu JPEG', 'Copy image': 'Sao chép ảnh', 'Image copied.': 'Đã sao chép ảnh.',
    'Picture-in-Picture': 'Hình trong hình', 'Close preview': 'Đóng cửa sổ xem trước', 'Screen recording': 'Ghi màn hình',
    'Video only, saved here. Up to 10 minutes or 128 MiB. Save before leaving.': 'Chỉ ghi hình và lưu trên thiết bị này. Tối đa 10 phút hoặc 128 MiB. Hãy lưu trước khi rời trang.',
    'Record': 'Bắt đầu ghi', 'Pause recording': 'Tạm dừng ghi', 'Stop and save': 'Dừng và lưu', 'Discard': 'Bỏ bản ghi',
    'Discard this recording?': 'Bỏ bản ghi này?', 'Wait for a desktop frame.': 'Đang chờ hình ảnh màn hình.',
    'Recording is unavailable in this browser.': 'Trình duyệt này không hỗ trợ ghi màn hình.',
    'Image copy requires a supported browser on HTTPS or localhost.': 'Sao chép ảnh cần trình duyệt hỗ trợ và kết nối HTTPS hoặc localhost.',
    'Picture-in-Picture is unavailable in this browser.': 'Trình duyệt này không hỗ trợ hình trong hình.',
    'Could not copy the image. Allow clipboard access and try again.': 'Không sao chép được ảnh. Hãy cho phép truy cập khay nhớ tạm rồi thử lại.',
    'Could not download the screenshot.': 'Không tải được ảnh chụp màn hình.', 'Could not record the desktop.': 'Không ghi được màn hình.',
    'Could not download the recording.': 'Không tải được bản ghi.', 'Could not open Picture-in-Picture.': 'Không mở được hình trong hình.',
    'Recording paused. Resume when the desktop is visible.': 'Đã tạm dừng ghi. Có thể tiếp tục khi màn hình hiện lại.',
    'Recording stopped at the time or size limit.': 'Đã dừng ghi vì đạt giới hạn thời gian hoặc dung lượng.',
    'Recording exceeded 128 MiB and was discarded.': 'Bản ghi vượt quá 128 MiB nên đã bị loại bỏ.',
    'Text preview': 'Xem trước văn bản', 'Read local': 'Đọc từ thiết bị', 'Read remote': 'Đọc từ xa',
    'Copy locally': 'Sao chép vào thiết bị', 'Set remote clipboard': 'Gửi tới khay nhớ từ xa', 'Clear preview': 'Xóa bản xem trước',
    'Sync local changes while focused': 'Đồng bộ thay đổi khi đang dùng thẻ này',
    'Live sync sends new clipboard text to this desktop. It stops on disconnect or display change.': 'Đồng bộ trực tiếp gửi văn bản mới trong khay nhớ tạm đến máy từ xa. Tự tắt khi mất kết nối hoặc đổi màn hình.',
    'Clipboard exceeds 4 MiB.': 'Nội dung khay nhớ tạm vượt quá 4 MiB.', 'Could not sync the clipboard.': 'Không đồng bộ được khay nhớ tạm.',
    'Allow clipboard access to sync text.': 'Cho phép truy cập khay nhớ tạm để đồng bộ văn bản.', 'Copied.': 'Đã sao chép.', 'Sent.': 'Đã gửi.',
    'Files use the manager’s account on this host.': 'Thao tác tệp dùng tài khoản chạy WinMNG trên máy chủ này.',
    'Choose folder': 'Chọn thư mục', 'Download file': 'Tải tệp về', 'Upload files': 'Tải tệp lên', 'Cancel upload': 'Hủy tải lên',
    'Choose up to 128 files.': 'Chọn tối đa 128 tệp.', 'Replace matching files in this folder?': 'Ghi đè các tệp trùng tên trong thư mục này?',
    'files': 'tệp', 'Uploaded': 'Đã tải lên', 'Upload failed.': 'Tải lên thất bại.', 'Upload cancelled.': 'Đã hủy tải lên.',
    'Interactive session': 'Phiên tương tác', 'Whole machine': 'Toàn bộ máy', 'Lock': 'Khóa', 'Sign out': 'Đăng xuất',
    'Manager’s local login': 'Phiên đăng nhập chạy WinMNG', 'Lock and sign out target the manager’s local login.': 'Khóa và đăng xuất áp dụng cho phiên đăng nhập chạy WinMNG.',
    'Enable remote_desktop.allow_power in config.json and restart the manager.': 'Bật remote_desktop.allow_power trong config.json rồi khởi động lại WinMNG.',
    'Shutdown and restart affect all users after 60 seconds. Unsaved work may be lost.': 'Tắt hoặc khởi động lại máy sau 60 giây sẽ ảnh hưởng đến mọi người dùng. Có thể mất dữ liệu chưa lưu.',
    'Restart': 'Khởi động lại', 'Shut down': 'Tắt máy', 'Cancel schedule': 'Hủy lịch', 'Scheduled': 'Đã lên lịch',
    'Type to confirm': 'Nhập để xác nhận', 'Confirm': 'Xác nhận', 'Request accepted.': 'Đã nhận yêu cầu.', 'Request failed.': 'Yêu cầu thất bại.'
} });

// The renderer acknowledges every successful draw, including individual JPEG
// rectangles. Count at most one presentation per repaint in the shared report.
function createRemoteStatistics() {
    let since, total, count, retries, lastDraw, rtt, codec, encoder;
    let start, bytes, frames, rate, fps, presentation = null;
    const history = [];
    function resetSample() {
        if (presentation !== null) cancelAnimationFrame(presentation);
        presentation = null;
        start = performance.now(); bytes = frames = rate = fps = 0;
    }
    function reset() {
        resetSample(); since = start; total = count = retries = 0; history.length = 0;
    }
    reset();
    function rendered(value, first) {
        count++; lastDraw = performance.now(); codec = value === 'h264' ? 'H.264' : 'JPEG';
        if (first) start = lastDraw;
        if (document.hidden || presentation !== null) return;
        const id = presentation = requestAnimationFrame(() => {
            if (presentation !== id) return;
            presentation = null;
            if (!document.hidden) frames++;
        });
    }
    function sample(now) {
        const seconds = (now - start) / 1000;
        if (seconds <= 0) return;
        fps = Math.round(frames / seconds); rate = bytes * 8 / seconds / 1e6;
        if (history.length === 60) history.shift();
        history.push(rate);
        start = now; frames = bytes = 0;
    }
    function line() {
        return `${codec || '—'} · ${fps} FPS · ${rate.toFixed(2)} Mb/s · ${rtt ?? '—'} ms`;
    }
    function report() {
        const now = performance.now();
        const seconds = Math.floor((now - since) / 1000);
        return [desktopFrameReady ? line() : loading.textContent,
            `${desktopFrameReady ? canvas.width + '×' + canvas.height : '—'} · ${encoder || '—'} · ${remoteMiB(total)}`,
            `${remoteDuration(seconds)} · ${count} ${remoteText('frames')} · ${retries} ${remoteText('retries')}`,
            remoteText('Last frame') + ': ' + (desktopFrameReady ? Math.round((now-lastDraw)/1000) + ' s' : '—')].join('\n');
    }
    return {
        reset, resetSample, rendered, sample, line, report, history,
        received(size) { bytes += size; total += size; },
        format(value) { encoder = String(value || '').slice(0,32); },
        pong(ms) { rtt = Math.round(ms); },
        retry() { retries++; },
        closed() { resetSample(); codec = encoder = rtt = null; }
    };
}
function remoteDuration(seconds) {
    return [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
        .map(n => String(n).padStart(2, '0')).join(':');
}
function remoteMiB(bytes) { return (bytes / 1048576).toFixed(2) + ' MiB'; }

window.createRemoteTools = function () {
    'use strict';
    const id = name => document.getElementById(name);
    const tool = name => id('tool-' + name);
    const modal = id('remote-tools-modal'), launcher = id('remote-tools-btn');
    const monitors = id('setting-monitor'), wrapper = id('monitor-wrapper');
    const visible = () => modal.style.display === 'flex';
    const close = () => showRemoteTools(false);
    const notify = key => { tool('status').textContent = remoteText(key); };
    const on = (name, callback, event = 'click') => tool(name).addEventListener(event, async e => {
        try { await callback(e); }
        catch (error) { if (!leavingRemote) notify(error.message || 'Request failed.'); }
    });
    const post = data => ({ method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) });
    const current = () => monitors.options[monitors.selectedIndex];
    const target = (option = current()) => ({
        monitor: Number(option.dataset.monitorIdx),
        session_id: option.dataset.sessionId ? Number(option.dataset.sessionId) : null,
        source: option.dataset.source || null
    });
    const query = (option = current()) => new URLSearchParams({ ...target(option), source: option.dataset.source || '' });
    const button = (label, action) => {
        const b = document.createElement('button');
        b.type = 'button'; b.textContent = label; b.className = 'rdp-button rdp-secondary';
        b.addEventListener('click', action);
        return b;
    };
    for (const b of modal.querySelectorAll('button:not(.close-btn)')) {
        b.type = 'button'; b.classList.add('rdp-button', 'rdp-secondary');
    }
    for (const el of modal.querySelectorAll('button:not(.close-btn), label[for], label span:not([id]), h4, p, option[value="0"]')) {
        // Composite labels contain live values. Translating their textContent
        // would remove their children. syncCodecControls translates dynamic spans.
        if (!el.childElementCount && el.textContent && !el.dataset.i18n) el.dataset.i18n = el.textContent;
    }
    const nav = [...tool('nav').querySelectorAll('[data-panel]')];
    let panel = 'session', pauseMode = '', panelTimer, lastTarget;
    const ready = () => desktopFrameReady && !pauseMode && !leavingRemote && wsConn?.readyState === 1;
    const control = () => !!current() && remoteInputEnabled && !pauseMode && !leavingRemote;
    const stats = createRemoteStatistics(), hud = id('remote-hud');

    // Only preferences for rendering on this device are stored. No clipboard,
    // files, image data, permissions or power state goes into browser storage.
    const prefKey = 'winmng.remote.view.v1';
    const defaults = { speed: '100', volume: '100', sharp: false, contrast: false, large: false,
        follow: true, reverse: false, relaxed: navigator.maxTouchPoints > 0, hud: false, background: false, window: '0' };
    function preferences(values) {
        for (const [name, fallback] of Object.entries(defaults)) {
            const field = tool(name), value = values?.[name];
            if (typeof fallback === 'boolean') field.checked = typeof value === 'boolean' ? value : fallback;
            else if (name === 'window') field.value = ['0','1','2','4'].includes(value) ? value : fallback;
            else field.value = Number.isFinite(Number(value)) ? value : fallback;
        }
    }
    function applyView(save = true) {
        canvas.style.imageRendering = tool('sharp').checked ? 'pixelated' : 'auto';
        canvas.style.filter = tool('contrast').checked ? 'contrast(1.4)' : '';
        remoteCursor.style.scale = tool('large').checked ? '1.8' : '';
        remoteCursor.style.transformOrigin = 'top left';
        syncHud();
        applyDesktopVolume();
        if (save) {
            const values = {};
            for (const [name, fallback] of Object.entries(defaults)) {
                values[name] = typeof fallback === 'boolean' ? tool(name).checked : tool(name).value;
            }
            try { localStorage.setItem(prefKey, JSON.stringify(values)); } catch (_) {}
        }
    }
    function readView() {
        try {
            const obj = JSON.parse(localStorage.getItem(prefKey));
            if (obj && typeof obj === 'object' && !Array.isArray(obj)) return obj;
        } catch (_) {}
        return {};
    }
    function importHud() {
        const view = readView();
        if (typeof view.hud === 'boolean') return true;
        tool('hud').checked = true;
        // If storage is read-only, let the caller retain the original preference.
        try { localStorage.setItem(prefKey, JSON.stringify({ ...view, hud: true })); return true; }
        catch (_) { return false; }
    }
    preferences(readView());
    applyView(false);
    for (const name of Object.keys(defaults)) on(name, () => {
        applyView();
        if (name === 'window' && rdpRunning) return startWebSocketRDP(getCurrentCfg());
    }, 'change');
    on('volume', applyDesktopVolume, 'input');
    on('default-view', () => {
        for (const key of ['speed','sharp','contrast','large','follow','reverse','relaxed']) {
            tool(key)[typeof defaults[key] === 'boolean' ? 'checked' : 'value'] = defaults[key];
        }
        applyView(); setZoom(1);
    });
    function center(point) {
        const rect = monitorBox.getBoundingClientRect(), viewport = remoteViewport.getBoundingClientRect();
        remoteViewport.scrollLeft += rect.left + point.x * rect.width - viewport.left - remoteViewport.clientWidth / 2;
        remoteViewport.scrollTop += rect.top + point.y * rect.height - viewport.top - remoteUsableHeight() / 2;
    }
    for (const [name, zoom] of Object.entries({ fit: () => 1, native: () => 1 / fitScale,
        width: () => (remoteViewport.clientWidth - 8) / (canvas.width * fitScale),
        height: () => (remoteUsableHeight() - 8) / (canvas.height * fitScale) })) {
        on(name, () => { close(); setZoom(zoom()); center({x:0.5,y:0.5}); });
    }
    on('center', () => { close(); center({x:0.5,y:0.5}); });
    on('cursor', () => {
        close(); center(desktopTouch.position()); remoteCursor.style.visibility = 'visible';
        remoteCursor.animate?.([{ outline: '4px solid #ffcb33' }, { outline: '0px solid transparent' }], { duration: 600, iterations: 3 });
    });

    function syncHud() {
        hud.hidden = !tool('hud').checked || !ready() || document.hidden;
        hud.textContent = hud.hidden ? '' : stats.line();
    }
    function graph() {
        const history = stats.history;
        const chart = tool('history'), context = chart.getContext('2d');
        context.clearRect(0, 0, chart.width, chart.height);
        context.fillStyle = getComputedStyle(wrapper).getPropertyValue('--primary') || '#4385df';
        const peak = Math.max(.001, ...history);
        history.forEach((value, i) => {
            const h = Math.max(1, Math.round(43 * value / peak));
            context.fillRect((60 - history.length + i) * 8, 46 - h, 6, h);
        });
    }
    function streamStatus() {
        syncHud();
        if (visible() && panel === 'session') tool('report').textContent = stats.report();
    }
    function sample(now) {
        stats.sample(now);
        streamStatus();
        if (visible() && panel === 'session' && !document.hidden) graph();
    }
    async function copy(text) {
        if (!navigator.clipboard?.writeText) return notify('Clipboard sync needs HTTPS or localhost.');
        const version = liveVersion;
        await navigator.clipboard.writeText(text);
        if (version !== liveVersion) return;
        if (tool('live').checked) lastLocal = text;
        notify('Copied.');
    }
    on('reset', () => { stats.reset(); graph(); streamStatus(); });
    on('copy-report', () => copy(stats.report()));
    on('probe', async () => {
        const key = monitors.value;
        tool('probe').disabled = true;
        try {
            const result = await remoteJson('/api/rdp/capabilities' + (current() ? '?' + query() : ''));
            if (monitors.value !== key) return;
            tool('encoders').textContent = (result.codecs || []).map(c => `${c.codec} / ${c.encoder}`).join(' · ')
                + ' — ' + remoteText('GPU availability is checked when streaming starts.');
        } finally { tool('probe').disabled = false; }
    });
    on('refresh', () => {
        if (wsConn?.readyState === 1 && wsConn.canRefresh) wsConn.send(JSON.stringify({ type:'refresh' }));
        else startWebSocketRDP(getCurrentCfg());
        close();
    });
    on('reconnect', () => { desktopVideoFallback = ''; syncCodecControls(); close(); return refreshDisplays(tool('reconnect')); });

    let wakeLock, wakeVersion = 0;
    tool('awake').disabled = !navigator.wakeLock?.request;
    async function updateWakeLock() {
        const version = ++wakeVersion;
        if (wakeLock) { const old = wakeLock; wakeLock = null; await old.release().catch(() => {}); }
        if (version !== wakeVersion || !tool('awake').checked || leavingRemote || document.hidden || pauseMode) return;
        try {
            const lock = await navigator.wakeLock.request('screen');
            if (version !== wakeVersion) return lock.release().catch(() => {});
            wakeLock = lock;
            lock.addEventListener('release', () => {
                if (wakeLock !== lock) return;
                wakeLock = null;
                if (!document.hidden) tool('awake').checked = false;
            }, { once:true });
        } catch (_) {
            if (version === wakeVersion) { tool('awake').checked = false; notify('Screen wake lock unavailable.'); }
        }
    }
    on('awake', updateWakeLock, 'change');
    function suspend(mode) {
        if (pauseMode || leavingRemote) return;
        close(); pauseMode = mode;
        wrapper.dataset.paused = mode;
        id('remote-resume').textContent = remoteText(mode === 'private' ? 'Hidden on this device' : 'Paused') + ' · ' + remoteText('Resume');
        id('remote-resume').hidden = false;
        closeDesktopStream(); remoteKeyboard.close();
        startClipS2C(true); updateWakeLock();
        if (mode === 'private') ctx.clearRect(0, 0, canvas.width, canvas.height);
    }
    function resume() {
        if (!pauseMode || leavingRemote) return;
        pauseMode = ''; delete wrapper.dataset.paused; id('remote-resume').hidden = true;
        updateWakeLock(); scheduleRemoteLayout(); startWebSocketRDP(getCurrentCfg());
    }
    on('pause', () => suspend('manual')); on('privacy', () => suspend('private'));
    id('remote-resume').addEventListener('click', resume);

    const media = window.createRemoteMedia({ canvas, ready, notify, changed() {
        mediaState();
        // The floating window can close without a visibilitychange in this tab.
        if (document.hidden && tool('background').checked && !media.state().pip) suspend('background');
    } });
    function mediaState() {
        const s = media.state(), time = remoteDuration(s.elapsed);
        launcher.classList.toggle('attention', s.recording);
        tool('badge').textContent = s.recording ? (s.paused ? 'Ⅱ ' : '● ') + time : '';
        tool('record-info').textContent = s.recording ? time + ' · ' + remoteMiB(s.bytes) : '';
        tool('record').disabled = !ready() || !s.canRecord || s.recording;
        id('remote-save-recording').hidden = !s.recording;
        for (const name of ['save','discard','record-pause']) tool(name).disabled = !s.recording;
        tool('record-pause').textContent = remoteText(s.paused ? 'Resume' : 'Pause recording');
        tool('pip').disabled = !s.canPip || (!ready() && !s.pip);
        tool('pip').setAttribute('aria-pressed', String(s.pip));
        tool('pip').textContent = remoteText(s.pip ? 'Close preview' : 'Picture-in-Picture');
        tool('png').disabled = tool('jpeg').disabled = !ready();
        tool('image').disabled = !s.canCopy || !ready();
        tool('support').textContent = !ready() ? remoteText('Wait for a desktop frame.') : [
            !s.canRecord && !s.recording && 'Recording is unavailable in this browser.',
            !s.canCopy && 'Image copy requires a supported browser on HTTPS or localhost.',
            !s.canPip && 'Picture-in-Picture is unavailable in this browser.'
        ].filter(Boolean).map(remoteText).join(' ');
    }
    for (const format of ['png','jpeg']) on(format, () => media.snapshot(format));
    on('image', media.copyImage); on('pip', media.pip); on('record', media.record);
    on('record-pause', media.pause); on('save', media.stop);
    id('remote-save-recording').addEventListener('click', media.stop);
    on('discard', () => { if (confirm(remoteText('Discard this recording?'))) media.discard(); });

    // Snapshot grid: never reserve another permanent stream. Keep at most six
    // object URLs and issue one low-resolution request at a time.
    let page = 0, previewJob, previewTimer, previewBatch = [];
    const urls = new Set();
    const showingGrid = () => visible() && panel === 'screens' && !document.hidden && !leavingRemote;
    function stopPreviews(clear = true) {
        clearTimeout(previewTimer); previewJob?.abort(); previewJob = null;
        if (clear) {
            for (const url of urls) URL.revokeObjectURL(url);
            urls.clear(); previewBatch = []; tool('grid').replaceChildren();
        }
    }
    function choose(key) {
        if (![...monitors.options].some(opt => opt.value === key)) return;
        close(); monitors.value = key; updateRDPConfig('monitor');
    }
    async function previews(rebuild = true) {
        if (!showingGrid()) return stopPreviews();
        const options = [...monitors.options];
        page = Math.max(0, Math.min(page, Math.ceil(options.length / 6) - 1));
        const batch = options.slice(page*6, page*6+6);
        // Discovery can replace or reorder options while a poll is pending.
        // A tile's click handler, label and image must always name the same source.
        rebuild ||= batch.length !== previewBatch.length || batch.some((opt, i) => opt !== previewBatch[i]);
        stopPreviews(rebuild);
        previewBatch = batch;
        const task = previewJob = new AbortController();
        tool('pages').hidden = options.length <= 6;
        tool('prev-page').disabled = page === 0; tool('next-page').disabled = (page + 1) * 6 >= options.length;
        tool('cycle').hidden = options.length < 2;
        tool('preview-options').hidden = options.length === 0;
        const grid = tool('grid');
        grid.hidden = options.length === 0;
        if (!options.length) return;
        if (rebuild) for (const opt of batch) {
            const tile = button(opt.textContent, () => choose(opt.value));
            const image = document.createElement('img'); image.alt = ''; tile.prepend(image);
            tile.setAttribute('aria-current', String(opt.value === monitors.value)); grid.append(tile);
        }
        for (const [index, opt] of batch.entries()) {
            if (previewJob !== task) return;
            const image = grid.children[index]?.firstElementChild;
            if (!image) continue;
            const controller = new AbortController(), abort = () => controller.abort();
            const timeout = setTimeout(abort, 6000);
            task.signal.addEventListener('abort', abort, {once:true});
            try {
                const params = query(opt); params.set('scale','0.2'); params.set('quality','45'); params.set('resolution','auto');
                const response = await fetch('/api/rdp/screenshot?' + params, {signal:controller.signal, cache:'no-store', redirect:'error'});
                if (!response.ok || !response.headers.get('content-type')?.startsWith('image/jpeg')) throw new Error();
                const blob = await response.blob();
                if (previewJob !== task) return;
                if (blob.size > 4 * 1024 * 1024) throw new Error();
                if (urls.delete(image.src)) URL.revokeObjectURL(image.src);
                image.src = URL.createObjectURL(blob); urls.add(image.src); image.alt = '';
            } catch (_) {
                if (previewJob === task) {
                    if (urls.delete(image.src)) URL.revokeObjectURL(image.src);
                    image.removeAttribute('src'); image.alt = remoteText('Preview unavailable');
                }
            } finally { clearTimeout(timeout); task.signal.removeEventListener('abort', abort); }
        }
        if (previewJob === task && tool('preview-auto').checked) previewTimer = setTimeout(() => previews(false), 5000);
    }
    function displaysChanged() {
        permissions();
        if (showingGrid()) { page = Math.floor(monitors.selectedIndex / 6); previews(); }
    }
    on('rescan', () => refreshDisplays(tool('rescan')));
    monitors.addEventListener('change', () => {
        for (const [i, tile] of [...tool('grid').children].entries()) {
            tile.setAttribute('aria-current', String(previewBatch[i]?.value === monitors.value));
        }
        if (!previewBatch.includes(current())) displaysChanged();
    });
    on('preview-auto', () => previews(), 'change');
    for (const [name, step] of [['previous',-1],['next',1]]) {
        on(name, () => {
            const n = monitors.options.length;
            if (n) choose(monitors.options[(monitors.selectedIndex + step + n) % n].value);
        });
        on(step < 0 ? 'prev-page' : 'next-page', () => { page += step; return previews(); });
    }

    // Shortcut definitions are data, never executable commands. They travel
    // through the same ordered transport and permission checks as a keyboard.
    const shortcuts = [
        ['Copy','c','ctrlKey'], ['Paste','v','ctrlKey'], ['Cut','x','ctrlKey'], ['Select all','a','ctrlKey'],
        ['Undo','z','ctrlKey'], ['Redo','y','ctrlKey'], ['Find','f','ctrlKey'], ['Save','s','ctrlKey'],
        ['Alt + Tab','Tab','altKey'], ['Shift + Tab','Tab','shiftKey'], ['Ctrl + Tab','Tab','ctrlKey'],
        ['Ctrl + Shift + Esc','Escape','ctrlKey','shiftKey'], ['Super + D','d','metaKey'], ['Super + E','e','metaKey']
    ];
    for (const [label,key,...flags] of [...shortcuts, ...Array.from({length:12},(_,i) => ['F'+(i+1),'F'+(i+1)])]) {
        const b = button(label, () => {
            if (!control() || !ready()) return;
            sendAction('key', {key, ...Object.fromEntries(flags.map(name => [name, true]))}); close();
        });
        b.dataset.control = ''; b.dataset.i18n = label;
        tool(flags.length ? 'shortcuts' : 'keys').append(b);
    }
    window.WinMNGSettings?.translate(modal);
    on('send-text', () => {
        if (!control() || !ready()) return;
        const text = tool('type').value;
        if (!text || text.includes('\0') || new Blob([text]).size > 4096) return notify('Enter 1–4096 bytes of text.');
        sendAction('text', {text}); close();
    });

    let lastLocal, liveTimer, liveVersion = 0, liveBusy = false;
    function resetLive() {
        // The browser may leave a permission prompt pending indefinitely.
        // Detach its result from the next opt-in, focus or desktop.
        liveVersion++; clearTimeout(liveTimer); liveBusy = false; lastLocal = undefined;
    }
    function stopLive() {
        resetLive(); tool('live').checked = false;
    }
    async function liveTick() {
        if (liveBusy) return;
        clearTimeout(liveTimer);
        if (document.hidden || !document.hasFocus() || !tool('live').checked || !control() || !ready()) return;
        const version = liveVersion, key = monitors.value, before = lastLocal;
        liveBusy = true;
        liveTimer = setTimeout(() => {
            if (version === liveVersion) { stopLive(); notify('Allow clipboard access to sync text.'); }
        }, 5000);
        try {
            const text = await navigator.clipboard.readText();
            if (version !== liveVersion || document.hidden || !document.hasFocus() || !control() || !ready()
                || key !== monitors.value || lastLocal !== before || text === lastLocal) return;
            if (new Blob([text]).size > 4194304) { stopLive(); notify('Clipboard exceeds 4 MiB.'); return; }
            // Establish a baseline on opt-in. Never send pre-existing clipboard
            // contents or echo the last edit received from this desktop.
            if (lastLocal !== undefined) clipboardSync.write(text, true);
            lastLocal = text;
        } catch (_) {
            if (version === liveVersion) { stopLive(); notify('Allow clipboard access to sync text.'); }
        } finally {
            if (version === liveVersion) {
                clearTimeout(liveTimer); liveBusy = false;
                if (tool('live').checked && document.hasFocus() && !document.hidden) liveTimer = setTimeout(liveTick, 1000);
            }
        }
    }
    on('live', () => {
        if (tool('live').checked) { resetLive(); return liveTick(); }
        stopLive(); startClipS2C(true);
    }, 'change');
    window.addEventListener('focus', liveTick);
    window.addEventListener('blur', resetLive);
    for (const name of ['receive','paste']) on(name, onClipSettingChange, 'change');
    const textBox = tool('text');
    let edit = 0;
    function clearText() { edit++; textBox.value = ''; tool('type').value = ''; }
    on('text', () => { edit++; }, 'input');
    on('clear', clearText); on('copy', () => copy(textBox.value));
    async function readText(local) {
        const version = ++edit, key = monitors.value;
        const value = local ? { text: await navigator.clipboard.readText() } : await remoteJson('/api/clipboard?' + query(), {cache:'no-store'}, 5000);
        if (version !== edit || key !== monitors.value || !visible() || panel !== 'clipboard' || document.hidden) return;
        if (value.available === false || typeof value.text !== 'string') return notify('Clipboard unavailable for this desktop.');
        if (new Blob([value.text]).size > 4194304) return notify('Clipboard exceeds 4 MiB.');
        textBox.value = value.text;
    }
    on('local', () => readText(true)); on('fetch', () => readText(false));
    on('send', async () => {
        if (!control() || !ready()) return;
        const text = textBox.value;
        if (new Blob([text]).size > 4194304) return notify('Clipboard exceeds 4 MiB.');
        const version = edit, key = monitors.value;
        tool('send').disabled = true;
        try {
            await remoteJson('/api/clipboard', post({...target(),text}), 5000);
            if (version === edit && key === monitors.value) notify('Sent.');
        } finally { permissions(); }
    });

    const pickerLifetime = new AbortController();
    let transfer;
    if (tool('files')) {
        const picker = mode => window.WinMNGFiles.pick({mode, readOnly:true, path:tool('folder').textContent, signal:pickerLifetime.signal});
        on('folder-select', async () => {
            const dir = await picker('directory');
            if (dir && control() && ready()) { tool('folder').textContent = dir.path; permissions(); }
        });
        on('download', async () => {
            const file = await picker('file');
            if (!file || leavingRemote) return;
            const a = document.createElement('a'); a.download = file.name;
            a.href = '/api/files/download?' + new URLSearchParams({path:file.path});
            document.body.append(a); a.click(); a.remove();
        });
        on('upload', () => tool('file').click());
        on('abort', () => transfer?.abort());
        on('file', () => {
            const files = Array.from(tool('file').files), folder = tool('folder').textContent;
            tool('file').value = '';
            if (!files.length || transfer || !folder || !control() || !ready()) return;
            if (files.length > 128) return notify('Choose up to 128 files.');
            if (!confirm(`${remoteText('Replace matching files in this folder?')}\n${folder}\n${files.length} ${remoteText('files')}`)) return;
            const form = new FormData(); form.append('path', folder);
            for (const file of files) form.append('files', file);
            const xhr = new XMLHttpRequest(), progress = tool('progress'), status = tool('upload-status');
            xhr.open('POST','/api/files/upload'); xhr.timeout = 600000; xhr.responseType = 'json';
            xhr.upload.onprogress = e => { if (e.lengthComputable) progress.value = e.loaded / e.total; };
            xhr.onload = () => {
                const result = xhr.response;
                status.textContent = result?.error || (xhr.status === 200 && Array.isArray(result?.uploaded)
                    ? `${result.uploaded.length} / ${files.length} · ${remoteText('Uploaded')}` : remoteText('Upload failed.'));
            };
            xhr.onerror = xhr.ontimeout = () => { status.textContent = remoteText('Upload failed.'); };
            xhr.onabort = () => { status.textContent = remoteText('Upload cancelled.'); };
            xhr.onloadend = () => { transfer = null; progress.hidden = true; permissions(); };
            transfer = xhr; permissions(); progress.value = 0; progress.hidden = false; status.textContent = '';
            try { xhr.send(form); } catch (error) { xhr.onloadend(); throw error; }
        }, 'change');
    }

    let confirmation, powerBusy = false, deadline = 0;
    const powerButtons = [...modal.querySelectorAll('[data-power]')];
    function cancelConfirm() {
        confirmation = null; tool('confirm').hidden = true; tool('confirm-word').value = ''; tool('confirm-yes').disabled = true;
    }
    for (const b of powerButtons) b.addEventListener('click', () => {
        if (b.disabled || !control() || !ready()) return;
        cancelConfirm();
        const action = b.dataset.power;
        const session = ['lock','logoff'].includes(action);
        const sid = session ? target().session_id : null;
        confirmation = {action, key:monitors.value, sid};
        const scope = !session ? 'Whole machine' : sid === null ? 'Manager’s local login' : 'Interactive session';
        tool('prompt').textContent = `${b.textContent} · ${remoteText(scope)} ${sid ?? ''} · ${remoteText('Type to confirm')}: ${action}`;
        tool('confirm').hidden = false; tool('confirm-word').focus();
    });
    on('confirm-no', cancelConfirm);
    on('confirm-word', () => { tool('confirm-yes').disabled = confirmation?.action !== tool('confirm-word').value; }, 'input');
    on('confirm-yes', async () => {
        if (!confirmation || powerBusy || !control() || !ready() || remoteControls.allow_power !== true
            || confirmation.key !== monitors.value || tool('confirm-word').value !== confirmation.action) return;
        const payload = { action:confirmation.action, session_id:confirmation.sid, confirm:tool('confirm-word').value };
        powerBusy = true; cancelConfirm(); permissions();
        try {
            const result = await remoteJson('/api/rdp/power',post(payload),9000);
            if (['shutdown','reboot','cancel'].includes(payload.action)) deadline = performance.now() + result.delay_seconds * 1000;
            notify('Request accepted.'); tick();
        } finally { powerBusy = false; permissions(); }
    });

    function permissions() {
        const enabled = control();
        id('setting-audio').disabled = !ready();
        for (const b of modal.querySelectorAll('[data-control]')) b.disabled = !enabled || !ready();
        tool('live').disabled = !enabled || !ready() || !navigator.clipboard?.readText;
        tool('local').disabled = !navigator.clipboard?.readText;
        tool('copy').disabled = tool('copy-report').disabled = !navigator.clipboard?.writeText;
        tool('fetch').disabled = !current() || !ready();
        if (tool('files')) {
            tool('upload').disabled = !enabled || !ready() || !!transfer || !tool('folder').textContent;
            tool('folder-select').disabled = !enabled || !ready() || !!transfer;
            tool('abort').hidden = !transfer;
        }
        if (!enabled) { stopLive(); transfer?.abort(); cancelConfirm(); }
        for (const b of powerButtons) b.disabled = !enabled || !ready() || powerBusy || remoteControls.allow_power !== true;
        tool('power-hint').textContent = remoteText(remoteControls.allow_power !== true ? 'Enable remote_desktop.allow_power in config.json and restart the manager.'
            : !enabled ? 'View only' : target().session_id === null ? 'Lock and sign out target the manager’s local login.' : 'Interactive session');
        tool('current').textContent = current()?.textContent || remoteText('No displays found');
    }
    function tick() {
        if (!visible()) return;
        if (panel === 'session') tool('report').textContent = stats.report();
        if (panel === 'power') tool('schedule').textContent = deadline > performance.now()
            ? remoteText('Scheduled') + ' · ' + Math.ceil((deadline - performance.now())/1000) + ' s' : '';
    }
    function show(name) {
        stopPreviews(); cancelConfirm(); notify('');
        if (panel !== name) clearText();
        panel = name;
        tool('current').hidden = name === 'screens';
        for (const b of nav) {
            const selected = b.dataset.panel === panel;
            b.setAttribute('aria-pressed', String(selected)); b.setAttribute('aria-controls','tool-'+b.dataset.panel);
            tool(b.dataset.panel).hidden = !selected;
        }
        tool('body').scrollTop = 0;
        permissions(); mediaState(); tick();
        if (name === 'session') graph();
        if (name === 'screens') { page = Math.floor(monitors.selectedIndex / 6); previews(); }
        clearInterval(panelTimer);
        if (name === 'power') panelTimer = setInterval(tick, 1000);
    }
    for (const b of nav) b.addEventListener('click', () => show(b.dataset.panel));
    function dialog(open) {
        clearInterval(panelTimer);
        if (!open) { stopPreviews(); clearText(); cancelConfirm(); return; }
        cancelRemoteTouchGesture(); releaseNativePointer(); stopRemoteKeyRepeat(); resetRemoteModifiers();
        show(media.state().recording ? 'media' : panel);
    }
    launcher.addEventListener('click', () => showRemoteTools(true));
    on('close', close);
    modal.addEventListener('click', e => { if (e.target === modal) close(); });
    document.addEventListener('visibilitychange', () => {
        stats.resetSample(); streamStatus();
        if (document.hidden) {
            stopPreviews(); clearText(); cancelConfirm();
            resetLive();
            if (tool('background').checked && !media.state().pip) return suspend('background');
        } else if (pauseMode === 'background') return resume();
        else { if (showingGrid()) previews(); liveTick(); }
        updateWakeLock();
    });
    function shutdown() {
        dialog(false); stopLive(); pickerLifetime.abort(); transfer?.abort();
        tool('awake').checked = false; updateWakeLock();
    }
    window.WinMNGSettings?.subscribe(() => {
        syncCodecControls();
        if (visible()) { permissions(); mediaState(); tick(); }
    });
    function closed() {
        stats.closed(); streamStatus();
        media.disconnect(); clearText();
        if (lastTarget !== monitors.value) {
            lastTarget = monitors.value; tool('encoders').textContent = '';
        }
        const wasLive = tool('live').checked;
        stopLive();
        if (wasLive) startClipS2C(true);
        cancelConfirm(); permissions(); mediaState();
    }
    return {
        dialog, closed, shutdown, permissions, sample, streamStatus, importHud, displaysChanged,
        get suspended() { return !!pauseMode; }, get frameWindow() { return Number(tool('window').value); },
        get speed() { return Number(tool('speed').value) / 100; }, get follow() { return tool('follow').checked; },
        get relaxedTap() { return tool('relaxed').checked; },
        get reverseScroll() { return tool('reverse').checked; }, get live() { return tool('live').checked; },
        clipboardReceived(text) { if (tool('live').checked) lastLocal = text; },
        retry() { stats.retry(); closed(); }, received: stats.received, format: stats.format, pong: stats.pong,
        rendered(value, first) {
            stats.rendered(value, first);
            if (first) { streamStatus(); mediaState(); permissions(); }
        }
    };
};
