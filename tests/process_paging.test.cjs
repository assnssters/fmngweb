require('./source_paths.cjs').withSourceTemplates(['index.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const test = require('node:test');
const vm = require('node:vm');

const html = fs.readFileSync(sourcePath('index.html'), 'utf8');
const source = html.slice(html.indexOf('    const PROCESS_ROW_HEIGHT'), html.indexOf('    function killProc('));

function harness() {
    const ids = new Map();
    const timers = new Map();
    const frames = new Map();
    const requests = [];
    let sequence = 0;
    function node(tag = 'div') {
        const element = {
            tag, children: [], style: {}, className: '', textContent: '', value: '', parent: null,
            handlers: new Map(), clientHeight: 240, scrollTop: 0, offsetHeight: 40,
            get firstChild() { return this.children[0] || null; },
            get firstElementChild() { return this.firstChild; },
            get lastChild() { return this.children.at(-1) || null; },
            set id(value) { this._id = value; ids.set(value, this); },
            get id() { return this._id; },
            setAttribute() {},
            appendChild(child) { return this.insertBefore(child, null); },
            insertBefore(child, before) {
                child.remove();
                const index = before ? this.children.indexOf(before) : -1;
                this.children.splice(index < 0 ? this.children.length : index, 0, child);
                child.parent = this;
                if (child.id) ids.set(child.id, child);
                return child;
            },
            remove() {
                if (this.parent) this.parent.children.splice(this.parent.children.indexOf(this), 1);
                this.parent = null;
                if (this.id) ids.delete(this.id);
            },
            contains(child) { return child === this || this.children.some(value => value.contains(child)); },
            addEventListener(type, listener) { this.handlers.set(type, listener); },
            querySelector(selector) { return selector === 'thead' ? header : null; }
        };
        element.classList = { contains: value => element.className.split(' ').includes(value) };
        return element;
    }
    const header = node('thead');
    const wrap = node();
    ['proc-search', 'proc-filter', 'proc-tbody', 'proc-status', 'tab-procs'].forEach(id => { const element = node(); element.id = id; });
    ids.get('proc-filter').value = 'all';
    ids.get('tab-procs').className = 'active';
    const document = {
        hidden: false, activeElement: null,
        querySelector: () => wrap,
        getElementById: id => ids.get(id) || null,
        createElement: node
    };
    const context = vm.createContext({
        document, perfStopped: false, AbortController, URLSearchParams, TextEncoder,
        dashboardText: (_, fallback) => fallback,
        setTimeout(fn, delay = 0) { const id = ++sequence; timers.set(id, { fn, delay }); return id; },
        clearTimeout: id => timers.delete(id), setInterval: () => 99,
        requestAnimationFrame(fn) { const id = ++sequence; frames.set(id, fn); return id; },
        window: { addEventListener() {}, location: {} },
        fetch(url, options) {
            return new Promise((resolve, reject) => {
                requests.push({ params: new URL(url, 'http://localhost').searchParams, signal: options.signal, resolve, reject });
            });
        }
    });
    vm.runInContext(source, context);
    // Row safety and handlers have separate regression coverage. These rows
    // expose which part of the server window became live DOM.
    context.createProcessRow = () => { const row = node('tr'); row.className = 'proc-row'; return row; };
    context.updateProcessRow = (row, process) => { row.id = 'proc-row-' + process.pid; row.process = process; };
    async function flush(delay = Infinity) {
        const pending = [...timers].filter(([, timer]) => timer.delay <= delay);
        pending.forEach(([id]) => timers.delete(id));
        pending.forEach(([, timer]) => timer.fn());
        await new Promise(setImmediate);
    }
    function frame() { const pending = [...frames.values()]; frames.clear(); pending.forEach(fn => fn()); }
    function data(request, total = 1000) {
        const limit = Number(request.params.get('limit'));
        const offset = Math.min(Number(request.params.get('offset')), Math.max(0, total - limit));
        const start = Math.max(0, offset - limit);
        const end = Math.min(total, offset + 2 * limit);
        return { status: 'ok', limit, offset, window_start: start, total, total_all: Math.max(total, 1000),
            processes: Array.from({ length: end - start }, (_, index) => ({ pid: start + index + 1, name: 'p' + index })) };
    }
    async function respond(request, total = 1000) {
        request.resolve({ ok: true, status: 200, json: async () => data(request, total) });
        await new Promise(setImmediate);
    }
    const read = expression => vm.runInContext(expression, context);
    const rows = () => ids.get('proc-tbody').children.filter(row => row.className === 'proc-row');
    return { context, document, wrap, ids, timers, requests, read, rows, frame, flush, data, respond };
}

test('viewport rows render immediately from buffers while only bounded server windows are retained', async () => {
    const h = harness();
    h.context.fetchProcesses(); await h.flush(0);
    assert.equal(h.requests[0].params.get('limit'), '5');
    await h.respond(h.requests[0]);
    assert.equal(h.rows().length, 5);
    assert.equal(h.read('processCache.rows.length'), 10);
    const stable = h.rows()[3];
    h.wrap.scrollTop = 3 * 40;
    h.context.refreshProcessViewport(); h.frame();
    assert.equal(h.rows()[0], stable);
    assert.equal(h.rows()[0].process.pid, 4);
    assert.equal(h.rows().length, 5);
    assert.equal(h.requests.length, 1, 'buffers render before the next request');
    await h.flush(60);
    assert.equal(h.requests[1].params.get('offset'), '3');
    await h.respond(h.requests[1]);
    assert.equal(h.read('processCache.rows.length'), 13);
    assert.equal(h.ids.get('top-spacer').style.height, '120px');
    assert.equal(h.ids.get('bottom-spacer').style.height, `${992 * 40}px`);
});

test('fast scroll keeps one request, rejects the stale reply and drains the latest target', async () => {
    const h = harness();
    h.context.fetchProcesses(); await h.flush(0); await h.respond(h.requests[0]);
    h.wrap.scrollTop = 200 * 40;
    h.context.refreshProcessViewport(); h.frame(); await h.flush(60);
    assert.equal(h.requests[1].params.get('offset'), '200');
    h.wrap.scrollTop = 700 * 40;
    h.context.refreshProcessViewport(); h.frame(); await h.flush(60);
    assert.equal(h.requests.length, 2, 'replacement waits for the active request to settle');
    assert.equal(h.requests[1].signal.aborted, true);
    await h.respond(h.requests[1]);
    assert.equal(h.read('processCache.start'), 0, 'stale window cannot replace the cache');
    await h.flush(60);
    assert.equal(h.requests[2].params.get('offset'), '700');
    await h.respond(h.requests[2]);
    assert.equal(h.read('processCache.start'), 695);
    assert.equal(h.rows()[0].process.pid, 701);
    assert.equal(h.rows().length, 5);
    assert.equal(h.read('processCache.rows.length'), 15);
});

test('search and global sort reset deep scroll and send their selection to the server', async () => {
    const h = harness();
    h.context.fetchProcesses(); await h.flush(0); await h.respond(h.requests[0]);
    h.wrap.scrollTop = 500 * 40;
    h.ids.get('proc-search').value = 'Việt 🎉'.repeat(50);
    h.context.resetProcessViewport();
    assert.equal(h.wrap.scrollTop, 0);
    assert.equal(h.read('processCache'), null);
    await h.flush(120);
    assert.ok(Buffer.byteLength(h.requests[1].params.get('q')) <= 256);
    assert.equal(h.requests[1].params.get('offset'), '0');
    await h.respond(h.requests[1], 3);
    assert.equal(h.rows().length, 3);
    h.context.sortProc('pid'); await h.flush(120);
    assert.equal(h.requests[2].params.get('sort'), 'pid');
    assert.equal(h.requests[2].params.get('order'), 'desc');
    h.ids.get('proc-filter').value = 'system';
    h.context.resetProcessViewport();
    await h.respond(h.requests[2]); await h.flush(120);
    assert.equal(h.requests[3].params.get('filter'), 'system');
});

test('last page, shrinking results, hidden tabs and priority focus remain bounded', async () => {
    const h = harness();
    h.context.fetchProcesses(); await h.flush(0); await h.respond(h.requests[0]);
    h.wrap.scrollTop = 995 * 40;
    h.context.refreshProcessViewport(); h.frame(); await h.flush(60); await h.respond(h.requests[1]);
    assert.equal(h.rows()[0].process.pid, 996);
    assert.equal(h.rows().at(-1).process.pid, 1000);
    assert.equal(h.ids.get('bottom-spacer').style.height, '0px');
    h.context.fetchProcesses(); await h.flush(0); await h.respond(h.requests[2], 3);
    assert.equal(h.wrap.scrollTop, 0);
    assert.equal(h.rows().length, 3);
    const focused = h.rows()[0];
    focused.classList = { contains: value => value === 'pri-select' };
    h.document.activeElement = focused;
    h.context.fetchProcesses(); await h.flush(0);
    assert.equal(h.requests.length, 3);
    h.context.renderProcTable();
    assert.equal(h.rows()[0], focused);
    h.document.hidden = true;
    h.context.pauseProcessRequests();
    h.context.fetchProcesses(); await h.flush(0);
    assert.equal(h.requests.length, 3);
});

test('invalid oversized window is rejected without losing the prior bounded cache', async () => {
    const h = harness();
    h.context.fetchProcesses(); await h.flush(0); await h.respond(h.requests[0]);
    h.context.fetchProcesses(); await h.flush(0);
    const bad = h.data(h.requests[1]);
    bad.processes.push(...Array(1000).fill({ pid: 9999 }));
    h.requests[1].resolve({ ok: true, status: 200, json: async () => bad });
    await new Promise(setImmediate);
    assert.equal(h.read('processCache.rows.length'), 10);
    assert.match(h.ids.get('proc-status').textContent, /Retrying/);
});

});
