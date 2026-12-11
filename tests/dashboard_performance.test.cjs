require('./source_paths.cjs').withSourceTemplates(['index.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const { test } = require('node:test');
const html = fs.readFileSync(sourcePath('index.html'), 'utf8');
function between(start, end) {
    const from = html.indexOf(start);
    const to = html.indexOf(end, from);
    assert(from >= 0 && to > from);
    return html.slice(from, to);
}
function element() {
    return {
        children: [], style: {}, dataset: {}, textContent: '', classList: { contains: () => true },
        appendChild(child) { child.parent = this; this.children.push(child); return child; },
        get lastElementChild() { return this.children.at(-1); },
        remove() { this.parent.children.splice(this.parent.children.indexOf(this), 1); }
    };
}

test('system uptime preserves days and rolls hours, minutes and seconds correctly', () => {
    const context = vm.createContext({});
    vm.runInContext(between('    function formatUptime(', '    let uiSmooth'), context);
    for (const [seconds, expected] of [
        [0, '0:00:00:00'], [59.9, '0:00:00:59'], [60, '0:00:01:00'],
        [3600, '0:01:00:00'], [86400, '1:00:00:00'], [93784, '1:02:03:04'],
        [864000000, '10000:00:00:00'], [undefined, '—'], [null, '—'],
        [-1, '—'], [Infinity, '—'], ['93784', '—'], ['<img>', '—']
    ]) assert.equal(context.formatUptime(seconds), expected);
});

test('per-core rendering bounds large hosts, reuses nodes, and pages every core', () => {
    const elements = new Map();
    const document = {
        getElementById(id) { if (!elements.has(id)) elements.set(id, element()); return elements.get(id); },
        createElement: element
    };
    const context = vm.createContext({ document, finiteNumber: value => Number.isFinite(value) ? value : 0 });
    vm.runInContext(between('    const CORE_PAGE_SIZE', '    function toggleCpuView'), context);
    const values = Array.from({ length: 4096 }, (_, i) => i % 101);
    context.renderCpuCores(values);
    const grid = elements.get('cpu-cores-grid');
    assert.equal(grid.children.length, 128);
    const first = grid.children[0];
    context.renderCpuCores(values.map(value => value + 1));
    assert.equal(grid.children[0], first);
    assert.equal(first.children[1].textContent, '1%');
    context.changeCorePage(31);
    assert.equal(grid.children.length, 128);
    assert.equal(grid.children[0], first);
    assert.equal(first.children[0].textContent, 'CPU 3968');
    assert.equal(grid.children.at(-1).children[0].textContent, 'CPU 4095');
    assert.equal(elements.get('cpu-core-next').disabled, true);
    context.renderCpuCores([]);
    assert.equal(grid.children.length, 0);
    assert.equal(elements.get('cpu-core-range').textContent, '0 / 0');
});

test('network series are flushed once and hidden CPU charts keep only history', () => {
    const calls = [];
    const chart = { config: { type: 'line' }, data: { datasets: [{ data: [0, 0] }, { data: [0, 0] }] }, update: mode => calls.push(mode) };
    const context = vm.createContext({ chartInstances: { netChart: chart, cpuChart: chart }, chartSettings: {}, cpuViewMode: 'logical', dirtyCharts: new Set() });
    vm.runInContext(between('    function pushData', '    /* CPU View'), context);
    context.pushData('netChart', 12, 0);
    context.pushData('netChart', 34, 1);
    context.pushData('cpuChart', 56);
    assert.equal(calls.length, 0);
    context.flushCharts();
    assert.deepEqual(calls, ['none']);
    assert.equal(chart.data.datasets[0].data.length, 2);
    assert.equal(chart.data.datasets[1].data.length, 2);
});

test('metrics poll does not overlap and releases request guard after a failure', async () => {
    let calls = 0;
    let rejectRequest;
    const timers = new Set();
    const context = vm.createContext({
        document: { getElementById: () => element() }, perfStopped: false,
        performanceVisible: () => true, metricsStatus() {}, dashboardText: (_, fallback) => fallback,
        lastMetricAt: Date.now(), AbortController, window: { location: {} },
        setTimeout(fn) { timers.add(fn); return fn; }, clearTimeout(fn) { timers.delete(fn); },
        receiveMetrics: () => true,
        fetch() { calls++; return new Promise((_, reject) => { rejectRequest = reject; }); }
    });
    vm.runInContext(between('    let perfRequestInFlight', '    let perfWs'), context);
    const first = context.updateResources();
    await context.updateResources();
    assert.equal(calls, 1);
    rejectRequest(new Error('offline'));
    await first;
    assert.equal(timers.size, 0);
    const next = context.updateResources();
    assert.equal(calls, 2);
    rejectRequest(new Error('offline again'));
    await next;
});

test('first websocket sample stops HTTP fallback and old sockets cannot restart it', () => {
    const intervalsCleared = [];
    const timeouts = [];
    let received = 0;
    let fallback = 0;
    let aborted = 0;
    class Socket {
        constructor() { Socket.instances.push(this); }
        close() { if (this.onclose) this.onclose(); }
    }
    Socket.instances = [];
    const context = vm.createContext({
        WebSocket: Socket, location: { protocol: 'http:', host: 'localhost', pathname: '/' },
        clearTimeout() {}, clearInterval: id => intervalsCleared.push(id),
        setTimeout: fn => { timeouts.push(fn); return fn; },
        receiveMetrics: () => { received++; return true; }, startPerfFallback: () => fallback++,
        perfRequestController: { abort: () => aborted++ }
    });
    vm.runInContext(between('    let perfWs', '    function startPerfFallback'), context);
    vm.runInContext('perfFallbackTimer = 42', context);
    context.startPerfWS();
    const old = Socket.instances[0];
    old.onmessage({ data: '{}' });
    assert.equal(received, 1);
    assert.deepEqual(intervalsCleared, [42]);
    assert.equal(aborted, 1);
    context.startPerfWS();
    assert.equal(fallback, 0);
    assert.equal(timeouts.length, 0);
    old.onmessage({ data: '{}' });
    assert.equal(received, 1);
    Socket.instances[1].onclose();
    assert.equal(fallback, 1);
    assert.equal(timeouts.length, 1);
});

});
