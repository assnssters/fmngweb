// Run the built server against an actual static repository served by Python's
// standard-library HTTP server. All modules, credentials and data are temporary.
// node tests/modules_store_smoke.cjs ./target/release/winmng
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 15000) {
    const end = Date.now() + timeout;
    while (Date.now() < end) { if (await check()) return; await pause(30); }
    throw new Error('Timed out: ' + label);
}
function zip(files) {
    let offset = 0;
    const local = [], central = [];
    for (const [filename, content] of Object.entries(files)) {
        const name = Buffer.from(filename), bytes = Buffer.from(content);
        let crc = 0xffffffff;
        for (const byte of bytes) {
            crc ^= byte;
            for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
        }
        crc = (crc ^ 0xffffffff) >>> 0;
        const header = Buffer.alloc(30), entry = Buffer.alloc(46);
        header.writeUInt32LE(0x04034b50); header.writeUInt16LE(20, 4);
        header.writeUInt16LE(0x800, 6); header.writeUInt32LE(crc, 14);
        header.writeUInt32LE(bytes.length, 18); header.writeUInt32LE(bytes.length, 22);
        header.writeUInt16LE(name.length, 26); local.push(header, name, bytes);
        entry.writeUInt32LE(0x02014b50); entry.writeUInt16LE(20, 4); entry.writeUInt16LE(20, 6);
        entry.writeUInt16LE(0x800, 8); entry.writeUInt32LE(crc, 16);
        entry.writeUInt32LE(bytes.length, 20); entry.writeUInt32LE(bytes.length, 24);
        entry.writeUInt16LE(name.length, 28); entry.writeUInt32LE(offset, 42);
        central.push(entry, name); offset += header.length + name.length + bytes.length;
    }
    const directory = Buffer.concat(central), end = Buffer.alloc(22);
    end.writeUInt32LE(0x06054b50); end.writeUInt16LE(central.length / 2, 8);
    end.writeUInt16LE(central.length / 2, 10); end.writeUInt32LE(directory.length, 12);
    end.writeUInt32LE(offset, 16); return Buffer.concat([...local, directory, end]);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill();
    await until(() => child.exitCode !== null || child.signalCode !== null, 'child shutdown', 5000)
        .catch(() => child.kill('SIGKILL'));
}
async function main() {
    assert.ok(process.argv[2], 'provide a freshly built binary');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-store-'));
    const repository = path.join(temporary, 'repo'), data = path.join(temporary, 'state');
    const children = []; let output = '', repositoryOutput = '';
    try {
        await fs.mkdir(repository);
        const id = 'store_smoke', title = 'Module tiếng Việt <img src=x onerror=alert(1)> 😀';
        const manifest = (version, moduleId = id) => ({
            id: moduleId, name: title, version, html: '<p>Store GUI · Tiếng Việt</p>',
            config: { message: 'default', enabled: false },
            ui: { actions: [{ id: 'background', label: 'Run', program: 'node',
                args: ['-e', 'setTimeout(()=>{},60000)'], background: true }] }
        });
        const first = zip({ 'package/manifest.json': JSON.stringify(manifest('1.0.0')),
            'package/main.txt': 'first', 'package/data/ghi chú.txt': 'default' });
        const second = zip({ 'manifest.json': JSON.stringify(manifest('2.0.0')),
            'main.txt': 'second', 'module_config.json': '{"message":"do not replace"}',
            'data/ghi chú.txt': 'do not replace', 'data/new.txt': 'new default' });
        await Promise.all([
            fs.writeFile(path.join(repository, 'one.zip'), first),
            fs.writeFile(path.join(repository, 'two.zip'), second),
            fs.writeFile(path.join(repository, 'alien.zip'), zip({ 'manifest.json': JSON.stringify(manifest('3.0.0', 'alien')) })),
            fs.writeFile(path.join(repository, 'escape.zip'), zip({ 'manifest.json': JSON.stringify(manifest('6.0.0')), '../escape.txt': 'outside' })),
            fs.writeFile(path.join(repository, 'manifest.json'), JSON.stringify({
                ...manifest('1.0.0', 'direct_module'),
                versions: ['application-owned-version'], url: 'file:///application-url',
                package: { application: 'value' }, sha256: 'application-owned-field'
            })),
            fs.writeFile(path.join(repository, 'broken.json'), '{broken'),
            fs.writeFile(path.join(repository, 'oversized.json'), ' '.repeat(2 * 1024 * 1024 + 1))
        ]);
        const catalog = { name: 'Kho module tiếng Việt', modules: [{ id, name: title,
            description: 'Repository URL / worker / static-page compatibility', versions: [
                { version: '2.0.0', url: 'two.zip', sha256: crypto.createHash('sha256').update(second).digest('hex') },
                { version: '1.0.0', url: 'one.zip' },
                { version: '3.0.0', url: 'alien.zip' },
                { version: '4.0.0', url: 'two.zip', sha256: '0'.repeat(64) },
                { version: '5.0.0', url: 'two.zip' },
                { version: '6.0.0', url: 'escape.zip' }
            ] }] };
        await fs.writeFile(path.join(repository, 'index.json'), JSON.stringify(catalog));
        await fs.writeFile(path.join(repository, 'worker'), JSON.stringify(catalog));
        const noIndexDirectory = path.join(repository, 'no-index');
        const sourceEntry = "bin/chạy 'thử' #%25.cjs";
        const sourceGUI = "gui/giao diện 'mới' #%25.html";
        const sourceExtra = "assets/dữ liệu 'thêm' #%25.txt";
        const sourceManifest = version => ({
            id: 'no_index_module', name: 'Module không cần index.json', version,
            entry: sourceEntry, runtime: 'node',
            gui: { kind: 'html', file: sourceGUI, embed_shell: false },
            files: [sourceExtra, 'data/ghi chú.txt', 'module_config.json'],
            config: { message: 'default' },
            ui: { actions: [{ id: 'run', label: 'Run source entry', program: 'node', args: [sourceEntry] }] }
        });
        async function writeSourceFile(name, bytes) {
            const target = path.join(noIndexDirectory, name);
            await fs.mkdir(path.dirname(target), { recursive: true });
            await fs.writeFile(target, bytes);
        }
        await Promise.all([
            writeSourceFile('manifest.json', JSON.stringify(sourceManifest('1.0.0'))),
            writeSourceFile(sourceEntry, "console.log('sidecar entry · Tiếng Việt 😀');\n"),
            writeSourceFile(sourceGUI, '<p>GUI riêng · Tiếng Việt 😀</p>'),
            writeSourceFile(sourceExtra, 'Tài nguyên bổ sung · #%25'),
            writeSourceFile('data/ghi chú.txt', 'source default data'),
            writeSourceFile('module_config.json', '{"message":"source default"}')
        ]);
        for (const [name, index] of [['invalid-index', '{broken'], ['invalid-shape', '{"modules":{}}']]) {
            const folder = path.join(repository, name);
            await fs.mkdir(folder);
            await fs.writeFile(path.join(folder, 'index.json'), index);
            await fs.writeFile(path.join(folder, 'manifest.json'), JSON.stringify(manifest('1.0.0', 'must_not_fallback')));
        }
        await fs.mkdir(path.join(repository, 'empty'));
        const defaultGUIFolder = path.join(repository, 'default-gui');
        await fs.mkdir(defaultGUIFolder);
        await fs.writeFile(path.join(defaultGUIFolder, 'manifest.json'), JSON.stringify({ id: 'default_gui_module', version: '1.0.0', gui: { kind: 'html' } }));
        await fs.writeFile(path.join(defaultGUIFolder, 'gui.html'), '<p>Default GUI sidecar</p>');
        const dottedFolder = path.join(repository, 'repo.v1');
        await fs.mkdir(dottedFolder);
        await fs.writeFile(path.join(dottedFolder, 'manifest.json'), JSON.stringify({ id: 'dotted_module', version: '1.0.0', html: '<p>Dotted directory</p>' }));
        const qemuFolder = path.join(repository, 'qemu-source');
        await fs.mkdir(qemuFolder);
        for (const name of ['manifest.json', 'gui.html']) await fs.copyFile(path.join(__dirname, '..', 'modules', 'qemu', name), path.join(qemuFolder, name));
        const collectionFolder = path.join(repository, 'collection', 'modules');
        await fs.mkdir(path.join(collectionFolder, 'qemu'), { recursive: true });
        await fs.copyFile(path.join(__dirname, '..', 'modules', 'index.json'), path.join(collectionFolder, 'index.json'));
        for (const name of ['manifest.json', 'gui.html']) await fs.copyFile(path.join(qemuFolder, name), path.join(collectionFolder, 'qemu', name));
        const repositoryServer = spawn(process.env.PYTHON || 'python3',
            ['-u', '-m', 'http.server', '0', '--bind', '127.0.0.1', '--directory', repository],
            { cwd: temporary, stdio: 'pipe' });
        children.push(repositoryServer);
        repositoryServer.stdout.on('data', chunk => { repositoryOutput += chunk; });
        repositoryServer.stderr.on('data', chunk => { repositoryOutput += chunk; });
        await until(() => /port (\d+)/.test(repositoryOutput), 'Python repository listen');
        const repo = 'http://127.0.0.1:' + repositoryOutput.match(/port (\d+)/)[1] + '/';
        const binary = path.join(temporary, process.platform === 'win32' ? 'winmng.exe' : 'winmng');
        await fs.copyFile(path.resolve(process.argv[2]), binary); await fs.chmod(binary, 0o755);
        const setup = spawn(binary, ['--root', data, '--setpass', 'store-smoke-password'], { cwd: temporary, stdio: 'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0, 'temporary password setup');
        const protectedFiles = new Map();
        for (const name of ['pass.hash', 'config.json']) protectedFiles.set(name, await fs.readFile(path.join(data, name)));
        const server = spawn(binary, ['--root', data, '--host', '127.0.0.1', '--port', '0'], { cwd: temporary, stdio: 'pipe' });
        children.push(server);
        server.stdout.on('data', chunk => { output += chunk; });
        server.stderr.on('data', chunk => { output += chunk; });
        await until(() => /listening on (http:\/\/[^\s]+)/.test(output), 'manager listen');
        const base = output.match(/listening on (http:\/\/[^\s]+)/)[1];
        for (const route of ['/api/modules/store/catalog', '/api/modules/store/install']) {
            const response = await fetch(base + route, { method: 'POST', redirect: 'manual',
                headers: { 'content-type': 'application/json' }, body: JSON.stringify({ url: repo }) });
            assert.equal(response.status, 401, route + ' requires authentication');
        }
        const login = await fetch(base + '/login', { method: 'POST',
            body: new URLSearchParams({ password: 'store-smoke-password' }), redirect: 'manual' });
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function api(route, body, status = 200) {
            const response = await fetch(base + route, { method: body === undefined ? 'GET' : 'POST',
                headers: { cookie, 'content-type': 'application/json' },
                ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(15000) });
            const json = await response.json();
            assert.equal(response.status, status, route + ': ' + JSON.stringify(json)); return json;
        }
        const browse = url => api('/api/modules/store/catalog', { url });
        const install = (version, expected_version, status = 200, extra = {}) => api('/api/modules/store/install',
            { url: repo, id, version, expected_version, ...extra }, status);
        assert.deepEqual((await api('/api/modules/list')).modules, [], 'fresh binary creates no example modules');
        const rootCatalog = await browse(repo);
        assert.equal(rootCatalog.name, catalog.name);
        assert.equal(rootCatalog.modules[0].id, id, 'index catalog takes priority over sibling manifest');
        assert.equal(rootCatalog.modules[0].name, title);
        assert.equal(rootCatalog.modules[0].installed_version, null);
        assert.ok(rootCatalog.modules[0].versions.some(version => version.version === '1.0.0'));
        assert.equal((await browse(repo + 'worker')).modules[0].id, id, 'extensionless worker URL');
        assert.equal((await browse(repo + 'worker?channel=stable')).modules[0].id, id, 'worker query URL');
        assert.equal((await browse(repo + 'index.json')).modules[0].id, id, 'direct catalog URL');
        const noIndexURL = repo + 'no-index/';
        const noIndexCatalog = await browse(noIndexURL);
        assert.equal(noIndexCatalog.modules[0].id, 'no_index_module', 'directory without index resolves its manifest');
        assert.equal(noIndexCatalog.source, noIndexURL + 'manifest.json');
        assert.equal((await browse(noIndexURL.slice(0, -1))).source, noIndexCatalog.source, 'directory without trailing slash');
        assert.equal((await browse(noIndexURL + 'index.json')).source, noIndexCatalog.source, 'explicit missing index resolves sibling manifest');
        assert.equal((await browse(repo + 'repo.v1')).source, repo + 'repo.v1/manifest.json', 'redirected dotted directory without trailing slash');
        await api('/api/modules/store/catalog', { url: repo + 'invalid-index/' }, 400);
        await api('/api/modules/store/catalog', { url: repo + 'invalid-shape/' }, 400);
        const absent = await api('/api/modules/store/catalog', { url: repo + 'empty/' }, 400);
        assert.match(absent.error, /index\.json|manifest\.json/i, 'missing repository describes supported files');
        const sourceInstall = (version, expected_version, status = 200) => api('/api/modules/store/install',
            { url: noIndexURL, id: 'no_index_module', version, expected_version }, status);
        await sourceInstall('1.0.0', null);
        const installedSource = path.join(data, 'modules', 'no_index_module');
        assert.equal(await fs.readFile(path.join(installedSource, sourceEntry), 'utf8'), "console.log('sidecar entry · Tiếng Việt 😀');\n");
        assert.equal(await fs.readFile(path.join(installedSource, sourceExtra), 'utf8'), 'Tài nguyên bổ sung · #%25');
        assert.equal((await api('/api/modules/gui_fragment?id=no_index_module')).fragment, '<p>GUI riêng · Tiếng Việt 😀</p>');
        assert.match((await api('/api/modules/action', { id: 'no_index_module', action_id: 'run' })).stdout, /sidecar entry · Tiếng Việt 😀/);
        const sourceConfig = '{\n  "message": "Giữ cấu hình source 😀"\n}\n';
        await fs.writeFile(path.join(installedSource, 'module_config.json'), sourceConfig);
        await fs.writeFile(path.join(installedSource, 'data', 'ghi chú.txt'), 'Giữ dữ liệu source');
        await writeSourceFile('manifest.json', JSON.stringify(sourceManifest('2.0.0')));
        await writeSourceFile(sourceGUI, '<p>GUI source phiên bản hai</p>');
        await writeSourceFile(sourceExtra, 'Tài nguyên phiên bản hai');
        await sourceInstall('2.0.0', '1.0.0');
        assert.equal((await api('/api/modules/gui_fragment?id=no_index_module')).fragment, '<p>GUI source phiên bản hai</p>');
        assert.equal(await fs.readFile(path.join(installedSource, sourceExtra), 'utf8'), 'Tài nguyên phiên bản hai');
        assert.equal(await fs.readFile(path.join(installedSource, 'module_config.json'), 'utf8'), sourceConfig);
        assert.equal(await fs.readFile(path.join(installedSource, 'data', 'ghi chú.txt'), 'utf8'), 'Giữ dữ liệu source');
        await writeSourceFile('manifest.json', JSON.stringify({ ...sourceManifest('3.0.0'), gui: { kind: 'html', file: 'missing-gui.html' } }));
        await sourceInstall('3.0.0', '2.0.0', 400);
        assert.equal((await api('/api/modules/detail?id=no_index_module')).manifest.version, '2.0.0', 'missing sidecar leaves installed version intact');
        assert.equal((await api('/api/modules/gui_fragment?id=no_index_module')).fragment, '<p>GUI source phiên bản hai</p>');
        assert.equal(await fs.readFile(path.join(installedSource, 'module_config.json'), 'utf8'), sourceConfig);
        await api('/api/modules/delete', { id: 'no_index_module' });
        await sourceInstall('3.0.0', null, 400);
        await assert.rejects(fs.stat(installedSource), { code: 'ENOENT' }, 'missing sidecar never leaves a partial new installation');
        await api('/api/modules/store/install', { url: repo + 'default-gui/', id: 'default_gui_module', version: '1.0.0', expected_version: null });
        assert.equal((await api('/api/modules/gui_fragment?id=default_gui_module')).fragment, '<p>Default GUI sidecar</p>');
        await api('/api/modules/delete', { id: 'default_gui_module' });
        const qemuSource = await browse(repo + 'qemu-source/');
        assert.deepEqual(qemuSource.modules.map(item => item.id), ['qemu']);
        await api('/api/modules/store/install', { url: qemuSource.source, id: 'qemu', version: qemuSource.modules[0].versions[0].version, expected_version: null });
        const qemuGUI = await fs.readFile(path.join(qemuFolder, 'gui.html'), 'utf8');
        assert.equal((await api('/api/modules/gui_fragment?id=qemu')).fragment, qemuGUI, 'maintained QEMU installs from source directory without index');
        await api('/api/modules/delete', { id: 'qemu' });
        const collection = await browse(repo + 'collection/');
        assert.deepEqual(collection.modules.map(item => item.id), ['qemu'], 'source repository root resolves modules/index.json without including demo');
        assert.equal((await browse(repo + 'collection/modules/')).source, collection.source);
        await api('/api/modules/store/install', { url: collection.source, id: 'qemu', version: collection.modules[0].versions[0].version, expected_version: null });
        assert.equal((await api('/api/modules/gui_fragment?id=qemu')).fragment, qemuGUI, 'catalog JSON release downloads declared QEMU GUI');
        await api('/api/modules/delete', { id: 'qemu' });
        const unsafeFolder = path.join(repository, 'unsafe');
        await fs.mkdir(unsafeFolder);
        for (const fields of [
            { entry: '../escape.cjs' }, { entry: '/absolute.cjs' },
            { gui: { file: '../escape.html' } }, { gui: { file: 'https://example.invalid/gui.html' } },
            { files: ['../escape.txt'] }, { files: ['/absolute.txt'] },
            { files: ['C:\\escape.txt'] }, { files: ['https://example.invalid/escape.txt'] },
            { files: ['manifest.json'] }, { files: ['.store.json'] },
            { files: ['MANIFEST.JSON/child.txt'] }, { files: ['.STORE.JSON/child.txt'] },
            { files: ['file.txt', 'FILE.txt'] }, { files: ['folder', 'folder/file.txt'] },
            { entry: 1 }, { gui: { file: 1 } }, { files: {} }, { files: [1] },
            { files: Array.from({ length: 65 }, (_, index) => 'extra-' + index + '.txt') }
        ]) {
            await fs.writeFile(path.join(unsafeFolder, 'manifest.json'), JSON.stringify({ id: 'unsafe_module', version: '1.0.0', ...fields }));
            await api('/api/modules/store/install', { url: repo + 'unsafe/manifest.json', id: 'unsafe_module', version: '1.0.0', expected_version: null }, 400);
            await assert.rejects(fs.stat(path.join(data, 'modules', 'unsafe_module')), { code: 'ENOENT' });
        }
        await assert.rejects(fs.stat(path.join(data, 'modules', 'escape.txt')), { code: 'ENOENT' });
        await api('/api/modules/store/catalog', { url: 'file:///etc/passwd' }, 400);
        await api('/api/modules/store/catalog', { url: repo + 'broken.json' }, 400);
        await api('/api/modules/store/catalog', { url: repo + 'oversized.json' }, 400);
        await api('/api/modules/store/install', { url: repo, id, version: '1.0.0' }, 400);
        assert.equal((await install('1.0.0', null)).module_id, id);
        const directory = path.join(data, 'modules', id);
        const config = '{\n  "message": "Giữ cấu hình 😀", "enabled": true\n}\n';
        await fs.writeFile(path.join(directory, 'module_config.json'), config);
        await fs.writeFile(path.join(directory, 'data', 'ghi chú.txt'), 'Dữ liệu người dùng');
        await fs.writeFile(path.join(directory, 'giữ nguyên.txt'), 'unmentioned user file');
        assert.equal((await browse(repo)).modules[0].installed_version, '1.0.0');
        await api('/api/modules/store/install', { url: repo + 'worker', id, version: '2.0.0', expected_version: '1.0.0' }, 409);
        await install('2.0.0', null, 409);
        await install('2.0.0', '0.0.0', 409);
        await api('/api/modules/action', { id, action_id: 'background' });
        await install('2.0.0', '1.0.0', 409);
        await api('/api/modules/stop', { id });
        const simultaneous = await Promise.all([0, 1].map(async () => {
            const response = await fetch(base + '/api/modules/store/install', { method: 'POST',
                headers: { cookie, 'content-type': 'application/json' },
                body: JSON.stringify({ url: repo, id, version: '2.0.0', expected_version: '1.0.0' }),
                signal: AbortSignal.timeout(15000) });
            return { status: response.status, body: await response.json() };
        }));
        assert.deepEqual(simultaneous.map(response => response.status).sort(), [200, 409], 'one concurrent updater wins; the other sees a conflict');
        assert.equal(simultaneous.find(response => response.status === 200).body.module_id, id);
        assert.equal((await api('/api/modules/detail?id=' + id)).manifest.version, '2.0.0');
        assert.equal(await fs.readFile(path.join(directory, 'module_config.json'), 'utf8'), config);
        assert.equal(await fs.readFile(path.join(directory, 'data', 'ghi chú.txt'), 'utf8'), 'Dữ liệu người dùng');
        assert.equal(await fs.readFile(path.join(directory, 'data', 'new.txt'), 'utf8'), 'new default');
        assert.equal(await fs.readFile(path.join(directory, 'giữ nguyên.txt'), 'utf8'), 'unmentioned user file');
        assert.equal(await fs.readFile(path.join(directory, 'main.txt'), 'utf8'), 'second');
        await install('1.0.0', '2.0.0', 409);
        await install('3.0.0', '2.0.0', 400);
        await install('4.0.0', '2.0.0', 400);
        await install('5.0.0', '2.0.0', 400);
        await install('6.0.0', '2.0.0', 400);
        await assert.rejects(fs.stat(path.join(data, 'modules', 'escape.txt')), { code: 'ENOENT' });
        assert.equal((await api('/api/modules/detail?id=' + id)).manifest.version, '2.0.0', 'rejected packages leave live version intact');
        assert.equal(await fs.readFile(path.join(directory, 'main.txt'), 'utf8'), 'second');
        assert.equal(await fs.readFile(path.join(directory, 'module_config.json'), 'utf8'), config);
        await install('1.0.0', '2.0.0', 200, { allow_downgrade: true });
        assert.equal((await api('/api/modules/detail?id=' + id)).manifest.version, '1.0.0', 'explicit downgrade selects the requested release');
        assert.equal(await fs.readFile(path.join(directory, 'module_config.json'), 'utf8'), config, 'explicit downgrade preserves config');
        assert.equal(await fs.readFile(path.join(directory, 'data', 'ghi chú.txt'), 'utf8'), 'Dữ liệu người dùng', 'explicit downgrade preserves data');
        await install('2.0.0', '1.0.0');
        const direct = await browse(repo + 'manifest.json');
        assert.equal(direct.modules[0].id, 'direct_module');
        await api('/api/modules/store/install', { url: repo + 'manifest.json', id: 'direct_module', version: '1.0.0', expected_version: null });
        const directDetail = await api('/api/modules/detail?id=direct_module');
        assert.equal(directDetail.manifest.version, '1.0.0');
        assert.deepEqual(directDetail.manifest.versions, ['application-owned-version']);
        assert.equal(directDetail.manifest.url, 'file:///application-url');
        await api('/api/modules/delete', { id });
        assert.deepEqual((await api('/api/modules/list')).modules.map(module => module.id), ['direct_module']);
        await assert.rejects(fs.stat(directory), { code: 'ENOENT' });
        for (const [name, bytes] of protectedFiles) assert.deepEqual(await fs.readFile(path.join(data, name)), bytes, name + ' unchanged');
        await until(async () => !(await fs.readdir(path.join(data, 'modules'))).some(name => name.startsWith('.import-') || name.startsWith('.stage-') || name.startsWith('.previous-')), 'package staging cleanup');
        await until(async () => !(await fs.readdir(path.join(data, '.runtime'))).some(name => name.startsWith('module-store-')), 'downloaded package cleanup');
        console.log('Module store: catalog/worker/direct and no-index source repositories, Unicode sidecars, QEMU source collection, authenticated install/update, missing-file/path rollback, version conflicts, hash/ID checks, data preservation and uninstall passed.');
    } catch (error) { console.error(output, repositoryOutput); throw error; }
    finally {
        for (const child of children.reverse()) await stop(child);
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
