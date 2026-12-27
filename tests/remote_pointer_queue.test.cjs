require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const test = require('node:test');

const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const start = html.indexOf('    function getMonitorIdx()');
const end = html.indexOf('    function getCoords(', start);
assert.ok(start >= 0 && end > start);
const tick = async () => { for (let i = 0; i < 128; i++) await Promise.resolve(); };
function queue() {
    const sent = [], requests = [], socketSent = [];
    const timers = new Map(); let nextTimer = 0;
    const socket = { readyState: 1, bufferedAmount: 0, send(packet) { socketSent.push(JSON.parse(packet)); }, close() { this.readyState = 3; } };
    let active = 0, peak = 0;
    let config = { monitor: 1, session_id: 7 };
    const sandbox = vm.createContext({
        AbortController, desktopFrameReady: true,
        setTimeout(fn) { const id = ++nextTimer; timers.set(id, fn); return id; },
        clearTimeout(id) { timers.delete(id); },
        getCurrentCfg: () => ({ ...config }),
        fetch(url, options) {
            assert.equal(url, '/api/monitor/action');
            sent.push(JSON.parse(options.body));
            active++;
            peak = Math.max(peak, active);
            return new Promise((resolve, reject) => requests.push({
                resolve() { active--; resolve({ ok: true }); },
                reject() { active--; reject(new Error('simulated network failure')); }
            }));
        }
    });
    vm.runInContext(html.slice(start, end), sandbox);
    vm.runInContext('remoteInputEnabled = true', sandbox);
    return {
        sent,
        socketSent,
        connect() { sandbox.configureDesktopInputSocket(socket, config); },
        disconnect() { socket.readyState = 3; sandbox.clearDesktopInputSocket(socket); },
        congest() { socket.bufferedAmount = 262144; },
        async timeout() { const [id, fn] = timers.entries().next().value; timers.delete(id); fn(); await tick(); },
        async ack(index, ok = true) { sandbox.acknowledgeDesktopInput({ id: socketSent[index].id, ok }); await tick(); },
        send: (...args) => sandbox.sendAction(...args),
        setConfig(next) { config = next; },
        peak: () => peak,
        async next(reject = false) {
            await tick();
            assert.ok(requests.length, 'an HTTP request is in flight');
            requests.shift()[reject ? 'reject' : 'resolve']();
            await tick();
        },
        async drain() {
            await tick();
            let count = 0;
            while (requests.length) {
                assert.ok(++count <= 100, 'bounded queue drains');
                requests.shift().resolve();
                await tick();
            }
        }
    };
}
const point = x => ({ x_percent: x, y_percent: 0.5, button: 'left' });

test('pointer HTTP is serialized and adjacent moves collapse to the newest cursor', async () => {
    const q = queue();
    q.send('mousemove', point(0.1));
    await tick();
    for (let i = 2; i <= 9; i++) q.send('mousemove', point(i / 10));
    await tick();
    assert.equal(q.sent.length, 1, 'only one pointer request can be in flight');
    await q.drain();
    assert.equal(q.peak(), 1);
    assert.equal(q.sent.at(-1).x_percent, 0.9, 'final cursor is preserved');
    assert.ok(q.sent.length <= 2, 'queued adjacent moves are coalesced');
});

test('click is an ordering barrier between coalesced move batches', async () => {
    const q = queue();
    q.send('mousemove', point(0.1));
    await tick();
    q.send('mousemove', point(0.2));
    q.send('mousemove', point(0.3));
    q.send('click', point(0.3));
    q.send('mousemove', point(0.4));
    q.send('mousemove', point(0.5));
    await q.drain();
    assert.deepEqual(q.sent.map(item => [item.action, item.x_percent]), [
        ['mousemove', 0.1], ['mousemove', 0.3], ['click', 0.3], ['mousemove', 0.5]
    ]);
});

test('adjacent wheel packets retain total scroll without crossing click barriers', async () => {
    const q = queue();
    q.send('mousemove', point(0.1));
    await tick();
    q.send('scroll', { delta: 120 });
    q.send('scroll', { delta: 120 });
    q.send('scroll', { delta: 120 });
    q.send('click', point(0.4));
    q.send('scroll', { delta: -120 });
    await q.drain();
    assert.deepEqual(q.sent.map(item => item.action), ['mousemove', 'scroll', 'click', 'scroll']);
    assert.equal(q.sent[1].delta, 360);
    assert.equal(q.sent[3].delta, -120);
});

test('queued packets preserve destination metadata captured at enqueue', async () => {
    const q = queue();
    q.send('mousemove', point(0.1));
    await tick();
    q.send('click', point(0.2));
    q.setConfig({ monitor: 2, session_id: 8 });
    q.send('mousemove', point(0.3));
    await q.drain();
    assert.equal(q.sent[1].monitor, 1);
    assert.equal(q.sent[1].session_id, 7);
    assert.equal(Object.hasOwn(q.sent[1], 'desktop_session'), false);
    assert.equal(q.sent[2].monitor, 2);
    assert.equal(q.sent[2].session_id, 8);
});

test('drag release returns to the desktop that received its press after switching monitors', async () => {
    const q = queue();
    q.send('mousedown', point(0.2));
    await tick();
    q.setConfig({ monitor: 2, session_id: 8 });
    q.send('mouseup', point(0.8));
    await q.drain();
    assert.deepEqual(q.sent.map(item => item.action), ['mousedown', 'mouseup']);
    assert.equal(q.sent[1].monitor, 1);
    assert.equal(q.sent[1].session_id, 7);
    assert.equal(Object.hasOwn(q.sent[1], 'desktop_session'), false);
    assert.equal(q.sent[1].x_percent, 0.8);
});

test('saturated queue stays bounded and retains release after a drag', async () => {
    const q = queue();
    q.send('mousedown', point(0.1));
    await tick();
    for (let i = 0; i < 1000; i++) q.send('click', point(0.5));
    q.send('mousemove', point(0.9));
    q.send('mouseup', point(0.9));
    await q.drain();
    assert.ok(q.sent.length <= 34, 'HTTP work stays bounded despite excess client events');
    assert.equal(q.peak(), 1);
    const last = q.sent.at(-1);
    assert.equal(last.action, 'mouseup', 'remote button cannot be stranded by saturation');
    assert.equal(last.x_percent, 0.9);
});

test('failed pointer HTTP does not strand later release packets', async () => {
    const q = queue();
    q.send('mousedown', point(0.2));
    q.send('mouseup', point(0.2));
    await q.next(true);
    await q.drain();
    assert.deepEqual(q.sent.map(item => item.action), ['mousedown', 'mouseup']);
    assert.equal(q.peak(), 1);
});

test('slow desktop socket coalesces to the latest pointer before an ordered click', async () => {
    const q = queue(); q.connect();
    q.send('mousemove', point(0.1)); await tick();
    q.send('mousemove', point(0.2)); q.send('mousemove', point(0.9)); q.send('click', point(0.9)); await tick();
    assert.equal(q.socketSent.length, 1, 'only one pointer movement can await host acknowledgement');
    assert.equal(q.sent.length, 0);
    await q.ack(0);
    assert.equal(q.socketSent.length, 2);
    await q.ack(1);
    assert.deepEqual(q.socketSent.map(item => [item.data.action, item.data.x_percent]), [
        ['mousemove', 0.1], ['mousemove', 0.9], ['click', 0.9]
    ]);
    assert.equal(q.socketSent[2].type, 'input');
    assert.equal(q.socketSent[2].data.type, 'mouse', 'pointer metadata stays inside the envelope');
    await q.ack(2);
    q.disconnect();
});

test('a pointer waiting behind eight keys sends its newest destination on the first free slot', async () => {
    const q = queue(); q.connect();
    for (let i = 0; i < 8; i++) q.send('key', { key: 'ArrowLeft' });
    await tick();
    q.send('mousemove', point(0.1));
    for (let i = 1; i <= 1000; i++) q.send('mousemove', point(i / 1000));
    await tick();
    assert.equal(q.socketSent.length, 8);
    await q.ack(0);
    assert.equal(q.socketSent.length, 9);
    assert.equal(q.socketSent[8].data.x_percent, 1, 'a blocked move remains mutable until it reaches the wire');
    for (let i = 1; i < 9; i++) await q.ack(i);
    assert.equal(q.socketSent.length, 9, 'obsolete blocked positions never need replaying');
    q.disconnect();
});

test('continuous cursor motion converges after two host acknowledgements without replaying old positions', async () => {
    const q = queue(); q.connect();
    q.send('mousemove', point(0)); await tick();
    for (let i = 1; i <= 1000; i++) {
        q.send('mousemove', point(i / 1000));
        await tick();
    }
    assert.equal(q.socketSent.length, 1, 'network delay cannot accumulate intermediate cursor positions');
    await q.ack(0);
    assert.equal(q.socketSent[1].data.x_percent, 1);
    await q.ack(1);
    assert.equal(q.socketSent.length, 2);
    q.disconnect();
});

test('native mouse throttle always sends the final position when movement stops within its interval', () => {
    const from = html.indexOf('    let pendingNativeMove =');
    const to = html.indexOf('    function createDesktopTouchController(', from);
    const sent = [], timers = new Map();
    let now = 1000, id = 0;
    const sandbox = vm.createContext({
        lastMoveTime: 0, Date: { now: () => now },
        setTimeout(fn, delay) { timers.set(++id, { fn, at: now + delay }); return id; },
        clearTimeout(id) { timers.delete(id); },
        sendAction: (action, coords, pointerType) => sent.push({ action, ...coords, pointerType }),
        desktopInputSocket: { 
            readyState: 1, 
            send: (data) => {
                const parsed = JSON.parse(data);
                if (parsed.type === 'input' && parsed.data) {
                    sent.push({ action: parsed.data.action, ...parsed.data, pointerType: parsed.data.type });
                }
            }
        },
        desktopSocketTarget: JSON.stringify([1, null, null]),
        getCurrentCfg: () => ({ monitor: 1, session_id: null, source: null }),
        pointerButtons: new Map(),
        img: { 
            getBoundingClientRect: () => ({ left: 0, top: 0, width: 400, height: 200 }),
            addEventListener: () => {},
            setPointerCapture: () => {},
            releasePointerCapture: () => {},
            hasPointerCapture: () => false
        },
        remoteInputEnabled: true
    });
    vm.runInContext(html.slice(from, to), sandbox);
    sandbox.queueNativeMove(point(0.1), 'mouse', 30);
    now += 10; sandbox.queueNativeMove(point(0.4), 'mouse', 30);
    now += 5; sandbox.queueNativeMove(point(0.9), 'mouse', 30);
    assert.deepEqual(sent.map(item => item.x_percent), [0.1]);
    assert.equal(timers.size, 1, 'trailing timer stays bounded');
    now = 1030;
    for (const { fn } of [...timers.values()]) fn();
    assert.deepEqual(sent.map(item => item.x_percent), [0.1, 0.9], 'the final physical position reaches the host without another move');
    now += 5; sandbox.queueNativeMove(point(1), 'mouse', 30);
    sandbox.cancelNativeMove();
    assert.equal(timers.size, 0, 'switching desktops cancels old-position work');
    assert.equal(sent.length, 2);
});

test('desktop socket preserves Unicode text and Enter ordering across acknowledgements', async () => {
    const q = queue(); q.connect();
    q.send('text', { text: 'Tiếng Việt 🎉' });
    q.send('key', { key: 'Enter' }); await tick();
    assert.equal(q.socketSent.length, 2, 'text and Enter share the same network round trip');
    assert.equal(q.socketSent[0].data.text, 'Tiếng Việt 🎉');
    assert.equal(q.socketSent[1].data.key, 'Enter');
    assert.equal(q.sent.length, 0);
    await q.ack(0); await q.ack(1); q.disconnect();
});

test('slow-link keyboard throughput uses eight ordered events per round trip with bounded memory', async () => {
    const q = queue(); q.connect();
    for (let i = 0; i < 24; i++) q.send('text', { text: String(i) });
    await tick();
    assert.equal(q.socketSent.length, 8, 'only eight events can be unacknowledged');
    for (let round = 0; round < 3; round++) {
        const end = q.socketSent.length;
        for (let i = round * 8; i < end; i++) await q.ack(i);
        assert.equal(q.socketSent.length, Math.min(24, (round + 2) * 8));
    }
    assert.deepEqual(q.socketSent.map(item => item.data.text), Array.from({ length: 24 }, (_, i) => String(i)));
    assert.equal(q.sent.length, 0);
    q.disconnect();
});

test('a full socket input window retains the drag release and latest movement', async () => {
    const q = queue(); q.connect(); q.congest();
    for (let i = 0; i < 8; i++) q.send('key', { key: 'ArrowLeft' });
    await tick();
    q.send('mousedown', point(0.2));
    for (let i = 0; i < 1000; i++) q.send('mousemove', point(i / 1000));
    q.send('mouseup', point(0.999));
    await tick();
    assert.equal(q.socketSent.length, 8, 'release waits instead of being silently dropped');
    for (let i = 0; i < q.socketSent.length; i++) await q.ack(i);
    assert.deepEqual(q.socketSent.slice(8).map(item => item.data.action), ['mousedown', 'mousemove', 'mouseup']);
    assert.equal(q.socketSent.at(-1).data.x_percent, 0.999);
    q.disconnect();
});

test('a recovered input socket waits until an HTTP drag has been released', async () => {
    const q = queue();
    q.send('mousedown', point(.1)); await q.next();
    q.connect();
    q.send('mousemove', point(.5)); q.send('mouseup', point(.6)); await q.drain();
    assert.deepEqual(q.sent.map(item => item.action), ['mousedown','mousemove','mouseup']);
    await q.send('key', {key:'Tab'});
    assert.deepEqual(q.socketSent.map(item => item.data.action), ['key']);
});

test('a lost HTTP release is retried in place before later movement and restores WebSocket input', async () => {
    const q = queue();
    q.send('mousedown', point(.1)); await q.next();
    q.connect();
    q.send('mouseup', point(.6)); await q.next(true);
    assert.deepEqual(q.sent.map(item => item.action), ['mousedown', 'mouseup', 'mouseup']);
    assert.equal(q.sent[2].button, 'left');
    assert.equal(q.sent[2].x_percent, undefined);
    assert.equal(q.sent[2].y_percent, undefined);
    assert.ok(Number.isSafeInteger(q.sent[0].drag_id));
    assert.ok(q.sent.every(p => p.drag_id === q.sent[0].drag_id));
    await q.next();
    q.send('mousemove', point(.7)); await tick();
    assert.equal(q.peak(), 1);
    assert.deepEqual(q.socketSent.map(packet => packet.data.action), ['mousemove']);
    await q.ack(0); q.disconnect();
});

test('recovering one lost HTTP release does not lift another held button', async () => {
    const q = queue();
    q.send('mousedown', point(.2)); await q.next();
    q.send('mousedown', { ...point(.2), button: 'right' }); await q.next();
    q.connect();
    q.send('mouseup', point(.3)); await q.next(true); await q.drain();
    assert.deepEqual(q.sent.filter(p => p.action === 'mouseup').map(p => p.button), ['left', 'left']);
    q.send('mousemove', point(.4)); q.send('mouseup', { ...point(.5), button: 'right' });
    await q.drain();
    assert.deepEqual(q.sent.slice(-2).map(p => p.action), ['mousemove', 'mouseup']);
    assert.equal(q.sent.at(-1).button, 'right');
    assert.equal(q.socketSent.length, 0);
    q.disconnect();
});

test('lost acknowledgements close the stalled socket and serialize only unsent keys through HTTP', async () => {
    const q = queue(); q.connect();
    for (let i = 0; i < 20; i++) q.send('text', { text: String(i) });
    await tick();
    assert.equal(q.socketSent.length, 8);
    await q.timeout();
    await q.drain();
    assert.deepEqual(q.sent.map(item => item.text), Array.from({ length: 12 }, (_, i) => String(i + 8)));
    assert.equal(q.peak(), 1, 'HTTP fallback keeps keyboard requests serialized');
    assert.equal(q.socketSent.length, 8, 'uncertain events are never replayed');
    q.disconnect();
});

test('socket loss keeps unsent keyboard and pointer fallback on one ordered HTTP stream', async () => {
    const q = queue(); q.connect();
    for (let i = 0; i < 9; i++) q.send('text', { text: String(i) });
    await tick();
    q.send('mousedown', point(0.3));
    q.send('mouseup', point(0.3));
    await tick();
    assert.equal(q.socketSent.length, 8);
    q.disconnect(); await tick();
    assert.equal(q.sent.length, 1, 'only the oldest unsent event starts HTTP fallback');
    await q.drain();
    assert.deepEqual(q.sent.map(item => item.action), ['text', 'mousedown', 'mouseup']);
    assert.equal(q.sent[0].text, '8');
    assert.equal(q.peak(), 1, 'mixed keyboard/pointer fallback never overlaps requests');
});

test('replacing a long composed line retains every required Backspace on a slow link', async () => {
    const q = queue(); q.connect();
    q.send('text', { text: 'initial line' });
    for (let i = 0; i < 300; i++) q.send('key', { key: 'Backspace' });
    q.send('text', { text: 'dòng mới 🎉' }); await tick();
    for (let i = 0; i < 302; i++) {
        assert.ok(q.socketSent[i], 'all accepted replacement events eventually reach the remote');
        await q.ack(i);
    }
    assert.equal(q.socketSent.filter(item => item.data.key === 'Backspace').length, 300);
    assert.equal(q.socketSent.at(-1).data.text, 'dòng mới 🎉');
    q.disconnect();
});

test('socket reconnect never replays uncertain text or clicks through HTTP', async () => {
    const q = queue(); q.connect();
    q.send('text', { text: 'may have executed' }); await tick();
    assert.equal(q.socketSent.length, 1);
    q.disconnect(); await tick();
    assert.equal(q.sent.length, 0, 'sent event is never retried with another transport');
    q.send('key', { key: 'Enter' }); await tick();
    assert.equal(q.sent[0].key, 'Enter', 'new events use compatible HTTP fallback');
    await q.drain();
});

test('release after a desktop switch uses HTTP for the original destination', async () => {
    const q = queue(); q.connect();
    q.send('mousedown', point(0.2)); await tick(); await q.ack(0);
    q.setConfig({ monitor: 2, session_id: 8 });
    q.connect(); q.send('mouseup', point(0.8)); await tick();
    assert.equal(q.sent[0].action, 'mouseup');
    assert.equal(q.sent[0].monitor, 1);
    assert.equal(q.sent[0].session_id, 7);
    assert.equal(Object.hasOwn(q.sent[0], 'desktop_session'), false);
    assert.equal(q.socketSent.length, 1, 'new desktop socket cannot receive the old release');
    await q.drain(); q.disconnect();
});

});
