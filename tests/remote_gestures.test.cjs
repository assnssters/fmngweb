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
function trackpad(initialZoom = 1) {
    const sent = [], zooms = [], painted = [];
    let time = 1000, zoom = initialZoom;
    const controller = sandbox.createDesktopTouchController({
        send(action, fields) { sent.push({ action, ...fields }); },
        getBounds: () => ({ width: 400, height: 200 }),
        getZoom: () => zoom,
        zoom(value, point) { zoom = value; zooms.push({ value, ...point }); },
        paint(point) { painted.push({ ...point }); },
        now: () => time
    });
    const start = (...touches) => controller.start(touches);
    const move = (...touches) => { time += 20; controller.move(touches); };
    const end = (...touches) => { time += 20; controller.end(touches); };
    return { controller, sent, zooms, painted, start, move, end, advance(ms) { time += ms; } };
}
function near(actual, expected, label) {
    assert.ok(Math.abs(actual - expected) < 1e-8, `${label}: ${actual} != ${expected}`);
}
function clicks(state) { return state.sent.filter(item => item.action === 'click'); }

test('one-finger movement is relative and lifting/repositioning keeps the cursor', () => {
    const pad = trackpad();
    pad.start(finger(1, 20, 30));
    pad.move(finger(1, 60, 50));
    pad.end();
    near(pad.controller.position().x, 0.6, 'horizontal cursor');
    near(pad.controller.position().y, 0.6, 'vertical cursor');
    assert.ok(pad.sent.some(item => item.action === 'mousemove'));
    assert.equal(clicks(pad).length, 0, 'moving does not click');
    pad.start(finger(2, 310, 140));
    pad.end();
    const [click] = clicks(pad);
    assert.equal(click.button, 'left');
    near(click.x_percent, 0.6, 'tap uses retained cursor x');
    near(click.y_percent, 0.6, 'tap uses retained cursor y');
});

test('a single tap left-clicks once even with small finger jitter', () => {
    const pad = trackpad();
    pad.start(finger(4, 30, 40));
    pad.move(finger(4, 33, 42));
    pad.end();
    assert.equal(clicks(pad).length, 1);
    assert.equal(clicks(pad)[0].button, 'left');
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
        deltas.push(pad.sent.filter(item => item.action === 'scroll').reduce((sum, item) => sum + item.delta, 0));
    }
    assert.ok(deltas[0] * deltas[1] < 0);
});

test('slow cumulative pinch zooms about its midpoint without mouse wheel or clicks', () => {
    const pad = trackpad(1.5);
    pad.start(finger(1, 100, 100), finger(2, 200, 100));
    for (let i = 1; i <= 24; i++) pad.move(finger(1, 100 - i, 100), finger(2, 200 + i, 100));
    pad.end(finger(2, 224, 100));
    pad.end();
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
        assert.equal(clicks(pad).length, 0);
        pad.start(finger(4, 100, 100));
        pad.end();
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
    const last = clicks(pad).at(-1);
    near(last.x_percent, 0.2, 'synchronized cursor x');
    near(last.y_percent, 0.8, 'synchronized cursor y');
});

test('double-tap then slide brackets relative dragging with down and final up', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80));
    pad.end();
    pad.advance(80);
    pad.start(finger(2, 82, 80));
    pad.move(finger(2, 112, 90));
    pad.move(finger(2, 132, 100));
    pad.end();
    const down = pad.sent.findIndex(item => item.action === 'mousedown');
    const up = pad.sent.findIndex(item => item.action === 'mouseup');
    assert.ok(down >= 0 && up > down, 'a drag has matching button press and release');
    near(pad.sent[down].x_percent, 0.5, 'press uses cursor before drag displacement');
    assert.equal(pad.sent[down].button, 'left');
    assert.ok(pad.sent.slice(down + 1, up).some(item => item.action === 'mousemove'));
    near(pad.sent[up].x_percent, 0.625, 'release uses final relative cursor');
    assert.equal(pad.sent.at(-1).action, 'mouseup');
    assert.equal(clicks(pad).length, 1, 'only first tap clicks');
});

test('late or physically distant taps do not accidentally engage dragging', () => {
    for (const distant of [true, false]) {
        const pad = trackpad();
        pad.start(finger(1, 80, 80));
        pad.end();
        pad.advance(distant ? 50 : 500);
        const x = distant ? 240 : 80;
        pad.start(finger(2, x, 80));
        pad.move(finger(2, x + 30, 80));
        pad.end();
        assert.equal(pad.sent.filter(item => ['mousedown', 'mouseup'].includes(item.action)).length, 0);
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
        assert.deepEqual(pad.sent.filter(item => ['mousedown', 'mouseup'].includes(item.action)).map(item => item.action), ['mousedown', 'mouseup']);
        assert.equal(clicks(pad).length, 1);
    }
});

test('remaining finger motion after a partial two-finger lift cannot right-click', () => {
    const pad = trackpad();
    pad.start(finger(1, 80, 80), finger(2, 180, 80));
    pad.end(finger(2, 180, 80));
    pad.move(finger(2, 220, 100));
    pad.end();
    assert.equal(clicks(pad).length, 0);
});

});
