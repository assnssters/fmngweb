require('./source_paths.cjs').withSourceTemplates(['index.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');

const html = fs.readFileSync(sourcePath('index.html'), 'utf8');
function functionsBetween(start, end) {
    const from = html.indexOf(`    function ${start}`);
    const to = html.indexOf(end, from);
    assert.ok(from >= 0 && to > from);
    return html.slice(from, to);
}

const elements = new Map();
function element() {
    return { style: {}, innerHTML: '', innerText: '', textContent: '' };
}
const document = {
    getElementById(id) {
        if (!elements.has(id)) elements.set(id, element());
        return elements.get(id);
    },
    createElement(tag) {
        assert.equal(tag, 'tr');
        const row = element();
        row.children = Array.from({ length: 8 }, element);
        row.children[0].firstElementChild = element();
        row.controls = { '.pri-select': element(), '.btn-kill': element() };
        row.querySelector = selector => row.controls[selector];
        return row;
    }
};
const calls = [];
const context = vm.createContext({
    document,
    uiSmooth: { cpu: 0, ram: 0, disk: 0, netR: 0, netS: 0, gpu: 0, init: false },
    lastChartPushAt: 0,
    lastHeavyDomAt: 0,
    cpuViewMode: 'overall',
    chartInstances: { gpuChart: {} },
    pushData() {},
    flushCharts() {},
    killProc: (...args) => calls.push(['kill', ...args]),
    changePriority: (...args) => calls.push(['priority', ...args])
});
vm.runInContext(functionsBetween('finiteNumber(', '\n    let uiSmooth ='), context);
vm.runInContext(functionsBetween('applyResourceData(', '\n    let perfRequestInFlight'), context);
vm.runInContext(functionsBetween('createProcessRow(', '\n    function renderProcTable('), context);

const hostile = `Tiếng Việt ');globalThis.compromised=true;//\"><img src=x onerror=alert(1)> &`;
const escaped = context.htmlText(hostile);
assert.ok(escaped.includes('Tiếng Việt'));
assert.ok(escaped.includes('&lt;img'));
assert.ok(!/[<>"']/.test(escaped));
context.applyResourceData({
    cpu: { percent: 1, freq_current: 2000, cores_physical: 1, cores_logical: 1, uptime_seconds: 93784 },
    ram: { percent: 10, used_gb: 1, total_gb: 10 },
    disk: { active_percent: 0, read_kbps: 0, write_kbps: 0 },
    disks: [{ mount: hostile, used_gb: hostile, total_gb: 10, percent: hostile }],
    networks: { total_recv: 0, total_sent: 0, items: { [hostile]: { recv_kbps: 0, sent_kbps: 0 } } },
    gpu: { name: hostile, util: 1, mem_used: 1, mem_total: 2 },
    gpus: [{ name: hostile, util: 1, mem_used: 1, mem_total: 2 }]
});
assert.equal(elements.get('cpu-uptime').textContent, '1:02:03:04');
for (const id of ['disks-container', 'networks-container', 'gpus-container']) {
    const markup = elements.get(id).innerHTML;
    assert.ok(markup.includes(escaped), id);
    assert.ok(!markup.includes('<img'), id);
}

const row = context.createProcessRow();
const staticMarkup = row.innerHTML;
assert.ok(!/\bon(?:click|change)=/i.test(staticMarkup));
const process = { pid: 123, exe: hostile, name: hostile, status: hostile, user: hostile, cpu: 5, mem: 2 };
context.updateProcessRow(row, process, 'heat-low');
assert.equal(row.innerHTML, staticMarkup);
assert.equal(row.children[0].title, hostile);
assert.equal(row.children[0].firstElementChild.textContent, hostile);
assert.equal(row.children[2].textContent, hostile);
assert.equal(row.children[3].textContent, hostile);
row.controls['.btn-kill'].onclick();
row.controls['.pri-select'].value = '64';
row.controls['.pri-select'].onchange();
assert.deepEqual(calls, [['kill', 123, hostile], ['priority', 123, '64']]);

// A reused PID must show its new executable/name and act on current data.
context.updateProcessRow(row, { ...process, name: 'mới', exe: '/bin/mới' }, 'heat-low');
row.controls['.btn-kill'].onclick();
assert.equal(row.children[0].title, '/bin/mới');
assert.equal(row.children[0].firstElementChild.textContent, 'mới');
assert.deepEqual(calls.at(-1), ['kill', 123, 'mới']);
assert.equal(context.compromised, undefined);
console.log('Dashboard safety: escaped metrics, safe process actions and PID reuse passed.');

});
