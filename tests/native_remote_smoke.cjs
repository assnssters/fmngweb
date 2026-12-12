// Linux runtime smoke against an isolated X server. Requires Xvfb, ffmpeg,
// xmessage, ss, and a C compiler with Xlib headers; never controls the user's X server.
// node tests/native_remote_smoke.cjs ./target/release/winmng
// NATIVE_REMOTE_RELAY=1 repeats the same native checks through an outbound tunnel.
// NATIVE_REMOTE_CODECS_ONLY=1 runs only negotiated encoder/preset/decoder checks.
// NATIVE_REMOTE_RESIZE=1 tests live even/odd/even capture using a fake grim source.
// NATIVE_REMOTE_WEBCODECS=1 also decodes captured frames in real Chromium.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let last;
    while (Date.now() < deadline) {
        try { const value = await check(); if (value) return value; }
        catch (error) { last = error; }
        await pause(25);
    }
    throw new Error(`Timed out: ${label}${last ? ` (${last.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'process shutdown', 5000)
        .catch(() => child.kill('SIGKILL'));
}
async function run(program, args, options = {}) {
    const child = spawn(program, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
    let output = '';
    child.stdout.on('data', bytes => { output += bytes; });
    child.stderr.on('data', bytes => { output += bytes; });
    let timer;
    const result = await Promise.race([
        once(child, 'exit'),
        new Promise((_, reject) => { timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error(`${program} timed out`)); }, 20000); })
    ]).finally(() => clearTimeout(timer));
    assert.equal(result[0], 0, `${program}: ${output}`);
    return output;
}

// A tiny independent Xlib client validates the actual protocol/events rather
// than trusting a clipboard cache or reimplementing WinMNG's X11 client.
const fixtureSource = String.raw`
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <X11/Xutil.h>
#include <locale.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <unistd.h>

static void hex(const unsigned char *s, unsigned long n) {
    for (unsigned long i=0; i<n; ++i) printf("%02x", s[i]);
}
int main(void) {
    setlocale(LC_ALL, ""); XSetLocaleModifiers("");
    setvbuf(stdout, NULL, _IOLBF, 0); setvbuf(stdin, NULL, _IONBF, 0);
    Display *d=XOpenDisplay(NULL); if (!d) return 2;
    Window root=DefaultRootWindow(d);
    Window w=XCreateSimpleWindow(d,root,0,0,640,480,0,0,0x336699);
    XSelectInput(d,w,KeyPressMask|KeyReleaseMask|ButtonPressMask|ButtonReleaseMask|PointerMotionMask|StructureNotifyMask|PropertyChangeMask);
    XStoreName(d,w,"WinMNG isolated native smoke");
    XMapRaised(d,w); XSetInputFocus(d,w,RevertToParent,CurrentTime);
    XIM im=XOpenIM(d,NULL,NULL,NULL);
    XIC ic=im ? XCreateIC(im,XNInputStyle,XIMPreeditNothing|XIMStatusNothing,XNClientWindow,w,XNFocusWindow,w,NULL) : NULL;
    if (ic) XSetICFocus(ic);
    Atom clip=XInternAtom(d,"CLIPBOARD",False), utf8=XInternAtom(d,"UTF8_STRING",False);
    Atom targets=XInternAtom(d,"TARGETS",False), prop=XInternAtom(d,"WINMNG_TEST_CLIP",False), incr=XInternAtom(d,"INCR",False);
    static unsigned char owned[262144], read_bytes[4*1024*1024];
    unsigned long owned_len=0, read_len=0, out_offset=0;
    Window out_window=None; Atom out_property=None, out_target=None; int reading=0;
    XFlush(d); puts("{\"kind\":\"ready\"}");
    for (;;) {
        while (XPending(d)) {
            XEvent e; XNextEvent(d,&e);
            if (e.type==MappingNotify) {
                XRefreshKeyboardMapping(&e.xmapping);
            } else if (e.type==KeyPress) {
                char buf[128]; KeySym sym=0; Status status=0;
                int n=ic ? Xutf8LookupString(ic,&e.xkey,buf,sizeof(buf),&sym,&status) : XLookupString(&e.xkey,buf,sizeof(buf),&sym,NULL);
                printf("{\"kind\":\"key\",\"keysym\":%lu,\"hex\":\"",sym);
                if (n>0 && n<=(int)sizeof(buf)) hex((unsigned char*)buf,n);
                puts("\"}");
            } else if (e.type==ButtonPress || e.type==ButtonRelease) {
                printf("{\"kind\":\"button\",\"down\":%s,\"button\":%u,\"x\":%d,\"y\":%d}\n",e.type==ButtonPress?"true":"false",e.xbutton.button,e.xbutton.x,e.xbutton.y);
            } else if (e.type==MotionNotify) {
                printf("{\"kind\":\"motion\",\"x\":%d,\"y\":%d}\n",e.xmotion.x,e.xmotion.y);
            } else if (e.type==SelectionRequest) {
                XSelectionRequestEvent *r=&e.xselectionrequest;
                XEvent reply; memset(&reply,0,sizeof(reply));
                reply.xselection.type=SelectionNotify; reply.xselection.display=d;
                reply.xselection.requestor=r->requestor; reply.xselection.selection=r->selection;
                reply.xselection.target=r->target; reply.xselection.time=r->time;
                Atom p=r->property==None ? r->target : r->property;
                if (r->target==targets) {
                    Atom types[]={targets,utf8,XA_STRING};
                    XChangeProperty(d,r->requestor,p,XA_ATOM,32,PropModeReplace,(unsigned char*)types,3);
                    reply.xselection.property=p;
                } else if (r->target==utf8 || r->target==XA_STRING) {
                    if (owned_len>65536) {
                        out_window=r->requestor; out_property=p; out_target=r->target; out_offset=0;
                        XSelectInput(d,out_window,PropertyChangeMask);
                        XChangeProperty(d,out_window,p,incr,32,PropModeReplace,(unsigned char*)&owned_len,1);
                    } else XChangeProperty(d,r->requestor,p,r->target,8,PropModeReplace,owned,(int)owned_len);
                    reply.xselection.property=p;
                } else reply.xselection.property=None;
                XSendEvent(d,r->requestor,False,0,&reply); XFlush(d);
            } else if (e.type==SelectionNotify) {
                if (e.xselection.property==None) puts("{\"kind\":\"read\",\"missing\":true}");
                else {
                    Atom type; int format; unsigned long n,remaining; unsigned char *bytes=NULL;
                    XGetWindowProperty(d,w,prop,0,1024*1024,True,AnyPropertyType,&type,&format,&n,&remaining,&bytes);
                    if (type==incr) reading=1;
                    else {
                        printf("{\"kind\":\"read\",\"hex\":\"");
                        if (bytes && format==8) hex(bytes,n);
                        puts("\"}");
                    }
                    if(bytes) XFree(bytes); XFlush(d);
                }
            } else if (e.type==PropertyNotify) {
                if (e.xproperty.window==w && e.xproperty.atom==prop && e.xproperty.state==PropertyNewValue && reading) {
                    Atom type; int format; unsigned long n,remaining; unsigned char *bytes=NULL;
                    XGetWindowProperty(d,w,prop,0,1024*1024,True,AnyPropertyType,&type,&format,&n,&remaining,&bytes);
                    if (format==8 && n) {
                        if(read_len+n>sizeof(read_bytes)) return 4;
                        memcpy(read_bytes+read_len,bytes,n); read_len+=n;
                    } else if(format==8) {
                        printf("{\"kind\":\"read\",\"hex\":\""); hex(read_bytes,read_len); puts("\"}"); reading=0;
                    }
                    if(bytes) XFree(bytes); XFlush(d);
                }
                if (e.xproperty.window==out_window && e.xproperty.atom==out_property && e.xproperty.state==PropertyDelete) {
                    unsigned long n=owned_len-out_offset; if(n>16384) n=16384;
                    XChangeProperty(d,out_window,out_property,out_target,8,PropModeReplace,owned+out_offset,(int)n);
                    out_offset+=n; if(!n) out_window=None; XFlush(d);
                }
            }
        }
        fd_set fds; FD_ZERO(&fds); FD_SET(ConnectionNumber(d),&fds); FD_SET(0,&fds);
        int maximum=ConnectionNumber(d)>0 ? ConnectionNumber(d) : 0;
        if (select(maximum+1,&fds,NULL,NULL,NULL)<0) return 3;
        if (FD_ISSET(0,&fds)) {
            char line[524320]; if (!fgets(line,sizeof(line),stdin)) break;
            if (!strncmp(line,"OWN ",4)) {
                owned_len=0;
                for (char *p=line+4; p[0] && p[1] && p[0]!='\n' && owned_len<sizeof(owned); p+=2) {
                    unsigned int b; if(sscanf(p,"%2x",&b)!=1) break; owned[owned_len++]=(unsigned char)b;
                }
                XSetSelectionOwner(d,clip,w,CurrentTime); XSync(d,False); puts("{\"kind\":\"owned\"}");
            } else if (!strncmp(line,"READ",4)) {
                reading=0; read_len=0;
                XConvertSelection(d,clip,utf8,prop,w,CurrentTime); XFlush(d);
            } else if (!strncmp(line,"FOCUS",5)) {
                XRaiseWindow(d,w); XSetInputFocus(d,w,RevertToParent,CurrentTime); XFlush(d);
            } else if (!strncmp(line,"PAINT ",6)) {
                unsigned long color=strtoul(line+6,NULL,16);
                XSetWindowBackground(d,w,color); XClearWindow(d,w); XSync(d,False);
                printf("{\"kind\":\"painted\",\"color\":%lu}\n",color);
            } else if (!strncmp(line,"NOISE ",6)) {
                unsigned int seed=(unsigned int)strtoul(line+6,NULL,10);
                char *pixels=calloc(640*480,4); if(!pixels) return 5;
                XImage *image=XCreateImage(d,DefaultVisual(d,DefaultScreen(d)),DefaultDepth(d,DefaultScreen(d)),ZPixmap,0,pixels,640,480,32,0);
                if(!image) { free(pixels); return 6; }
                for(int y=0;y<480;++y) for(int x=0;x<640;++x) {
                    seed^=seed<<13; seed^=seed>>17; seed^=seed<<5;
                    XPutPixel(image,x,y,seed&0xffffff);
                }
                XPutImage(d,w,DefaultGC(d,DefaultScreen(d)),image,0,0,0,0,640,480);
                XDestroyImage(image); XSync(d,False); puts("{\"kind\":\"noise\"}");
            } else if (!strncmp(line,"QUIT",4)) break;
        }
    }
    if (ic) XDestroyIC(ic); if(im) XCloseIM(im); XCloseDisplay(d); return 0;
}
`;

// Cookie-bearing WebSocket without third-party JS dependencies.
async function desktopSocket(base, cookie, config, endpoint = '/ws/rdp') {
    const url = new URL(base);
    const socketPath = url.pathname.includes('/winmng/')
        ? url.pathname.replace(/\/web\/?$/, '/wsp' + endpoint) : endpoint;
    const socket = net.connect(Number(url.port), url.hostname);
    await once(socket, 'connect');
    const key = crypto.randomBytes(16).toString('base64');
    let buffer = Buffer.alloc(0), upgraded = false;
    const messages = [], errors = [];
    socket.on('error', error => errors.push(error));
    function send(opcode, payload) {
        payload = Buffer.isBuffer(payload) ? payload : Buffer.from(payload);
        const mask = crypto.randomBytes(4);
        const header = Buffer.alloc(payload.length < 126 ? 6 : 8);
        header[0] = 0x80 | opcode;
        if (payload.length < 126) { header[1] = 0x80 | payload.length; mask.copy(header, 2); }
        else { header[1] = 0x80 | 126; header.writeUInt16BE(payload.length, 2); mask.copy(header, 4); }
        const encoded = Buffer.from(payload);
        for (let i = 0; i < encoded.length; i++) encoded[i] ^= mask[i % 4];
        socket.write(Buffer.concat([header, encoded]));
    }
    socket.on('data', bytes => {
        buffer = Buffer.concat([buffer, bytes]);
        if (!upgraded) {
            const end = buffer.indexOf('\r\n\r\n');
            if (end < 0) return;
            const headers = buffer.subarray(0, end).toString();
            if (!/^HTTP\/1\.1 101\b/.test(headers)) { errors.push(new Error(headers)); socket.destroy(); return; }
            const expected = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
            if (!headers.toLowerCase().includes('sec-websocket-accept: ' + expected.toLowerCase())) errors.push(new Error('Invalid WebSocket handshake'));
            buffer = buffer.subarray(end + 4); upgraded = true;
        }
        while (buffer.length >= 2) {
            const opcode = buffer[0] & 15, masked = !!(buffer[1] & 128);
            let length = buffer[1] & 127, offset = 2;
            if (length === 126) { if (buffer.length < 4) return; length = buffer.readUInt16BE(2); offset = 4; }
            if (length === 127) { if (buffer.length < 10) return; length = Number(buffer.readBigUInt64BE(2)); offset = 10; }
            if (length > 32 * 1024 * 1024) { errors.push(new Error('Oversized frame')); socket.destroy(); return; }
            if (masked) offset += 4;
            if (buffer.length < offset + length) return;
            const payload = buffer.subarray(offset, offset + length);
            buffer = buffer.subarray(offset + length);
            if (opcode === 9) send(10, payload);
            else messages.push({ opcode, payload: Buffer.from(payload) });
        }
    });
    socket.write(`GET ${socketPath} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\nCookie: ${cookie}\r\n\r\n`);
    await until(() => { if (errors.length) throw errors[0]; return upgraded; }, 'desktop socket upgrade');
    send(1, JSON.stringify(config));
    return { socket, messages, errors, send: value => send(1, JSON.stringify(value)) };
}

async function frameColor(packet) {
    const decoder = spawn('ffmpeg', ['-hide_banner', '-loglevel', 'error', '-threads', '1', '-filter_threads', '1',
        '-i', 'pipe:0', '-vf', 'scale=1:1', '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1'],
        { stdio: ['pipe', 'pipe', 'pipe'] });
    const bytes = [], errors = [];
    decoder.stdout.on('data', chunk => bytes.push(chunk));
    decoder.stderr.on('data', chunk => errors.push(chunk));
    decoder.stdin.on('error', () => {});
    const timer = setTimeout(() => decoder.kill('SIGKILL'), 5000);
    decoder.stdin.end(packet.subarray(16));
    const [code] = await once(decoder, 'exit').finally(() => clearTimeout(timer));
    assert.equal(code, 0, Buffer.concat(errors).toString());
    const rgb = Buffer.concat(bytes);
    assert.equal(rgb.length, 3);
    return [...rgb];
}

function videoFrames(viewer) {
    let format;
    const frames = [];
    for (const message of viewer.messages) {
        if (message.opcode === 1) {
            const value = JSON.parse(message.payload.toString());
            if (value.error) throw new Error(value.error);
            if (value.type === 'desktop_format') format = value;
        } else if (message.opcode === 2) {
            assert.ok(format, 'video payload follows its format metadata');
            frames.push({ format, packet: message.payload });
        }
    }
    return frames;
}

async function decodedVideoColors(codec, frames) {
    const chunks = [];
    if (codec === 'av1') {
        // WebCodecs receives bare AV1 temporal units; reconstruct the standard
        // IVF envelope for the independent FFmpeg decoder.
        const header = Buffer.alloc(32);
        header.write('DKIF'); header.writeUInt16LE(32, 6); header.write('AV01', 8);
        header.writeUInt16LE(frames[0].packet.readUInt32LE(8), 12);
        header.writeUInt16LE(frames[0].packet.readUInt32LE(12), 14);
        header.writeUInt32LE(10, 16); header.writeUInt32LE(1, 20);
        header.writeUInt32LE(frames.length, 24); chunks.push(header);
        for (const [index, frame] of frames.entries()) {
            const data = frame.packet.subarray(16), frameHeader = Buffer.alloc(12);
            frameHeader.writeUInt32LE(data.length); frameHeader.writeBigUInt64LE(BigInt(index), 4);
            chunks.push(frameHeader, data);
        }
    } else {
        for (const frame of frames) chunks.push(frame.packet.subarray(16));
    }
    const decoder = spawn('ffmpeg', ['-hide_banner', '-loglevel', 'error', '-threads', '1', '-filter_threads', '1',
        '-f', codec === 'av1' ? 'ivf' : codec === 'h265' ? 'hevc' : 'h264', '-i', 'pipe:0',
        '-vf', 'scale=1:1', '-frames:v', String(frames.length), '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1'],
        { stdio: ['pipe', 'pipe', 'pipe'] });
    const bytes = [], errors = [];
    decoder.stdout.on('data', chunk => bytes.push(chunk));
    decoder.stderr.on('data', chunk => errors.push(chunk));
    decoder.stdin.on('error', () => {});
    const timer = setTimeout(() => decoder.kill('SIGKILL'), 10000);
    decoder.stdin.end(Buffer.concat(chunks));
    const [code] = await once(decoder, 'exit').finally(() => clearTimeout(timer));
    assert.equal(code, 0, `${codec}: ${Buffer.concat(errors).toString()}`);
    const rgb = Buffer.concat(bytes);
    assert.equal(rgb.length, frames.length * 3, `${codec}: every compressed frame decodes independently of WinMNG`);
    return Array.from({ length: frames.length }, (_, index) => [...rgb.subarray(index * 3, index * 3 + 3)]);
}

async function verifyCodecs(base, cookie, capabilities, paint) {
    const tested = [];
    const browserSamples = [];
    const config = { backend: 'x11', fps: 10, scale: 1, quality: 70, monitor: 1, frame_ack: true };
    async function collect(viewer, count, first = 0) {
        let acknowledged = first;
        return until(() => {
            if (viewer.errors.length) throw viewer.errors[0];
            const frames = videoFrames(viewer);
            if (frames.length >= first + count) return frames.slice(first, first + count);
            while (acknowledged < frames.length) { viewer.send({ type: 'frame_ack' }); acknowledged++; }
            return false;
        }, 'compressed frames with decode acknowledgements', 20000);
    }
    for (const [codec, encoder, preset] of [
        ['h264', 'libx264', 'superfast'], ['h265', 'libx265', 'superfast'], ['av1', 'libaom-av1', '7']
    ]) {
        const info = capabilities.codecs.find(value => value.codec === codec && value.encoder === encoder);
        if (!info) continue;
        assert.equal(info.hardware, false, `${encoder} uses CPU`);
        assert.equal(info.device, 'cpu');
        assert.ok(info.presets.includes(preset), `${encoder} advertises its nondefault preset`);
        let viewer;
        try {
            viewer = await desktopSocket(base, cookie, { ...config, codec, encoder, preset });
            const frames = await collect(viewer, 3);
            for (const frame of frames) {
                assert.equal(frame.format.codec, codec);
                assert.equal(frame.format.encoder, encoder);
                assert.equal(frame.format.preset, preset);
                assert.deepEqual([0, 4, 8, 12].map(offset => frame.packet.readInt32LE(offset)), [0, 0, 640, 480]);
            }
            assert.equal(frames[0].format.keyframe, true, `${encoder} begins with a keyframe`);
            assert.ok(frames.slice(1).some(frame => !frame.format.keyframe), `${encoder} retains inter-frame compression`);
            assert.ok(frames[1].format.timestamp_us > frames[0].format.timestamp_us, `${encoder} timestamps advance`);
            const colors = await decodedVideoColors(codec, frames);
            browserSamples.push({ codec, frames });
            for (const rgb of colors) assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `${encoder} decodes the actual green X11 desktop: ${rgb}`);
            // A browser decoding slowly or crossing a high-latency relay must
            // get a current capture as soon as it ACKs. Inter-frame codecs must
            // not retain an older encoded picture until a later capture merely
            // supplies its boundary. Keep every predecessor for independent
            // decoding so this also rejects dropping reference pictures.
            const history = frames.slice();
            const recoveryTimes = [];
            for (const color of [0xff0000, 0x0000ff]) {
                const before = videoFrames(viewer).length;
                await paint(color);
                await pause(1000);
                assert.equal(videoFrames(viewer).length, before, `${encoder} remains bounded while the browser holds its ACK`);
                const acknowledgedAt = performance.now();
                viewer.send({ type: 'frame_ack' });
                const [resumed] = await collect(viewer, 1, before);
                recoveryTimes.push(Math.round(performance.now() - acknowledgedAt));
                assert.ok(recoveryTimes.at(-1) < 3000,
                    `${encoder} resumes promptly after delayed ACK: ${recoveryTimes.at(-1)} ms`);
                history.push(resumed);
                const rgb = (await decodedVideoColors(codec, history)).at(-1);
                const expected = [color >> 16 & 255, color >> 8 & 255, color & 255];
                assert.ok(rgb.every((channel, index) => Math.abs(channel - expected[index]) < 60),
                    `${encoder} first frame after delayed ACK must show current desktop ${expected}, actual ${rgb}`);
                assert.ok(resumed.format.timestamp_us - history.at(-2).format.timestamp_us > 800000,
                    `${encoder} resumed timestamp belongs to a fresh capture after the one-second stall`);
            }
            console.log(`${encoder} delayed-ACK freshness passed twice: current pixels and capture timestamps, recovery ${recoveryTimes.join('/')} ms.`);
            await paint(0x00ff00);
            if (codec === 'h264') {
                const before = videoFrames(viewer).length;
                viewer.send({ preset: 'veryfast' });
                viewer.send({ type: 'frame_ack' });
                let next = before;
                const changed = await until(async () => {
                    const frames = await collect(viewer, 1, next);
                    next++;
                    if (frames[0].format.preset === 'veryfast') return frames;
                    viewer.send({ type: 'frame_ack' });
                    return false;
                }, 'same-socket encoder replacement', 20000);
                assert.equal(changed[0].format.encoder, encoder);
                assert.equal(changed[0].format.preset, 'veryfast', 'same-socket preset change restarts the encoder');
                assert.equal(changed[0].format.keyframe, true, 'replacement encoder starts a decodable stream');
                await decodedVideoColors(codec, changed);
            }
            tested.push(`${encoder}/${preset}`);
        } finally {
            viewer?.socket.destroy();
            await pause(200);
            await paint(0x00ff00);
        }
    }
    if (process.env.NATIVE_REMOTE_CODECS_ONLY === '1') {
        assert.ok(tested.length, 'FFmpeg must provide at least one supported CPU encoder for the codec-only smoke');
    }
    if (capabilities.codecs.some(value => value.encoder === 'libx264')) {
        let invalid;
        try {
            invalid = await desktopSocket(base, cookie, { ...config, codec: 'h264', encoder: 'libx264', preset: 'not-a-valid-preset' });
            const error = await until(() => invalid.messages.filter(message => message.opcode === 1)
                .map(message => JSON.parse(message.payload.toString())).find(value => value.error), 'invalid preset rejection');
            assert.match(error.error, /preset/i);
            assert.equal(invalid.messages.some(message => message.opcode === 2), false, 'invalid preset never starts a video stream');
        } finally { invalid?.socket.destroy(); await pause(200); }
    }
    // Explicitly restore the remembered browser selection before the original
    // JPEG damage/backpressure checks, including FFmpeg builds without x264.
    let recovered;
    try {
        recovered = await desktopSocket(base, cookie, { ...config, codec: 'jpeg', encoder: 'auto', preset: 'auto' });
        const frames = await collect(recovered, 1);
        assert.equal(frames[0].format.codec, 'jpeg', 'JPEG reconnect recovers after encoder selection');
        const rgb = await frameColor(frames[0].packet);
        assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `JPEG recovery shows actual desktop: ${rgb}`);
    } finally { recovered?.socket.destroy(); await pause(200); }
    if (process.env.NATIVE_REMOTE_WEBCODECS === '1') {
        const response = await fetch(base + '/monitor', { headers: { cookie }, signal: AbortSignal.timeout(10000) });
        assert.equal(response.status, 200, 'fresh binary serves its embedded remote client');
        await require('./remote_webcodecs_smoke.cjs')(browserSamples, capabilities, await response.text());
    }
    return tested;
}

async function verifyLiveResize(binary) {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-remote-resize-'));
    let server, viewer, serverOutput = '';
    try {
        const home = path.join(temporary, 'home'), helpers = path.join(temporary, 'helpers');
        await fs.mkdir(home); await fs.mkdir(helpers);
        const dimensions = path.join(temporary, 'dimensions');
        async function resize(width) {
            await fs.writeFile(dimensions + '.new', `${width} 64`);
            await fs.rename(dimensions + '.new', dimensions);
        }
        await resize(64);
        // Supply deterministic capture bytes without accessing a real compositor
        // or display. The server still runs its real persistent FFmpeg encoder.
        await fs.writeFile(path.join(helpers, 'grim'), `#!${process.execPath}
const fs = require('node:fs');
const [width, height] = fs.readFileSync(process.env.WINMNG_RESIZE_DIMENSIONS, 'utf8').trim().split(/\\s+/).map(Number);
const pixels = Buffer.alloc(width * height * 3);
for (let at = 0; at < pixels.length; at += 3) pixels[at + 1] = 255;
process.stdout.write(Buffer.concat([Buffer.from('P6\\n' + width + ' ' + height + '\\n255\\n'), pixels]));
`, { mode: 0o755 });
        const env = { ...process.env, HOME: home, USERPROFILE: home, PATH: helpers + path.delimiter + process.env.PATH,
            WAYLAND_DISPLAY: 'winmng-test-resize', XDG_RUNTIME_DIR: temporary, WINMNG_RESIZE_DIMENSIONS: dimensions };
        delete env.DISPLAY; delete env.HOST; delete env.PORT; delete env.WINMNG_REMOTE_BACKEND;
        await run(binary, ['--setpass', 'resize-test-password'], { env });
        server = spawn(binary, ['--host', '127.0.0.1', '--port', '0', '--remote-backend', 'wayland'],
            { env, stdio: ['ignore', 'pipe', 'pipe'] });
        server.stdout.on('data', bytes => { serverOutput += bytes; });
        server.stderr.on('data', bytes => { serverOutput += bytes; });
        const base = await until(() => serverOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'resize manager listen');
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'password=resize-test-password' });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        const capabilities = await (await fetch(base + '/api/rdp/capabilities', { headers: { cookie } })).json();
        assert.ok(capabilities.codecs.some(info => info.encoder === 'libx264'), 'resize smoke requires FFmpeg libx264');
        viewer = await desktopSocket(base, cookie, { backend: 'wayland', codec: 'h264', encoder: 'libx264',
            preset: 'superfast', fps: 10, scale: 1, quality: 70, monitor: 1, frame_ack: true });
        let consumed = 0;
        async function nextFrame() {
            return until(() => {
                if (viewer.errors.length) throw viewer.errors[0];
                const frames = videoFrames(viewer);
                return frames.length > consumed ? frames[consumed++] : false;
            }, 'live resize frame');
        }
        const acknowledge = () => viewer.send({ type: 'frame_ack' });
        const initial = [];
        for (let at = 0; at < 3; at++) {
            initial.push(await nextFrame());
            if (at < 2) acknowledge();
        }
        assert.equal(initial[0].format.keyframe, true);
        assert.ok(initial.slice(1).some(frame => !frame.format.keyframe), 'initial stream retains delta frames');
        await decodedVideoColors('h264', initial);
        await resize(65); acknowledge();
        let odd;
        for (let at = 0; at < 10; at++) {
            const frame = await nextFrame();
            if (frame.format.codec === 'jpeg' && frame.packet.readInt32LE(8) === 65) { odd = frame; break; }
            acknowledge();
        }
        assert.ok(odd, 'odd capture width falls back to JPEG on the same socket');
        const rgb = await frameColor(odd.packet);
        assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `odd JPEG retains green fixture: ${rgb}`);
        await resize(64); acknowledge();
        let resumed;
        for (let at = 0; at < 10; at++) {
            const frame = await nextFrame();
            if (frame.format.codec === 'h264' && frame.packet.readInt32LE(8) === 64) { resumed = frame; break; }
            acknowledge();
        }
        assert.ok(resumed, 'even capture width resumes H.264 on the same socket');
        assert.equal(resumed.format.keyframe, true, 'resumed video must start with a keyframe after JPEG reset the browser decoder');
        await decodedVideoColors('h264', [resumed]);
        console.log('Live capture resize smoke passed: real H.264 key/delta, 64→65 JPEG→64 H.264 fresh keyframe, independent FFmpeg decode on one socket.');
    } catch (error) {
        throw new Error(`${error.message}\nResize manager output:\n${serverOutput}`, { cause: error });
    } finally {
        viewer?.socket.destroy(); await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}

async function main() {
    assert.equal(process.platform, 'linux', 'native X11 smoke runs on Linux');
    assert.ok(process.argv[2], 'provide a freshly built binary path');
    const binary = path.resolve(process.argv[2]);
    if (process.env.NATIVE_REMOTE_RESIZE === '1') return verifyLiveResize(binary);
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-native-remote-'));
    let xvfb, fixture, server, relay, desktop, control, secondDesktop, secondControl, blockedVideo;
    let serverOutput = '', relayOutput = '', fixtureErrors = '';
    const viaRelay = process.env.NATIVE_REMOTE_RELAY === '1';
    const events = [];
    try {
        const home = path.join(temporary, 'home'), stubs = path.join(temporary, 'helpers');
        await fs.mkdir(home); await fs.mkdir(stubs);
        const source = path.join(temporary, 'fixture.c'), executable = path.join(temporary, 'fixture');
        await fs.writeFile(source, fixtureSource);
        await run('cc', ['-O2', source, '-o', executable, '-lX11']);
        const trace = path.join(temporary, 'legacy-helper.log');
        for (const name of ['xdotool', 'xclip']) {
            await fs.writeFile(path.join(stubs, name), '#!/bin/sh\nprintf "%s\\n" "$0" >> "$WINMNG_LEGACY_HELPER_LOG"\nexit 97\n', { mode: 0o755 });
        }
        let xvfbOutput = '';
        xvfb = spawn('Xvfb', ['-displayfd', '1', '-screen', '0', '640x480x24', '-nolisten', 'tcp', '-noreset', '-ac'], { stdio: ['ignore', 'pipe', 'pipe'] });
        xvfb.stdout.on('data', bytes => { xvfbOutput += bytes; });
        const display = ':' + await until(() => xvfbOutput.match(/^(\d+)\s/m)?.[1], 'isolated X server');
        const env = { ...process.env, HOME: home, USERPROFILE: home, DISPLAY: display, XAUTHORITY: '', LC_ALL: 'C.utf8', PATH: stubs + path.delimiter + process.env.PATH, WINMNG_LEGACY_HELPER_LOG: trace, WINMNG_RELAY_TOKEN: crypto.randomBytes(24).toString('hex') };
        delete env.WAYLAND_DISPLAY; delete env.XDG_SESSION_TYPE; delete env.HOST; delete env.PORT;
        env.WINMNG_REMOTE_BACKEND = 'auto';
        if (!viaRelay) {
            // A stale compositor environment must not hide a working X11
            // display when automatic capture is the only UI choice.
            env.WAYLAND_DISPLAY = 'winmng-missing-compositor';
            env.XDG_RUNTIME_DIR = temporary;
        }
        fixture = spawn(executable, [], { env, stdio: ['pipe', 'pipe', 'pipe'] });
        let pending = '';
        fixture.stdout.on('data', bytes => {
            pending += bytes;
            let end;
            while ((end = pending.indexOf('\n')) >= 0) {
                const line = pending.slice(0, end); pending = pending.slice(end + 1);
                events.push(JSON.parse(line));
            }
        });
        fixture.stderr.on('data', bytes => { fixtureErrors += bytes; });
        await until(() => events.some(event => event.kind === 'ready'), 'independent Xlib client');
        await run(binary, ['--setpass', 'native-remote-test-password'], { env });
        let relayBase;
        if (viaRelay) {
            relay = spawn(binary, ['--root', path.join(temporary, 'relay'), '--relay', '--host', '127.0.0.1', '--port', '0'], { env, stdio: ['ignore', 'pipe', 'pipe'] });
            relay.stdout.on('data', bytes => { relayOutput += bytes; });
            relay.stderr.on('data', bytes => { relayOutput += bytes; });
            relayBase = await until(() => relayOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'relay listen');
        }
        const serverArgs = ['--host', '127.0.0.1', '--port', '0', '--allow-remote-input'];
        if (viaRelay) serverArgs.push('--remote-backend', 'x11', '--outbound-only', '--server', relayBase);
        server = spawn(binary, serverArgs, { env, stdio: ['ignore', 'pipe', 'pipe'] });
        server.stdout.on('data', bytes => { serverOutput += bytes; });
        server.stderr.on('data', bytes => { serverOutput += bytes; });
        let base;
        if (viaRelay) {
            await until(() => /outbound-only: private relay endpoint http:\/\/127\.0\.0\.1:/.test(serverOutput), 'private loopback manager');
            const machine = await until(async () => {
                const response = await fetch(relayBase + '/api/clients', { signal: AbortSignal.timeout(5000) });
                return (await response.json()).clients.find(client => client.online);
            }, 'outbound manager registered');
            base = relayBase + machine.connect_url.replace(/\/$/, '');
            const relayHome = await (await fetch(relayBase)).text();
            assert.ok(relayHome.includes(machine.connect_url), 'relay web page lists the Connect link');
        } else base = await until(() => serverOutput.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'manager listen');
        const login = await fetch(base + '/login', { method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'password=native-remote-test-password' });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function request(route, value, method = value ? 'POST' : 'GET') {
            const response = await fetch(base + route, { method, headers: { cookie, 'content-type': 'application/json' }, body: value ? JSON.stringify(value) : undefined, signal: AbortSignal.timeout(10000) });
            const text = await response.text();
            assert.equal(response.status, 200, `${route}: ${text}`);
            return JSON.parse(text);
        }
        const codecCapabilities = await request('/api/rdp/capabilities');
        const paintMark = events.length; fixture.stdin.write('PAINT 00ff00\n');
        await until(() => events.slice(paintMark).some(event => event.kind === 'painted' && event.color === 0x00ff00), 'codec fixture green desktop');
        const testedCodecs = await verifyCodecs(base, cookie, codecCapabilities, async color => {
            const mark = events.length;
            fixture.stdin.write('PAINT ' + color.toString(16).padStart(6, '0') + '\n');
            await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === color), 'codec desktop repaint');
        });
        if (process.env.NATIVE_REMOTE_CODECS_ONLY === '1') {
            console.log(`Native X11 codec smoke passed ${viaRelay ? 'through outbound relay' : 'directly'}: ${testedCodecs.join(', ')}, independent FFmpeg decode, key/delta frames, actual encoder/preset metadata, same-socket preset replacement, invalid preset rejection and JPEG recovery.`);
            return;
        }
        const monitors = await request('/api/monitor/list');
        assert.ok(monitors.some(item => item.width === 640 && item.height === 480), JSON.stringify(monitors));
        const action = value => request('/api/monitor/action', value);
        let mark = events.length;
        await action({ action: 'click', x_percent: 0.25, y_percent: 0.5, button: 'left', monitor: 1 });
        const down = await until(() => events.slice(mark).find(event => event.kind === 'button' && event.down && event.button === 1), 'native button press');
        assert.ok(Math.abs(down.x - 160) <= 2 && Math.abs(down.y - 240) <= 2, JSON.stringify(down));
        await until(() => events.slice(mark).some(event => event.kind === 'button' && !event.down && event.button === 1), 'native button release');
        mark = events.length;
        await action({ action: 'key', key: 'Return' });
        await until(() => events.slice(mark).some(event => event.kind === 'key' && event.keysym === 0xff0d), 'native Return');
        const typed = 'Tiếng Việt 😀';
        mark = events.length;
        await action({ action: 'text', text: typed });
        await until(() => events.slice(mark).filter(event => event.kind === 'key').map(event => Buffer.from(event.hex, 'hex').toString()).join('') === typed, 'native UTF-8 text');
        // More distinct Unicode symbols than any normal X11 spare-keycode
        // pool, split into separate requests to exercise long-lived recycling.
        const symbols = Array.from({ length: 140 }, (_, index) => String.fromCodePoint(0x1e00 + index));
        for (let offset = 0; offset < symbols.length; offset += 7) {
            const chunk = symbols.slice(offset, offset + 7).join('');
            mark = events.length;
            await action({ action: 'text', text: chunk });
            await until(() => events.slice(mark).filter(event => event.kind === 'key').map(event => Buffer.from(event.hex, 'hex').toString()).join('') === chunk, 'native Unicode keycode recycling');
        }
        const timings = [];
        for (let i = 0; i < 24; i++) {
            const begin = performance.now();
            await action({ action: 'mousemove', x_percent: 0.2 + i / 100, y_percent: 0.4, monitor: 1 });
            timings.push(performance.now() - begin);
        }
        const sorted = timings.toSorted((a, b) => a - b), p95 = sorted[Math.floor(sorted.length * .95)];
        assert.ok(p95 < 1000, `native input latency p95 ${p95.toFixed(1)} ms`);
        const unicode = 'Clipboard tiếng Việt, "quotes", emoji 🦀\nsecond line';
        await request('/api/clipboard', { text: unicode });
        mark = events.length; fixture.stdin.write('READ\n');
        const read = await until(() => events.slice(mark).find(event => event.kind === 'read'), 'external client reads native clipboard');
        assert.equal(Buffer.from(read.hex || '', 'hex').toString(), unicode, JSON.stringify(read));
        const external = 'Bên ngoài → WinMNG 😀';
        mark = events.length; fixture.stdin.write('OWN ' + Buffer.from(external).toString('hex') + '\n');
        await until(() => events.slice(mark).some(event => event.kind === 'owned'), 'external clipboard owner');
        assert.equal((await request('/api/clipboard')).text, external, 'native clipboard reads other X11 clients');
        // Repeated empty-owner/error handling must remain fast and bounded too.
        for (let i = 0; i < 5; i++) assert.equal((await request('/api/clipboard')).text, external);
        const large = 'Tiếng Việt 🦀 — clipboard INCR\n'.repeat(3500);
        assert.ok(Buffer.byteLength(large) > 65536 && Buffer.byteLength(large) < 262144);
        await request('/api/clipboard', { text: large });
        mark = events.length; fixture.stdin.write('READ\n');
        const largeRead = await until(() => events.slice(mark).find(event => event.kind === 'read'), 'external client reads incremental clipboard');
        assert.equal(Buffer.from(largeRead.hex || '', 'hex').toString(), large, 'outbound INCR preserves UTF-8');
        mark = events.length; fixture.stdin.write('OWN ' + Buffer.from(large).toString('hex') + '\n');
        await until(() => events.slice(mark).some(event => event.kind === 'owned'), 'external incremental clipboard owner');
        assert.equal((await request('/api/clipboard')).text, large, 'inbound INCR preserves UTF-8');
        desktop = await desktopSocket(base, cookie, { backend: 'x11', fps: 10, scale: 1, quality: 60, monitor: 1, frame_ack: true });
        const socketJson = () => desktop.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload.toString()));
        const capabilities = await until(() => socketJson().find(message => message.type === 'capabilities'), 'desktop protocol capabilities');
        assert.equal(capabilities.input_ws, true); assert.equal(capabilities.frame_ack, true);
        await until(() => desktop.messages.some(message => message.opcode === 2), 'actual X11 desktop frame');
        mark = events.length;
        desktop.send({ type: 'input', id: 1, data: { action: 'text', text: typed, monitor: 1, session_id: null } });
        const acknowledged = await until(() => socketJson().find(message => message.type === 'input_ack' && message.id === 1), 'WebSocket Unicode input acknowledgement');
        assert.equal(acknowledged.ok, true, JSON.stringify(acknowledged));
        await until(() => events.slice(mark).filter(event => event.kind === 'key').map(event => Buffer.from(event.hex, 'hex').toString()).join('') === typed, 'WebSocket Unicode reaches actual X client');
        desktop.send({ type: 'input', id: 2, data: { action: 'mousemove', x_percent: .8, y_percent: .2, monitor: 1, session_id: null } });
        await until(() => socketJson().some(message => message.type === 'input_ack' && message.id === 2 && message.ok), 'WebSocket pointer input acknowledgement');
        await pause(250);
        assert.equal(desktop.messages.filter(message => message.opcode === 2).length, 1, 'frame delivery waits for browser decode acknowledgement');
        // A slow browser must receive the current desktop when ready, rather
        // than a frame prefetched before its most recent input was processed.
        for (const color of [0xff0000, 0x00ff00]) {
            mark = events.length;
            fixture.stdin.write('PAINT ' + color.toString(16) + '\n');
            await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === color), 'desktop repainted');
            await pause(300);
        }
        const resumedAt = performance.now();
        desktop.send({ type: 'frame_ack' });
        await until(() => desktop.messages.filter(message => message.opcode === 2).length >= 2, 'second desktop frame after acknowledgement');
        const resumedMs = performance.now() - resumedAt;
        const rgb = await frameColor(desktop.messages.filter(message => message.opcode === 2)[1].payload);
        assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `resumed frame must show latest green desktop, RGB ${rgb}`);
        assert.ok(resumedMs < 1000, `desktop resumes within one second: ${resumedMs.toFixed(1)} ms`);
        assert.equal(capabilities.input_ws_path, '/ws/rdp/input', 'video advertises an independent control connection');
        control = await desktopSocket(base, cookie, { backend: 'x11', monitor: 1 }, capabilities.input_ws_path);
        const controlJson = () => control.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload.toString()));
        const controlCapabilities = await until(() => controlJson().find(message => message.type === 'capabilities'), 'independent input capabilities');
        assert.equal(controlCapabilities.input_ws, true); assert.equal(controlCapabilities.input_ack, true);
        // Keep the viewer at about one frame per second. Native input uses a
        // different connection and must stay responsive while its old video
        // frame remains unacknowledged. Every resumed image must be current.
        const slowFrames = [];
        for (const [index, color] of [0x0000ff, 0xff0000, 0x00ff00, 0x0000ff].entries()) {
            const framesBefore = desktop.messages.filter(message => message.opcode === 2).length;
            mark = events.length;
            fixture.stdin.write('PAINT ' + color.toString(16) + '\n');
            await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === color), 'slow viewer desktop repaint');
            const inputId = 100 + index, x = .2 + index * .17, y = .65;
            const began = performance.now();
            control.send({ type: 'input', id: inputId, data: { action: 'mousemove', x_percent: x, y_percent: y, monitor: 1 } });
            await until(() => controlJson().some(message => message.type === 'input_ack' && message.id === inputId && message.ok), 'control ACK during video backpressure', 1500);
            const inputMs = performance.now() - began;
            await until(() => events.slice(mark).some(event => event.kind === 'motion' && Math.abs(event.x - x * 640) <= 2 && Math.abs(event.y - y * 480) <= 2), 'current pointer reaches isolated X11 desktop', 1500);
            assert.ok(inputMs < 500, `input remains responsive during slow video: ${inputMs.toFixed(1)} ms`);
            await pause(Math.max(0, 1000 - (performance.now() - began)));
            assert.equal(desktop.messages.filter(message => message.opcode === 2).length, framesBefore, 'video stays bounded until frame acknowledgement');
            const readyAt = performance.now();
            desktop.send({ type: 'frame_ack' });
            await until(() => desktop.messages.filter(message => message.opcode === 2).length > framesBefore, 'slow viewer receives next changed frame', 2000);
            const frameMs = performance.now() - readyAt;
            const pixels = await frameColor(desktop.messages.filter(message => message.opcode === 2)[framesBefore].payload);
            const expected = [(color >> 16) & 255, (color >> 8) & 255, color & 255];
            assert.ok(pixels.every((channel, i) => Math.abs(channel - expected[i]) < 60), `slow viewer gets current paint ${expected}, actual RGB ${pixels}`);
            slowFrames.push({ inputMs: Math.round(inputMs), frameMs: Math.round(frameMs) });
        }
        assert.equal(control.messages.filter(message => message.opcode === 2).length, 0, 'control connection carries no video frames');

        // Terminal ownership must never become a desktop-wide controller lock.
        // A separately authenticated browser can view and control this same X11
        // display while the first browser's video and control stay connected.
        const secondLogin = await fetch(base + '/login', { method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'password=native-remote-test-password' });
        assert.ok([302, 303].includes(secondLogin.status));
        const secondCookie = secondLogin.headers.get('set-cookie').split(';')[0];
        assert.notEqual(secondCookie, cookie, 'remote browsers use distinct authenticated sessions');
        secondDesktop = await desktopSocket(base, secondCookie, { backend: 'x11', fps: 10, scale: 1, quality: 60, monitor: 1, frame_ack: true });
        const secondJson = () => secondDesktop.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload.toString()));
        const secondCapabilities = await until(() => secondJson().find(message => message.type === 'capabilities'), 'second concurrent desktop capabilities');
        assert.equal(secondCapabilities.input_ws, true);
        await until(() => secondDesktop.messages.some(message => message.opcode === 2), 'second concurrent browser receives actual X11 desktop');
        secondControl = await desktopSocket(base, secondCookie, { backend: 'x11', monitor: 1 }, secondCapabilities.input_ws_path);
        const secondControlJson = () => secondControl.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload.toString()));
        await until(() => secondControlJson().some(message => message.type === 'capabilities'), 'second concurrent control connection');
        mark = events.length;
        control.send({ type: 'input', id: 300, data: { action: 'key', key: 'Return', monitor: 1 } });
        secondControl.send({ type: 'input', id: 301, data: { action: 'key', key: 'Escape', monitor: 1 } });
        await Promise.all([
            until(() => controlJson().some(message => message.type === 'input_ack' && message.id === 300 && message.ok), 'first browser controls alongside second browser'),
            until(() => secondControlJson().some(message => message.type === 'input_ack' && message.id === 301 && message.ok), 'second browser controls alongside first browser'),
        ]);
        await until(() => [0xff0d, 0xff1b].every(keysym => events.slice(mark).some(event => event.kind === 'key' && event.keysym === keysym)), 'both concurrent browsers reach actual X11 display');
        const concurrentFrames = [desktop, secondDesktop].map(viewer => viewer.messages.filter(message => message.opcode === 2).length);
        mark = events.length;
        fixture.stdin.write('PAINT ffff00\n');
        await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === 0xffff00), 'shared desktop repaint for both browsers');
        for (const viewer of [desktop, secondDesktop]) viewer.send({ type: 'frame_ack' });
        await Promise.all([desktop, secondDesktop].map(async (viewer, index) => {
            await until(() => viewer.messages.filter(message => message.opcode === 2).length > concurrentFrames[index], `concurrent browser ${index + 1} receives new desktop`);
            const pixels = await frameColor(viewer.messages.filter(message => message.opcode === 2)[concurrentFrames[index]].payload);
            assert.ok(pixels[0] > 180 && pixels[1] > 180 && pixels[2] < 60, `concurrent browser ${index + 1} sees current yellow desktop: ${pixels}`);
        }));
        mark = events.length;
        secondControl.send({ type: 'input', id: 302, data: { action: 'mousedown', button: 'right', x_percent: .4, y_percent: .3, monitor: 1 } });
        await until(() => secondControlJson().some(message => message.type === 'input_ack' && message.id === 302 && message.ok), 'second browser holds native button');
        secondControl.socket.destroy(); secondControl = null;
        secondDesktop.socket.destroy(); secondDesktop = null;
        await until(() => events.slice(mark).some(event => event.kind === 'button' && event.button === 3 && !event.down), 'second browser disconnect releases its button');
        mark = events.length;
        control.send({ type: 'input', id: 303, data: { action: 'key', key: 'Return', monitor: 1 } });
        await until(() => controlJson().some(message => message.type === 'input_ack' && message.id === 303 && message.ok), 'remaining browser keeps control after other disconnects');
        await until(() => events.slice(mark).some(event => event.kind === 'key' && event.keysym === 0xff0d), 'remaining browser still reaches actual X11 display');
        const survivingFrames = desktop.messages.filter(message => message.opcode === 2).length;
        fixture.stdin.write('PAINT 00ffff\n');
        await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === 0x00ffff), 'desktop repaint after second browser disconnects');
        desktop.send({ type: 'frame_ack' });
        await until(() => desktop.messages.filter(message => message.opcode === 2).length > survivingFrames, 'remaining browser keeps streaming after other disconnects');
        const survivingPixels = await frameColor(desktop.messages.filter(message => message.opcode === 2)[survivingFrames].payload);
        assert.ok(survivingPixels[0] < 60 && survivingPixels[1] > 180 && survivingPixels[2] > 180, `remaining browser sees current cyan desktop: ${survivingPixels}`);

        desktop.send({ type: 'frame_ack' });
        desktop.send({ type: 'input', id: 3, data: { action: 'text', text: 'wrong target', monitor: 2 } });
        const rejected = await until(() => socketJson().find(message => message.type === 'input_ack' && message.id === 3), 'mismatched desktop rejected');
        assert.equal(rejected.ok, false); assert.equal(rejected.status, 409);
        mark = events.length;
        desktop.send({ type: 'input', id: 4, data: { action: 'mousedown', button: 'left', x_percent: .4, y_percent: .3, monitor: 1 } });
        await until(() => socketJson().some(message => message.type === 'input_ack' && message.id === 4 && message.ok), 'held button acknowledged');
        await until(() => events.slice(mark).some(event => event.kind === 'button' && event.down), 'held button reaches X client');
        desktop.socket.destroy(); desktop = null;
        await until(() => events.slice(mark).some(event => event.kind === 'button' && !event.down), 'disconnect releases held button');
        // Withhold TCP reads entirely, beyond the former five-second frame
        // send timeout. High-entropy frames fill the actual network buffers;
        // ss confirms bytes waiting on the sender, rather than merely a delayed
        // browser ACK. Input stays on its independent connection throughout.
        fixture.stdin.write('NOISE 12345\n');
        await until(() => events.some(event => event.kind === 'noise'), 'high entropy X11 frame');
        blockedVideo = await desktopSocket(base, cookie, { backend: 'x11', fps: 30, scale: 1, quality: 100, monitor: 1, frame_ack: false });
        await until(() => blockedVideo.messages.some(message => message.opcode === 2), 'large actual desktop frame');
        const noisyBytes = blockedVideo.messages.find(message => message.opcode === 2).payload.length;
        assert.ok(noisyBytes > 128 * 1024, `high-entropy frame fills network buffers (${noisyBytes} bytes)`);
        blockedVideo.socket.pause();
        const senderPort = new URL(base).port, receiverPort = blockedVideo.socket.localPort;
        async function videoSendQueue() {
            const rows = await run('ss', ['-tn', `sport = :${senderPort} and dport = :${receiverPort}`]);
            const line = rows.split('\n').find(value => value.startsWith('ESTAB'));
            return line ? Number(line.trim().split(/\s+/)[2]) : 0;
        }
        let noiseSeed = 12346;
        const noiseTimer = setInterval(() => fixture.stdin.write('NOISE ' + noiseSeed++ + '\n'), 80);
        let blockedSendBytes, blockedMs;
        const blockedInputTimes = [];
        try {
            blockedSendBytes = await until(async () => {
                if (await videoSendQueue() < 512 * 1024) return false;
                await pause(120);
                const queued = await videoSendQueue();
                return queued >= 512 * 1024 ? queued : false;
            }, 'actual video TCP send backpressure', 10000);
            const blockedAt = performance.now();
            for (let i = 0; i < 7; i++) {
                const inputId = 200 + i, x = .12 + i * .1, y = .8;
                mark = events.length;
                const began = performance.now();
                control.send({ type: 'input', id: inputId, data: { action: 'mousemove', x_percent: x, y_percent: y, monitor: 1 } });
                await until(() => controlJson().some(message => message.type === 'input_ack' && message.id === inputId && message.ok), 'control ACK while video TCP is blocked', 1500);
                await until(() => events.slice(mark).some(event => event.kind === 'motion' && Math.abs(event.x - x * 640) <= 2 && Math.abs(event.y - y * 480) <= 2), 'pointer moves while video TCP is blocked', 1500);
                blockedInputTimes.push(Math.round(performance.now() - began));
                assert.ok(blockedInputTimes.at(-1) < 500, `blocked-video input remains prompt: ${blockedInputTimes.at(-1)} ms`);
                if (i < 6) await pause(Math.max(0, 1000 - (performance.now() - began)));
            }
            blockedMs = performance.now() - blockedAt;
        } finally { clearInterval(noiseTimer); }
        assert.ok(blockedMs >= 5900, `video read stalled beyond five seconds (${blockedMs.toFixed(0)} ms)`);
        assert.ok(await videoSendQueue() > 0, 'video TCP sender remains backpressured throughout input test');
        assert.ok(!blockedVideo.messages.some(message => message.opcode === 8), 'stalled video connection was not closed');
        const receivedBefore = blockedVideo.messages.filter(message => message.opcode === 2).length;
        mark = events.length; fixture.stdin.write('PAINT ff00ff\n');
        await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === 0xff00ff), 'new paint during actual TCP stall');
        blockedVideo.socket.resume();
        await until(() => blockedVideo.messages.filter(message => message.opcode === 2).length > receivedBefore, 'same video socket resumes after slow network', 10000);
        let examined = receivedBefore;
        await until(async () => {
            const packets = blockedVideo.messages.filter(message => message.opcode === 2);
            while (examined < packets.length) {
                const pixels = await frameColor(packets[examined++].payload);
                if (pixels[0] > 180 && pixels[1] < 60 && pixels[2] > 180) return true;
            }
            return false;
        }, 'same connection catches up to latest magenta desktop', 15000);
        assert.ok(!blockedVideo.messages.some(message => message.opcode === 8), 'video recovered without reconnecting');
        blockedVideo.socket.destroy(); blockedVideo = null;
        control.socket.destroy(); control = null;
        for (const type of ['x11', 'wayland', 'other']) {
            const removed = await fetch(base + '/api/rdp/sessions', {
                method: 'POST', headers: { cookie, 'content-type': 'application/json' },
                body: JSON.stringify({ type, startup: 'exec unavailable-desktop', width: 640, height: 480 })
            });
            assert.equal(removed.status, 404, `${type} desktop creation route is absent`);
        }
        for (const [method, route] of [
            ['GET', '/api/rdp/sessions'], ['GET', '/api/rdp/sessions/removed'],
            ['DELETE', '/api/rdp/sessions/removed'], ['PUT', '/api/rdp/sessions/removed']
        ]) {
            const removed = await fetch(base + route, { method, headers: { cookie } });
            assert.equal(removed.status, 404, `${method} ${route} is absent`);
        }
        assert.ok(!Object.hasOwn(await request('/api/rdp/capabilities'), 'sessions'), 'virtual desktop creation is not advertised');
        assert.equal(await fs.readFile(trace, 'utf8').catch(error => { if (error.code === 'ENOENT') return ''; throw error; }), '', 'no xdotool or xclip invocation');
        assert.doesNotMatch(serverOutput, /xdotool timed out|xclip is required|panicked/);
        console.log(`Native X11 smoke passed ${viaRelay ? 'through outbound relay' : 'directly'}: click/key/Unicode over HTTP/WS, two separately authenticated concurrent viewers/controllers with independent disconnect, independent control at ~1 FPS ${JSON.stringify(slowFrames)}, actual TCP video blocked ${Math.round(blockedMs)} ms/${blockedSendBytes} queued bytes with input ${JSON.stringify(blockedInputTimes)} ms and same-socket fresh recovery, disconnect release, clipboard both directions, existing-display capture and absent virtual desktop creation routes; input p95 ${p95.toFixed(1)} ms (${timings.length} samples), fresh frame ${resumedMs.toFixed(1)} ms.`);
    } catch (error) {
        const recent = events.slice(-12).map(event => ({ ...event, ...(event.hex ? { hex: event.hex.slice(0, 128) } : {}) }));
        const video = blockedVideo ? {
            messages: blockedVideo.messages.map(message => ({ opcode: message.opcode, bytes: message.payload.length, ...(message.opcode !== 2 ? { text: message.payload.toString().slice(0, 512) } : {}) })),
            errors: blockedVideo.errors.map(value => value.message), destroyed: blockedVideo.socket.destroyed
        } : null;
        throw new Error(`${error.message}\nManager output:\n${serverOutput}\nRelay output:\n${relayOutput}\nFixture stderr:\n${fixtureErrors}\nLast native events: ${JSON.stringify(recent)}\nBlocked video: ${JSON.stringify(video)}`, { cause: error });
    } finally {
        desktop?.socket.destroy();
        control?.socket.destroy();
        secondDesktop?.socket.destroy();
        secondControl?.socket.destroy();
        blockedVideo?.socket.destroy();
        await stop(server); await stop(relay); await stop(fixture); await stop(xvfb);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
