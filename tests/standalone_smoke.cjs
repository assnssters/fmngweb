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
        for (const route of ['/', '/file_manager', '/shell', '/monitor', '/app_modules', '/app_modules/demo_inline_gui']) {
            const response = await fetch(base + route, { headers: { cookie } });
            assert.equal(response.status, 200, route);
            assert.ok(!(await response.text()).includes('{%'), route);
        }
        const moduleDir = path.join(data, 'modules/demo_inline_gui');
        for (const name of ['manifest.json', 'module_config.json', 'main.rs', 'gui.html']) {
            assert.ok((await fs.stat(path.join(moduleDir, name))).isFile(), name);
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
        await api('/api/modules/run', { id: 'demo_inline_gui' });
        await until(async () => (await api('/api/modules/logs?id=demo_inline_gui')).lines.some(line => line.includes('demo_inline_gui started')), 'module startup');
        await api('/api/modules/stop', { id: 'demo_inline_gui' });
        console.log('Standalone binary: embedded pages/CSS, home config, authentication and built-in module passed.');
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
