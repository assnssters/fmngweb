// Headless checks for File Manager toolbar/menu and file action helpers.
// Run with: node --test tests/files_actions.test.cjs
require('./source_paths.cjs').withSourceTemplates(['file_manager.html'], () => {
    const assert = require('node:assert/strict');
    const fs = require('node:fs');
    const { sourcePath } = require('./source_paths.cjs');
    const test = require('node:test');
    const vm = require('node:vm');

    const html = fs.readFileSync(sourcePath('file_manager.html'), 'utf8');
    const script = [...html.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script>/g)]
        .map(match => match[1]).join('\n');

    // Minimal DOM stand-in: enough for the whole inline script to load and for
    // the menu/action helpers to run. Rendering itself stays with the browser.
    class ClassList {
        constructor() { this.values = new Set(); }
        add(name) { this.values.add(name); }
        remove(name) { this.values.delete(name); }
        contains(name) { return this.values.has(name); }
        toggle(name, force) {
            const on = force === undefined ? !this.values.has(name) : !!force;
            if (on) this.values.add(name); else this.values.delete(name);
            return on;
        }
    }
    class Element {
        constructor(tag = 'div') {
            this.tag = tag;
            this.children = [];
            this.style = {};
            this.classList = new ClassList();
            this.attributes = {};
            this.textContent = '';
            this.innerText = '';
            this.value = '';
            this._html = '';
        }
        set innerHTML(value) {
            this._html = value;
            if (this.tag === 'tr') {
                this.children = Array.from({ length: 6 }, () => new Element('td'));
                this.checkbox = new Element('input');
                this.actions = this.children[5];
                this.actions.children = [new Element('button'), new Element('button')];
            }
        }
        get innerHTML() { return this._html; }
        setAttribute(name, value) { this.attributes[name] = String(value); }
        getAttribute(name) { return name in this.attributes ? this.attributes[name] : null; }
        querySelector(selector) {
            return selector === '.file-chk' ? this.checkbox : this.actions;
        }
        appendChild(element) { this.children.push(element); }
        focus() {}
        contains() { return false; }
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

    // Capture the actions modal markup instead of opening a real dialog.
    function captureActions(context) {
        let markup = '';
        context.openConfirmModal = (_title, bodyHtml) => { markup = bodyHtml; };
        return () => markup;
    }

    function actionIds(markup) {
        return [...markup.matchAll(/id="(file-action-[a-z]+)"/g)].map(match => match[1]);
    }

    test('More menu toggle flips .open and aria-expanded', () => {
        const { context } = page();
        const menu = context.document.getElementById('fm-more-menu');
        const toggle = context.document.getElementById('fm-more-toggle');
        // The initial aria-expanded comes from the markup, not from JS.
        toggle.setAttribute('aria-expanded', html.match(/id="fm-more-toggle"[^>]*aria-expanded="([^"]+)"/)[1]);
        assert.equal(menu.classList.contains('open'), false);
        assert.equal(toggle.getAttribute('aria-expanded'), 'false');

        context.toggleFmMenu();
        assert.equal(menu.classList.contains('open'), true);
        assert.equal(toggle.getAttribute('aria-expanded'), 'true');

        context.toggleFmMenu();
        assert.equal(menu.classList.contains('open'), false);
        assert.equal(toggle.getAttribute('aria-expanded'), 'false');

        context.setFmMenu(true);
        assert.equal(menu.classList.contains('open'), true);
        assert.equal(toggle.getAttribute('aria-expanded'), 'true');
        context.setFmMenu(false);
        assert.equal(menu.classList.contains('open'), false);
        assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    });

    test('setFmMenu is a no-op when the menu markup is absent', () => {
        const { context } = page();
        context.document.getElementById = () => null;
        assert.doesNotThrow(() => { context.setFmMenu(true); context.toggleFmMenu(); });
    });

    test('Edit and Read actions respect their size limits', () => {
        const { context } = page();
        const markup = captureActions(context);
        const cases = [
            [0, true, true],
            [1024 * 1024, true, true],
            [1024 * 1024 + 1, false, true],
            [Math.floor(4.7 * 1024 * 1024), false, true],
            [Math.floor(4.7 * 1024 * 1024) + 1, false, false],
        ];
        for (const [size, edit, read] of cases) {
            context.openFileAction('notes.txt', '/tmp/notes.txt', size);
            const ids = actionIds(markup());
            assert.equal(ids.includes('file-action-edit'), edit, `Edit at ${size} bytes`);
            assert.equal(ids.includes('file-action-read'), read, `Read at ${size} bytes`);
        }
    });

    test('Run as shell appears only for script-like extensions', () => {
        const { context } = page();
        const markup = captureActions(context);
        const cases = [
            ['run.sh', true], ['tool.PY', true], ['app.mjs', true], ['go.bat', true],
            ['job.ps1', true], ['server.exe', true], ['cmd', true],
            ['notes.txt', false], ['archive.tar.gz', false], ['Makefile', false],
        ];
        for (const [name, expected] of cases) {
            context.openFileAction(name, '/tmp/' + name, 8);
            const ids = actionIds(markup());
            assert.equal(ids.includes('file-action-shell'), expected, name);
        }
    });

    test('Rename, Properties, Download and Copy path are always present', () => {
        const { context } = page();
        const markup = captureActions(context);
        for (const [name, size] of [['a.txt', 0], ['big.bin', 10 * 1024 * 1024], ['x.sh', 3]]) {
            context.openFileAction(name, '/tmp/' + name, size);
            const ids = actionIds(markup());
            for (const always of ['file-action-rename', 'file-action-properties', 'file-action-download', 'file-action-copy']) {
                assert.ok(ids.includes(always), `${always} missing for ${name}`);
            }
        }
    });

    test('saving an unchanged editor buffer skips the write request', () => {
        const { context } = page();
        const requests = [];
        context.fetch = (url, options) => { requests.push({ url, options }); return Promise.resolve({}); };
        context.document.getElementById('editor-filename').value = 'a.txt';
        const notices = [];
        context.showFileMessage = message => notices.push(message);
        vm.runInContext(`
            _aceEditor = { getValue: () => 'same text', session: { setMode() {} } };
            _currentEditorInfo = { path: '/tmp/a.txt', originalName: 'a.txt', mode: 'edit', loaded: true, savedContent: 'same text' };
        `, context);
        context.saveFileEditor();
        assert.equal(requests.length, 0, 'unchanged content must not be rewritten');
        assert.match(notices.at(-1), /No changes to save/);
    });

    test('action buttons are wired to the native full path', () => {
        const { context, ids } = page();
        captureActions(context);
        const seen = {};
        context.runAsShell = path => { seen.shell = path; };
        context.copyTextToClipboard = path => { seen.copy = path; };
        seen.editor = [];
        context.openEditor = (...args) => { seen.editor.push(args); };
        context.closeConfirmModal = () => {};
        context.renamePath = (...args) => { seen.rename = args; };
        context.showProperties = path => { seen.properties = path; };
        context.downloadFile = (...args) => { seen.download = args; };
        const fullPath = '/tmp/a b.sh';
        context.openFileAction('a b.sh', fullPath, 4);

        ids['file-action-shell'].onclick();
        ids['file-action-copy'].onclick();
        ids['file-action-edit'].onclick();
        ids['file-action-read'].onclick();
        ids['file-action-rename'].onclick();
        ids['file-action-properties'].onclick();
        ids['file-action-download'].onclick();

        assert.equal(seen.shell, fullPath);
        assert.equal(seen.copy, fullPath);
        assert.deepEqual(seen.editor, [['a b.sh', fullPath, 'edit'], ['a b.sh', fullPath, 'read']]);
        assert.deepEqual(seen.rename, [fullPath, 'a b.sh']);
        assert.equal(seen.properties, fullPath);
        assert.deepEqual(seen.download, [fullPath, true]);
    });
});
