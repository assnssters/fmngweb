require('./source_paths.cjs').withSourceTemplates(['file_manager.html'], () => {
// Run with: node --test tests/files_paths.test.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const test = require('node:test');
const vm = require('node:vm');

const html = fs.readFileSync(sourcePath('file_manager.html'), 'utf8');
const script = [...html.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script>/g)]
    .map(match => match[1]).join('\n');

// A small DOM stand-in checks the values passed to event handlers. The browser
// still owns actual HTML rendering; these checks need no installed UI packages.
class Element {
    constructor(tag = 'div') {
        this.tag = tag;
        this.children = [];
        this.style = {};
        this.textContent = '';
        this.value = '';
        this._html = '';
    }
    set innerHTML(html) {
        this._html = html;
        if (this.tag === 'tr') {
            this.children = Array.from({ length: 6 }, () => new Element('td'));
            this.checkbox = new Element('input');
            this.actions = this.children[5];
            this.actions.children = [new Element('button'), new Element('button')];
        }
    }
    get innerHTML() { return this._html; }
    querySelector(selector) {
        return selector === '.file-chk' ? this.checkbox : this.actions;
    }
    appendChild(element) { this.children.push(element); }
}

function page() {
    const ids = {};
    const context = {
        window: {},
        document: {
            addEventListener() {},
            createElement(tag) { return new Element(tag); },
            getElementById(id) { return ids[id] || (ids[id] = new Element()); },
        },
        alert() {},
        navigator: {},
    };
    vm.createContext(context);
    new vm.Script(script, { filename: 'file_manager.html' }).runInContext(context);
    return { context, ids };
}

test('native Unix and Windows navigation preserves server path separators', () => {
    const { context } = page();
    const parents = [
        ['/', ''],
        ['/home', '/'],
        ['/home/user/', '/home'],
        ['/home/a\\b/c', '/home/a\\b'],
        ['C:\\', ''],
        ['C:\\Users', 'C:\\'],
        ['C:\\Users\\name', 'C:\\Users'],
        ['\\\\server\\share', ''],
        ['\\\\server\\share\\folder', '\\\\server\\share'],
    ];
    for (const [input, expected] of parents) {
        assert.equal(context.parentPath(input), expected, input);
    }
    const joins = [
        ['/', 'name', '/name'],
        ['/home', 'name', '/home/name'],
        ['/home/', 'name', '/home/name'],
        ['/tmp', 'a\\b:quoted\'".txt', '/tmp/a\\b:quoted\'".txt'],
        ['C:\\', 'name', 'C:\\name'],
        ['C:\\Users', 'name', 'C:\\Users\\name'],
        ['\\\\server\\share', 'name', '\\\\server\\share\\name'],
    ];
    for (const [base, name, expected] of joins) {
        assert.equal(context.joinPath(base, name), expected);
    }
});

test('file row actions preserve Unicode, quotes, backslashes and HTML-like names', () => {
    const { context } = page();
    vm.runInContext("currentPath='/home/tiếng Việt';", context);
    const name = 'Tiếng Việt \\ : \' " <img onerror=alert(1)>.txt';
    const fullPath = '/home/tiếng Việt/' + name;
    let opened, renamed, properties, downloaded;
    context.openFileAction = (...args) => { opened = args; };
    context.renamePath = (...args) => { renamed = args; };
    context.showProperties = (...args) => { properties = args; };
    context.downloadFile = (...args) => { downloaded = args; };
    const row = context.fileRow({ name, is_dir: false, size: 8, mtime: 1 });
    assert.equal(row.checkbox.value, name);
    assert.equal(row.children[2].textContent, name);
    assert.ok(!row.innerHTML.includes(name));
    row.children[2].onclick();
    assert.equal(opened[0], name);
    assert.equal(opened[1], fullPath);
    row.actions.children[0].onclick();
    assert.equal(renamed[0], fullPath);
    assert.equal(renamed[1], name);
    row.actions.children[1].onclick();
    assert.equal(properties[0], fullPath);
    const download = row.actions.children[2];
    assert.equal(download.tag, 'button', 'downloads cannot bypass validation through open-link-in-new-tab');
    let prevented = false;
    download.onclick({ preventDefault() { prevented = true; } });
    assert.equal(prevented, true);
    assert.equal(downloaded[0], fullPath);
});

test('directory rows and selected files use native joined paths', () => {
    const { context } = page();
    vm.runInContext("currentPath='/home/user';", context);
    let opened;
    context.loadFiles = path => { opened = path; };
    const name = 'thư mục\\literal';
    const row = context.fileRow({ name, is_dir: true, size: 0, mtime: 1 });
    row.children[2].onclick();
    assert.equal(opened, '/home/user/' + name);
    context.document.querySelectorAll = () => [{ value: name }, { value: "quote'file" }];
    assert.deepEqual(Array.from(context.getSelectedPaths()), [
        '/home/user/' + name, "/home/user/quote'file",
    ]);
});

test('search results from subfolders resolve to their real paths when selected', () => {
    const { context } = page();
    vm.runInContext("currentPath='/home/user';", context);
    const items = [
        { name: 'top.txt', path: '/home/user/top.txt', is_dir: false },
        { name: 'deep.txt', path: '/home/user/a/b/deep.txt', is_dir: false },
    ];
    vm.runInContext(`fileItems = ${JSON.stringify(items)};`, context);
    context.document.querySelectorAll = () => [{ value: 'deep.txt' }];
    assert.deepEqual(Array.from(context.getSelectedPaths()), ['/home/user/a/b/deep.txt']);
    // Names outside the loaded items still fall back to the current folder.
    context.document.querySelectorAll = () => [{ value: 'unknown.txt' }];
    assert.deepEqual(Array.from(context.getSelectedPaths()), ['/home/user/unknown.txt']);
});

test('file action modal escapes markup and passes native paths through closures', () => {
    const { context, ids } = page();
    const name = 'Tiếng Việt \\ : \' " <img onerror=alert(1)>.txt';
    const fullPath = '/home/user/' + name;
    let opened, copied, edited, modal;
    context.openConfirmModal = (_title, html) => { modal = html; };
    context.runAsShell = path => { opened = path; };
    context.copyTextToClipboard = path => { copied = path; };
    context.openEditor = (...args) => { edited = args; };
    context.openFileAction(name, fullPath, 8);
    assert.ok(!modal.includes('<img onerror=alert(1)>'));
    assert.ok(modal.includes('&lt;img onerror=alert(1)&gt;'));
    ids['file-action-shell'].onclick();
    assert.equal(opened, fullPath);
    ids['file-action-copy'].onclick();
    assert.equal(copied, fullPath);
    ids['file-action-edit'].onclick();
    assert.deepEqual(edited, [name, fullPath, 'edit']);
    ids['file-action-read'].onclick();
    assert.deepEqual(edited, [name, fullPath, 'read']);
});

test('HTML encoding covers all attribute and text delimiters without corrupting Unicode', () => {
    const { context } = page();
    assert.equal(context.escapeHtml('Tiếng Việt <img> "\'&'), 'Tiếng Việt &lt;img&gt; &quot;&#39;&amp;');
});

});
