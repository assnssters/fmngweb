// File-manager HTTP API against a real temporarily-configured server.
// node tests/files_api_smoke.cjs ./target/debug/winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const PASSWORD = 'files-api-smoke-password';
const BINARY = path.resolve(process.argv[2] || './target/debug/winmng');
const skip = process.platform === 'win32'
    ? 'this smoke uses POSIX paths such as / and /tmp'
    : !(require('node:fs').existsSync(BINARY)) ? `missing binary ${BINARY}` : false;

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 15000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(25);
    }
    throw new Error('Timed out: ' + label);
}
function freePort() {
    return new Promise((resolve, reject) => {
        const probe = net.createServer();
        probe.once('error', reject);
        probe.listen(0, '127.0.0.1', () => {
            const { port } = probe.address();
            probe.close(() => resolve(port));
        });
    });
}

// First non-loopback IPv4 address, used so the SSRF guard accepts the fixture.
function lanAddress() {
    for (const entries of Object.values(os.networkInterfaces())) {
        for (const entry of entries || []) {
            if (entry.family === 'IPv4' && !entry.internal) return entry.address;
        }
    }
    return null;
}

// One server and one data directory serve every subtest; state is asserted
// explicitly instead of relying on subtest order or fixed sleeps.
test('file manager HTTP API', { skip }, async t => {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-files-api-'));
    const data = path.join(temporary, 'data');
    const home = path.join(temporary, 'home');
    const fixtures = path.join(temporary, 'files');
    let server, local, logs = '';

    try {
        await Promise.all([fs.mkdir(data), fs.mkdir(home), fs.mkdir(fixtures)]);
        const env = { ...process.env, HOME: home, USERPROFILE: home };
        delete env.HOST; delete env.PORT;

        const setup = spawn(BINARY, ['--root', data, '--setpass', PASSWORD], { env, stdio: 'pipe' });
        let setupErrors = '';
        setup.stderr.on('data', bytes => { setupErrors += bytes; });
        assert.equal((await once(setup, 'exit'))[0], 0, setupErrors);

        server = spawn(BINARY, ['--root', data, '--host', '127.0.0.1', '--port', '0'], { env, stdio: 'pipe' });
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        const base = await until(() => logs.match(/listening on (http:\/\/\S+)/)?.[1], 'server listener');

        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=' + encodeURIComponent(PASSWORD)
        });
        assert.ok([302, 303].includes(login.status), `login redirect: ${login.status}`);
        const cookie = login.headers.get('set-cookie').split(';')[0];
        assert.match(cookie, /^winmng_session=/);

        async function api(route, body, method = body === undefined ? 'GET' : 'POST', headers = {}) {
            return fetch(base + route, {
                method, signal: AbortSignal.timeout(5000),
                headers: { cookie, 'content-type': 'application/json', ...headers },
                body: body === undefined ? undefined : JSON.stringify(body)
            });
        }
        async function json(route, body, method, headers) {
            const response = await api(route, body, method, headers);
            const value = await response.json();
            assert.equal(response.status, 200, `${route}: ${JSON.stringify(value)}`);
            return value;
        }

        await t.test('protected routes demand the login cookie', async () => {
            for (const [route, method] of [
                ['/api/files/drives', 'GET'],
                ['/api/files/list', 'POST'],
                ['/api/files/download?path=/etc/hostname', 'GET'],
                ['/api/files/transfers', 'GET']
            ]) {
                const response = await fetch(base + route, {
                    method, headers: { 'content-type': 'application/json' },
                    body: method === 'POST' ? '{}' : undefined, redirect: 'manual'
                });
                assert.equal(response.status, 401, route);
                assert.equal(typeof (await response.json()).error, 'string');
            }
        });

        await t.test('drives expose the native Linux root', async () => {
            const value = await json('/api/files/drives');
            assert.ok(Array.isArray(value.drives));
            assert.equal(value.default_path, '/');
            assert.ok(value.drives.some(drive => drive.path === '/'), 'root drive present');
        });

        await t.test('list returns named items with their kind', async () => {
            await fs.mkdir(path.join(fixtures, 'subdir'));
            await fs.writeFile(path.join(fixtures, 'plain.txt'), 'plain');
            const { items, path: listed } = await json('/api/files/list', { path: fixtures });
            assert.equal(listed, fixtures);
            const byName = Object.fromEntries(items.map(item => [item.name, item]));
            assert.equal(byName['subdir'].is_dir, true);
            assert.equal(byName['plain.txt'].is_dir, false);
            assert.equal(byName['plain.txt'].size, 5);
            assert.ok(items.every(item => typeof item.name === 'string' && typeof item.is_dir === 'boolean'));
        });

        await t.test('search filters by keyword case-insensitively', async () => {
            const folder = path.join(temporary, 'search');
            await fs.mkdir(folder);
            for (const name of ['a.txt', 'B.TXT', 'notes.md']) await fs.writeFile(path.join(folder, name), name);
            const { items } = await json('/api/files/search', { path: folder, keyword: 'txt' });
            assert.deepEqual(items.map(item => item.name).sort(), ['B.TXT', 'a.txt']);
            const none = await json('/api/files/search', { path: folder, keyword: 'md' });
            assert.deepEqual(none.items.map(item => item.name), ['notes.md']);
        });

        await t.test('write then read round-trips content', async () => {
            const target = path.join(fixtures, 'round-trip.txt');
            const written = await json('/api/files/write', { path: target, content: 'xin chào 0123456789' });
            assert.equal(written.status, 'ok');
            assert.equal(written.path, target);
            const read = await json('/api/files/read', { path: target });
            assert.equal(read.content, 'xin chào 0123456789');
            assert.equal(read.size, Buffer.byteLength('xin chào 0123456789'));
        });

        await t.test('write rejects a new_name that escapes its folder', async () => {
            const target = path.join(fixtures, 'escape-source.txt');
            await fs.writeFile(target, 'stay');
            const response = await api('/api/files/write', { path: target, content: 'x', new_name: '../escape' });
            assert.equal(response.status, 400);
            assert.equal(await fs.readFile(target, 'utf8'), 'stay');
            await assert.rejects(fs.stat(path.join(temporary, 'escape')), { code: 'ENOENT' });
        });

        await t.test('download supports full, ranged and unsatisfiable requests', async () => {
            const file = path.join(fixtures, 'download.txt');
            await fs.writeFile(file, '0123456789');
            const full = await api('/api/files/download?path=' + encodeURIComponent(file));
            assert.equal(full.status, 200);
            assert.match(full.headers.get('content-disposition') || '', /^attachment;/);
            assert.equal(full.headers.get('accept-ranges'), 'bytes');
            assert.equal(await full.text(), '0123456789');
            const ranged = await api('/api/files/download?path=' + encodeURIComponent(file), undefined, 'GET', { range: 'bytes=0-2' });
            assert.equal(ranged.status, 206);
            assert.equal(ranged.headers.get('content-range'), 'bytes 0-2/10');
            assert.equal(await ranged.text(), '012');
            const invalid = await api('/api/files/download?path=' + encodeURIComponent(file), undefined, 'GET', { range: 'bytes=999999-' });
            assert.equal(invalid.status, 416);
            assert.equal(typeof (await invalid.json()).error, 'string');
        });

        await t.test('rename, inspect properties, then delete', async () => {
            const original = path.join(fixtures, 'before.txt');
            await fs.writeFile(original, 'rename me');
            const renamed = await json('/api/files/rename', { old_path: original, new_name: 'after.txt' });
            assert.equal(renamed.status, 'ok');
            const target = path.join(fixtures, 'after.txt');
            assert.equal(renamed.new_path, target);
            assert.deepEqual(await fs.readdir(fixtures).then(names => names.filter(n => n.startsWith('before') || n.startsWith('after'))), ['after.txt']);
            const { properties } = await json('/api/files/properties', { path: target });
            assert.equal(properties.path, target);
            assert.equal(properties.size, 9);
            assert.equal(properties.is_dir, false);
            assert.equal((await json('/api/files/delete', { paths: [target] })).status, 'ok');
            await assert.rejects(fs.stat(target), { code: 'ENOENT' });
            const missing = await api('/api/files/delete', { paths: [target] });
            assert.equal(missing.status, 404);
        });

        await t.test('paste copies, cuts and rejects unknown actions', async () => {
            const source = path.join(fixtures, 'paste-me.txt');
            const copyDir = path.join(fixtures, 'copy-dest');
            const cutDir = path.join(fixtures, 'cut-dest');
            await Promise.all([fs.mkdir(copyDir), fs.mkdir(cutDir)]);
            await fs.writeFile(source, 'paste payload');
            assert.equal((await json('/api/files/paste', { sources: [source], dest: copyDir, action: 'copy' })).status, 'ok');
            assert.equal(await fs.readFile(source, 'utf8'), 'paste payload');
            assert.equal(await fs.readFile(path.join(copyDir, 'paste-me.txt'), 'utf8'), 'paste payload');
            assert.equal((await json('/api/files/paste', { sources: [source], dest: cutDir, action: 'cut' })).status, 'ok');
            await assert.rejects(fs.stat(source), { code: 'ENOENT' });
            assert.equal(await fs.readFile(path.join(cutDir, 'paste-me.txt'), 'utf8'), 'paste payload');
            const bogus = await api('/api/files/paste', { sources: [path.join(cutDir, 'paste-me.txt')], dest: copyDir, action: 'bogus' });
            assert.equal(bogus.status, 400);
            assert.equal(await fs.readFile(path.join(cutDir, 'paste-me.txt'), 'utf8'), 'paste payload');
        });

        await t.test('compress to a zip and extract matching bytes', async () => {
            const sourceDir = path.join(temporary, 'zip-source');
            const archiveDir = path.join(temporary, 'zip-archives');
            const extractDir = path.join(temporary, 'zip-extracted');
            await Promise.all([fs.mkdir(sourceDir), fs.mkdir(archiveDir)]);
            const first = path.join(sourceDir, 'one.txt');
            const second = path.join(sourceDir, 'two.bin');
            await fs.writeFile(first, 'first file');
            await fs.writeFile(second, Buffer.from([0, 1, 2, 250, 251, 252]));
            const compressed = await json('/api/files/compress', {
                sources: [first, second], dest_dir: archiveDir, archive_name: 'bundle'
            });
            assert.equal(compressed.status, 'ok');
            assert.ok(compressed.archive_path.endsWith('.zip'), compressed.archive_path);
            const archive = compressed.archive_path;
            assert.ok((await fs.stat(archive)).isFile());
            await json('/api/files/extract', { zip_path: archive, dest_dir: extractDir });
            assert.deepEqual(await fs.readFile(path.join(extractDir, 'one.txt')), await fs.readFile(first));
            assert.deepEqual(await fs.readFile(path.join(extractDir, 'two.bin')), await fs.readFile(second));
        });

        await t.test('archive task compresses in the background and clears', async () => {
            const source = path.join(temporary, 'archive-source.txt');
            const archiveDir = path.join(temporary, 'archive-tasks');
            await fs.mkdir(archiveDir);
            await fs.writeFile(source, 'background archive');
            const started = await json('/api/files/archive/start', {
                mode: 'compress', sources: [source], dest_dir: archiveDir, format: 'zip', archive_name: 'task-bundle'
            });
            assert.equal(started.status, 'started');
            assert.ok(started.task_id);
            const tasks = await until(async () => {
                const list = await json('/api/files/transfers');
                return list[started.task_id]?.done ? list : null;
            }, 'archive task completion');
            assert.equal(tasks[started.task_id].error, null);
            assert.ok((await fs.stat(path.join(archiveDir, 'task-bundle.zip'))).isFile());
            await json('/api/files/transfers/clear', { task_ids: [started.task_id] });
        });

        await t.test('archive capabilities describe the running build', async () => {
            const caps = await json('/api/files/archive/capabilities');
            assert.equal(typeof caps.has_7z, 'boolean');
            assert.ok(caps.compress_formats.includes('zip'));
            assert.deepEqual(caps.levels, ['fast', 'normal', 'max']);
        });

        await t.test('wget refuses private and loopback targets', async () => {
            // The SSRF guard must reject a local fixture server; a successful
            // download from it would mean the relay could reach private hosts.
            local = http.createServer((request, response) => response.end('never'));
            local.listen(0, '127.0.0.1');
            await once(local, 'listening');
            const port = local.address().port;
            for (const host of ['127.0.0.1', 'localhost', lanAddress()].filter(Boolean)) {
                const response = await fetch(base + '/api/files/wget', {
                    method: 'POST',
                    headers: { cookie, 'content-type': 'application/json' },
                    body: JSON.stringify({ url: `http://${host}:${port}/tiny.bin`, path: fixtures })
                });
                assert.equal(response.status, 400, `wget must refuse ${host}`);
                assert.match((await response.json()).error, /not allowed/);
            }
        });

        await t.test('upload stores files atomically and rejects empty forms', async () => {
            const uploadDir = path.join(temporary, 'uploads');
            await fs.mkdir(uploadDir);
            async function upload(entries) {
                const form = new FormData();
                form.append('path', uploadDir);
                for (const [name, content] of entries) form.append('files', new Blob([content]), name);
                return fetch(base + '/api/files/upload', { method: 'POST', headers: { cookie }, body: form });
            }
            const first = await upload([['report.txt', 'first upload']]);
            assert.equal(first.status, 200);
            assert.deepEqual((await first.json()).uploaded, ['report.txt']);
            assert.equal(await fs.readFile(path.join(uploadDir, 'report.txt'), 'utf8'), 'first upload');

            const replaced = await upload([['report.txt', 'second upload, longer']]);
            assert.equal(replaced.status, 200);
            assert.deepEqual((await replaced.json()).uploaded, ['report.txt']);
            assert.equal(await fs.readFile(path.join(uploadDir, 'report.txt'), 'utf8'), 'second upload, longer');
            const leftovers = (await fs.readdir(uploadDir)).filter(name => name !== 'report.txt');
            assert.deepEqual(leftovers, [], 'no staging files remain');

            const empty = await upload([]);
            assert.equal(empty.status, 400);
            assert.equal(typeof (await empty.json()).error, 'string');
        });

        assert.doesNotMatch(logs, /panicked/);
    } catch (error) {
        throw new Error(error.message + '\nServer output:\n' + logs, { cause: error });
    } finally {
        if (local) await new Promise(resolve => local.close(resolve));
        if (server && server.exitCode === null && server.signalCode === null) {
            server.kill('SIGTERM');
            await Promise.race([once(server, 'exit'), pause(2000)]);
            if (server.exitCode === null && server.signalCode === null) {
                server.kill('SIGKILL');
                await once(server, 'exit');
            }
        }
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    }
});
