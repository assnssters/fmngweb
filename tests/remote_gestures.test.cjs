require('./source_paths.cjs').withSourceTemplates(['monitor.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const test = require('node:test');

const html = fs.readFileSync(sourcePath('monitor.html'), 'utf8');
const from = html.indexOf('    function createDesktopTouchController(');
const to = html.indexOf('    const desktopTouch =', from);
assert.ok(from >= 0 && to > from, 'remote touch controller is available');
const sandbox = vm.createContext({});
vm.runInContext(html.slice(from, to), sandbox);

const finger = (identifier, clientX, clientY) => ({ identifier, clientX, clientY });
function trackpad(initialZoom = 1, relaxed = false) {
    const sent = [], zooms = [], painted = [];
    const timers = new Map();
    let time = 1000, zoom = initialZoom, nextTimer = 0;
    const advance = ms => {
        const target = time + ms;
        let callbacks = 0;
        for (;;) {
            const next = [...timers].filter(([, timer]) => timer.due <= target)
                .sort((a, b) => a[1].due - b[1].due || a[0] - b[0])[0];
            if (!next) break;
            assert.ok(++callbacks < 1000, 'gesture timers cannot reschedule indefinitely');
            const [id, timer] = next;
            timers.delete(id);
            time = Math.max(time, timer.due);
            timer.fn();
        }
        time = target;
    };
    const controller = sandbox.createDesktopTouchController({
        relaxedTap: () => relaxed,
        send(action, fields) { sent.push({ action, ...fields }); },
        getBounds: () => ({ width: 400, height: 200 }),
        getZoom: () => zoom,
        zoom(value, point) { zoom = value; zooms.push({ value, ...point }); },
        paint(point) { painted.push({ ...point }); },
        now: () => time,
        setTimeout(fn, delay) { timers.set(++nextTimer, { fn, due: time + delay }); return nextTimer; },
        clearTimeout(id) { timers.delete(id); }
    });
    const start = (...touches) => controller.start(touches);
    const move = (...touches) => { advance(20); controller.move(touches); };
    const end = (...touches) => { advance(20); controller.end(touches); };
    return { controller, sent, zooms, painted, timers, start, move, end, advance,
        elapse(ms) { time += ms; } };
}
function near(actual, expected, label) {
    assert.ok(Math.abs(actual - expected) < 1e-8, `${label}: ${actual} != ${expected}`);
}
function clicks(state) { return state.sent.filter(item => item.action === 'click'); }

function lifecycle(pad) {
    const targetFrom = html.indexOf('    function cancelRemoteTouchGesture()');
    const targetTo = html.indexOf('    const ownedRemoteTouches =', targetFrom);
    const pageFrom = html.indexOf("    for (const eventName of ['blur', 'pagehide'])");
    const pageTo = html.indexOf('    let wheelRemainder =', pageFrom);
    assert.ok(targetFrom >= 0 && targetTo > targetFrom && pageFrom >= 0 && pageTo > pageFrom,
        'actual page and target cancellation handlers are available');
    const windowEvents = new Map(), documentEvents = new Map();
    const context = vm.createContext({
        desktopTouch: pad.controller, remoteTouchIds: new Set([2]), releaseNativePointer() {},
        window: { addEventListener(name, callback) { windowEvents.set(name, callback); } },
        document: { hidden: true, addEventListener(name, callback) { documentEvents.set(name, callback); } }
    });
    vm.runInContext(html.slice(targetFrom, targetTo) + html.slice(pageFrom, pageTo), context);
    return {
        page(event) {
            const callback = windowEvents.get(event) || documentEvents.get(event);
            assert.equal(typeof callback, 'function', `${event} is wired to cancel touch input`);
            callback();
        },
        target() { vm.runInContext('cancelRemoteTouchGesture()', context); }
    };
}

test('one-finger movement is relative and lifting/repositioning keeps the cursor', () => {
    const pad = trackpad();
    pad.start(finger(1, 20, 30));
    pad.move(finger(1, 60, 50));
    pad.end();
    near(pad.controller.position().x, 0.6, 'horizontal cursor');
    near(pad.controller.position().y, 0.6, 'vertical cursor');
    assert.ok(pad.sent.some(item => item.action === 'mousemove'));
    pad.advance(500);
    assert.equal(clicks(pad).length, 0, 'moving does not click');
    pad.start(finger(2, 310, 140));
    pad.end();
    assert.equal(clicks(pad).length, 0, 'the retained-cursor tap waits for a possible drag');
    pad.advance(199);
    assert.equal(clicks(pad).length, 0, 'no click before the full second-tap window');
    pad.advance(1);
    const [click] = clicks(pad);
    assert.equal(clicks(pad).length, 1);
    assert.equal(click.button, 'left');
    near(click.x_percent, 0.6, 'tap uses retained cursor x');
    near(click.y_percent, 0.6, 'tap uses retained cursor y');
});

test('a single jittery tap clicks its captured remote cursor exactly once at 200ms', () => {
    const pad = trackpad();
    pad.controller.sync({ x_percent: 0.2, y_percent: 0.7 });
    pad.start(finger(4, 30, 40));
    pad.move(finger(4, 33, 42));
    pad.end();
    assert.deepEqual(pad.sent, [], 'first lift cannot send an irreversible click');
    assert.equal(pad.timers.size, 1, 'one pending single-tap timer');
    pad.advance(199);
    assert.deepEqual(pad.sent, [], 'the single click is still deferred at 199ms');
    pad.advance(1);
    assert.equal(clicks(pad).length, 1);
    assert.equal(clicks(pad)[0].button, 'left');
    near(clicks(pad)[0].x_percent, 0.2, 'click captures remote x, not finger x');
    near(clicks(pad)[0].y_percent, 0.7, 'click captures remote y, not finger y');
    assert.equal(pad.timers.size, 0, 'firing consumes the pending tap');
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['click'], 'the same tap never fires twice');
    assert.equal(pad.zooms.length, 0);
});

test('two-finger tap right-clicks once after staggered releases', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80));
    pad.start(finger(1, 80, 80), finger(2, 180, 80));
    pad.end(finger(2, 180, 80));
    assert.equal(clicks(pad).length, 0, 'first finger lift cannot produce left click');
    pad.end();
    assert.equal(clicks(pad).length, 1);
    assert.equal(clicks(pad)[0].button, 'right');
    near(clicks(pad)[0].x_percent, 0.5, 'right click retains cursor x');
    near(clicks(pad)[0].y_percent, 0.5, 'right click retains cursor y');
    pad.advance(500);
    assert.deepEqual(clicks(pad).map(item => item.button), ['right'], 'no delayed left click after two-finger tap');
});

test('two parallel fingers scroll the remote desktop at fit and while zoomed', () => {
    for (const zoom of [1, 2.5]) {
        const pad = trackpad(zoom);
        pad.start(finger(1, 80, 130), finger(2, 180, 130));
        for (let dy = 2; dy <= 60; dy += 2) {
            pad.move(finger(1, 80, 130 - dy), finger(2, 180, 130 - dy));
        }
        pad.end(finger(1, 80, 70));
        pad.end();
        pad.advance(500);
        const scroll = pad.sent.filter(item => item.action === 'scroll');
        assert.ok(scroll.length > 0, `gradual scroll at zoom ${zoom}`);
        assert.ok(scroll.every(item => item.delta !== 0 && Number.isFinite(item.delta)));
        assert.equal(clicks(pad).length, 0);
        assert.equal(pad.zooms.length, 0, 'parallel movement cannot pinch');
        near(pad.controller.position().x, 0.5, 'scroll retains cursor x');
        near(pad.controller.position().y, 0.5, 'scroll retains cursor y');
    }
});

test('opposite scroll directions produce opposite wheel deltas', () => {
    const deltas = [];
    for (const direction of [-1, 1]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 90), finger(2, 180, 90));
        pad.move(finger(1, 80, 90 + direction * 70), finger(2, 180, 90 + direction * 70));
        pad.end();
        pad.advance(500);
        deltas.push(pad.sent.filter(item => item.action === 'scroll').reduce((sum, item) => sum + item.delta, 0));
        assert.equal(clicks(pad).length, 0, 'scroll cannot leave a delayed click');
    }
    assert.ok(deltas[0] * deltas[1] < 0);
});

test('slow cumulative pinch zooms about its midpoint without mouse wheel or clicks', () => {
    const pad = trackpad(1.5);
    pad.start(finger(1, 100, 100), finger(2, 200, 100));
    for (let i = 1; i <= 24; i++) pad.move(finger(1, 100 - i, 100), finger(2, 200 + i, 100));
    pad.end(finger(2, 224, 100));
    pad.end();
    pad.advance(500);
    assert.ok(pad.zooms.length > 1, 'pinch updates continuously after intent threshold');
    const last = pad.zooms.at(-1);
    assert.ok(last.value > 1.8, 'small movements accumulate into zoom');
    near(last.x, 150, 'pinch anchor x');
    near(last.y, 100, 'pinch anchor y');
    assert.equal(pad.sent.filter(item => item.action === 'scroll').length, 0);
    assert.equal(clicks(pad).length, 0);
});

test('slow cumulative one-finger motion cannot become a click', () => {
    const pad = trackpad();
    pad.start(finger(1, 50, 50));
    for (let i = 1; i <= 12; i++) pad.move(finger(1, 50 + i, 50));
    pad.end();
    pad.advance(500);
    assert.equal(clicks(pad).length, 0);
    assert.ok(pad.controller.position().x > 0.5);
});

test('remaining finger after scrolling or pinching cannot move or click', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 100), finger(2, 180, 100));
    pad.move(finger(1, 80, 40), finger(2, 180, 40));
    pad.end(finger(1, 80, 40));
    const before = pad.sent.length;
    pad.move(finger(1, 140, 60));
    pad.end();
    pad.advance(500);
    assert.equal(pad.sent.length, before);
    assert.equal(clicks(pad).length, 0);
});

test('cancel and a third finger suppress the whole contact sequence and recover', () => {
    for (const cancel of [true, false]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 80));
        if (cancel) pad.controller.cancel();
        else pad.start(finger(1, 80, 80), finger(2, 180, 80), finger(3, 240, 80));
        pad.end(finger(1, 80, 80));
        pad.move(finger(1, 100, 100));
        pad.end();
        pad.advance(500);
        assert.equal(clicks(pad).length, 0);
        pad.start(finger(4, 100, 100));
        pad.end();
        assert.equal(clicks(pad).length, 0, 'independent tap still defers its click');
        pad.advance(199);
        assert.equal(clicks(pad).length, 0);
        pad.advance(1);
        assert.equal(clicks(pad).length, 1, 'next independent tap works');
        assert.equal(clicks(pad)[0].button, 'left');
    }
});

test('relative cursor clamps to desktop bounds and follows physical mouse sync', () => {
    const pad = trackpad();
    pad.start(finger(1, 50, 50));
    pad.move(finger(1, 5000, -5000));
    pad.end();
    near(pad.controller.position().x, 1, 'right desktop edge');
    near(pad.controller.position().y, 0, 'top desktop edge');
    pad.controller.sync({ x_percent: 0.2, y_percent: 0.8 });
    pad.start(finger(2, 99, 99));
    pad.end();
    assert.equal(clicks(pad).length, 0);
    pad.advance(200);
    const last = clicks(pad).at(-1);
    near(last.x_percent, 0.2, 'synchronized cursor x');
    near(last.y_percent, 0.8, 'synchronized cursor y');
});

test('double-tap then slide brackets relative dragging with down and final up', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80));
    pad.end();
    assert.deepEqual(pad.sent, [], 'first tap does not click before a drag can be recognized');
    pad.advance(80);
    pad.start(finger(2, 82, 80));
    assert.deepEqual(pad.sent, [], 'second contact consumes, rather than commits, the precursor');
    pad.move(finger(2, 112, 90));
    pad.move(finger(2, 132, 100));
    pad.end();
    const down = pad.sent.findIndex(item => item.action === 'mousedown');
    const up = pad.sent.findIndex(item => item.action === 'mouseup');
    assert.ok(down >= 0 && up > down, 'a drag has matching button press and release');
    near(pad.sent[down].x_percent, 0.5, 'press uses cursor before drag displacement');
    near(pad.sent[down].y_percent, 0.5, 'press uses original cursor y');
    assert.equal(pad.sent[down].button, 'left');
    assert.ok(pad.sent.slice(down + 1, up).some(item => item.action === 'mousemove'));
    near(pad.sent[up].x_percent, 0.625, 'release uses final relative cursor');
    near(pad.sent[up].y_percent, 0.6, 'release uses final relative cursor y');
    assert.equal(pad.sent.at(-1).action, 'mouseup');
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mousemove', 'mouseup']);
    assert.equal(clicks(pad).length, 0, 'neither tap in the drag emits a click');
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mousemove', 'mouseup'],
        'drag has no precursor click or delayed ghost click');
    assert.equal(pad.timers.size, 0);
});

test('late or physically distant taps do not accidentally engage dragging', () => {
    for (const distant of [true, false]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 80));
        pad.end();
        assert.equal(clicks(pad).length, 0);
        pad.advance(distant ? 50 : 500);
        assert.equal(clicks(pad).length, distant ? 0 : 1, 'a late contact sees an already committed tap');
        const x = distant ? 240 : 80;
        pad.start(finger(2, x, 80));
        assert.deepEqual(pad.sent.map(item => item.action), ['click'], 'a distant start commits the old tap before independent input');
        near(clicks(pad)[0].x_percent, 0.5, 'committed first tap keeps its original remote cursor');
        pad.move(finger(2, x + 30, 80));
        pad.end();
        pad.advance(500);
        assert.equal(pad.sent.filter(item => ['mousedown', 'mouseup'].includes(item.action)).length, 0);
        assert.deepEqual(pad.sent.map(item => item.action), ['click', 'mousemove'], 'independent movement cannot add a second click');
        assert.equal(pad.timers.size, 0);
    }
});

test('the second tap window expires at 200ms even when its click timer has not run', () => {
    for (const delayedTimer of [false, true]) for (const elapsed of [199, 200, 201]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 80)); pad.end();
        assert.deepEqual(pad.sent, []);
        if (delayedTimer) pad.elapse(elapsed);
        else pad.advance(elapsed);
        assert.equal(clicks(pad).length, !delayedTimer && elapsed >= 200 ? 1 : 0,
            `click timer at ${elapsed}ms, delayed=${delayedTimer}`);
        pad.start(finger(2, 80, 80));
        const expired = elapsed >= 200;
        assert.deepEqual(pad.sent.map(item => item.action), expired ? ['click'] : [],
            'an expired precursor commits at the next start; an in-window precursor is suspended');
        pad.advance(79);
        assert.equal(pad.sent.some(item => item.action === 'mousedown'), false, 'stationary drag waits the full 80ms');
        assert.equal(clicks(pad).length, expired ? 1 : 0, 'suspended first tap cannot fire while holding the second');
        pad.advance(1);
        assert.equal(pad.sent.some(item => item.action === 'mousedown'), !expired,
            `only a contact beginning before 200ms arms dragging (${elapsed}ms, delayed=${delayedTimer})`);
        pad.move(finger(2, 96, 80)); pad.end();
        pad.advance(500);
        assert.deepEqual(pad.sent.map(item => item.action), expired
            ? ['click', 'mousemove'] : ['mousedown', 'mousemove', 'mouseup']);
        assert.equal(clicks(pad).length, expired ? 1 : 0, 'no deferred second click leaks from either gesture');
        assert.equal(pad.timers.size, 0);
    }
});

test('extended double-tap window accepts a slow second contact and expires exactly at 420ms', () => {
    for (const elapsed of [250, 350, 419, 420]) {
        const pad = trackpad(1, true);
        pad.start(finger(1, 80, 80)); pad.end(); pad.advance(elapsed);
        pad.start(finger(2, 88, 80)); pad.advance(119);
        assert.deepEqual(pad.sent.map(item => item.action), elapsed < 420 ? [] : ['click']);
        pad.advance(1); pad.end(); pad.advance(500);
        assert.deepEqual(pad.sent.map(item => item.action), elapsed < 420 ? ['mousedown', 'mouseup'] : ['click', 'click']);
        assert.equal(pad.timers.size, 0);
    }
});

test('second-tap slide activates only beyond 3px and never clicks before or after dragging', () => {
    const pad = trackpad();
    pad.controller.sync({ x_percent: 0.3, y_percent: 0.4 });
    pad.start(finger(1, 80, 80)); pad.end();
    pad.advance(80);
    pad.start(finger(2, 80, 80));
    pad.move(finger(2, 83, 80));
    assert.deepEqual(pad.sent, [], '3px of second-contact jitter cannot click or press');
    pad.move(finger(2, 83.25, 80));
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove']);
    near(pad.sent[0].x_percent, 0.3, 'press precedes displacement at captured x');
    near(pad.sent[0].y_percent, 0.4, 'press precedes displacement at captured y');
    pad.end();
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mouseup']);
    near(pad.sent.at(-1).x_percent, 0.3 + 3.25 / 400, 'release retains the entire small displacement');
    assert.equal(clicks(pad).length, 0);
    assert.equal(pad.timers.size, 0);
});

test('a held second lift cannot double-click when the event loop delays the hold timer', () => {
    for (const held of [79, 80, 550, 700]) {
        const pad = trackpad();
        pad.controller.sync({ x_percent: 0.3, y_percent: 0.4 });
        pad.start(finger(1, 80, 80)); pad.end();
        pad.elapse(80);
        pad.start(finger(2, 80, 80));
        pad.elapse(held); // Deliberately do not run any scheduled callback.
        assert.deepEqual(pad.sent, [], 'no precursor click while the event loop is busy');
        pad.controller.end([]);
        const expected = held >= 80 ? ['mousedown', 'mouseup'] : ['click', 'click'];
        assert.deepEqual(pad.sent.map(item => item.action), expected, `second contact lasted ${held}ms`);
        for (const item of pad.sent) {
            near(item.x_percent, 0.3, 'delayed lift uses the captured remote cursor x');
            near(item.y_percent, 0.4, 'delayed lift uses the captured remote cursor y');
        }
        pad.advance(500);
        assert.deepEqual(pad.sent.map(item => item.action), expected, 'late callbacks cannot add a ghost click or press');
        assert.equal(pad.timers.size, 0);
    }
});

test('cancel or extra fingers release an active drag without another click', () => {
    for (const cancel of [true, false]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 80));
        pad.end();
        pad.advance(80);
        pad.start(finger(2, 80, 80));
        pad.move(finger(2, 120, 80));
        if (cancel) pad.controller.cancel([finger(2, 120, 80)]);
        else pad.start(finger(2, 120, 80), finger(3, 180, 80));
        pad.end();
        pad.advance(500);
        assert.deepEqual(pad.sent.filter(item => ['mousedown', 'mouseup'].includes(item.action)).map(item => item.action), ['mousedown', 'mouseup']);
        assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mouseup']);
        assert.equal(clicks(pad).length, 0, 'cancelling a drag never commits its consumed first tap');
        assert.equal(pad.timers.size, 0);
    }
});

test('remaining finger motion after a partial two-finger lift cannot right-click', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80), finger(2, 180, 80));
    pad.end(finger(2, 180, 80));
    pad.move(finger(2, 220, 100));
    pad.end();
    pad.advance(500);
    assert.equal(clicks(pad).length, 0);
});

test('short deliberate two-finger swipes produce a wheel notch in both directions', () => {
    for (const zoom of [1, 3, 6]) for (const dy of [-16, -10, 10, 16]) {
        const pad = trackpad(zoom);
        pad.start(finger(1, 80, 90), finger(2, 180, 90));
        pad.move(finger(1, 80, 90 + dy), finger(2, 180, 90 + dy));
        pad.end(finger(2, 180, 90 + dy));
        pad.end();
        pad.advance(500);
        const scroll = pad.sent.filter(item => item.action === 'scroll');
        assert.ok(scroll.length, `short ${dy}px swipe at zoom ${zoom} is not discarded`);
        assert.ok(scroll.every(item => item.delta * dy > 0 && item.delta % 120 === 0));
        assert.equal(clicks(pad).length, 0, 'scroll cannot become a right click');
        assert.equal(pad.zooms.length, 0);
    }
});

test('scroll establishes the retained remote cursor once before wheel packets', () => {
    const pad = trackpad();
    pad.controller.sync({ x_percent: 0.2, y_percent: 0.7 });
    pad.start(finger(1, 80, 130), finger(2, 180, 130));
    for (let dy = 12; dy <= 72; dy += 12) pad.move(finger(1, 80, 130 - dy), finger(2, 180, 130 - dy));
    pad.end();
    pad.advance(500);
    assert.equal(pad.sent[0].action, 'mousemove', 'wheel targets the painted cursor rather than an unrelated host location');
    near(pad.sent[0].x_percent, 0.2, 'scroll pointer x');
    near(pad.sent[0].y_percent, 0.7, 'scroll pointer y');
    assert.equal(pad.sent.filter(item => item.action === 'mousemove').length, 1, 'wheel updates remain adjacent and coalescible');
    assert.ok(pad.sent.slice(1).every(item => item.action === 'scroll'));
});

test('staggered diagonal fingers and unequal-speed vertical swipes do not lock into pinch', () => {
    for (const direction of [-1, 1]) {
        const pad = trackpad(2);
        pad.start(finger(10, 80, 80), finger(20, 160, 160));
        pad.move(finger(20, 160, 160), finger(10, 80, 80 + 20 * direction));
        assert.equal(pad.zooms.length, 0, 'one leading sample is ambiguous, not pinch');
        pad.move(finger(10, 80, 80 + 20 * direction), finger(20, 160, 160 + 12 * direction));
        pad.move(finger(20, 161, 160 + 35 * direction), finger(10, 81, 80 + 45 * direction));
        pad.end();
        pad.advance(500);
        assert.ok(pad.sent.some(item => item.action === 'scroll' && item.delta * direction > 0));
        assert.equal(pad.zooms.length, 0, 'different finger speeds must not zoom a scrolling gesture');
        assert.equal(clicks(pad).length, 0);
    }
});

test('reordered touch identifiers and bounded jitter retain a two-finger tap', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 90), finger(2, 180, 90));
    for (let index = 0; index < 12; index++) {
        const jitter = index % 2 ? 0 : 2;
        pad.move(finger(2, 180 + jitter, 90), finger(1, 80 + jitter, 90));
    }
    pad.end(finger(2, 180, 90));
    pad.end();
    pad.advance(500);
    assert.deepEqual(clicks(pad).map(item => item.button), ['right']);
    assert.equal(pad.zooms.length, 0);
    assert.equal(pad.sent.some(item => item.action === 'scroll'), false);
});

test('jitter around the initial tap does not lose the following slow double-tap drag', () => {
    const pad = trackpad();
    pad.controller.sync({ x_percent: 0.3, y_percent: 0.4 });
    pad.start(finger(1, 80, 80));
    for (let index = 0; index < 12; index++) pad.move(finger(1, 80 + (index % 2 ? 0 : 2), 80));
    pad.end();
    assert.deepEqual(pad.sent, [], 'jittery first tap is deferred, not clicked');
    assert.equal(pad.timers.size, 1, 'jitter excursion, not path length, leaves a pending tap');
    pad.advance(199);
    assert.deepEqual(pad.sent, [], 'jittery first tap is deferred, not clicked');
    pad.start(finger(2, 110, 80));
    assert.equal(pad.sent.filter(item => item.action === 'mousedown').length, 0, 'brief grace period permits a second finger to arrive');
    pad.advance(79);
    assert.deepEqual(pad.sent, [], 'pending click stays consumed through the original 200ms deadline and hold grace');
    pad.advance(1);
    const down = pad.sent.find(item => item.action === 'mousedown');
    assert.ok(down, 'second contact presses during a stationary hold before any displacement');
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown'], 'no first-tap click precedes the held press');
    near(down.x_percent, 0.3, 'second press retains first tap cursor');
    near(down.y_percent, 0.4, 'second press retains first tap cursor y');
    pad.advance(650);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown'], 'holding beyond both click windows still cannot click');
    pad.move(finger(2, 114, 80));
    assert.ok(pad.sent.some(item => item.action === 'mousemove'), 'small held drag does not need an 8px jump');
    pad.end();
    assert.equal(clicks(pad).length, 0, 'the complete slow drag has no first or second click');
    assert.deepEqual(pad.sent.filter(item => ['mousedown', 'mouseup'].includes(item.action)).map(item => item.action), ['mousedown', 'mouseup']);
    near(pad.sent.at(-1).x_percent, 0.31, 'small drag release includes all displacement');
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mouseup'], 'nothing clicks after drag release');
    assert.equal(pad.timers.size, 0);
});

test('quick double tap commits exactly two clicks at second lift with no leftover timer', () => {
    for (const duration of [20, 79]) {
        const pad = trackpad();
        pad.controller.sync({ x_percent: 0.2, y_percent: 0.7 });
        pad.start(finger(1, 80, 80)); pad.end();
        assert.deepEqual(pad.sent, [], 'first lift does not emit a precursor click');
        pad.advance(80);
        pad.start(finger(2, 80, 80));
        pad.advance(duration);
        assert.deepEqual(pad.sent, [], 'both clicks wait until the second quick lift');
        pad.controller.end([]);
        assert.deepEqual(pad.sent.map(item => item.action), ['click', 'click']);
        for (const click of clicks(pad)) {
            assert.equal(click.button, 'left');
            near(click.x_percent, 0.2, 'double click captures remote x');
            near(click.y_percent, 0.7, 'double click captures remote y');
        }
        assert.equal(pad.timers.size, 0, 'double click consumes pending-tap and hold timers immediately');
        pad.advance(500);
        assert.deepEqual(pad.sent.map(item => item.action), ['click', 'click'], 'no delayed third click');
        assert.equal(pad.timers.size, 0);
    }
});

test('a quick double click leaves no third-tap drag candidate', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80)); pad.end();
    pad.advance(80);
    pad.start(finger(2, 80, 80)); pad.end();
    assert.deepEqual(pad.sent.map(item => item.action), ['click', 'click']);
    assert.equal(pad.timers.size, 0);
    pad.start(finger(3, 80, 80));
    pad.advance(120);
    assert.deepEqual(pad.sent.map(item => item.action), ['click', 'click'], 'immediate third contact cannot inherit the completed pair');
    pad.end();
    assert.equal(clicks(pad).length, 2, 'third independent tap queues instead of immediately clicking');
    pad.advance(199);
    assert.equal(clicks(pad).length, 2);
    pad.advance(1);
    assert.deepEqual(pad.sent.map(item => item.action), ['click', 'click', 'click']);
    pad.advance(500);
    assert.equal(clicks(pad).length, 3, 'each of the three taps clicks once');
    assert.equal(pad.timers.size, 0);
});

test('stationary armed drag cancels with exactly one release and no later ghost click', () => {
    for (const extraFinger of [false, true]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 80)); pad.end();
        pad.start(finger(2, 80, 80));
        pad.advance(120);
        if (extraFinger) pad.start(finger(2, 80, 80), finger(3, 180, 80));
        else pad.controller.cancel([finger(2, 80, 80)]);
        pad.end();
        pad.controller.cancel();
        pad.advance(500);
        assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mouseup']);
        assert.equal(clicks(pad).length, 0, 'cancelled hold consumes both taps');
        assert.equal(pad.timers.size, 0);
        pad.start(finger(4, 80, 80)); pad.end();
        assert.equal(clicks(pad).length, 0, 'independent tap defers after cancellation');
        pad.advance(200);
        assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mouseup', 'click']);
        assert.equal(clicks(pad).length, 1, 'independent tap works after cancellation');
    }
});

test('final lift coordinates complete fast scrolls and drags without a last move sample', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 90), finger(2, 180, 90));
    pad.controller.end([], [finger(1, 80, 78), finger(2, 180, 78)]);
    assert.ok(pad.sent.some(item => item.action === 'scroll' && item.delta < 0));
    pad.sent.length = 0;
    pad.start(finger(3, 80, 80)); pad.end();
    pad.start(finger(4, 80, 80));
    pad.controller.end([], [finger(4, 96, 80)]);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mouseup']);
    near(pad.sent.at(-1).x_percent, 0.54, 'lift includes final drag displacement');
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mouseup']);
    assert.equal(clicks(pad).length, 0);
    assert.equal(pad.timers.size, 0);
});

test('replacement contact cannot jump a live drag or leave a held button', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80)); pad.end();
    pad.start(finger(2, 80, 80));
    pad.advance(120);
    pad.move(finger(8, 300, 150));
    pad.end();
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mouseup']);
    assert.equal(clicks(pad).length, 0);
    assert.equal(pad.timers.size, 0);
    near(pad.controller.position().x, 0.5, 'replacement does not move cursor');
});

test('two-finger tap following a nearby deferred tap consumes it and only right-clicks', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80)); pad.end();
    pad.start(finger(2, 80, 80));
    pad.advance(35);
    pad.start(finger(2, 80, 80), finger(3, 180, 80));
    pad.advance(150);
    pad.end(finger(3, 180, 80)); pad.end();
    pad.advance(500);
    assert.deepEqual(clicks(pad).map(item => item.button), ['right']);
    assert.equal(pad.sent.some(item => ['mousedown', 'mouseup'].includes(item.action)), false);
    assert.equal(pad.timers.size, 0);
});

test('a tentative second contact becoming scroll or pinch consumes the precursor without any click', () => {
    for (const kind of ['scroll', 'pinch']) for (const simultaneous of [false, true]) {
        const pad = trackpad(2);
        pad.controller.sync({ x_percent: 0.2, y_percent: 0.7 });
        pad.start(finger(1, 80, 100)); pad.end();
        assert.deepEqual(pad.sent, [], 'precursor is still reversible');
        pad.advance(199);
        if (!simultaneous) {
            pad.start(finger(2, 80, 100));
            pad.advance(35);
            assert.deepEqual(pad.sent, [], 'tentative second contact does not commit the precursor');
        }
        pad.start(finger(2, 80, 100), finger(3, 180, 100));
        pad.advance(150);
        assert.deepEqual(pad.sent, [], 'two-finger recognition cancels both click and hold timers');
        if (kind === 'scroll') {
            pad.move(finger(2, 80, 70), finger(3, 180, 70));
            pad.end(finger(3, 180, 70));
            assert.ok(pad.sent.some(item => item.action === 'scroll'), 'actual scroll still occurs');
            assert.equal(pad.zooms.length, 0);
            assert.equal(pad.sent[0].action, 'mousemove');
            near(pad.sent[0].x_percent, 0.2, 'scroll positions the retained cursor x');
            near(pad.sent[0].y_percent, 0.7, 'scroll positions the retained cursor y');
        } else {
            pad.move(finger(2, 60, 100), finger(3, 200, 100));
            pad.end(finger(3, 200, 100));
            assert.ok(pad.zooms.length > 0, 'actual pinch still zooms');
            assert.equal(pad.sent.length, 0, 'pinch sends no remote mouse action');
        }
        pad.end();
        pad.advance(500);
        assert.equal(clicks(pad).length, 0, 'scroll/pinch cannot retain a delayed initial left click');
        assert.equal(pad.sent.some(item => ['mousedown', 'mouseup'].includes(item.action)), false);
        assert.equal(pad.timers.size, 0);
    }
});

test('cancel, page lifecycle, cursor sync and stream changes drop pending clicks and hold timers', () => {
    for (const stage of ['pending tap', 'tentative drag', 'held drag']) {
        for (const event of ['cancel', 'blur', 'pagehide', 'visibilitychange', 'sync', 'stream']) {
            const pad = trackpad();
            pad.controller.sync({ x_percent: 0.3, y_percent: 0.4 });
            pad.start(finger(1, 80, 80)); pad.end();
            assert.deepEqual(pad.sent, [], 'first tap is never sent before lifecycle cancellation');
            pad.advance(80);
            if (stage !== 'pending tap') {
                pad.start(finger(2, 80, 80));
                pad.advance(stage === 'held drag' ? 120 : 40);
            }
            assert.deepEqual(pad.sent.map(item => item.action), stage === 'held drag' ? ['mousedown'] : [],
                `${stage} has no precursor click before ${event}`);
            const handlers = lifecycle(pad);
            if (event === 'cancel') pad.controller.cancel(stage === 'pending tap' ? [] : [finger(2, 80, 80)]);
            else if (event === 'sync') pad.controller.sync({ x_percent: 0.8, y_percent: 0.9 });
            else if (event === 'stream') handlers.target();
            else handlers.page(event);
            assert.equal(pad.timers.size, 0, `${event} removes pending click/drag/move timers immediately`);
            pad.advance(500);
            pad.move(finger(2, 120, 100)); pad.end();
            pad.advance(500);
            const expected = stage === 'held drag' ? ['mousedown', 'mouseup'] : [];
            assert.deepEqual(pad.sent.map(item => item.action), expected,
                `${event} during ${stage} cannot generate ghost clicks or revive old contacts`);
            assert.equal(clicks(pad).length, 0);
            if (stage === 'held drag') {
                near(pad.sent[1].x_percent, 0.3, 'release targets the original cursor before sync/stream change');
                near(pad.sent[1].y_percent, 0.4, 'release targets the original cursor y');
            }
            if (event === 'sync') {
                near(pad.controller.position().x, 0.8, 'native cursor x survives cancelled touch events');
                near(pad.controller.position().y, 0.9, 'native cursor y survives cancelled touch events');
            }
            assert.equal(pad.timers.size, 0);
        }
    }
});

test('cancelling a tentative drag prevents its hold timer from pressing later', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80)); pad.end();
    pad.start(finger(2, 80, 80));
    pad.controller.cancel([finger(2, 80, 80)]);
    pad.advance(500);
    pad.end();
    assert.deepEqual(pad.sent, [], 'neither precursor nor cancelled second touch can click');
    assert.equal(pad.timers.size, 0);
});

test('large leading samples wait for the scrolling partner without flashing pinch zoom', () => {
    for (const direction of [-1, 1]) {
        const pad = trackpad(2);
        pad.start(finger(1, 80, 80), finger(2, 80, 180));
        pad.move(finger(1, 80, 80 + direction * 28), finger(2, 80, 180));
        assert.equal(pad.zooms.length, 0, 'large one-contact sample is still ambiguous');
        pad.move(finger(2, 80, 180 + direction * 28), finger(1, 80, 80 + direction * 28));
        pad.advance(100);
        pad.end();
        pad.advance(500);
        assert.equal(pad.zooms.length, 0, 'scroll classification cancels delayed pinch');
        assert.ok(pad.sent.some(item => item.action === 'scroll' && item.delta * direction > 0));
        assert.equal(clicks(pad).length, 0);
        assert.equal(pad.timers.size, 0);
    }
});

test('one stationary pinch anchor still zooms after the brief intent grace or on lift', () => {
    for (const held of [false, true]) {
        const pad = trackpad(2);
        pad.start(finger(1, 80, 80), finger(2, 80, 180));
        pad.move(finger(1, 80, 50), finger(2, 80, 180));
        if (held) pad.advance(80);
        pad.end();
        pad.advance(500);
        assert.ok(pad.zooms.length > 0);
        near(pad.zooms.at(-1).value, 2.6, 'anchored pinch scale');
        assert.equal(pad.sent.length, 0);
        assert.equal(pad.timers.size, 0);
    }
});

test('two-finger vertical tap jitter stays a right click throughout tap slop', () => {
    for (const dy of [-8, -6, 6, 8]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 90), finger(2, 180, 90));
        pad.move(finger(1, 80, 90 + dy), finger(2, 180, 90 + dy));
        pad.end();
        pad.advance(500);
        assert.deepEqual(pad.sent.map(item => [item.action, item.button]), [['click', 'right']]);
        assert.equal(pad.zooms.length, 0);
    }
});

test('lift-only displacement of a finishing finger cannot create a right click', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80), finger(2, 180, 80));
    pad.controller.end([finger(2, 180, 80)], [finger(1, 80, 80)]);
    pad.controller.end([], [finger(2, 220, 80)]);
    pad.advance(500);
    assert.equal(pad.sent.length, 0, 'final changedTouches reject a moved two-finger tap');
});

test('partial lift cannot reset the remaining fingers original tap slop', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80), finger(2, 180, 80));
    pad.move(finger(1, 80, 80), finger(2, 187, 80));
    pad.controller.end([finger(2, 187, 80)], [finger(1, 80, 80)]);
    pad.controller.end([], [finger(2, 194, 80)]);
    pad.advance(500);
    assert.equal(pad.sent.length, 0, '14px total excursion cannot pass as two separate 7px jitters');
});

test('native mouse takeover cancels a tentative or held touch drag at its old cursor', () => {
    for (const held of [false, true]) {
        const pad = trackpad();
        pad.controller.sync({ x_percent: .3, y_percent: .4 });
        pad.start(finger(1, 80, 80)); pad.end();
        pad.start(finger(2, 80, 80));
        if (held) pad.advance(120);
        pad.controller.sync({ x_percent: .8, y_percent: .8 });
        pad.advance(500);
        pad.end();
        assert.deepEqual(pad.sent.map(item => item.action), held ? ['mousedown', 'mouseup'] : []);
        assert.equal(clicks(pad).length, 0, 'native takeover drops both deferred taps');
        if (held) near(pad.sent.at(-1).x_percent, .3, 'touch release precedes native takeover');
        near(pad.controller.position().x, .8, 'native cursor wins');
        assert.equal(pad.timers.size, 0);
    }
});

test('target changes can discard an unsent touch move while still releasing the drag', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80)); pad.end();
    pad.start(finger(2, 80, 80));
    pad.move(finger(2, 92, 80));
    pad.advance(1);
    pad.controller.move([finger(2, 96, 80)]);
    assert.equal(pad.timers.size, 1, 'one trailing movement waits');
    pad.controller.cancel([finger(2, 96, 80)], true);
    pad.advance(500);
    assert.deepEqual(pad.sent.map(item => item.action), ['mousedown', 'mousemove', 'mouseup']);
    assert.equal(pad.timers.size, 0, 'target change clears trailing timer');
    pad.controller.move([finger(2, 150, 80)]); pad.end();
    pad.advance(500);
    assert.equal(pad.sent.length, 3, 'old contact cannot resume on the new target');
    assert.equal(clicks(pad).length, 0);
});

test('touch move throttle sends the trailing position while held and bounds its timer', () => {
    const timers = new Map(), sent = [];
    let time = 1000, id = 0;
    const controller = sandbox.createDesktopTouchController({
        now: () => time,
        getBounds: () => ({ width: 400, height: 200 }),
        send(action, fields) { sent.push({ action, ...fields }); },
        setTimeout(fn, delay) { timers.set(++id, { fn, delay }); return id; },
        clearTimeout(id) { timers.delete(id); }
    });
    controller.start([finger(1, 80, 80)]);
    controller.move([finger(1, 92, 80)]);
    time += 5;
    controller.move([finger(1, 96, 80)]);
    time += 2;
    controller.move([finger(1, 100, 80)]);
    assert.equal(sent.length, 1);
    assert.equal(timers.size, 1);
    time = 1020;
    const [timerId, timer] = timers.entries().next().value;
    timers.delete(timerId); timer.fn();
    assert.equal(sent.length, 2, 'final touch location arrives without lifting');
    near(sent[1].x_percent, 0.55, 'trailing touch position');
    controller.cancel();
    assert.equal(timers.size, 0);
});

});
