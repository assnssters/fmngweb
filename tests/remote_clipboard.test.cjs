require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const test = require('node:test');
const vm = require('node:vm');

const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const start = html.indexOf('    function createDesktopClipboardSync(');
const end = html.indexOf('    const clipboardSync =', start);
assert.ok(start >= 0 && end > start);
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };

function fixture() {
    const timers = new Map(), requests = [], writes = [], statuses = [];
    let timerId = 0, now = 0, active = 0, peak = 0;
    const state = {
        config: { monitor: 2, session_id: null, desktop_session: 'desktopA' },
        ready: true, receive: true, send: true, canWrite: true, denyWrite: false
    };
    const sandbox = vm.createContext({
        AbortController, URLSearchParams, Blob,
        setTimeout(fn, delay) { const id = ++timerId; timers.set(id, { fn, due: now + delay }); return id; },
        clearTimeout(id) { timers.delete(id); }
    });
    vm.runInContext(html.slice(start, end), sandbox);
    const sync = sandbox.createDesktopClipboardSync({
        config: () => state.config,
        ready: () => state.ready,
        receive: () => state.receive,
        send: () => state.send,
        canWrite: () => state.canWrite,
        status: text => statuses.push(text),
        async writeText(text) { if (state.denyWrite) throw new Error('Permission denied'); writes.push(text); },
        fetch(url, options) {
            active++; peak = Math.max(peak, active);
            return new Promise((resolve, reject) => {
                let done = false;
                function finish() { if (done) return false; done = true; active--; return true; }
                const request = {
                    url, options,
                    resolve(value = { text: 'Tiếng Việt 🎉' }, status = 200) {
                        if (finish()) resolve({ status, ok: status < 400, async json() { return value; } });
                    }
                };
                options.signal.addEventListener('abort', () => { if (finish()) reject(new Error('Aborted')); }, { once: true });
                requests.push(request);
            });
        }
    });
    return {
        sync, state, requests, writes, statuses, peak: () => peak,
        delays: () => [...timers.values()].map(timer => timer.due - now),
        async advance(amount) {
            const until = now + amount;
            for (let i = 0; i < 100; i++) {
                const next = [...timers].filter(([, timer]) => timer.due <= until).sort((a, b) => a[1].due - b[1].due)[0];
                if (!next) break;
                now = next[1].due; timers.delete(next[0]); next[1].fn(); await tick();
            }
            now = until; await tick();
        }
    };
}

test('clipboard probes once and stops for unsupported desktops instead of repeated 501s', async () => {
    for (const response of [{ status: 501, value: { error: 'Clipboard unavailable' } }, { status: 200, value: { available: false } }]) {
        const f = fixture(); f.sync.refresh();
        await f.advance(1500);
        assert.equal(f.requests.length, 1);
        f.requests[0].resolve(response.value, response.status); await tick();
        await f.advance(120000);
        assert.equal(f.requests.length, 1);
        assert.equal(f.delays().length, 0);
        assert.ok(f.statuses.at(-1).includes('unavailable'));
        f.sync.write('ignored while unavailable'); await tick();
        assert.equal(f.requests.length, 1);
        f.sync.stop();
    }
});

test('clipboard polls serialize slow requests and timeout with bounded backoff', async () => {
    const f = fixture(); f.sync.refresh();
    await f.advance(4500);
    assert.equal(f.requests.length, 1);
    assert.equal(f.peak(), 1);
    await f.advance(2000);
    assert.equal(f.requests[0].options.signal.aborted, true);
    assert.deepEqual(f.delays(), [3000]);
    await f.advance(3000);
    assert.equal(f.requests.length, 2);
    f.requests[1].resolve({ error: 'Temporarily unavailable' }, 503); await tick();
    assert.deepEqual(f.delays(), [6000]);
    assert.equal(f.peak(), 1);
    f.sync.stop();
});

test('clipboard query and upload retain selected session and avoid stale results after switching', async () => {
    const f = fixture(); f.sync.refresh(); await f.advance(1500);
    const query = new URL(f.requests[0].url, 'http://localhost').searchParams;
    assert.equal(query.get('desktop_session'), 'desktopA');
    assert.equal(query.get('monitor'), '2');
    f.state.config = { monitor: 3, session_id: 8, desktop_session: null };
    f.sync.refresh();
    assert.equal(f.requests[0].options.signal.aborted, true);
    f.requests[0].resolve({ text: 'obsolete desktop' }); await tick();
    assert.deepEqual(f.writes, []);
    f.sync.write('Việt 🎉'); await tick();
    assert.deepEqual(JSON.parse(f.requests.at(-1).options.body), { monitor: 3, session_id: 8, desktop_session: null, text: 'Việt 🎉' });
    f.requests.at(-1).resolve({ status: 'ok' }); await tick();
    f.sync.stop();
});

test('clipboard pauses when hidden or unfocused and aborts work when leaving', async () => {
    const f = fixture(); f.state.ready = false; f.sync.refresh(); await f.advance(10000);
    assert.equal(f.requests.length, 0);
    f.state.ready = true; f.sync.refresh(); await f.advance(1500);
    assert.equal(f.requests.length, 1);
    f.state.ready = false; f.sync.refresh(); await tick();
    assert.equal(f.requests[0].options.signal.aborted, true);
    await f.advance(10000); assert.equal(f.requests.length, 1);
    f.state.ready = true; f.sync.refresh(); await f.advance(1500);
    f.sync.stop(); await tick();
    assert.equal(f.requests[1].options.signal.aborted, true);
    assert.deepEqual(f.delays(), []);
});

test('clipboard write queue retains latest value with only one request active', async () => {
    const f = fixture(); f.state.receive = false; f.sync.refresh();
    f.sync.write('first'); f.sync.write('second'); f.sync.write('latest'); await tick();
    assert.equal(f.requests.length, 1);
    f.requests[0].resolve({}); await tick();
    assert.equal(f.requests.length, 2);
    assert.equal(JSON.parse(f.requests[1].options.body).text, 'latest');
    assert.equal(f.peak(), 1);
    f.requests[1].resolve({}); await tick();
    assert.deepEqual(f.delays(), []);
    f.sync.write('🎉'.repeat(1048577)); await tick();
    assert.equal(f.requests.length, 2, 'UTF-8 payload limit is enforced before upload');
    f.sync.stop();
});

test('clipboard handles empty values, prevents redundant browser writes and pauses on denied permission', async () => {
    const f = fixture(); f.sync.refresh(); await f.advance(1500);
    f.requests[0].resolve({ text: '' }); await tick();
    await f.advance(1500); f.requests[1].resolve({ text: '' }); await tick();
    assert.deepEqual(f.writes, ['']);
    f.state.denyWrite = true;
    await f.advance(1500); f.requests[2].resolve({ text: 'changed' }); await tick();
    assert.ok(f.statuses.at(-1).includes('Allow browser clipboard'));
    assert.deepEqual(f.delays(), []);
    f.sync.stop();
});

test('HTTP browser without clipboard API shows HTTPS hint and permits explicit local paste uploads', async () => {
    const f = fixture(); f.state.canWrite = false; f.sync.refresh(); await f.advance(10000);
    assert.equal(f.requests.length, 0);
    assert.ok(f.statuses.at(-1).includes('HTTPS'));
    f.sync.write('local paste'); await tick();
    assert.equal(f.requests.length, 1);
    f.requests[0].resolve({}); await tick(); f.sync.stop();
});

});
