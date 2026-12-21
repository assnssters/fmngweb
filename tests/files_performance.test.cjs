require('./source_paths.cjs').withSourceTemplates(['file_manager.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const test = require('node:test');
const vm = require('node:vm');

const html = fs.readFileSync(sourcePath('file_manager.html'), 'utf8');
const script = [...html.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script>/g)].map(match => match[1]).join('\n');

class Element {
    constructor(tag = 'div') {
        this.tag = tag; this.children = []; this.style = {}; this.attributes = {};
        this.value = ''; this.textContent = ''; this.checked = false;
    }
    set innerHTML(value) {
        this._html = value; this.children = [];
        if (this.tag === 'tr') {
            this.children = Array.from({ length: 6 }, () => new Element('td'));
            this.checkbox = new Element('input');
            this.actions = this.children[5];
            this.actions.children = [new Element('button'), new Element('button')];
        }
    }
    get innerHTML() { return this._html || ''; }
    get firstElementChild() { return this.children[0]; }
    querySelector(selector) { return selector === '.file-chk' ? this.checkbox : this.actions; }
    appendChild(child) { this.children.push(child); child.parent = this; return child; }
    remove() {
        if (this.parent) this.parent.children = this.parent.children.filter(child => child !== this);
        this.removed = true;
    }
    setAttribute(key, value) { this.attributes[key] = value; }
}

function harness() {
    const ids = new Map(), timers = new Map(), handlers = new Map(), requests = [], uploads = [], notices = [];
    let nextTimer = 0;
    const element = id => {
        if (!ids.has(id)) ids.set(id, new Element());
        return ids.get(id);
    };
    const context = vm.createContext({
        window: { addEventListener: (name, handler) => handlers.set(name, handler) },
        document: {
            body:new Element('body'),
            createElement: tag => new Element(tag), getElementById: element, addEventListener() {},
            querySelectorAll: selector => element('file-list').children.map(row => row.checkbox)
                .filter(box => box && (selector !== '.file-chk:checked' || box.checked))
        },
        navigator: {}, alert() {}, AbortController, TextDecoder,
        setTimeout(fn, delay) { const id = ++nextTimer; timers.set(id, { fn, delay }); return id; },
        clearTimeout(id) { timers.delete(id); },
        fetch(url, options = {}) {
            return new Promise((resolve, reject) => requests.push({
                url, options, reject, respond:resolve,
                resolve: (data, ok = true) => resolve({ ok, status: ok ? 200 : 500, json: async () => data })
            }));
        },
        FormData: class { append() {} },
        XMLHttpRequest: class {
            constructor() { this.upload = {}; this.status = 200; this.responseText = '{"status":"ok"}'; uploads.push(this); }
            open() {} send() {} abort() { this.aborted = true; this.onabort?.(); }
        }
    });
    vm.runInContext(script, context, { filename: 'file_manager.html' });
    context.showFileMessage = message => notices.push(message);
    async function runTimer(delay) {
        const entry = [...timers].find(([, value]) => value.delay === delay);
        assert.ok(entry, `pending ${delay} ms timer`);
        timers.delete(entry[0]);
        await entry[1].fn();
    }
    return { context, element, timers, handlers, requests, uploads, notices, runTimer };
}

const items = count => Array.from({ length: count }, (_, i) => ({ name: `tệp-${i}.txt`, size: 1, mtime: 1, is_dir: false }));

test('large directory renders at most 200 rows and preserves selection across pages', () => {
    const h = harness();
    vm.runInContext("currentPath='/tmp/tiếng Việt';", h.context);
    h.context.setFileItems(items(10001));
    const rows = () => h.element('file-list').children;
    assert.equal(rows().length, 200);
    rows()[0].checkbox.checked = true;
    rows()[0].checkbox.onchange();
    h.context.changeFilePage(1);
    assert.equal(rows().length, 200);
    assert.equal(rows()[0].children[2].textContent, 'tệp-200.txt');
    h.context.toggleAll({ checked: true });
    assert.equal(h.context.getSelectedPaths().length, 201);
    h.context.changeFilePage(-1);
    assert.equal(rows()[0].checkbox.checked, true);
    h.context.toggleAll({ checked: false });
    assert.equal(h.context.getSelectedPaths().length, 200);
    assert.equal(h.context.getSelectedPaths()[0], '/tmp/tiếng Việt/tệp-200.txt');
    h.context.changeFilePage(10000);
    assert.equal(rows().length, 1);
    assert.equal(rows()[0].children[2].textContent, 'tệp-10000.txt');
    assert.equal(h.element('file-page-next').disabled, true);
    assert.match(h.element('file-list-status').textContent, /10001/);
});

test('old drive response cannot overwrite a newer folder or its busy state', async () => {
    const h = harness();
    const old = h.context.loadDrives();
    const current = h.context.loadFiles('/new');
    assert.equal(h.requests[0].options.signal.aborted, true);
    h.requests[0].resolve({ drives: [{ name: '/', path: '/', total: 1, free: 1 }] });
    await old;
    assert.equal(h.element('file-list').attributes['aria-busy'], 'true');
    h.requests[1].resolve({ path: '/new', items: items(2) });
    await current;
    assert.equal(h.element('current-path').value, '/new');
    assert.equal(h.element('file-list').children.length, 2);
    assert.equal(h.element('file-list').attributes['aria-busy'], 'false');
    assert.equal(h.timers.size, 0);
});

test('late search response and errors are ignored after a new navigation', async () => {
    const h = harness();
    vm.runInContext("currentPath='/old';", h.context);
    h.element('search-keyword').value = 'tệp';
    const search = h.context.searchFilesInCurrentFolder();
    const folder = h.context.loadFiles('/new');
    h.requests[1].resolve({ path: '/new', items: items(1) });
    await folder;
    h.requests[0].resolve({ path: '/old', items: items(5000) });
    await search;
    assert.equal(h.element('current-path').value, '/new');
    assert.equal(h.element('file-list').children.length, 1);
    const first = h.context.loadFiles('/first');
    const last = h.context.loadFiles('/last');
    h.requests[2].reject(new Error('late network failure'));
    await first;
    assert.equal(h.element('file-list-status').textContent, 'Loading...');
    h.requests[3].resolve({ path: '/last', items: [] });
    await last;
    assert.equal(h.element('current-path').value, '/last');
    assert.equal(h.timers.size, 0);
    assert.deepEqual(h.notices, [], 'superseded navigation failures do not open a dialog');
});

test('folder, drive and search failures show dialogs while preserving the current path', async () => {
    const h = harness();
    vm.runInContext("currentPath='/safe';", h.context);
    const folder = h.context.loadFiles('/etc/hostname');
    h.requests[0].resolve({ error:'Not a directory' }, false);
    await folder;
    assert.equal(h.element('current-path').value, '/safe');
    assert.match(h.notices.at(-1), /Not a directory/);
    const drives = h.context.loadDrives();
    h.requests[1].reject(new Error('Drive scan failed'));
    await drives;
    assert.match(h.notices.at(-1), /Drive scan failed/);
    h.element('search-keyword').value = 'missing';
    const search = h.context.searchFilesInCurrentFolder();
    h.requests[2].resolve({ error:'Permission denied' }, false);
    await search;
    assert.match(h.notices.at(-1), /Permission denied/);
    assert.equal(h.timers.size, 0);
});

test('special-file clicks and downloads report a dialog without navigating or requesting a device', async () => {
    const h = harness();
    vm.runInContext("currentPath='/dev';", h.context);
    const row = h.context.fileRow({ name:'fifo', is_dir:false, is_file:false, size:0, mtime:1 });
    row.children[2].onclick();
    let prevented = false;
    await row.actions.children[2].onclick({ preventDefault() { prevented = true; } });
    assert.equal(prevented, true);
    assert.equal(h.notices.length, 2);
    assert.ok(h.notices.every(message => message === 'Not a regular file'));
    assert.equal(h.requests.length, 0);
    assert.equal(h.context.document.body.children.length, 0);
});

test('a failed download preflight shows its bounded JSON error and never creates a download page', async () => {
    const h = harness();
    const path = '/tmp/tiếng Việt \' <file>';
    const download = h.context.downloadFile(path);
    assert.equal(h.requests[0].options.method, 'HEAD');
    assert.equal(decodeURIComponent(h.requests[0].url.split('path=')[1]), path);
    h.requests[0].respond(new Response(null, { status:403 }));
    await new Promise(setImmediate);
    assert.equal(h.requests.length, 2);
    h.requests[1].respond(new Response(JSON.stringify({ error:'Permission denied' }), {
        status:403, headers:{ 'content-type':'application/json' }
    }));
    await download;
    assert.match(h.notices.at(-1), /Download failed: Permission denied/);
    assert.equal(h.context.document.body.children.length, 0);
    assert.equal(h.timers.size, 0);

    let canceled = false;
    const message = await h.context.fileDownloadError(new Response(new ReadableStream({
        start(controller) { controller.enqueue(new Uint8Array(20000).fill(65)); },
        cancel() { canceled = true; }
    }), { status:500, headers:{ 'content-type':'application/json' } }));
    assert.equal(message, 'HTTP 500');
    assert.equal(canceled, true, 'an oversized error body is canceled after the fixed read limit');
});

test('large simultaneous downloads use isolated native attachment frames and report a later GET error', async () => {
    const h = harness();
    const first = h.context.downloadFile('/tmp/large.bin');
    await h.context.downloadFile('/tmp/large.bin');
    assert.equal(h.requests.length, 1, 'double-clicks share the pending preflight');
    const attachment = () => new Response(null, { headers:{
        'content-disposition':"attachment; filename*=UTF-8''large.bin",
        'content-length':'2199023255552'
    } });
    h.requests[0].respond(attachment());
    await first;
    const second = h.context.downloadFile('/tmp/second.bin');
    h.requests[1].respond(attachment());
    await second;
    const frames = h.context.document.body.children;
    assert.equal(frames.length, 2, 'each transfer keeps its own native request');
    assert.ok(frames.every(frame => frame.hidden && frame.attributes.sandbox === 'allow-downloads allow-same-origin'));
    assert.ok(frames[0].src.includes('large.bin'));
    assert.ok(frames[1].src.includes('second.bin'));
    assert.equal(h.requests.length, 2, 'JavaScript never downloads an attachment body or creates a Blob');
    frames[0].contentDocument = { URL:'about:blank' };
    frames[0].onload();
    assert.equal(frames[0].removed, undefined, 'the initial empty frame load is ignored');
    frames[0].contentDocument = { URL:'http://localhost/api/files/download', body:{ textContent:'{"error":"File was removed"}' } };
    frames[0].onload();
    assert.match(h.notices.at(-1), /File was removed/);
    assert.equal(frames[0].removed, true, 'the error document is discarded after reporting');
    h.handlers.get('pagehide')();
    assert.equal(h.context.document.body.children.length, 0);
    assert.equal(h.timers.size, 0, 'leaving the page releases frame timers and pending requests');
});

test('transfer polling never overlaps and completion schedules one cleanup', async () => {
    const h = harness();
    vm.runInContext("serverTaskIds=['task'];", h.context);
    h.context.startTransferPolling();
    const poll = h.runTimer(800);
    assert.equal(h.requests.length, 1);
    for (let i = 0; i < 20; i++) h.context.startTransferPolling();
    assert.equal([...h.timers.values()].filter(timer => timer.delay === 800).length, 0);
    h.requests[0].resolve({ task: { name: 'tệp.zip', pct: 100, done: true } });
    await poll;
    for (let i = 0; i < 20; i++) h.context.startTransferPolling();
    assert.equal([...h.timers.values()].filter(timer => timer.delay === 2500).length, 1);
    assert.equal(h.requests.length, 1);
    h.handlers.get('pagehide')();
    assert.equal(h.timers.size, 0);
    h.context.startTransferPolling();
    assert.equal(h.timers.size, 0);
});

test('uploads use three slots, retain active groups, and wait for successful HTTP replies', () => {
    const h = harness();
    h.context.uploadFiles({ files: items(10), value: 'selected' });
    assert.equal(h.uploads.length, 3);
    assert.ok(h.uploads.every(xhr => xhr.timeout === 600000), 'stalled uploads eventually free their slots');
    h.uploads[0].upload.onprogress({ lengthComputable: true, loaded: 100, total: 100 });
    const local = vm.runInContext('Object.values(localTransfers)', h.context);
    assert.equal(local[0].pct, 99);
    h.context.uploadFiles({ files: items(2), value: 'selected' });
    assert.equal(h.uploads.length, 3);
    assert.equal(vm.runInContext('Object.keys(localTransfers).length', h.context), 12);
    h.uploads[0].status = 500;
    h.uploads[0].onload();
    assert.equal(h.uploads.length, 4);
    assert.equal(local[0].error, true);
    assert.match(h.notices.at(-1), /Upload failed: .*HTTP 500/);
    h.handlers.get('pagehide')();
    assert.equal(h.uploads.filter(xhr => xhr.aborted).length, 3);
    assert.equal(h.timers.size, 0);
    assert.equal(vm.runInContext('uploadQueue.length', h.context), 0);
});

test('properties and archive request failures use dialogs and release request timers', async () => {
    const h = harness();
    const properties = h.context.showProperties('/private/file');
    h.requests[0].resolve({ error:'Permission denied' }, false);
    await properties;
    assert.match(h.notices.at(-1), /Could not load properties: Permission denied/);
    const archive = h.context.startArchiveTask({ sources:['/dev/fifo'] });
    h.requests[1].reject(new Error('Connection closed'));
    await archive;
    assert.match(h.notices.at(-1), /Error: Connection closed/);
    assert.equal(h.timers.size, 0);
});

test('editor read errors restore the file explorer and show the backend reason in a dialog', async () => {
    const h = harness();
    const editor = {
        setValue() {}, setReadOnly() {}, resize() {}, session:{ setMode() {} }
    };
    h.context.testEditor = editor;
    vm.runInContext('_aceEditor=testEditor', h.context);
    h.context.ace = { require:() => ({ getModeForPath:() => ({ name:'text', mode:'ace/mode/text' }) }) };
    const read = h.context.openEditor('removed.txt', '/tmp/removed.txt', 'read');
    h.requests[0].resolve({ error:'File does not exist' }, false);
    await read;
    assert.equal(h.element('editorView').style.display, 'none');
    assert.equal(h.element('file-explorer-card').style.display, 'block');
    assert.match(h.notices.at(-1), /Could not load file content. File does not exist/);
    assert.equal(h.timers.size, 0);
});

test('editor ignores late file reads, blocks duplicate saves and uses bundled syntax modes', async () => {
    const h = harness();
    const editor = {
        value: '', readOnly: false, mode: '',
        setValue(value) { this.value = value; }, getValue() { return this.value; },
        setReadOnly(value) { this.readOnly = value; }, resize() {},
        session: { setMode: value => { editor.mode = value; } }
    };
    h.context.window.editor = editor;
    h.context.ace = { require: () => ({ getModeForPath: name => name.endsWith('.rs')
        ? { name: 'rust', mode: 'ace/mode/rust' } : { name: 'unknown', mode: 'ace/mode/unknown' } }) };
    vm.runInContext('_aceEditor=window.editor', h.context);
    const old = h.context.openEditor('old.rs', '/old.rs', 'edit');
    const current = h.context.openEditor('new.unknown', '/new.unknown', 'edit');
    assert.equal(h.requests[0].options.signal.aborted, true);
    assert.equal(editor.mode, 'ace/mode/text');
    h.context.saveFileEditor();
    assert.equal(h.requests.length, 2, 'loading placeholder cannot be saved');
    h.requests[1].resolve({ content: 'new document' });
    await current;
    h.requests[0].resolve({ content: 'old document' });
    await old;
    assert.equal(editor.value, 'new document');
    editor.value = 'new document, edited';
    const saved = h.context.saveFileEditor();
    h.context.saveFileEditor();
    assert.equal(h.requests.length, 3, 'duplicate click does not start a second write');
    h.context.closeEditor();
    h.requests[2].resolve({ path: '/new.unknown' });
    await saved;
    assert.equal(vm.runInContext('_currentEditorInfo.path', h.context), undefined);
    assert.equal(editor.value, '');
    assert.equal(h.timers.size, 0);
});

});
