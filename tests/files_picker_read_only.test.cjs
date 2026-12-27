const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '../static/file-picker.js'), 'utf8');
const tick = () => new Promise(resolve => setImmediate(resolve));
const folder = 'Thư mục', file = `Tệp '"<>.txt`;

function fixture() {
    const nodes = new Map(), requests = [];
    class Element extends EventTarget {
        children = []; dataset = {}; style = {};
        // Track even detached controls so a hidden editor would fail the test.
        set id(id) { nodes.set(id, this); }
        append(...children) { this.children.push(...children); }
        replaceChildren() { this.children = []; }
        click() { if (!this.disabled) this.dispatchEvent(new Event('click')); }
        setAttribute() {} focus() {} select() {} showModal() {} close() {} remove() {}
    }
    const document = {
        head: new Element(), body: new Element(), currentScript: { src: 'https://example.test/static/file-picker.js' },
        getElementById: id => nodes.get(id), createElement: () => new Element()
    };
    const window = new EventTarget(); window.parent = window;
    window.fetch = async (url, { body }) => {
        const params = typeof body === 'string' ? JSON.parse(body) : body;
        requests.push({ url, params });
        const dir = params?.path;
        let data = {};
        if (url === '/api/files/drives') data = { drives: [{ name: '/', path: '/' }] };
        if (url === '/api/files/list') data = { path: dir, items: [{ name: folder, is_dir: true }, { name: file, is_file: true }] };
        if (url === '/api/files/pick') data = { path: dir, name: dir.split('/').at(-1), isDirectory: dir === '/' + folder };
        if (url === '/api/files/create') data = { path: '/' + params.name };
        if (url === '/api/files/rename') data = { new_path: '/' + params.new_name };
        return { ok: true, json: async () => data };
    };
    vm.runInNewContext(source, { window, document, AbortController, FormData, URL, setTimeout, clearTimeout });
    return { pick: window.WinMNGFiles.pick, node: id => nodes.get('wm-picker-' + id), requests };
}

for (const mode of ['file', 'directory']) test(`read-only picker navigates and revalidates a ${mode} without write controls`, async () => {
    const { pick, node, requests } = fixture();
    const result = pick({ mode, readOnly: true }); await tick();
    node('list').children[0].click(); await tick();
    node('list').children[0].click(); await tick();
    assert.equal(node('path').value, '/' + folder);
    node('up').click(); await tick();
    assert.equal(node('path').value, '/');
    node('path').value = '/' + folder; node('go').click(); await tick();
    const directory = mode === 'directory';
    assert.equal(node('select').disabled, !directory);
    assert.equal(node('list').children[1].disabled, directory);
    node('list').children[1].click();
    for (const id of ['actions', 'create-file', 'create-directory', 'rename', 'upload', 'upload-input', 'name-form', 'name']) {
        assert.equal(node(id), undefined, id);
    }
    node('select').click();
    const chosen = '/' + folder + (directory ? '' : '/' + file);
    assert.deepEqual(await result, { path: chosen, name: directory ? folder : file, isDirectory: directory });
    assert.deepEqual(requests.map(r => r.url), ['drives', 'list', 'list', 'list', 'list', 'pick'].map(api => '/api/files/' + api));
    assert.deepEqual(requests.at(-1).params, { path: chosen, mode });
});

test('default picker permits writes and closed controls cannot write into a later read-only session', async () => {
    const { pick, node, requests } = fixture();
    const result = pick({ path: '/' }); await tick();
    const form = node('name-form'), upload = node('upload-input');
    async function save(action, name) {
        node(action).click(); assert.equal(form.hidden, false);
        node('name').value = name; form.dispatchEvent(new Event('submit')); await tick();
    }
    await save('create-file', 'first.txt');
    await save('rename', 'second.txt');
    await save('create-directory', folder);
    upload.files = ['contents']; upload.dispatchEvent(new Event('change')); await tick();
    assert.deepEqual(requests.filter(r => r.url !== '/api/files/list').map(r => r.url),
        ['/api/files/create', '/api/files/rename', '/api/files/create', '/api/files/upload']);
    assert.equal(requests.at(-2).params.get('path'), '/' + folder);
    node('create-file').click(); node('name').value = 'pending.txt';
    node('cancel').click(); assert.equal(await result, null);
    requests.length = 0;
    const next = pick({ readOnly: true, path: '/' }); await tick();
    form.dispatchEvent(new Event('submit')); upload.dispatchEvent(new Event('change')); await tick();
    assert.deepEqual(requests.map(r => r.url), ['/api/files/list']);
    node('cancel').click(); assert.equal(await next, null);
});
