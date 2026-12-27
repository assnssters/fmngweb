// One local screen capture per worker. Never take ownership of the live canvas.
'use strict';
self.onmessage = async ({ data: { frame, type } }) => {
    try {
        const canvas = new OffscreenCanvas(frame.width, frame.height);
        const renderer = canvas.getContext('bitmaprenderer');
        if (renderer) renderer.transferFromImageBitmap(frame);
        else canvas.getContext('2d').drawImage(frame, 0, 0);
        self.postMessage(await canvas.convertToBlob({ type, quality: 0.94 }));
    } catch (_) {
        self.postMessage(null);
    } finally { frame.close(); }
};
