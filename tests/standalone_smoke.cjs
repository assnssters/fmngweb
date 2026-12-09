// Run against any release target on its native OS, without project files.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        if (await check()) return;
        await sleep(100);
    }
    throw new Error(`Timed out: ${label}`);
}

async function main() {
    assert.ok(process.argv[2], 'provide the binary path');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-standalone-'));
    const bin = path.join(temporary, 'bin');
    const home = path.join(temporary, 'home');
    const data = path.join(home, '.winmng');
    let server;
    let output = '';
    try {
        await fs.mkdir(bin);
        await fs.mkdir(home);
        const executable = path.join(bin, process.platform === 'win32' ? 'winmng.exe' : 'winmng');
        await fs.copyFile(path.resolve(process.argv[2]), executable);
        await fs.chmod(executable, 0o755);
        const env = { ...process.env, HOME: home, USERPROFILE: home };
        async function run(args) {
            const child = spawn(executable, args, { cwd: bin, env, stdio: 'pipe' });
            let errors = '';
            child.stderr.on('data', bytes => { errors += bytes; });
            const [code] = await once(child, 'exit');
            assert.equal(code, 0, errors);
        }
        await run(['--setpass', 'standalone-smoke-password']);
        assert.ok((await fs.stat(path.join(data, 'pass.hash'))).isFile());
        const custom = { host: '127.0.0.1', port: 0, relay_port: 0, server: null };
        await fs.writeFile(path.join(data, 'config.json'), JSON.stringify(custom));
        await run(['--reset-id']);
        assert.deepEqual(JSON.parse(await fs.readFile(path.join(data, 'config.json'), 'utf8')), custom);
        assert.ok((await fs.readFile(path.join(data, 'winmng_client_id.txt'), 'utf8')).trim().length >= 32);
        server = spawn(executable, [], { cwd: bin, env, stdio: 'pipe' });
        server.stdout.on('data', bytes => { output += bytes; });
        server.stderr.on('data', bytes => { output += bytes; });
        await until(() => /listening on (http:\/\/[^\s]+)/.test(output), 'listen');
        const base = output.match(/listening on (http:\/\/[^\s]+)/)[1];
        assert.deepEqual(await fs.readdir(bin), [path.basename(executable)]);
        const login = await fetch(base + '/login');
        assert.equal(login.status, 200);
        assert.match(await login.text(), /name="password"/);
        const css = await fetch(base + '/static/style.css');
        assert.equal(css.status, 200);
        assert.match(css.headers.get('content-type'), /text\/css/);
        assert.ok((await css.text()).startsWith(':root'));
        assert.equal((await fetch(base + '/static/not-a-file')).status, 404);
        const auth = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=standalone-smoke-password'
        });
        assert.ok([302, 303].includes(auth.status), `login redirect: ${auth.status}`);
        const cookie = auth.headers.get('set-cookie').split(';')[0];
        for (const route of ['/', '/file_manager', '/shell', '/monitor', '/app_modules']) {
            const response = await fetch(base + route, { headers: { cookie } });
            assert.equal(response.status, 200, route);
            assert.ok(!(await response.text()).includes('{%'), route);
        }
        async function api(route, body) {
            const response = await fetch(base + route, {
                method: body ? 'POST' : 'GET',
                headers: { cookie, 'content-type': 'application/json' },
                body: body ? JSON.stringify(body) : undefined
            });
            assert.equal(response.status, 200, route);
            return response.json();
        }
        const fixture = {
            id: 'smoke_module', name: 'Smoke module', version: '1.0.0',
            html: '<section><h3 data-module-title>Smoke</h3><p>Inline module UI</p></section>',
            ui: { fields: [
                { key: 'message', type: 'text', label: 'Message', default: 'module-ok' },
                { key: 'unlock', type: 'toggle', label: 'Unlock', default: false }
            ], actions: [{
                id: 'run', label: 'Run', program: process.platform === 'win32' ? 'cmd.exe' : 'echo',
                args: process.platform === 'win32' ? ['/c', 'echo', '$config.message'] : ['$config.message'],
                arg_options: [{ key: 'unlock', flag: '--unlock' }]
            }] }
        };
        const form = new FormData();
        form.append('file', new Blob([JSON.stringify(fixture)], { type: 'application/json' }), 'smoke_module.json');
        const imported = await fetch(base + '/api/modules/import', { method: 'POST', headers: { cookie }, body: form });
        const importedData = await imported.json();
        assert.equal(imported.status, 200, JSON.stringify(importedData));
        assert.equal(importedData.module_id, 'smoke_module');
        const detail = await api('/api/modules/detail?id=smoke_module');
        assert.equal(detail.manifest.html, fixture.html);
        assert.equal(detail.config.message, 'module-ok');
        const action = await api('/api/modules/action', {
            id: 'smoke_module', action_id: 'run', values: { message: 'action-ok', unlock: true }
        });
        assert.equal(action.status, 'ok');
        const saved = await api('/api/modules/detail?id=smoke_module');
        assert.equal(saved.config.message, 'action-ok');
        const gui = await api('/api/modules/gui_fragment?id=smoke_module');
        assert.match(gui.fragment, /Inline module UI/);
        const frame = await fetch(base + '/app_modules/smoke_module/gui_frame', { headers: { cookie } });
        assert.equal(frame.status, 200, 'inline module GUI frame');
        assert.match(await frame.text(), /Inline module UI/);
        console.log('Standalone binary: embedded pages/CSS, home config, JSON module UI, action and authentication passed.');
    } catch (error) {
        console.error(output);
        throw error;
    } finally {
        if (server && server.exitCode === null) {
            server.kill();
            await until(() => server.exitCode !== null || server.signalCode !== null, 'shutdown', 10000)
                .catch(() => server.kill('SIGKILL'));
        }
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
