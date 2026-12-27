// Linux runtime smoke against an isolated X server. Requires Xvfb, ss and a C
// compiler with Xlib and libjpeg headers. Never controls the user's X server.
// node tests/native_remote_smoke.cjs ./target/debug/winmng
// NATIVE_REMOTE_RELAY=1 repeats the same native checks through an outbound tunnel.
// NATIVE_REMOTE_CODECS_ONLY=1 runs only JPEG, legacy request and frame window checks.
// NATIVE_REMOTE_GESTURES_ONLY=1 isolates embedded mobile scroll/drag → real X11 input.
// NATIVE_REMOTE_H264=1 tests built-in Rust protocol-1 with FFmpeg disabled.
// An absolute installed FFmpeg is used only by this test as a decoding oracle.
// NATIVE_REMOTE_H264=ffmpeg opts into explicit FFmpeg/libx264 legacy checks.
// Combine either codec mode with NATIVE_REMOTE_RELAY=1 to test the outbound tunnel.
// NATIVE_REMOTE_RESIZE=1 tests live even/odd/even capture using a fake grim source.
// Combine resize with NATIVE_REMOTE_H264=1 for native H.264 padding/cropping.
// NATIVE_REMOTE_BENCH=1 measures JPEG, or Rust H.264 Fast off/on, scrolling.
// NATIVE_REMOTE_BENCH=ack measures recovery after a 200 ms pause per step.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const vm = require('node:vm');
const crypto = require('node:crypto');
const { execFileSync, spawn } = require('node:child_process');
const { once } = require('node:events');
const { annexBUnits, sliceTypes, imageError, assertQualityInfluence } = require('./native_remote_h264_helpers.cjs');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let last;
    while (Date.now() < deadline) {
        try { const value = await check(); if (value) return value; }
        catch (error) { if (error instanceof assert.AssertionError) throw error; last = error; }
        await pause(25);
    }
    throw new Error(`Timed out: ${label}${last ? ` (${last.message})` : ''}`);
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
                printf("{\"kind\":\"motion\",\"x\":%d,\"y\":%d,\"state\":%u}\n",e.xmotion.x,e.xmotion.y,e.xmotion.state);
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
            } else if (!strncmp(line,"PATCH ",6)) {
                unsigned long color=strtoul(line+6,NULL,16);
                GC gc=DefaultGC(d,DefaultScreen(d)); XSetForeground(d,gc,color);
                XFillRectangle(d,w,gc,64,48,32,32); XSync(d,False);
                printf("{\"kind\":\"painted\",\"color\":%lu}\n",color);
            } else if (!strncmp(line,"SCROLL ",7)) {
                unsigned long step=strtoul(line+7,NULL,16);
                Pixmap page=XCreatePixmap(d,w,640,480,DefaultDepth(d,DefaultScreen(d)));
                GC gc=DefaultGC(d,DefaultScreen(d)); XSetForeground(d,gc,0x182333);
                XFillRectangle(d,page,gc,0,0,640,480);
                for (int row=0;row<30;row++) {
                    char text[128]; unsigned long n=row+step;
                    int len=snprintf(text,sizeof(text),"%04lu   %08lx   desktop / build / target-%02lu   processing remote editor update %lu",n,n*27183,n%11,n*137);
                    XSetForeground(d,gc,n%3 ? 0xdbebff : 0xffcb85);
                    XDrawString(d,page,gc,8,row*16+12,text,len);
                }
                XSetForeground(d,gc,step%2 ? 0xff0000 : 0x0000ff);
                XFillRectangle(d,page,gc,600,16,32,32);
                XCopyArea(d,page,w,gc,0,0,640,480,0,0); XFreePixmap(d,page); XSync(d,False);
                printf("{\"kind\":\"painted\",\"color\":%lu}\n",step);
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
            } else if (!strncmp(line,"SNAPSHOT",8)) {
                // Read only this fixture's window on our private X server.
                // This lossless oracle is independent of the server capture
                // and encoder, and is never read from a real user's display.
                const char *filename=getenv("WINMNG_NATIVE_SNAPSHOT");
                XImage *image=XGetImage(d,w,0,0,640,480,AllPlanes,ZPixmap);
                if(!filename || !image) return 7;
                if(image->red_mask!=0xff0000 || image->green_mask!=0xff00 || image->blue_mask!=0xff) { XDestroyImage(image); return 8; }
                FILE *output=fopen(filename,"wb"); if(!output) { XDestroyImage(image); return 9; }
                unsigned char row[640*3]; int failed=0;
                for(int y=0;y<480;++y) {
                    for(int x=0;x<640;++x) {
                        unsigned long pixel=XGetPixel(image,x,y);
                        row[x*3]=(pixel>>16)&255; row[x*3+1]=(pixel>>8)&255; row[x*3+2]=pixel&255;
                    }
                    if(fwrite(row,1,sizeof(row),output)!=sizeof(row)) { failed=1; break; }
                }
                if(fclose(output)) failed=1;
                XDestroyImage(image); if(failed) return 10;
                puts("{\"kind\":\"snapshot\"}");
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
            else messages.push({ opcode, payload: Buffer.from(payload), received: performance.now() });
        }
    });
    socket.write(`GET ${socketPath} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\nCookie: ${cookie}\r\n\r\n`);
    await until(() => { if (errors.length) throw errors[0]; return upgraded; }, 'desktop socket upgrade');
    send(1, JSON.stringify(config));
    return { socket, messages, errors, send: value => send(1, JSON.stringify(value)) };
}

function verifyJpegCapabilities(capabilities) {
    assert.ok(Array.isArray(capabilities.codecs));
    assert.deepEqual(capabilities.codecs.filter(item => item.codec === 'jpeg'), [{ codec: 'jpeg', encoder: 'builtin', codec_string: '',
        hardware: false, device: 'cpu', presets: [], default_preset: 'auto' }]);
    const extra = capabilities.codecs.filter(item => item.codec !== 'jpeg');
    assert.ok(extra.length <= 1, 'without FFmpeg only JPEG and built-in Rust H.264 may be advertised');
    if (extra.length) verifyRustCodec(extra[0]);
}

function verifyRustCodec(codec) {
    assert.deepEqual([codec?.codec, codec?.encoder, codec?.hardware, codec?.device, codec?.video_protocol, codec?.bitstream],
        ['h264', 'rust', false, 'cpu', 1, 'annexb'], 'built-in capability truthfully describes Rust H.264');
    assert.match(codec.codec_string, /^avc1\.[0-9A-Fa-f]{6}$/);
    assert.ok(Array.isArray(codec.presets) && codec.presets.includes('ultrafast'), 'Rust advertises its fastest effective preset');
    assert.ok(typeof codec.default_preset === 'string' && codec.presets.includes(codec.default_preset), 'Rust default preset is supported');
}

function jpegRect(packet) {
    assert.ok(packet.length > 20, 'desktop rectangle has a JPEG payload');
    assert.equal(packet.readUInt16BE(16), 0xffd8, 'JPEG starts after the 16-byte rectangle');
    assert.equal(packet.readUInt16BE(packet.length - 2), 0xffd9, 'complete JPEG image');
    const [x, y, width, height] = [0, 4, 8, 12].map(offset => packet.readInt32LE(offset));
    assert.ok(x >= 0 && y >= 0 && width > 0 && height > 0 && x + width <= 640 && y + height <= 480,
        `rectangle fits the test desktop: ${x},${y} ${width}x${height}`);
    return [x, y, width, height];
}

// Independently decode the complete image, including partial damage rectangles.
// Return the mean RGB for solid paints or one desktop pixel for scroll markers.
function makeFrameColor(temporary) {
    const decoder = path.join(temporary, 'decode-jpeg');
    execFileSync('cc', ['-O2', '-x', 'c', '-', '-o', decoder, '-ljpeg'], { input: String.raw`
#include <stdio.h>
#include <stdlib.h>
#include <jpeglib.h>
int main(int argc, char **argv) {
    struct jpeg_decompress_struct image;
    struct jpeg_error_mgr error;
    image.err = jpeg_std_error(&error);
    jpeg_create_decompress(&image);
    jpeg_stdio_src(&image, stdin);
    jpeg_read_header(&image, TRUE);
    if (argc != 3 || image.image_width != (unsigned)atoi(argv[1]) || image.image_height != (unsigned)atoi(argv[2])) return 2;
    image.out_color_space = JCS_RGB;
    jpeg_start_decompress(&image);
    JSAMPARRAY row = (*image.mem->alloc_sarray)((j_common_ptr)&image, JPOOL_IMAGE, 3 * image.output_width, 1);
    while (image.output_scanline < image.output_height) {
        jpeg_read_scanlines(&image, row, 1);
        fwrite(row[0], 3, image.output_width, stdout);
    }
    jpeg_finish_decompress(&image);
    jpeg_destroy_decompress(&image);
    return error.num_warnings != 0;
}
` });
    return (packet, x, y) => {
        const [left, top, width, height] = jpegRect(packet);
        const rgb = execFileSync(decoder, [String(width), String(height)], { input: packet.subarray(16), timeout: 5000 });
        assert.equal(rgb.length, 3 * width * height, 'decoded dimensions agree with the rectangle');
        if (x !== undefined) {
            assert.ok(x >= left && x < left + width && y >= top && y < top + height, 'rectangle contains marker');
            const offset = ((y - top) * width + x - left) * 3;
            return [...rgb.subarray(offset, offset + 3)];
        }
        const sum = [0, 0, 0];
        for (let i = 0; i < rgb.length; i++) sum[i % 3] += rgb[i];
        return sum.map(value => Math.round(value / (width * height)));
    };
}

function jpegFrames(viewer) {
    if (viewer.errors.length) throw viewer.errors[0];
    let format, size;
    const frames = [];
    for (const message of viewer.messages) {
        if (message.opcode === 1) {
            const value = JSON.parse(message.payload.toString());
            if (value.error) throw new Error(value.error);
            if (value.type === 'desktop_size') size = value;
            if (value.type === 'desktop_format') {
                assert.equal(format, undefined, 'one format message per packet');
                assert.deepEqual([value.codec, value.encoder, value.preset], ['jpeg', 'builtin', 'auto']);
                format = value;
            }
        } else if (message.opcode === 2) {
            assert.ok(format, 'each JPEG follows its own format metadata');
            const rect = jpegRect(message.payload);
            assert.ok(size && rect[0] + rect[2] <= size.width && rect[1] + rect[3] <= size.height,
                'JPEG rectangle fits the announced desktop size');
            frames.push({ rect, packet: message.payload, received: message.received });
            format = undefined;
        }
    }
    return frames;
}

async function benchmarkScrolling(base, cookie, paint, frameColor, holdAck) {
    // Timestamp socket reads directly. Check the marker after all timed updates.
    await paint(0, 'SCROLL');
    const viewer = await desktopSocket(base, cookie, { backend: 'x11', fps: 60, scale: 1, quality: 70,
        monitor: 1, frame_ack: true, frame_window: 1, codec: 'jpeg' });
    try {
        const next = index => until(() => jpegFrames(viewer)[index], 'scrolling JPEG ' + index);
        const first = await next(0), elapsed = [], sizes = [];
        for (let i = 1; i <= 40; i++) {
            if (holdAck) {
                await paint(i, 'SCROLL');
                await pause(200);
                assert.equal(jpegFrames(viewer).length, i, 'scrolling waits for ACK');
            } else {
                viewer.send({ type: 'frame_ack' });
                await pause((7 * i) % 17);
            }
            const start = performance.now();
            if (holdAck) viewer.send({ type: 'frame_ack' });
            else await paint(i, 'SCROLL');
            const frame = await next(i);
            elapsed.push(frame.received - start);
            sizes.push(frame.packet.length - 16);
        }
        for (const [index, frame] of jpegFrames(viewer).entries()) {
            const rgb = frameColor(frame.packet, 616, 32);
            assert.ok(rgb[index % 2 ? 0 : 2] > 180, `stale JPEG ${index} (${rgb})`);
        }
        elapsed.sort((a, b) => a - b);
        const average = Math.round(sizes.reduce((sum, size) => sum + size, 0) / sizes.length);
        console.log(`JPEG 640x480 scroll at 60 FPS cap, Q70, ${sizes.length} updates: first ${first.packet.length - 16} B, mean ${average} B/update, ${holdAck ? 'ACK' : 'paint'} to socket p50 ${elapsed[19].toFixed(1)} ms / p95 ${elapsed[37].toFixed(1)} ms.`);
    } finally { viewer.socket.destroy(); }
}

async function verifyFrameWindow(base, cookie, capabilities, paint, frameColor) {
    const clients = [];
    const config = { fps: 25, scale: 0.5, quality: 70, monitor: 1, codec: 'jpeg', frame_ack: true };
    const connect = async patch => {
        const client = await desktopSocket(base, cookie, { ...config, ...patch });
        clients.push(client);
        return client;
    };
    const text = client => client.messages.filter(m => m.opcode === 1).map(m => JSON.parse(m.payload.toString()));
    try {
        assert.equal(capabilities.frame_window, 8);
        const first = await connect({ frame_window: 2, resolution: '854x480' });
        await until(() => jpegFrames(first).length, 'initial scaled JPEG');
        assert.deepEqual(jpegFrames(first)[0].rect, [0, 0, 640, 480], 'a fixed ceiling preserves the native small desktop instead of applying 50% scale');
        await paint(0xff0000);
        await until(() => jpegFrames(first).length === 2, 'second JPEG before the first ACK');
        const legacy = await connect({});
        const third = await connect({ frame_window: 100 });
        const fourth = await connect({ frame_window: 2, codec: 'h264', encoder: 'auto' });
        await until(() => [legacy, third, fourth].every(client => jpegFrames(client).length), 'four concurrent streams');
        assert.deepEqual(clients.map(client => text(client).find(m => m.type === 'capabilities').frame_window), [2, 1, 8, 2]);
        assert.deepEqual(jpegFrames(legacy)[0].rect, [0, 0, 320, 240], 'another socket does not inherit the resolution ceiling');
        const busy = await connect({});
        await until(() => text(busy).some(m => m.code === 'capture_busy'), 'fifth stream reports busy');
        await paint(0x0000ff);
        await until(() => [third, fourth].every(client => jpegFrames(client).length === 2), 'negotiated windows fill');
        for (let count = 3; count <= 8; count++) {
            await paint(count % 2 ? 0xff0000 : 0x0000ff);
            await until(() => jpegFrames(third).length === count, 'larger negotiated window fills to ' + count);
        }
        await paint(0x00ff00);
        await pause(500);
        assert.deepEqual(clients.slice(0, 4).map(client => jpegFrames(client).length), [2, 1, 8, 2]);
        const began = performance.now();
        for (const client of [first, fourth]) client.send({ type: 'frame_ack' });
        await until(() => [first, fourth].every(client => jpegFrames(client).length >= 3), 'one ACK permits one fresh frame');
        const resumedMs = (Math.max(...[first, fourth].map(c => jpegFrames(c)[2].received)) - began).toFixed(1);
        for (const client of [first, fourth]) {
            const rgb = frameColor(jpegFrames(client)[2].packet);
            assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `fresh JPEG after stalled ACK: ${rgb}`);
        }
        first.send({ resolution: 'auto', fps: 120 });
        first.send({ type: 'frame_ack' });
        await until(() => jpegFrames(first).length === 4, 'live resolution update');
        assert.deepEqual(jpegFrames(first)[3].rect, [0, 0, 320, 240]);
        // A legacy codec change must preserve both outstanding JPEG credits.
        first.send({ codec: 'raw' });
        third.socket.destroy();
        const replacement = await connect({ codec: 'raw', frame_window: 2, scale: 1 });
        await until(() => jpegFrames(replacement).length, 'JPEG opens after a previous viewer disconnects');
        assert.equal(text(replacement).find(m => m.type === 'capabilities').frame_window, 2, 'legacy request keeps the JPEG window');
        assert.deepEqual(jpegFrames(replacement)[0].rect, [0, 0, 640, 480]);
        await paint(0xff0000);
        await until(() => jpegFrames(replacement).length === 2, 'replacement fills its JPEG window');
        const red = frameColor(jpegFrames(replacement)[1].packet);
        assert.ok(red[0] > 180 && red[1] < 60 && red[2] < 60, `second JPEG before ACK: ${red}`);
        await paint(0x0000ff);
        await pause(250);
        assert.deepEqual([first, fourth, replacement].map(client => jpegFrames(client).length), [4, 3, 2], 'full windows still block capture');
        for (const client of [first, replacement]) client.send({ type: 'frame_ack' });
        for (const [client, index] of [[first, 4], [replacement, 2]]) {
            const frame = await until(() => jpegFrames(client)[index], 'one ACK resumes JPEG after a legacy request');
            const rgb = frameColor(frame.packet);
            assert.ok(rgb[2] > 180 && rgb[0] < 60 && rgb[1] < 60, `fresh blue JPEG: ${rgb}`);
        }
        console.log(`Four concurrent captures passed: negotiated 2/1/8/2 frames, current desktop after stalled ACK in ${resumedMs} ms, live resize, busy status and JPEG window reuse.`);
    } finally {
        for (const client of clients) client.socket.destroy();
        await paint(0x00ff00);
    }
}

async function verifyJpeg(base, cookie, paint, frameColor) {
    const config = { backend: 'x11', fps: 10, scale: 1, quality: 70, monitor: 1, frame_ack: true, frame_window: 1 };
    for (const request of [
        { codec: 'jpeg' }, { codec: 'raw' }, { codec: 'h264', encoder: 'rust-h264', preset: 'fast' },
        { codec: 'h265', encoder: 'libx265', preset: 'superfast' }, { codec: 'av1', encoder: 'rust-av1', preset: 'balanced' },
        { codec: 'unknown', encoder: 'unknown', preset: 'invalid' }
    ]) {
        const viewer = await desktopSocket(base, cookie, { ...config, ...request });
        const next = index => until(() => jpegFrames(viewer)[index], `JPEG ${index} for ${request.codec} request`);
        try {
            const first = await next(0);
            assert.deepEqual(first.rect, [0, 0, 640, 480]);
            const green = frameColor(first.packet);
            assert.ok(green[1] > 180 && green[0] < 60 && green[2] < 60, `initial JPEG shows green desktop: ${green}`);
            if (request.codec === 'jpeg') {
                viewer.send({ type: 'frame_ack' });
                await pause(360);
                assert.equal(jpegFrames(viewer).length, 1, 'idle desktop does not repeat JPEGs');
                for (const [index, color] of [0x0000ff, 0x00ff00].entries()) {
                    await paint(color, 'PATCH');
                    const patch = await next(index + 1);
                    assert.deepEqual(patch.rect, [64, 48, 32, 32], 'only the damaged region is sent');
                    assert.ok(patch.packet.length < first.packet.length, 'local update is smaller than the full picture');
                    const rgb = frameColor(patch.packet);
                    assert.ok(rgb[2 - index] > 220 && rgb[1 + index] < 35, `current JPEG patch: ${rgb}`);
                    if (index === 0) viewer.send({ type: 'frame_ack' });
                }
            }
            // Change the desktop twice with the window full. The first packet
            // after an ACK must show the latest paint, even for legacy requests.
            for (const color of [0xff0000, 0x0000ff]) {
                const before = jpegFrames(viewer).length;
                await paint(0xffff00);
                await pause(request.codec === 'jpeg' ? 1000 : 200);
                await paint(color);
                assert.equal(jpegFrames(viewer).length, before, `${request.codec} request waits for ACK`);
                const acknowledgedAt = performance.now();
                viewer.send({ type: 'frame_ack' });
                const resumed = await next(before);
                assert.ok(resumed.received - acknowledgedAt < 3000, 'JPEG resumes promptly after delayed ACK');
                const rgb = frameColor(resumed.packet);
                const expected = [color >> 16 & 255, color >> 8 & 255, color & 255];
                assert.ok(rgb.every((channel, i) => Math.abs(channel - expected[i]) < 60),
                    `${request.codec} request gets current JPEG after ACK: expected ${expected}, actual ${rgb}`);
            }
        } finally {
            viewer.socket.destroy();
            await paint(0x00ff00);
        }
    }
}

function videoFrames(viewer, expectedEncoder = 'libx264') {
    if (viewer.errors.length) throw viewer.errors[0];
    const frames = [];
    let pending, size, previous;
    for (const message of viewer.messages) {
        if (pending) assert.equal(message.opcode, 2, 'format metadata immediately precedes its binary frame');
        if (message.opcode === 1) {
            const value = JSON.parse(message.payload);
            if (value.error) throw new Error(value.error);
            if (value.type === 'desktop_size') size = value;
            if (value.type === 'desktop_format') pending = value;
        } else if (message.opcode === 2) {
            assert.ok(pending, 'every binary frame has its own metadata');
            const format = pending, packet = message.payload;
            pending = undefined;
            if (format.codec === 'jpeg') {
                assert.deepEqual([format.encoder, format.preset], ['builtin', 'auto']);
                frames.push({ format, packet, rect: jpegRect(packet), received: message.received });
                continue;
            }
            assert.deepEqual([format.codec, format.video_protocol, format.encoder, format.bitstream],
                ['h264', 1, expectedEncoder, 'annexb']);
            if (expectedEncoder === 'rust') {
                assert.deepEqual(format.color_space, { primaries: 'smpte170m', transfer: 'smpte170m', matrix: 'smpte170m', fullRange: false },
                    'Rust explicitly declares its actual BT.601 limited-range conversion');
                assert.ok(Number.isInteger(format.quality) && format.quality >= 10 && format.quality <= 100, 'native metadata gives the effective Quality');
            }
            assert.ok(size, 'H.264 follows the announced desktop size');
            const rect = [0, 4, 8, 12].map(offset => packet.readInt32LE(offset));
            assert.deepEqual(rect, [0, 0, size.width, size.height], 'H.264 is one full desktop frame');
            assert.deepEqual([format.width, format.height], rect.slice(2));
            assert.deepEqual([format.coded_width, format.coded_height], rect.slice(2).map(n => (n + 1) & ~1));
            assert.equal(format.packet_bytes, packet.length, 'metadata counts the rectangle header too');
            assert.ok(packet.length > 16 && packet.length <= 24 * 1024 * 1024, 'bounded nonempty access unit');
            for (const key of ['stream_id', 'sequence', 'timestamp']) {
                assert.ok(Number.isSafeInteger(format[key]) && format[key] > 0, `positive safe ${key}`);
            }
            assert.match(format.codec_string, /^avc1\.[0-9A-F]{6}$/);
            const units = annexBUnits(packet.subarray(16));
            assert.ok(units.some(unit => [1, 5].includes(unit.type)), 'access unit has coded picture data');
            assert.equal(format.key, units.some(unit => unit.type === 5), 'key flag agrees with the actual IDR');
            if (!previous || previous.stream_id !== format.stream_id) assert.equal(format.key, true, 'new stream starts on an IDR');
            if (previous) {
                assert.equal(format.sequence, previous.sequence + 1, 'ordered contiguous H.264 sequence');
                assert.ok(format.timestamp > previous.timestamp, 'capture timestamps advance in microseconds');
                assert.ok(format.stream_id >= previous.stream_id, 'stream IDs never move backwards');
            }
            if (format.key) {
                const sps = units.find(unit => unit.type === 7);
                assert.ok(sps?.data.length >= 4 && units.some(unit => unit.type === 8), 'every IDR includes SPS and PPS');
                assert.equal(format.codec_string, 'avc1.' + sps.data.subarray(1, 4).toString('hex').toUpperCase(), 'codec string comes from the actual SPS');
            }
            previous = format;
            frames.push({ format, packet, rect, received: message.received });
        }
    }
    return frames;
}

function decodeVideoFrames(ffmpeg, frames) {
    assert.ok(path.isAbsolute(ffmpeg), 'independent decoder uses the installed absolute FFmpeg, never the server PATH stub');
    assert.ok(frames.length > 0 && frames.every(frame => frame.format.codec === 'h264'));
    const [width, height] = frames[0].rect.slice(2);
    assert.ok(frames.every(frame => frame.rect[2] === width && frame.rect[3] === height));
    // Native CQP does not include colour VUI. Configure the independent decoder
    // from the strictly checked wire colour space, just as WebCodecs must do.
    const color = frames[0].format.encoder === 'rust'
        ? ['-colorspace', 'smpte170m', '-color_primaries', 'smpte170m', '-color_trc', 'smpte170m', '-color_range', 'tv'] : [];
    // 4:2:0 encoders repeat/pad odd visible edges to even. Crop the same visible
    // rectangle as the browser after RGB conversion, without chroma rounding.
    const crop = width % 2 || height % 2 ? ['-vf', `format=rgb24,crop=${width}:${height}:0:0:exact=1`] : [];
    const rgb = execFileSync(ffmpeg, ['-hide_banner', '-loglevel', 'error', '-xerror', '-threads', '1', '-filter_threads', '1',
        ...color, '-f', 'h264', '-i', 'pipe:0', '-map', '0:v:0', '-an', '-fps_mode', 'passthrough',
        ...crop, '-threads', '1', '-pix_fmt', 'rgb24', '-f', 'rawvideo', 'pipe:1'], {
        input: Buffer.concat(frames.map(frame => frame.packet.subarray(16))), timeout: 15000,
        maxBuffer: (frames.length + 1) * width * height * 3
    });
    assert.equal(rgb.length, frames.length * width * height * 3, 'real decoder produces exactly one visible image per packet');
    return rgb;
}

function verifyDecodedColors(ffmpeg, frames, expected) {
    assert.equal(frames.length, expected.length);
    const [width, height] = frames[0].rect.slice(2);
    const rgb = decodeVideoFrames(ffmpeg, frames);
    for (const [index, color] of expected.entries()) {
        const want = [color >> 16 & 255, color >> 8 & 255, color & 255];
        // Stay away from the synthetic desktop's cursor, but inspect three
        // distant locations so a stale or partially updated image cannot pass.
        for (const [x, y] of [[64, 64], [320, 120], [576, 400]]) {
            const offset = (index * width * height + y * width + x) * 3;
            const pixel = [...rgb.subarray(offset, offset + 3)];
            assert.ok(pixel.every((channel, c) => Math.abs(channel - want[c]) < 35),
                `decoded H.264 frame ${index} pixel ${x},${y}: expected ${want}, got ${pixel}`);
        }
    }
}

async function serverChildren(server) {
    // Only inspect children of this smoke's private manager, never unrelated
    // FFmpeg processes. PPid is the thread-group parent even for Tokio workers.
    const children = await Promise.all((await fs.readdir('/proc')).filter(name => /^\d+$/.test(name)).map(async name => {
        try {
            const status = await fs.readFile(`/proc/${name}/status`, 'utf8');
            if (Number(status.match(/^PPid:\s*(\d+)/m)?.[1]) !== server.pid) return undefined;
            const command = (await fs.readFile(`/proc/${name}/cmdline`, 'utf8')).split('\0');
            return { pid: Number(name), program: command[0], args: command.slice(1).filter(Boolean) };
        } catch (error) { if (['ENOENT', 'ESRCH'].includes(error.code)) return undefined; throw error; }
    }));
    return children.filter(child => child !== undefined).sort((a, b) => a.pid - b.pid);
}

async function encoderChildren(server, ffmpeg) {
    return (await serverChildren(server)).filter(child => child.program === ffmpeg).map(child => child.pid);
}

async function processGone(pid) {
    try { await fs.access(`/proc/${pid}`); return false; }
    catch (error) { if (error.code === 'ENOENT') return true; throw error; }
}

function assertViewerOpen(viewer, label) {
    assert.deepEqual(viewer.errors.map(error => error.message), [], `${label}: healthy socket`);
    assert.equal(viewer.messages.some(message => message.opcode === 8), false, `${label}: no WebSocket close/reconnect`);
    assert.equal(viewer.socket.destroyed || viewer.socket.readableEnded, false, `${label}: original socket remains open`);
}

async function closeViewer(viewer) {
    if (!viewer.socket.destroyed) {
        const closed = once(viewer.socket, 'close');
        viewer.socket.destroy();
        await closed;
    }
    // Let the remote peer observe FIN/RST and release its capture worker. This
    // is not a retry on capture_busy: leaking a slot still fails cycle five.
    await pause(100);
}

async function benchmarkNativeH264(base, cookie, paint, ffmpeg, preset, holdAck) {
    const count = 24, seed = 0x5eed, reports = [];
    for (const fast of [false, true]) {
        await paint(seed, 'SCROLL');
        const viewer = await desktopSocket(base, cookie, { backend: 'x11', codec: 'h264', video_protocol: 1,
            encoder: 'rust', preset, fast_mode: fast, fps: 60, quality: 70, scale: 1, monitor: 1,
            frame_ack: true, frame_window: 1 });
        try {
            const frames = () => videoFrames(viewer, 'rust');
            const next = index => until(() => frames()[index], 'Fast scrolling H.264 ' + index);
            const first = await next(0), elapsed = [], sizes = [];
            for (let i = 1; i <= count; i++) {
                if (holdAck) {
                    await paint(seed + i, 'SCROLL'); await pause(200);
                    assert.equal(frames().length, i, 'native scrolling waits for ACK');
                }
                const began = performance.now();
                viewer.send({ type: 'frame_ack' });
                if (!holdAck) await paint(seed + i, 'SCROLL');
                const frame = await next(i);
                elapsed.push(frame.received - began); sizes.push(frame.packet.length - 16);
            }
            const all = frames(), rgb = decodeVideoFrames(ffmpeg, all), frameBytes = 640 * 480 * 3;
            for (let i = 0; i < all.length; i++) {
                const at = i * frameBytes + (32 * 640 + 616) * 3;
                const pixel = [...rgb.subarray(at, at + 3)], red = (seed + i) % 2;
                assert.ok(pixel[red ? 0 : 2] > 180 && pixel[red ? 2 : 0] < 60, `fresh native scroll marker ${i}: ${pixel}`);
            }
            assertViewerOpen(viewer, 'Fast scrolling');
            elapsed.sort((a, b) => a - b);
            reports.push({ fast, updates: count, fixtureFps: Number((count * 1000 / (all.at(-1).received - first.received)).toFixed(1)),
                meanBytes: Math.round(sizes.reduce((a, b) => a + b, 0) / count),
                p50Ms: Number(elapsed[Math.floor(count * .5)].toFixed(1)), p95Ms: Number(elapsed[Math.floor(count * .95)].toFixed(1)) });
        } finally { await closeViewer(viewer); }
    }
    console.log(`Rust H.264 equal 640x480 SCROLL fixture, Fast off/on (${holdAck ? '200 ms ACK delay' : 'paint/ACK paced'}, not an encoder FPS guarantee): ${JSON.stringify(reports)}.`);
}

async function verifyNativeH264(base, cookie, capabilities, paint, snapshot, frameColor, server, ffmpeg) {
    verifyJpegCapabilities(capabilities);
    assert.equal(capabilities.video_protocol, 1);
    assert.equal(capabilities.h264?.available, true, 'built-in H.264 works without enabling FFmpeg');
    assert.equal(capabilities.video_framing.encoder_aliases.auto, 'rust');
    assert.equal(capabilities.video_framing.encoder_aliases.cpu, 'rust');
    assert.equal(capabilities.video_framing?.header_bytes, 16);
    const cpu = capabilities.codecs.find(item => item.codec === 'h264' && item.encoder === 'rust');
    assert.ok(cpu, 'Rust CPU H.264 is advertised without an external encoder');
    verifyRustCodec(cpu);
    // Only request actual advertised native presets; do not assume Rust
    // implements libx264's many speed/quality levels. Two effective speeds are
    // needed to test a real preset-only restart and Fast preference restoration.
    const manualPreset = ['veryfast', 'fast'].find(preset => cpu.presets.includes(preset));
    assert.ok(manualPreset, 'Rust advertises a distinct manual preset as well as ultrafast');
    const config = { backend: 'x11', fps: 6, quality: 70, scale: 1, monitor: 1,
        frame_ack: true, frame_window: 1, codec: 'h264', video_protocol: 1,
        encoder: 'rust', preset: 'ultrafast', fast_mode: false };
    const viewers = [], frames = viewer => videoFrames(viewer, 'rust');
    const text = viewer => viewer.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload));
    const noChildren = async label => assert.deepEqual(await serverChildren(server), [], `${label}: Rust H.264 starts no child process`);
    const open = async patch => {
        const viewer = await desktopSocket(base, cookie, { ...config, ...patch });
        viewers.push(viewer); return viewer;
    };
    const next = (viewer, index) => until(() => {
        assertViewerOpen(viewer, 'protocol-1 frame ' + index);
        return frames(viewer)[index];
    }, 'native protocol-1 frame ' + index);
    const updateBlocked = async (viewer, patch, label) => {
        const before = frames(viewer), last = before.at(-1);
        assert.ok(last, 'a previous image still owns the single ACK credit');
        viewer.send(patch);
        await pause(350);
        assertViewerOpen(viewer, label);
        assert.equal(frames(viewer).length, before.length, `${label} preserves the outstanding ACK`);
        await noChildren(label);
        viewer.send({ type: 'frame_ack' });
        const frame = await next(viewer, before.length);
        assert.equal(frame.format.codec, 'h264', `${label} does not silently fall back to JPEG`);
        assert.equal(frame.format.key, true, `${label} starts on an independent IDR`);
        assert.ok(frame.format.stream_id > last.format.stream_id, `${label} restarts the stream`);
        await pause(200);
        assert.equal(frames(viewer).length, before.length + 1, `${label} consumes exactly one ACK credit`);
        assertViewerOpen(viewer, label);
        return frame;
    };
    try {
        await noChildren('capability discovery');
        await paint(0x00ff00);
        const viewer = await open({}), first = await next(viewer, 0), expected = [0x00ff00];
        assert.equal(first.format.preset, 'ultrafast');
        assert.equal(text(viewer).find(value => value.type === 'capabilities').frame_window, 1);
        await noChildren('first real native IDR');
        await paint(0xffff00); await pause(250); await paint(0x0000ff); await pause(250);
        assert.equal(frames(viewer).length, 1, 'native encoder waits for decode ACK instead of queuing old paints');
        const acknowledgedAt = performance.now();
        viewer.send({ type: 'frame_ack' });
        const fresh = await next(viewer, 1); expected.push(0x0000ff);
        assert.ok(fresh.received - acknowledgedAt < 3000, 'native current frame resumes promptly after delayed ACK');
        // Permit up to 60 changed pictures rather than assuming libx264's GOP
        // implementation. Every picture still uses this one encoder/stream.
        for (let i = 0; i < 60; i++) {
            const color = i % 2 ? 0x00ff00 : 0xff0000;
            await paint(color); viewer.send({ type: 'frame_ack' });
            await next(viewer, expected.length); expected.push(color);
            if (expected.length >= 15 && frames(viewer).filter(frame => frame.format.key).length >= 2) break;
        }
        const original = frames(viewer), deltas = original.filter(frame => !frame.format.key);
        assert.ok(deltas.length > 0, 'persistent Rust encoder emits real delta pictures');
        assert.ok(deltas.some(frame => sliceTypes(frame.packet.subarray(16)).includes(0)), 'delta access units contain actual inter-predicted P slices, not only non-IDR intra pictures');
        assert.ok(original.every(frame => frame.packet.length - 16 < frame.rect[2] * frame.rect[3] * 3 / 8),
            'IDR and delta pictures genuinely compress the desktop instead of sending raw H.264 PCM payloads');
        assert.ok(original.filter(frame => frame.format.key).length >= 2, 'periodic IDR arrives without restarting the native stream');
        assert.ok(original.every(frame => frame.format.stream_id === first.format.stream_id));
        await noChildren('persistent delta/GOP stream');
        verifyDecodedColors(ffmpeg, original, expected);
        const periodicIndex = original.findIndex((frame, index) => index > 0 && frame.format.key);
        verifyDecodedColors(ffmpeg, [original[periodicIndex]], [expected[periodicIndex]]);

        const presetRestart = await updateBlocked(viewer, { preset: manualPreset }, 'preset-only update');
        assert.equal(presetRestart.format.preset, manualPreset, 'metadata names the actual advertised native preset');
        verifyDecodedColors(ffmpeg, [presetRestart], [expected.at(-1)]);
        await closeViewer(viewer);

        // The exact same detailed page is encoded as the first IDR at each
        // quality. A lossless XGetImage of our own fixture is the source oracle;
        // checking JSON or different pictures would miss an ignored slider.
        const seed = 0x51f00d;
        await paint(seed, 'SCROLL');
        const reference = await snapshot();
        const detailed = await open({ quality: 10, preset: manualPreset });
        const sample = (frame, quality) => {
            assert.equal(frame.format.key, true);
            assert.equal(frame.format.quality, quality, 'native metadata reports the effective requested/forced Quality');
            const decoded = decodeVideoFrames(ffmpeg, [frame]);
            const error = imageError(reference, decoded, 640, 480, { x: 8, y: 0, width: 584, height: 480 });
            return { quality, bytes: frame.packet.length - 16, error };
        };
        const q10 = await next(detailed, 0);
        const q55 = await updateBlocked(detailed, { quality: 55 }, 'quality-only Q10→Q55');
        const q100 = await updateBlocked(detailed, { quality: 100 }, 'quality-only Q55→Q100');
        const quality = [sample(q10, 10), sample(q55, 55), sample(q100, 100)];
        assertQualityInfluence(quality);
        assert.deepEqual(await snapshot(), reference, 'quality comparisons use an unchanged fixed-seed SCROLL source');

        const forcedFast = await updateBlocked(detailed, { fast_mode: true }, 'Fast enable');
        assert.equal(forcedFast.format.preset, 'ultrafast', 'Fast uses the fastest native preset');
        const fastSample = sample(forcedFast, 30);
        assert.ok(quality[2].bytes > fastSample.bytes * 1.02 && quality[2].error.lumaMse < fastSample.error.lumaMse * .95,
            'Fast has a real lower-quality, lower-bandwidth encoded result');
        const manual = await updateBlocked(detailed, { quality: 55, fast_mode: false }, 'manual Quality after Fast');
        assert.equal(manual.format.preset, manualPreset, 'manual Quality disables Fast without losing the chosen preset');
        const restored = sample(manual, 55), middle = quality[1];
        assert.ok(Math.abs(restored.bytes - middle.bytes) <= Math.max(128, middle.bytes * .10),
            `manual Q55 restores its real IDR size after Fast: ${restored.bytes} vs ${middle.bytes} B`);
        for (const metric of ['lumaMse', 'edgeMse']) {
            assert.ok(Math.abs(restored.error[metric] - middle.error[metric]) <= Math.max(.1, middle.error[metric] * .10),
                `manual Q55 restores its decoded ${metric} after Fast, not the forced Fast quality`);
        }
        assert.equal(text(detailed).some(value => value.type === 'codec_fallback'), false);
        console.log(`Rust H.264 fixed-seed SCROLL first-IDR Quality regression (decoded lower MSE is better): ${JSON.stringify(quality.map(value => ({
            quality: value.quality, bytes: value.bytes, lumaMse: Number(value.error.lumaMse.toFixed(3)), edgeMse: Number(value.error.edgeMse.toFixed(3)) })))}; Fast ${fastSample.bytes} B, restored manual Q55 ${restored.bytes} B.`);
        await closeViewer(detailed);

        // More cycles than available permits, with both default/CPU aliases.
        await paint(0x00ff00);
        for (const encoder of ['auto', 'cpu', 'rust', 'auto', 'cpu']) {
            const replacement = await open({ encoder }), frame = await next(replacement, 0);
            assert.equal(frame.format.encoder, 'rust', `${encoder} selects the native backend`);
            assert.equal(frame.format.key, true);
            verifyDecodedColors(ffmpeg, [frame], [0x00ff00]);
            await noChildren('disconnect/slot cycle ' + encoder);
            await closeViewer(replacement);
        }
        for (const request of [
            { codec: 'h264', video_protocol: undefined }, { codec: 'h264', video_protocol: 2 },
            { codec: 'h264', encoder: 'unsupported' }, { codec: 'h265', encoder: 'libx265' },
            { codec: 'av1' }, { codec: 'unknown' }
        ]) {
            const legacy = await open(request);
            const frame = await until(() => jpegFrames(legacy)[0], 'native legacy negotiation stays on JPEG');
            const rgb = frameColor(frame.packet);
            assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `legacy request gets current JPEG: ${rgb}`);
            assert.equal(text(legacy).some(value => value.type === 'codec_fallback'), false, 'unnegotiated legacy requests never start an H.264 encoder');
            await noChildren('legacy JPEG negotiation');
            await closeViewer(legacy);
        }
        // Explicit external encoders stay optional, not aliases for Rust. With
        // FFmpeg disabled they must announce JPEG fallback without invoking it.
        for (const encoder of ['libx264', 'gpu']) {
            const external = await open({ encoder }), frame = await next(external, 0);
            assert.equal(frame.format.codec, 'jpeg', `disabled optional ${encoder} falls back to JPEG`);
            const notice = text(external).find(value => value.type === 'codec_fallback');
            assert.deepEqual([notice?.requested_codec, notice?.codec], ['h264', 'jpeg']);
            assert.ok(typeof notice.reason === 'string' && notice.reason.length > 0);
            const rgb = frameColor(frame.packet);
            assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `disabled ${encoder} gets current JPEG: ${rgb}`);
            await noChildren('disabled optional ' + encoder);
            await closeViewer(external);
        }
        if (['1', 'ack'].includes(process.env.NATIVE_REMOTE_BENCH)) {
            await benchmarkNativeH264(base, cookie, paint, ffmpeg, manualPreset, process.env.NATIVE_REMOTE_BENCH === 'ack');
        }
        await noChildren('native completion');
        console.log(`Built-in Rust protocol-1 smoke passed: ${original.length} real decoded green/blue/red frames, compressed P slices, independent periodic IDR with inline SPS/PPS, delayed ACK freshness, preset/Quality-only restart with credit/socket preservation, measurable Q10/Q55/Q100 detail and Fast/manual restoration, five disconnect/auto/CPU slot cycles, and legacy/disabled-FFmpeg JPEG negotiation. GPU encoding is not tested.`);
    } finally {
        for (const viewer of viewers) viewer.socket.destroy();
    }
}

async function verifyFfmpegH264(base, cookie, capabilities, paint, frameColor, server, ffmpeg) {
    assert.equal(capabilities.video_protocol, 1);
    assert.equal(capabilities.h264?.available, true, 'real FFmpeg has H.264 support');
    assert.equal(capabilities.video_framing?.header_bytes, 16);
    const cpu = capabilities.codecs.find(item => item.codec === 'h264' && item.encoder === 'libx264');
    assert.ok(cpu, 'CPU libx264 is advertised');
    assert.deepEqual([cpu.hardware, cpu.device, cpu.video_protocol, cpu.bitstream], [false, 'cpu', 1, 'annexb']);
    assert.ok(cpu.presets.includes('ultrafast') && cpu.presets.includes('veryfast'));
    assert.deepEqual(await encoderChildren(server, ffmpeg), [], 'capability probe has been reaped');
    const config = { backend: 'x11', fps: 6, quality: 70, scale: 1, monitor: 1,
        frame_ack: true, frame_window: 1, codec: 'h264', video_protocol: 1, encoder: 'libx264', preset: 'ultrafast', fast_mode: false };
    const children = new Set(), viewers = [];
    const open = async patch => {
        const viewer = await desktopSocket(base, cookie, { ...config, ...patch });
        viewers.push(viewer);
        return viewer;
    };
    const child = async () => {
        const pids = await until(async () => {
            const pids = await encoderChildren(server, ffmpeg);
            return pids.length === 1 && pids;
        }, 'one persistent FFmpeg encoder');
        children.add(pids[0]);
        return pids[0];
    };
    const text = viewer => viewer.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload));
    const gone = pid => until(() => processGone(pid), 'FFmpeg child reaped after restart/disconnect');
    const next = (viewer, index) => until(() => videoFrames(viewer)[index], `protocol-1 frame ${index}`);
    try {
        await paint(0x00ff00);
        const viewer = await open({});
        const first = await next(viewer, 0), firstPid = await child();
        assert.equal(first.format.preset, 'ultrafast');
        assert.equal(text(viewer).find(value => value.type === 'capabilities').frame_window, 1);
        const expected = [0x00ff00];
        await paint(0xffff00); await pause(200); await paint(0x0000ff); await pause(200);
        assert.equal(videoFrames(viewer).length, 1, 'H.264 waits for the decode ACK instead of queuing stale paints');
        viewer.send({ type: 'frame_ack' });
        await next(viewer, 1); expected.push(0x0000ff);
        // More than one GOP: validate delta pictures and a periodic independent
        // IDR, not just a newly spawned encoder's first image.
        for (let i = 0; i < 13; i++) {
            const color = i % 2 ? 0x00ff00 : 0xff0000;
            await paint(color); viewer.send({ type: 'frame_ack' });
            await next(viewer, expected.length); expected.push(color);
        }
        const original = videoFrames(viewer);
        assert.ok(original.some(frame => !frame.format.key), 'persistent encoder emits delta frames');
        assert.ok(original.filter(frame => frame.format.key).length >= 2, 'periodic keyframe arrives without a restart');
        assert.ok(original.every(frame => frame.format.stream_id === first.format.stream_id));
        assert.deepEqual(await encoderChildren(server, ffmpeg), [firstPid], 'all frames reuse one encoder');

        // No codec/encoder/paint change: a preset-only update must restart, even
        // while the preceding image still owns the single flow-control credit.
        viewer.send({ preset: 'veryfast' });
        await gone(firstPid);
        assert.equal(videoFrames(viewer).length, original.length, 'preset update preserves the outstanding ACK');
        viewer.send({ type: 'frame_ack' });
        const restarted = await next(viewer, original.length), restartedPid = await child();
        assert.equal(restarted.format.preset, 'veryfast');
        assert.ok(restarted.format.stream_id > first.format.stream_id, 'preset-only restart changes the stream ID');
        assert.equal(restarted.format.key, true);
        assert.notEqual(restartedPid, firstPid);

        // Interrupt only our own encoder to exercise the advertised runtime
        // fallback (different from a legacy client never negotiating H.264).
        process.kill(restartedPid, 'SIGKILL');
        await paint(0x00ff00); viewer.send({ type: 'frame_ack' });
        const fallback = await next(viewer, original.length + 1);
        assert.equal(fallback.format.codec, 'jpeg');
        const notice = text(viewer).find(value => value.type === 'codec_fallback');
        assert.deepEqual([notice?.requested_codec, notice?.codec], ['h264', 'jpeg']);
        assert.ok(typeof notice.reason === 'string' && notice.reason.length > 0);
        const noticeAt = viewer.messages.findIndex(message => message.opcode === 1 && JSON.parse(message.payload).type === 'codec_fallback');
        assert.equal(JSON.parse(viewer.messages[noticeAt + 1].payload).codec, 'jpeg', 'fallback notice precedes JPEG metadata');
        assert.equal(viewer.messages[noticeAt + 2].opcode, 2);
        const green = frameColor(fallback.packet);
        assert.ok(green[1] > 180 && green[0] < 60 && green[2] < 60, `fallback decodes the current green desktop: ${green}`);
        await gone(restartedPid);
        await paint(0xff0000); viewer.send({ type: 'frame_ack' });
        const afterFallback = await next(viewer, original.length + 2);
        assert.equal(afterFallback.format.codec, 'jpeg');
        assert.equal(text(viewer).filter(value => value.type === 'codec_fallback').length, 1, 'failed encoder is not repeatedly restarted');
        assert.deepEqual(await encoderChildren(server, ffmpeg), []);
        viewer.socket.destroy();
        verifyDecodedColors(ffmpeg, original, expected);
        verifyDecodedColors(ffmpeg, [restarted], [expected.at(-1)]);
        const periodicIndex = original.findIndex((frame, index) => index > 0 && frame.format.key);
        verifyDecodedColors(ffmpeg, [original[periodicIndex]], [expected[periodicIndex]]);

        // Five independently opened/closed streams exceed the four-slot limit:
        // success proves disconnect returns both the child and capture permit.
        for (const encoder of Array(5).fill('libx264')) {
            await paint(0x00ff00);
            const replacement = await open({ encoder });
            const frame = await next(replacement, 0), pid = await child();
            assert.equal(frame.format.key, true);
            replacement.socket.destroy();
            await gone(pid);
            verifyDecodedColors(ffmpeg, [frame], [0x00ff00]);
        }

        for (const request of [
            { codec: 'h264', video_protocol: undefined }, { codec: 'h264', video_protocol: 2 },
            { codec: 'h264', encoder: 'unsupported' }, { codec: 'h265', encoder: 'libx265' },
            { codec: 'av1' }, { codec: 'unknown' }
        ]) {
            const legacy = await open(request);
            const frame = await until(() => jpegFrames(legacy)[0], 'unnegotiated/unsupported codec uses JPEG');
            const rgb = frameColor(frame.packet);
            assert.ok(rgb[1] > 180 && rgb[0] < 60 && rgb[2] < 60, `legacy request gets fresh JPEG: ${rgb}`);
            assert.equal(text(legacy).some(value => value.type === 'codec_fallback'), false, 'legacy requests never start an H.264 encoder');
            assert.deepEqual(await encoderChildren(server, ffmpeg), []);
            legacy.socket.destroy();
        }
        for (const pid of children) await gone(pid);
        console.log(`CPU libx264 protocol-1 smoke passed: ${original.length} decoded ordered frames, delta/periodic IDR pictures, inline SPS/PPS, delayed ACK freshness, preset-only restart, runtime/legacy JPEG fallback, and five disconnect/slot-reuse cycles. GPU encoding is not tested.`);
    } finally {
        for (const viewer of viewers) viewer.socket.destroy();
    }
}

async function verifyLiveResize(binary) {
    const nativeH264 = process.env.NATIVE_REMOTE_H264 === '1';
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-remote-resize-'));
    let server, viewer, serverOutput = '';
    try {
        const frameColor = makeFrameColor(temporary);
        let ffmpeg;
        if (nativeH264) {
            for (const directory of (process.env.PATH || '').split(path.delimiter).filter(Boolean)) {
                const candidate = path.resolve(directory, 'ffmpeg');
                try { await fs.access(candidate, require('node:fs').constants.X_OK); ffmpeg = await fs.realpath(candidate); break; }
                catch (error) { if (!['ENOENT', 'EACCES'].includes(error.code)) throw error; }
            }
            assert.ok(ffmpeg && path.isAbsolute(ffmpeg), 'native resize needs an independent absolute FFmpeg decoder');
        }
        const home = path.join(temporary, 'home'), helpers = path.join(temporary, 'helpers');
        await fs.mkdir(home); await fs.mkdir(helpers);
        const dimensions = path.join(temporary, 'dimensions');
        async function resize(width, green = 255) {
            await fs.writeFile(dimensions + '.new', `${width} 64 ${green}`);
            await fs.rename(dimensions + '.new', dimensions);
        }
        await resize(64);
        // Supply deterministic capture bytes without accessing a real compositor
        // or display. The server still runs its real JPEG/Rust H.264 encoder.
        await fs.writeFile(path.join(helpers, 'grim'), `#!${process.execPath}
const fs = require('node:fs');
const [width, height, green] = fs.readFileSync(process.env.WINMNG_RESIZE_DIMENSIONS, 'utf8').trim().split(/\\s+/).map(Number);
const pixels = Buffer.alloc(width * height * 3);
for (let at = 0; at < pixels.length; at += 3) pixels[at + 1] = green;
process.stdout.write(Buffer.concat([Buffer.from('P6\\n' + width + ' ' + height + '\\n255\\n'), pixels]));
`, { mode: 0o755 });
        const env = { ...process.env, HOME: home, USERPROFILE: home, PATH: helpers + path.delimiter + process.env.PATH,
            WAYLAND_DISPLAY: 'winmng-test-resize', XDG_RUNTIME_DIR: temporary, WINMNG_RESIZE_DIMENSIONS: dimensions };
        delete env.DISPLAY; delete env.HOST; delete env.PORT; delete env.WINMNG_REMOTE_BACKEND;
        delete env.WINMNG_FFMPEG; delete env.WINMNG_FFMPEG_PATH;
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
        verifyJpegCapabilities(capabilities);
        const codec = nativeH264 ? { codec: 'h264', encoder: 'rust', video_protocol: 1, preset: 'ultrafast', fast_mode: false } : { codec: 'jpeg' };
        viewer = await desktopSocket(base, cookie, { backend: 'wayland', ...codec,
            fps: 10, scale: 1, quality: 70, monitor: 1, frame_ack: true, frame_window: 1 });
        const acknowledge = () => viewer.send({ type: 'frame_ack' });
        for (const [index, width] of [64, 65, 64, 64, 64].entries()) {
            const green = index % 2 ? 80 : 255;
            if (index) { await resize(width, green); acknowledge(); }
            const frames = () => nativeH264 ? videoFrames(viewer, 'rust') : jpegFrames(viewer);
            const frame = await until(() => frames()[index], 'live resize ' + (nativeH264 ? 'Rust H.264 ' : 'JPEG ') + index);
            assert.deepEqual(frame.rect, [0, 0, width, 64], 'wire header keeps the visible capture dimensions');
            let rgb;
            if (nativeH264) {
                const latest = frames(), start = latest.findLastIndex(value => value.format.stream_id !== frame.format.stream_id) + 1;
                assert.equal(frame.format.key, index < 3, 'dimension change resets native prediction; same size retains it');
                const decoded = decodeVideoFrames(ffmpeg, latest.slice(start));
                rgb = [...decoded.subarray(decoded.length - width * 64 * 3 + (32 * width + 32) * 3)].slice(0, 3);
            } else rgb = frameColor(frame.packet);
            assert.ok(Math.abs(rgb[1] - green) < 15 && rgb[0] < 15 && rgb[2] < 15, `current green fixture: ${rgb}`);
        }
        const sizes = viewer.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload))
            .filter(message => message.type === 'desktop_size').map(message => [message.width, message.height]);
        assert.deepEqual(sizes, [[64, 64], [65, 64], [64, 64]], 'announce only actual desktop size changes');
        await fs.unlink(dimensions);
        acknowledge();
        const failure = await until(() => viewer.messages.filter(item => item.opcode === 1)
            .map(item => JSON.parse(item.payload)).find(message => message.error), 'capture interruption');
        assert.equal(failure.code, 'capture_error');
        console.log(`Live ${nativeH264 ? 'Rust H.264' : 'JPEG'} resize 64→65→64, same-size updates and capture error classification passed.`);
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
    const nativeH264 = process.env.NATIVE_REMOTE_H264 === '1';
    const ffmpegH264 = process.env.NATIVE_REMOTE_H264 === 'ffmpeg';
    const h264Only = nativeH264 || ffmpegH264;
    const gesturesOnly = process.env.NATIVE_REMOTE_GESTURES_ONLY === '1';
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-native-remote-'));
    let xvfb, fixture, server, relay, desktop, control, secondDesktop, secondControl, blockedVideo;
    let serverOutput = '', relayOutput = '', fixtureErrors = '';
    const viaRelay = process.env.NATIVE_REMOTE_RELAY === '1';
    const events = [];
    try {
        const frameColor = makeFrameColor(temporary);
        const home = path.join(temporary, 'home'), stubs = path.join(temporary, 'helpers');
        await fs.mkdir(home); await fs.mkdir(stubs);
        const source = path.join(temporary, 'fixture.c'), executable = path.join(temporary, 'fixture');
        await fs.writeFile(source, fixtureSource);
        await run('cc', ['-O2', source, '-o', executable, '-lX11']);
        const trace = path.join(temporary, 'legacy-helper.log');
        let ffmpeg;
        if (h264Only) {
            for (const directory of (process.env.PATH || '').split(path.delimiter).filter(Boolean)) {
                const candidate = path.resolve(directory, 'ffmpeg');
                try { await fs.access(candidate, require('node:fs').constants.X_OK); ffmpeg = await fs.realpath(candidate); break; }
                catch (error) { if (!['ENOENT', 'EACCES'].includes(error.code)) throw error; }
            }
            assert.ok(ffmpeg && path.isAbsolute(ffmpeg), 'NATIVE_REMOTE_H264 requires an absolute installed FFmpeg decoding oracle');
            assert.match(await run(ffmpeg, ['-hide_banner', '-decoders']), /\bV\S*\s+h264\s/, 'independent installed FFmpeg includes an H.264 decoder');
            if (ffmpegH264) {
                assert.match(await run(ffmpeg, ['-hide_banner', '-encoders']), /\bV\S*\s+libx264\s/, 'optional FFmpeg mode requires the CPU libx264 encoder');
            }
        }
        for (const name of ffmpegH264 ? ['xdotool', 'xclip'] : ['xdotool', 'xclip', 'ffmpeg']) {
            await fs.writeFile(path.join(stubs, name), '#!/bin/sh\nprintf "%s\\n" "$0" >> "$WINMNG_LEGACY_HELPER_LOG"\nexit 97\n', { mode: 0o755 });
        }
        let xvfbOutput = '';
        xvfb = spawn('Xvfb', ['-displayfd', '1', '-screen', '0', '640x480x24', '-nolisten', 'tcp', '-noreset', '-ac'], { stdio: ['ignore', 'pipe', 'pipe'] });
        xvfb.stdout.on('data', bytes => { xvfbOutput += bytes; });
        const display = ':' + await until(() => xvfbOutput.match(/^(\d+)\s/m)?.[1], 'isolated X server');
        const snapshotPath = path.join(temporary, 'fixture-reference.rgb');
        const env = { ...process.env, HOME: home, USERPROFILE: home, DISPLAY: display, XAUTHORITY: '', LC_ALL: 'C.utf8', PATH: stubs + path.delimiter + process.env.PATH, WINMNG_LEGACY_HELPER_LOG: trace, WINMNG_NATIVE_SNAPSHOT: snapshotPath, WINMNG_RELAY_TOKEN: crypto.randomBytes(24).toString('hex') };
        if (ffmpegH264) { env.WINMNG_FFMPEG = '1'; env.WINMNG_FFMPEG_PATH = ffmpeg; }
        else { delete env.WINMNG_FFMPEG; delete env.WINMNG_FFMPEG_PATH; }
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
            assert.equal(machine.connect_url, `/winmng/${machine.id}/web/`, 'client API supplies its scoped Connect link');
            assert.ok(relayHome.includes('item.connect_url'), 'relay web page renders Connect links from the client API');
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
        assert.equal(codecCapabilities.max_in_flight_bytes, 48 * 1024 * 1024);
        assert.equal(codecCapabilities.refresh, true);
        if (!h264Only) verifyJpegCapabilities(codecCapabilities);
        const paint = async (color, operation = 'PAINT') => {
            const mark = events.length;
            fixture.stdin.write(operation + ' ' + color.toString(16).padStart(6, '0') + '\n');
            await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === color), 'fixture desktop repaint');
        };
        const snapshot = async () => {
            const mark = events.length;
            fixture.stdin.write('SNAPSHOT\n');
            await until(() => events.slice(mark).some(event => event.kind === 'snapshot'), 'lossless snapshot of the private fixture');
            const rgb = await fs.readFile(snapshotPath);
            assert.equal(rgb.length, 640 * 480 * 3, 'lossless fixture has exact RGB24 dimensions');
            return rgb;
        };
        if (h264Only) {
            if (nativeH264) await verifyNativeH264(base, cookie, codecCapabilities, paint, snapshot, frameColor, server, ffmpeg);
            else await verifyFfmpegH264(base, cookie, codecCapabilities, paint, frameColor, server, ffmpeg);
            assert.equal(await fs.readFile(trace, 'utf8').catch(error => { if (error.code === 'ENOENT') return ''; throw error; }), '',
                nativeH264 ? 'native server never invokes FFmpeg, xdotool or xclip (including optional disabled encoder requests)' : 'optional FFmpeg encoding still uses native capture, not external X11 helpers');
            console.log(`${nativeH264 ? 'Built-in Rust' : 'Optional FFmpeg/libx264'} H.264 smoke passed ${viaRelay ? 'through outbound relay' : 'directly'} with isolated X11 and temporary data.`);
            return;
        }
        if (['1', 'ack'].includes(process.env.NATIVE_REMOTE_BENCH)) {
            return await benchmarkScrolling(base, cookie, paint, frameColor, process.env.NATIVE_REMOTE_BENCH === 'ack');
        }
        if (!gesturesOnly) {
            await paint(0x00ff00);
            await verifyFrameWindow(base, cookie, codecCapabilities, paint, frameColor);
            await verifyJpeg(base, cookie, paint, frameColor);
            assert.equal(await fs.readFile(trace, 'utf8').catch(error => { if (error.code === 'ENOENT') return ''; throw error; }), '', 'no invocation of external capture/encoding helpers');
            console.log(`Native X11 JPEG smoke passed ${viaRelay ? 'through outbound relay' : 'directly'} with legacy requests, damage rectangles, idle suppression and fresh pixels after delayed ACKs.`);
        }
        if (process.env.NATIVE_REMOTE_CODECS_ONLY === '1') {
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
        // Run the controller embedded in this exact binary through the real
        // input API, never through the user's desktop. Browser event ownership
        // is covered separately by remote_browser_smoke.cjs.
        const viewerResponse = await fetch(base + '/monitor', { headers: { cookie }, signal: AbortSignal.timeout(10000) });
        assert.equal(viewerResponse.status, 200);
        const viewerHtml = await viewerResponse.text();
        const touchFrom = viewerHtml.indexOf('    function createDesktopTouchController(');
        const touchTo = viewerHtml.indexOf('    const desktopTouch =', touchFrom);
        assert.ok(touchFrom >= 0 && touchTo > touchFrom, 'binary embeds the touch controller being tested');
        const touchSandbox = vm.createContext({});
        vm.runInContext(viewerHtml.slice(touchFrom, touchTo), touchSandbox);
        const finger = (identifier, clientX, clientY) => ({ identifier, clientX, clientY });
        const touchPad = (relaxed = true) => {
            const packets = [], zooms = [];
            const timers = new Map();
            let clock = 1000, nextTimer = 0, sent = 0;
            const controller = touchSandbox.createDesktopTouchController({
                relaxedTap: () => relaxed,
                now: () => clock, getBounds: () => ({ width: 400, height: 200 }), getZoom: () => 2,
                zoom: value => zooms.push(value), send: (action, fields) => packets.push({ action, ...fields, monitor: 1 }),
                setTimeout(fn, delay) { timers.set(++nextTimer, { fn, due: clock + delay }); return nextTimer; },
                clearTimeout(id) { timers.delete(id); }
            });
            controller.sync({ x_percent: .35, y_percent: .4 });
            return { controller, packets, zooms, pendingTimers: () => timers.size,
                advance(ms) {
                    const target = clock + ms;
                    let callbacks = 0;
                    // Run newly scheduled due callbacks too, in deadline order,
                    // so a large advance cannot hide a trailing click timer.
                    for (;;) {
                        const next = [...timers].filter(([, timer]) => timer.due <= target)
                            .sort((a, b) => a[1].due - b[1].due || a[0] - b[0])[0];
                        if (!next) break;
                        assert.ok(++callbacks <= 1000, 'controller timers must settle');
                        const [id, timer] = next;
                        timers.delete(id); clock = timer.due; timer.fn();
                    }
                    clock = target;
                },
                async flush() {
                    // Keep the complete packet history for exact assertions,
                    // but inject each new packet into the isolated X server once.
                    while (sent < packets.length) await action(packets[sent++]);
                }
            };
        };
        for (const direction of [-1, 1]) {
            const pad = touchPad();
            pad.controller.start([finger(1, 80, 80)]); pad.controller.end([]);
            assert.deepEqual(pad.packets, [], 'tap before a two-finger join sends no precursor left click');
            pad.advance(350);
            pad.controller.start([finger(1, 80, 80)]);
            pad.advance(60);
            assert.deepEqual(pad.packets, [], 'second contact remains tentative before its partner joins');
            pad.controller.start([finger(1, 80, 80), finger(2, 160, 160)]);
            pad.controller.move([finger(1, 80, 80 + direction * 20), finger(2, 160, 160)]);
            pad.controller.move([finger(2, 160, 160 + direction * 12), finger(1, 80, 80 + direction * 20)]);
            pad.controller.end([]);
            assert.equal(pad.zooms.length, 0, 'staggered scroll does not pinch');
            assert.equal(pad.packets[0]?.action, 'mousemove', 'scroll explicitly establishes the remote cursor');
            const wheels = pad.packets.filter(packet => packet.action === 'scroll');
            assert.ok(wheels.length > 0 && wheels.every(packet => packet.delta * direction > 0));
            const expected = wheels.reduce((sum, packet) => sum + Math.abs(packet.delta) / 120, 0);
            mark = events.length;
            pad.advance(500);
            await pad.flush();
            const button = direction < 0 ? 5 : 4;
            await until(() => events.slice(mark).filter(event => event.kind === 'button' && event.button === button).length >= expected * 2, 'native two-finger wheel press and release');
            await pause(500);
            assert.ok(pad.packets.every(packet => ['mousemove', 'scroll'].includes(packet.action)), 'two-finger join suppresses precursor clicks and drag buttons, including delayed packets');
            assert.equal(pad.pendingTimers(), 0, 'two-finger join leaves no tentative tap or hold timer');
            const received = events.slice(mark).filter(event => event.kind === 'button');
            assert.equal(received.length, expected * 2);
            assert.ok(received.every(event => event.button === button && Math.abs(event.x - 224) <= 2 && Math.abs(event.y - 192) <= 2), 'wheel reaches the retained cursor, in the intended direction');
        }
        for (const kind of ['single', 'double']) {
            const pad = touchPad(kind === 'double');
            mark = events.length;
            pad.controller.start([finger(1, 80, 80)]); pad.controller.end([]);
            assert.deepEqual(pad.packets, [], `${kind}: first lift sends nothing immediately`);
            if (kind === 'single') {
                pad.advance(199);
                assert.deepEqual(pad.packets, [], 'single tap still sends nothing before the 200 ms deadline');
                pad.advance(1);
            } else {
                pad.advance(350);
                pad.controller.start([finger(2, 80, 80)]);
                assert.deepEqual(pad.packets, [], 'quick second contact suspends the pending first click');
                pad.advance(79);
                assert.deepEqual(pad.packets, [], 'neither quick tap clicks while the second contact crosses the original tap deadline');
                pad.controller.end([]);
            }
            const expected = kind === 'single' ? ['click'] : ['click', 'click'];
            assert.deepEqual(pad.packets.map(packet => packet.action), expected, `${kind}: clicks commit together at the intended deadline or terminal batch`);
            assert.equal(pad.pendingTimers(), 0, `${kind}: commit leaves no trailing timer`);
            await pad.flush();
            await until(() => events.slice(mark).filter(event => event.kind === 'button').length >= expected.length * 2, `native ${kind} tap clicks`);
            pad.advance(500);
            await pad.flush();
            await pause(500);
            assert.deepEqual(pad.packets.map(packet => packet.action), expected, `${kind}: no ghost click after delayed flush`);
            const buttons = events.slice(mark).filter(event => event.kind === 'button');
            assert.deepEqual(buttons.map(event => event.down), expected.flatMap(() => [true, false]), `${kind}: native click count remains exact after the delay`);
            assert.ok(buttons.every(event => event.button === 1 && Math.abs(event.x - 224) <= 2 && Math.abs(event.y - 192) <= 2), `${kind}: clicks stay at the retained remote cursor`);
        }
        for (const finish of ['hold', 'slide', 'cancel']) {
            const pad = touchPad();
            mark = events.length;
            pad.controller.start([finger(1, 80, 80)]);
            for (let i = 0; i < 12; i++) { pad.advance(10); pad.controller.move([finger(1, 80 + (i % 2 ? 0 : 2), 80)]); }
            pad.controller.end([]);
            assert.deepEqual(pad.packets, [], `${finish}: jitter-safe first tap sends no click`);
            pad.advance(350);
            assert.deepEqual(pad.packets, [], `${finish}: first click is still tentative before the second start`);
            pad.controller.start([finger(2, 110, 80)]);
            assert.deepEqual(pad.packets, [], `${finish}: second start suspends rather than flushes the first click`);
            if (finish === 'slide') {
                pad.advance(40);
                pad.controller.move([finger(2, 114, 80)]);
                assert.deepEqual(pad.packets.map(packet => packet.action), ['mousedown', 'mousemove'], '4 px slide presses before moving, without waiting for the hold timer');
            } else {
                pad.advance(119);
                assert.deepEqual(pad.packets, [], `${finish}: no click or press during the second-contact grace, even past the first deadline`);
                pad.advance(1);
                assert.deepEqual(pad.packets.map(packet => packet.action), ['mousedown'], `${finish}: held second contact emits only down at 120 ms`);
            }
            await pad.flush();
            await until(() => events.slice(mark).some(event => event.kind === 'button'), `${finish}: second contact holds native left button`);
            const firstButtons = events.slice(mark).filter(event => event.kind === 'button');
            assert.deepEqual(firstButtons.map(event => event.down), [true], `${finish}: native press has no precursor click/release`);
            assert.ok(firstButtons.every(event => event.button === 1 && Math.abs(event.x - 224) <= 2 && Math.abs(event.y - 192) <= 2), 'drag presses at the original remote cursor');
            pad.advance(650);
            await pad.flush();
            assert.deepEqual(pad.packets.filter(packet => packet.action !== 'mousemove').map(packet => packet.action), ['mousedown'], `${finish}: holding beyond all tap deadlines cannot emit a click`);
            if (finish === 'cancel') pad.controller.cancel();
            else {
                if (finish === 'hold') pad.controller.move([finger(2, 114, 80)]);
                pad.advance(25);
                pad.controller.move([finger(2, 130, 86)]);
                pad.controller.end([]);
            }
            await pad.flush();
            await until(() => events.slice(mark).filter(event => event.kind === 'button').length >= 2, `native touch ${finish} release`);
            // Deliver any late packet too: checking only the pre-delay buffer
            // would miss a real ghost click in the isolated X11 event stream.
            pad.advance(500);
            await pad.flush();
            await pause(500);
            assert.deepEqual(pad.packets.filter(packet => packet.action !== 'mousemove').map(packet => packet.action), ['mousedown', 'mouseup'], `${finish}: only down/moves/up, including 500 ms after release`);
            assert.equal(pad.packets[0]?.action, 'mousedown', 'drag presses before every move');
            assert.equal(pad.packets.at(-1)?.action, 'mouseup', 'drag ends with its one release');
            assert.equal(pad.pendingTimers(), 0, `${finish}: release leaves no trailing tap timer`);
            const dragEvents = events.slice(mark), buttons = dragEvents.filter(event => event.kind === 'button');
            assert.deepEqual(buttons.map(event => event.down), [true, false], `${finish}: native drag has exactly one press/release, never a precursor or ghost click`);
            assert.ok(buttons.every(event => event.button === 1), 'drag never emits another mouse button');
            if (finish === 'cancel') {
                assert.deepEqual(pad.packets.map(packet => packet.action), ['mousedown', 'mouseup'], 'stationary cancellation only releases the held button');
                assert.ok(Math.abs(buttons.at(-1).x - 224) <= 2 && Math.abs(buttons.at(-1).y - 192) <= 2, 'cancel releases at the unchanged retained cursor');
            } else {
                assert.ok(dragEvents.some(event => event.kind === 'motion' && event.state & 256 && event.x > 225), 'pointer moves while X11 Button1 is held');
                assert.ok(Math.abs(buttons.at(-1).x - 256) <= 2 && Math.abs(buttons.at(-1).y - 206) <= 2, 'drag releases at its final relative coordinate');
            }
        }
        console.log('Embedded mobile controller → real isolated X11 input passed: two-finger joins/short staggered scroll, deferred single/quick double-tap, click-free jitter-safe hold/slide/cancel, held motion and exact native press/release with 500 ms ghost checks.');
        if (gesturesOnly) {
            assert.equal(await fs.readFile(trace, 'utf8').catch(error => { if (error.code === 'ENOENT') return ''; throw error; }), '', 'mobile input never invokes external capture/input helpers');
            console.log(`Focused native mobile input smoke passed ${viaRelay ? 'through outbound relay' : 'directly'}; capture/network stress checks are excluded from this mode.`);
            return;
        }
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
        if (!viaRelay) {
            // Real manager routes have a 2 MiB default extractor limit. Even
            // an escaped body must carry a full 4 MiB UTF-8 clipboard.
            const exact = '\t'.repeat(4 * 1024 * 1024 - 4) + '🦀';
            await request('/api/rdp/clipboard', { text: exact, session_id: null });
            const read = await fetch(base + '/api/clipboard?session_id=null', { headers: { cookie } });
            assert.equal(read.headers.get('cache-control'), 'no-store');
            assert.ok((await read.json()).text === exact, 'full UTF-8 clipboard survives escaped JSON');
            for (const [text, status] of [[exact + '!', 413], ['a\0b', 400]]) {
                const res = await fetch(base + '/api/clipboard', { method: 'POST', headers: { cookie, 'content-type': 'application/json' }, body: JSON.stringify({ text }) });
                assert.equal(res.status, status); await res.body?.cancel();
            }
        }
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
        // Password verification in a debug build can exceed the ACK deadline
        // on a loaded CI worker. Log both viewers in before holding any frames.
        const secondLogin = await fetch(base + '/login', { method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'password=native-remote-test-password' });
        assert.ok([302, 303].includes(secondLogin.status));
        const secondCookie = secondLogin.headers.get('set-cookie').split(';')[0];
        assert.notEqual(secondCookie, cookie, 'remote browsers use distinct authenticated sessions');
        desktop = await desktopSocket(base, cookie, { backend: 'x11', fps: 10, scale: 1, quality: 60, monitor: 1, frame_ack: true });
        const socketJson = () => desktop.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload.toString()));
        const capabilities = await until(() => socketJson().find(message => message.type === 'capabilities'), 'desktop protocol capabilities');
        assert.equal(capabilities.input_ws, true); assert.equal(capabilities.frame_ack, true);
        await until(() => jpegFrames(desktop).length, 'actual X11 desktop frame');
        mark = events.length;
        desktop.send({ type: 'input', id: 1, data: { action: 'text', text: typed, monitor: 1, session_id: null } });
        const acknowledged = await until(() => socketJson().find(message => message.type === 'input_ack' && message.id === 1), 'WebSocket Unicode input acknowledgement');
        assert.equal(acknowledged.ok, true, JSON.stringify(acknowledged));
        await until(() => events.slice(mark).filter(event => event.kind === 'key').map(event => Buffer.from(event.hex, 'hex').toString()).join('') === typed, 'WebSocket Unicode reaches actual X client');
        desktop.send({ type: 'input', id: 2, data: { action: 'mousemove', x_percent: .8, y_percent: .2, monitor: 1, session_id: null } });
        await until(() => socketJson().some(message => message.type === 'input_ack' && message.id === 2 && message.ok), 'WebSocket pointer input acknowledgement');
        await pause(250);
        assert.equal(jpegFrames(desktop).length, 1, 'frame delivery waits for browser decode acknowledgement');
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
        const resumed = await until(() => jpegFrames(desktop)[1], 'second desktop frame after acknowledgement');
        const resumedMs = performance.now() - resumedAt;
        const rgb = frameColor(resumed.packet);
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
            const framesBefore = jpegFrames(desktop).length;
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
            assert.equal(jpegFrames(desktop).length, framesBefore, 'video stays bounded until frame acknowledgement');
            const readyAt = performance.now();
            desktop.send({ type: 'frame_ack' });
            const frame = await until(() => jpegFrames(desktop)[framesBefore], 'slow viewer receives next changed frame', 2000);
            const frameMs = performance.now() - readyAt;
            const pixels = frameColor(frame.packet);
            const expected = [(color >> 16) & 255, (color >> 8) & 255, color & 255];
            assert.ok(pixels.every((channel, i) => Math.abs(channel - expected[i]) < 60), `slow viewer gets current paint ${expected}, actual RGB ${pixels}`);
            slowFrames.push({ inputMs: Math.round(inputMs), frameMs: Math.round(frameMs) });
        }
        assert.equal(control.messages.filter(message => message.opcode === 2).length, 0, 'control connection carries no video frames');

        // Terminal ownership must never become a desktop-wide controller lock.
        // A separately authenticated browser can view and control this same X11
        // display while the first browser's video and control stay connected.
        secondDesktop = await desktopSocket(base, secondCookie, { backend: 'x11', fps: 10, scale: 1, quality: 60, monitor: 1, frame_ack: true });
        const secondJson = () => secondDesktop.messages.filter(message => message.opcode === 1).map(message => JSON.parse(message.payload.toString()));
        const secondCapabilities = await until(() => secondJson().find(message => message.type === 'capabilities'), 'second concurrent desktop capabilities');
        assert.equal(secondCapabilities.input_ws, true);
        await until(() => jpegFrames(secondDesktop).length, 'second concurrent browser receives actual X11 desktop');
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
        const concurrentFrames = [desktop, secondDesktop].map(viewer => jpegFrames(viewer).length);
        mark = events.length;
        fixture.stdin.write('PAINT ffff00\n');
        await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === 0xffff00), 'shared desktop repaint for both browsers');
        for (const viewer of [desktop, secondDesktop]) viewer.send({ type: 'frame_ack' });
        await Promise.all([desktop, secondDesktop].map(async (viewer, index) => {
            const frame = await until(() => jpegFrames(viewer)[concurrentFrames[index]], `concurrent browser ${index + 1} receives new desktop`);
            const pixels = frameColor(frame.packet);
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
        const survivingFrames = jpegFrames(desktop).length;
        fixture.stdin.write('PAINT 00ffff\n');
        await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === 0x00ffff), 'desktop repaint after second browser disconnects');
        desktop.send({ type: 'frame_ack' });
        const surviving = await until(() => jpegFrames(desktop)[survivingFrames], 'remaining browser keeps streaming after other disconnects');
        const survivingPixels = frameColor(surviving.packet);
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
        const noisy = await until(() => jpegFrames(blockedVideo)[0], 'large actual desktop frame');
        const noisyBytes = noisy.packet.length;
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
        const receivedBefore = jpegFrames(blockedVideo).length;
        mark = events.length; fixture.stdin.write('PAINT ff00ff\n');
        await until(() => events.slice(mark).some(event => event.kind === 'painted' && event.color === 0xff00ff), 'new paint during actual TCP stall');
        blockedVideo.socket.resume();
        await until(() => jpegFrames(blockedVideo).length > receivedBefore, 'same video socket resumes after slow network', 10000);
        let examined = receivedBefore;
        await until(() => {
            const frames = jpegFrames(blockedVideo);
            while (examined < frames.length) {
                const pixels = frameColor(frames[examined++].packet);
                if (pixels[0] > 180 && pixels[1] < 60 && pixels[2] > 180) return true;
            }
            return false;
        }, 'same connection catches up to latest magenta desktop', 15000);
        assert.ok(!blockedVideo.messages.some(message => message.opcode === 8), 'video recovered without reconnecting');

        // A second administrator can turn on View only while this viewer is
        // dragging. No client-side mouseup or disconnect should be necessary.
        const heldButton = button => ({ action: 'mousedown', button, x_percent: .4, y_percent: .3, monitor: 1 });
        const videoJson = () => blockedVideo.messages.filter(m => m.opcode === 1).map(m => JSON.parse(m.payload));
        const buttons = down => events.slice(mark).filter(e => e.kind === 'button' && e.down === down).map(e => e.button).sort();
        // A lost HTTP response can cause the browser to repeat a release after
        // a different tab (same login) has already started its next drag.
        mark = events.length;
        const releaseDrag = drag_id => action({ action: 'mouseup', button: 'middle', monitor: 1, drag_id });
        await action({ ...heldButton('middle'), drag_id: 20 });
        await releaseDrag(20);
        await action({ ...heldButton('middle'), drag_id: 21 });
        await until(() => buttons(true).length === 2 && buttons(false).length === 1, 'second HTTP drag');
        await releaseDrag(20);
        await action({ action: 'mousemove', x_percent: .8, y_percent: .6, monitor: 1 });
        await until(() => events.slice(mark).some(e => e.kind === 'motion' && e.x > 500 && e.y > 280), 'motion after repeated release');
        assert.deepEqual(buttons(false), [2], 'a late release cannot end the next drag');
        await releaseDrag(21);
        await until(() => buttons(false).length === 2, 'matching HTTP release');
        assert.ok(events.slice(mark).filter(e => e.kind === 'button' && !e.down).at(-1).x > 500);
        mark = events.length;
        control.send({ type: 'input', id: 501, data: heldButton('left') });
        blockedVideo.send({ type: 'input', id: 502, data: heldButton('right') });
        await action(heldButton('middle'));
        await until(() => buttons(true).length === 3, 'three simultaneous drag transports');
        assert.deepEqual(buttons(true), [1, 2, 3]);
        await action({ action: 'mousemove', x_percent: .8, y_percent: .6, monitor: 1 });
        await until(() => events.slice(mark).some(e => e.kind === 'motion' && e.x > 500 && e.y > 280), 'pointer moved during drag');
        const revoke = await fetch(base + '/api/rdp/settings', { method: 'PUT', headers: { cookie: secondCookie, 'content-type': 'application/json' }, body: JSON.stringify({ allow_input: false }) });
        assert.equal(revoke.status, 200);
        await until(() => buttons(false).length === 3, 'View only releases held HTTP and WebSocket buttons on another browser', 3000);
        await until(() => [controlJson(), videoJson()].every(list => list.some(m => m.type === 'input_disabled')), 'input revocation delivered to both channels');
        const beforeRefresh = jpegFrames(blockedVideo).length;
        blockedVideo.send({ type: 'refresh' });
        await until(() => jpegFrames(blockedVideo).length > beforeRefresh, 'local video continues in View only');
        assert.deepEqual(buttons(false), [1, 2, 3]);
        assert.ok(events.slice(mark).filter(e => e.kind === 'button' && !e.down).every(e => e.x > 500 && e.y > 280), 'revocation releases in place');
        console.log('View only from another browser released all three held buttons (HTTP, input and video sockets) and left video running.');
        blockedVideo.socket.destroy(); blockedVideo = null;
        control.socket.destroy(); control = null;
        await request('/api/rdp/settings', { allow_input: true }, 'PUT');
        mark = events.length;
        const otherPress = await fetch(base + '/api/monitor/action', { method: 'POST', headers: { cookie: secondCookie, 'content-type': 'application/json' }, body: JSON.stringify(heldButton('middle')) });
        assert.equal(otherPress.status, 200);
        await until(() => buttons(true).length === 1, 'HTTP drag before logout');
        const logout = await fetch(base + '/logout', { headers: { cookie: secondCookie }, redirect: 'manual' });
        assert.ok([302,303].includes(logout.status));
        await until(() => buttons(false).length === 1, 'logout releases HTTP drag');
        assert.deepEqual(buttons(false), [2]);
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
