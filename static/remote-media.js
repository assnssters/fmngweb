(function () {
    'use strict';

    const MAX_MS = 10 * 60 * 1000;
    const MAX_BYTES = 128 * 1024 * 1024;
    // Leave room for the recorder's final dataavailable event and container metadata.
    const STOP_BYTES = MAX_BYTES - 2 * 1024 * 1024;
    const FORMATS = ['video/webm;codecs=vp8', 'video/webm;codecs=vp9', 'video/webm', 'video/mp4'];
    // Resolve relative to this script so a relay's /winmng/.../web/ prefix survives.
    const mediaUrl = document.currentScript?.src;

    window.createRemoteMedia = function ({ canvas, ready, notify = () => {}, changed = () => {} }) {
        const Recorder = window.MediaRecorder;
        const mimeType = Recorder?.isTypeSupported ? FORMATS.find(type => Recorder.isTypeSupported(type)) : '';
        const capture = typeof canvas.captureStream === 'function';
        const canRecord = capture && typeof Recorder === 'function' && mimeType !== undefined;
        const video = window.HTMLVideoElement?.prototype;
        const standardPip = document.pictureInPictureEnabled === true &&
            typeof video?.requestPictureInPicture === 'function' && typeof document.exitPictureInPicture === 'function';
        const canPip = capture && (standardPip || (document.pictureInPictureEnabled === undefined &&
            typeof video?.webkitSetPresentationMode === 'function'));
        const canCopy = window.isSecureContext !== false && typeof canvas.toBlob === 'function' &&
            typeof navigator.clipboard?.write === 'function' && typeof window.ClipboardItem === 'function' &&
            window.ClipboardItem.supports?.('image/png') !== false;
        let disposed = false, imageJob = null, session = null, preview = null;
        const downloads = new Map();

        function elapsed(s) {
            return s.duration + (s.paused ? 0 : performance.now() - s.started);
        }
        function state() {
            const recording = !!session && !session.stopping;
            return {
                recording, paused: recording && session.paused,
                elapsed: recording ? Math.floor(Math.min(MAX_MS, elapsed(session)) / 1000) : 0,
                bytes: recording ? session.bytes : 0, pip: !!preview?.active,
                canRecord: !disposed && canRecord && !session?.stopping,
                canPip: !disposed && canPip, canCopy: !disposed && canCopy
            };
        }
        function available() {
            if (disposed || document.hidden) return false;
            if (canvas.width && canvas.height && ready()) return true;
            notify('Wait for a desktop frame.');
            return false;
        }

        function revoke(url) {
            clearTimeout(downloads.get(url));
            downloads.delete(url);
            URL.revokeObjectURL(url);
        }
        function download(blob, extension) {
            // Keep URLs alive briefly for mobile downloads, with a bound even on repeated taps.
            if (downloads.size >= 2) revoke(downloads.keys().next().value);
            const link = document.createElement('a');
            const url = URL.createObjectURL(blob);
            downloads.set(url, setTimeout(() => revoke(url), 30000));
            try {
                link.href = url;
                link.download = `Remote-Desktop-${new Date().toISOString().replace(/[:.]/g, '-')}.${extension}`;
                link.hidden = true;
                document.body.append(link);
                link.click();
            } catch (error) {
                revoke(url);
                throw error;
            } finally { link.remove(); }
        }
        function cancelImage() {
            imageJob?.cancel();
            imageJob = null;
        }
        async function encodeImage(job, type) {
            // Main-thread canvas.toBlob can wait several seconds for idle time
            // while a desktop is repainting. Transfer just the tapped frame to
            // a short-lived worker; the live display remains on the page.
            if (mediaUrl && window.Worker && window.createImageBitmap && window.OffscreenCanvas?.prototype.convertToBlob) {
                let frame, worker;
                try {
                    frame = await window.createImageBitmap(canvas);
                    if (job !== imageJob) return;
                    worker = new window.Worker(new window.URL('remote-snapshot.js', mediaUrl));
                    const blob = await new Promise(resolve => {
                        worker.onmessage = event => resolve(event.data);
                        worker.onmessageerror = job.stopEncoder = () => resolve(null);
                        worker.onerror = event => { event.preventDefault(); resolve(null); };
                        worker.postMessage({ frame, type }, [frame]);
                    });
                    if (blob?.size && blob.type === type) return blob;
                } catch (_) { /* Blocked workers and incomplete canvas APIs use the compatibility path. */ }
                finally {
                    job.stopEncoder = null;
                    worker?.terminate();
                    frame?.close();
                }
            }
            if (job !== imageJob) throw new Error('Image request cancelled');
            return new Promise((resolve, reject) => {
                canvas.toBlob(blob => {
                    if (job === imageJob && blob?.size) resolve(blob);
                    else reject(new Error('Image unavailable'));
                }, type, 0.94);
            });
        }
        async function image(format, copy) {
            if (imageJob || !available()) return;
            if (copy && !canCopy) return notify('Image copy requires a supported browser on HTTPS or localhost.');
            // Neither toBlob nor the clipboard permission prompt accepts an
            // AbortSignal. Bound both waits and detach work from old desktops.
            const job = imageJob = {};
            const cancelled = new Promise((_, reject) => {
                job.cancel = () => reject(new Error('Image request cancelled'));
            });
            const timer = setTimeout(job.cancel, 10000);
            const encoded = Promise.race([cancelled, encodeImage(job, format === 'jpeg' ? 'image/jpeg' : 'image/png')]);
            try {
                if (copy) {
                    // Safari requires write() inside the tap, before toBlob's asynchronous callback.
                    encoded.catch(() => {}); // Permission can be denied before the item is read.
                    let item;
                    try { item = new window.ClipboardItem({ 'image/png': encoded }); }
                    catch (error) {
                        if (error.name !== 'TypeError') throw error;
                        // Older browsers accept only an already encoded Blob.
                        const blob = await encoded;
                        if (job !== imageJob) return;
                        item = new window.ClipboardItem({ 'image/png': blob });
                    }
                    await Promise.race([cancelled, Promise.all([encoded, navigator.clipboard.write([item])])]);
                    if (job === imageJob) notify('Image copied.');
                } else {
                    const blob = await encoded;
                    if (job === imageJob) download(blob, blob.type === 'image/jpeg' ? 'jpg' : 'png');
                }
            } catch (_) {
                if (job === imageJob) notify(copy ? 'Could not copy the image. Allow clipboard access and try again.'
                    : 'Could not download the screenshot.');
            } finally {
                clearTimeout(timer);
                if (job === imageJob) imageJob = null;
                job.stopEncoder?.();
            }
        }

        function openStream(owner, onError) {
            owner.stream = canvas.captureStream(30);
            owner.track = owner.stream.getVideoTracks()[0];
            owner.track.onended = onError;
        }
        function closeStream(owner) {
            if (!owner.stream) return;
            for (const track of owner.stream.getTracks()) {
                track.onended = null;
                track.stop();
            }
            owner.stream = null;
        }
        function requestFrame(owner) {
            // A stationary desktop may never repaint. requestFrame alone waits for a new paint.
            owner.track.requestFrame?.();
            const ctx = canvas.getContext('2d');
            ctx.save();
            try {
                ctx.resetTransform?.();
                ctx.globalCompositeOperation = 'source-over';
                ctx.fillStyle = 'transparent';
                ctx.fillRect(0, 0, 1, 1);
            } finally { ctx.restore(); }
        }

        function release(s, message) {
            if (!s || s !== session) return;
            session = null;
            clearTimeout(s.timer);
            const recorder = s.recorder;
            if (recorder) {
                recorder.onstop = recorder.onerror = recorder.ondataavailable = null;
                if (recorder.state !== 'inactive') {
                    try { recorder.stop(); } catch (_) { /* The tracks are stopped below. */ }
                }
            }
            closeStream(s);
            s.chunks.length = 0;
            s.resolve?.();
            if (!disposed) changed();
            if (message && !disposed) notify(message);
        }
        function failed(s) { release(s, 'Could not record the desktop.'); }
        function finish(limit = false) {
            const s = session;
            if (!s || s.stopping) return s?.done;
            s.stopping = true;
            s.limit = limit;
            s.done = new Promise(resolve => { s.resolve = resolve; });
            clearTimeout(s.timer);
            s.timer = setTimeout(() => failed(s), 8000);
            try { s.recorder.stop(); } catch (_) { failed(s); }
            // Stop capture immediately, but keep handlers until the final chunk and stop event.
            closeStream(s);
            if (session === s) changed();
            return s.done;
        }
        function saveRecording(s) {
            if (session !== s) return;
            if (!s.stopping || !s.bytes) return failed(s);
            try {
                const type = s.chunks[0].type || s.recorder.mimeType || mimeType || 'video/webm';
                download(new Blob(s.chunks, { type }), type.startsWith('video/mp4') ? 'mp4' : 'webm');
            } catch (_) { return release(s, 'Could not download the recording.'); }
            release(s, s.limit ? 'Recording stopped at the time or size limit.' : '');
        }
        function tick(s) {
            if (session !== s || s.stopping || s.paused) return;
            const remaining = MAX_MS - elapsed(s);
            if (remaining <= 0) return finish(true);
            try {
                if (document.hidden || !ready()) return pause(true);
                requestFrame(s);
            } catch (_) { return failed(s); }
            s.timer = setTimeout(() => tick(s), Math.min(1000, remaining));
            changed();
        }
        function record() {
            if (session || !available()) return;
            if (!canRecord) return notify('Recording is unavailable in this browser.');
            const s = session = { started: performance.now(), duration: 0, paused: false, chunks: [], bytes: 0 };
            try {
                openStream(s, () => failed(s));
                const options = { videoBitsPerSecond: 2000000 };
                if (mimeType) options.mimeType = mimeType;
                const recorder = s.recorder = new Recorder(s.stream, options);
                recorder.onerror = () => failed(s);
                recorder.onstop = () => saveRecording(s);
                recorder.ondataavailable = ({ data }) => {
                    if (session !== s || !data?.size) return;
                    if (data.size > MAX_BYTES - s.bytes) {
                        return release(s, 'Recording exceeded 128 MiB and was discarded.');
                    }
                    s.chunks.push(data);
                    s.bytes += data.size;
                    if (!s.stopping && s.bytes >= STOP_BYTES) finish(true);
                    else if (!s.stopping) changed();
                };
                recorder.start(1000);
            } catch (_) { return failed(s); }
            tick(s);
        }
        function pause(automatic = false) {
            const s = session;
            if (!s || s.stopping) return;
            try {
                if (s.paused) {
                    if (automatic || !available()) return;
                    s.track.enabled = true;
                    s.recorder.resume();
                    s.started = performance.now();
                    s.paused = false;
                    tick(s);
                } else {
                    s.recorder.pause();
                    s.duration = elapsed(s);
                    s.paused = true;
                    s.track.enabled = false;
                    clearTimeout(s.timer);
                    changed();
                    if (automatic) notify('Recording paused. Resume when the desktop is visible.');
                }
            } catch (_) { failed(s); }
        }
        function visibilityChanged() {
            if (document.hidden) pause(true);
        }

        async function exitOwned(player) {
            try {
                if (document.pictureInPictureElement === player) await document.exitPictureInPicture();
                else if (player.webkitPresentationMode === 'picture-in-picture') player.webkitSetPresentationMode('inline');
            } catch (_) { /* The browser may already be closing the player. */ }
        }
        function closePreview(p, error = false) {
            if (!p || p !== preview) return;
            preview = null;
            clearTimeout(p.timer);
            const player = p.player;
            player.onleavepictureinpicture = player.onerror = player.onended = null;
            player.removeEventListener('webkitpresentationmodechanged', p.modeChanged);
            const exiting = exitOwned(player);
            closeStream(p);
            player.pause();
            player.srcObject = null;
            player.remove();
            if (!disposed) changed();
            if (error && !disposed) notify('Could not open Picture-in-Picture.');
            return exiting;
        }
        async function pip() {
            if (preview) return closePreview(preview);
            if (!available()) return;
            if (!canPip) return notify('Picture-in-Picture is unavailable in this browser.');
            const player = document.createElement('video');
            const p = preview = { player, active: false };
            p.modeChanged = () => {
                if (player.webkitPresentationMode !== 'picture-in-picture') closePreview(p);
            };
            const fail = () => closePreview(p, true);
            p.timer = setTimeout(fail, 5000);
            try {
                openStream(p, fail);
                player.muted = player.playsInline = player.disableRemotePlayback = true;
                player.tabIndex = -1;
                player.setAttribute('aria-hidden', 'true');
                player.style.cssText = 'position:fixed;top:0;left:0;width:1px;height:1px;opacity:0;pointer-events:none';
                player.onleavepictureinpicture = () => closePreview(p);
                player.onerror = player.onended = fail;
                if (!standardPip) player.addEventListener('webkitpresentationmodechanged', p.modeChanged);
                document.body.append(player);
                player.srcObject = p.stream;
                requestFrame(p);
                await player.play();
                if (preview !== p) return;
                if (document.hidden || !ready()) return closePreview(p);
                if (standardPip) await player.requestPictureInPicture();
                else player.webkitSetPresentationMode('picture-in-picture');
                if (preview !== p) return exitOwned(player);
                clearTimeout(p.timer);
                p.active = true;
                changed();
            } catch (_) { return fail(); }
        }

        function disconnect() {
            cancelImage();
            pause(true);
            closePreview(preview);
        }
        function clear() {
            cancelImage();
            release(session);
            closePreview(preview);
            for (const url of downloads.keys()) revoke(url);
        }
        function pageHide(event) {
            if (event.persisted) clear(); // A back/forward cache restore can reuse this controller.
            else dispose();
        }
        function dispose() {
            if (disposed) return;
            disposed = true;
            document.removeEventListener('visibilitychange', visibilityChanged);
            window.removeEventListener('pagehide', pageHide);
            clear();
            changed();
        }
        document.addEventListener('visibilitychange', visibilityChanged);
        window.addEventListener('pagehide', pageHide);
        return {
            snapshot: format => image(format, false), copyImage: () => image('png', true),
            record, pause: () => pause(), stop: () => finish(), discard: () => release(session),
            pip, disconnect, dispose, state
        };
    };
})();
