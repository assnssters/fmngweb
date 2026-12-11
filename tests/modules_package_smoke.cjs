// Native API smoke: ZIP install/update, data retention, isolation and contention.
// node tests/modules_package_smoke.cjs ./target/release/winmng
const assert = require('node:assert/strict');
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
// Store-only ZIP fixtures keep this smoke portable and independent of zip tools.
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
        const header = Buffer.alloc(30);
        header.writeUInt32LE(0x04034b50); header.writeUInt16LE(20, 4);
        header.writeUInt16LE(0x800, 6); header.writeUInt32LE(crc, 14);
        header.writeUInt32LE(bytes.length, 18); header.writeUInt32LE(bytes.length, 22);
        header.writeUInt16LE(name.length, 26);
        local.push(header, name, bytes);
        const entry = Buffer.alloc(46);
        entry.writeUInt32LE(0x02014b50); entry.writeUInt16LE(20, 4); entry.writeUInt16LE(20, 6);
        entry.writeUInt16LE(0x800, 8); entry.writeUInt32LE(crc, 16);
        entry.writeUInt32LE(bytes.length, 20); entry.writeUInt32LE(bytes.length, 24);
        entry.writeUInt16LE(name.length, 28); entry.writeUInt32LE(offset, 42);
        central.push(entry, name); offset += header.length + name.length + bytes.length;
    }
    const directory = Buffer.concat(central), end = Buffer.alloc(22);
    end.writeUInt32LE(0x06054b50); end.writeUInt16LE(central.length / 2, 8);
    end.writeUInt16LE(central.length / 2, 10); end.writeUInt32LE(directory.length, 12);
    end.writeUInt32LE(offset, 16);
    return Buffer.concat([...local, directory, end]);
}
async function main() {
    assert.ok(process.argv[2], 'provide a freshly built binary');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-packages-'));
    let server, output = '';
    try {
        const bin = path.join(temporary, process.platform === 'win32' ? 'winmng.exe' : 'winmng');
        const data = path.join(temporary, 'state');
        await fs.copyFile(path.resolve(process.argv[2]), bin); await fs.chmod(bin, 0o755);
        const setup = spawn(bin, ['--root', data, '--setpass', 'package-smoke-password'], { cwd: temporary, stdio: 'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0);
        const protectedFiles = new Map();
        for (const name of ['pass.hash', 'config.json']) protectedFiles.set(name, await fs.readFile(path.join(data, name)));
        server = spawn(bin, ['--root', data, '--host', '127.0.0.1', '--port', '0'], { cwd: temporary, stdio: 'pipe' });
        server.stdout.on('data', chunk => { output += chunk; });
        server.stderr.on('data', chunk => { output += chunk; });
        await until(() => /listening on (http:\/\/[^\s]+)/.test(output), 'listen');
        const base = output.match(/listening on (http:\/\/[^\s]+)/)[1];
        const login = await fetch(base + '/login', { method: 'POST', body: new URLSearchParams({ password: 'package-smoke-password' }), redirect: 'manual' });
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function api(route, body, status = 200) {
            const response = await fetch(base + route, {
                method: body === undefined ? 'GET' : 'POST', headers: { cookie, 'content-type': 'application/json' },
                ...(body === undefined ? {} : { body: JSON.stringify(body) })
            });
            const json = await response.json();
            assert.equal(response.status, status, route + ': ' + JSON.stringify(json));
            return json;
        }
        async function upload(route, files, id, status = 200, filename = 'module.zip') {
            const form = new FormData();
            if (id) form.append('id', id);
            form.append('file', new Blob([zip(files)], { type: 'application/zip' }), filename);
            const response = await fetch(base + route, { method: 'POST', headers: { cookie }, body: form });
            const json = await response.json();
            assert.equal(response.status, status, route + ': ' + JSON.stringify(json));
            return json;
        }
        const id = 'package_smoke';
        const manifest = version => ({
            id, name: 'Module Tiếng Việt <test>', version,
            html: '<p>Giao diện ZIP · Tiếng Việt</p>',
            config: { message: 'default', enabled: false },
            ui: { actions: [
                { id: 'wait', label: 'Wait', program: process.platform === 'win32' ? 'node.exe' : 'node', args: ['-e', 'require("fs").writeFileSync("busy.ready","ready");setTimeout(()=>{},2500)'] },
                { id: 'background', label: 'Run', program: process.platform === 'win32' ? 'node.exe' : 'node', args: ['-e', 'setTimeout(()=>{},60000)'], background: true }
            ] }
        });
        const first = { 'package/manifest.json': JSON.stringify(manifest('1.0')), 'package/main.txt': 'first', 'package/data/ghi chú.txt': 'default data' };
        assert.equal((await upload('/api/modules/import', first)).module_id, id);
        const dir = path.join(data, 'modules', id);
        const customConfig = '{\n  "message": "Cấu hình riêng", "enabled": true\n}\n';
        await fs.writeFile(path.join(dir, 'module_config.json'), customConfig);
        await fs.writeFile(path.join(dir, 'data', 'ghi chú.txt'), 'Dữ liệu người dùng');
        await fs.writeFile(path.join(dir, 'giữ nguyên.txt'), 'unmentioned user file');
        const second = {
            'manifest.json': JSON.stringify(manifest('2.0')), 'main.txt': 'second',
            'module_config.json': '{"message":"do not replace"}',
            'data/ghi chú.txt': 'do not replace data', 'data/new.txt': 'new default'
        };
        assert.equal((await upload('/api/modules/update', second, id)).updated, true);
        assert.equal(await fs.readFile(path.join(dir, 'module_config.json'), 'utf8'), customConfig);
        assert.equal(await fs.readFile(path.join(dir, 'data', 'ghi chú.txt'), 'utf8'), 'Dữ liệu người dùng');
        assert.equal(await fs.readFile(path.join(dir, 'data', 'new.txt'), 'utf8'), 'new default');
        assert.equal(await fs.readFile(path.join(dir, 'giữ nguyên.txt'), 'utf8'), 'unmentioned user file');
        assert.equal(await fs.readFile(path.join(dir, 'main.txt'), 'utf8'), 'second');
        assert.equal((await api('/api/modules/detail?id=' + id)).manifest.version, '2.0');
        const wrong = { 'manifest.json': JSON.stringify({ ...manifest('evil'), id: 'other_module' }) };
        await upload('/api/modules/update', wrong, id, 400);
        await upload('/api/modules/update', { ...second, '../escaped.txt': 'bad' }, id, 400);
        await upload('/api/modules/update', { ...second, 'MAIN.TXT': 'collision' }, id, 400);
        assert.equal((await api('/api/modules/detail?id=' + id)).manifest.version, '2.0');
        assert.equal(await fs.readFile(path.join(dir, 'main.txt'), 'utf8'), 'second');
        await assert.rejects(fs.stat(path.join(data, 'modules', 'escaped.txt')), { code: 'ENOENT' });
        console.log('ZIP install/update, UTF-8, config/data retention and rejected package rollback passed.');
        // A long foreground action must not queue other clicks for seconds.
        const waiting = api('/api/modules/action', { id, action_id: 'wait' });
        await until(() => fs.stat(path.join(dir, 'busy.ready')).then(() => true, () => false), 'foreground action begins');
        const start = Date.now();
        await api('/api/modules/config', { id, values: { message: 'busy mutation' } }, 409);
        const independent = { id: 'other_module', name: 'Other', html: '<p>Independent</p>' };
        await upload('/api/modules/import', { 'manifest.json': JSON.stringify(independent) });
        await api('/api/modules/config', { id: independent.id, values: { message: 'unblocked' } });
        assert.ok(Date.now() - start < 1500, 'unrelated module stays responsive while an action runs');
        await waiting;
        await api('/api/modules/action', { id, action_id: 'background' });
        await upload('/api/modules/update', second, id, 409);
        await api('/api/modules/stop', { id });
        await upload('/api/modules/update', second, id);
        for (const [name, bytes] of protectedFiles) assert.deepEqual(await fs.readFile(path.join(data, name)), bytes);
        await until(async () => !(await fs.readdir(path.join(data, 'modules'))).some(name => name.startsWith('.')),
            'all staging directories released after success/failure');
        await until(async () => !(await fs.readdir(path.join(data, '.runtime'))).some(name => name.startsWith('module-upload-')),
            'temporary uploads released');
        await api('/api/modules/delete', { id });
        await upload('/api/modules/import', first);
        assert.deepEqual((await api('/api/modules/logs?id=' + id)).lines, [], 'reinstalled module cannot inherit deleted logs');
        console.log('Busy clicks return promptly; unrelated modules work; running update is refused; temporary resources cleaned.');
    } catch (error) { console.error(output); throw error; }
    finally {
        if (server && server.exitCode === null) {
            server.kill();
            await until(() => server.exitCode !== null || server.signalCode !== null, 'shutdown', 5000).catch(() => server.kill('SIGKILL'));
        }
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
