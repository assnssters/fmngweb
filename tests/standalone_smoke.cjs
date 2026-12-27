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
        assert.match((await fs.readFile(path.join(data, 'winmng_client_id.txt'), 'utf8')).trim(), /^[A-Za-z0-9_-]{8}$/);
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
        const etag = css.headers.get('etag');
        assert.ok(etag, 'embedded assets have content validators');
        const cached = await fetch(base + '/static/style.css', { headers: { 'if-none-match': 'W/' + etag } });
        assert.equal(cached.status, 304, 'unchanged CSS is reused across page navigation');
        assert.equal(await cached.text(), '');
        const changed = await fetch(base + '/static/style.css', { headers: { 'if-none-match': '"old-build"' } });
        assert.equal(changed.status, 200, 'an older build validator gets current CSS');
        const preferences = await fetch(base + '/static/settings.js');
        assert.equal(preferences.status, 200, 'embedded settings script');
        assert.match(preferences.headers.get('content-type'), /javascript/);
        assert.match(await preferences.text(), /WinMNGSettings/);
        for (const [file, symbol] of [['remote-tools.js', 'createRemoteTools'], ['remote-media.js', 'createRemoteMedia'],
            ['remote-snapshot.js', 'convertToBlob']]) {
            const script = await fetch(base + '/static/' + file);
            assert.equal(script.status, 200, file);
            assert.match(script.headers.get('content-type'), /javascript/, file);
            assert.ok((await script.text()).includes(symbol), file);
        }
        assert.equal((await fetch(base + '/static/not-a-file')).status, 404);
        const protectedSettings = await fetch(base + '/settings', { redirect: 'manual' });
        assert.ok([302, 303].includes(protectedSettings.status), 'settings require authentication');
        assert.equal((await fetch(base + '/api/processes?offset=0&limit=3', { redirect: 'manual' })).status, 401, 'process windows require authentication');
        const auth = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=standalone-smoke-password'
        });
        assert.ok([302, 303].includes(auth.status), `login redirect: ${auth.status}`);
        const cookie = auth.headers.get('set-cookie').split(';')[0];
        for (const route of ['/', '/file_manager', '/shell', '/monitor', '/app_modules', '/module_store', '/settings']) {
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
        function processWindow(value, requestedOffset, requestedLimit) {
            assert.equal(value.status, 'ok');
            assert.ok(Array.isArray(value.processes));
            assert.equal(value.limit, requestedLimit);
            assert.ok(Number.isInteger(value.total) && value.total >= 0);
            assert.ok(value.total_all >= value.total);
            assert.equal(value.offset, Math.min(requestedOffset, Math.max(0, value.total - requestedLimit)));
            assert.equal(value.window_start, Math.max(0, value.offset - requestedLimit));
            assert.equal(value.processes.length, Math.min(value.total, value.offset + requestedLimit * 2) - value.window_start);
            assert.ok(value.processes.length <= requestedLimit * 3, 'only visible block and equal top/bottom buffers are transferred');
            const pids = value.processes.map(row => row.pid);
            assert.deepEqual(pids, pids.toSorted((a, b) => a - b), 'PID sort is performed on the server');
        }
        const firstProcesses = await api('/api/processes?offset=0&limit=3&sort=pid&order=asc');
        processWindow(firstProcesses, 0, 3);
        const nextProcesses = await api('/api/processes?offset=3&limit=3&sort=pid&order=asc');
        processWindow(nextProcesses, 3, 3);
        if (firstProcesses.sampled_at === nextProcesses.sampled_at) {
            assert.deepEqual(nextProcesses.processes.slice(0, firstProcesses.processes.length), firstProcesses.processes, 'neighboring windows share the same sorted snapshot');
        }
        const lastProcesses = await api('/api/processes?offset=18446744073709551615&limit=3&sort=pid&order=asc');
        processWindow(lastProcesses, Number.MAX_SAFE_INTEGER, 3);
        const boundedProcesses = await api('/api/processes?limit=999999&sort=pid&order=asc');
        processWindow(boundedProcesses, 0, 128);
        const absentProcesses = await api('/api/processes?q=winmng-smoke-no-such-process-729251&sort=pid&order=asc');
        processWindow(absentProcesses, 0, 20);
        assert.equal(absentProcesses.total, 0, 'server applies process search before pagination');
        for (const query of ['sort=unknown', 'offset=-1', 'q=' + 'a'.repeat(257)]) {
            assert.equal((await fetch(base + '/api/processes?' + query, { headers: { cookie } })).status, 400, 'invalid process query is rejected');
        }
        const fixture = {
            id: 'smoke_module', name: 'Tab tiếng Việt \' " <img src=x onerror=alert(1)> 😀', version: '1.0.0',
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
        const pageResponse = await fetch(base + '/app_modules/smoke_module', { headers: { cookie } });
        assert.equal(pageResponse.status, 200, 'installed module has its own workspace page');
        const workspace = await pageResponse.text();
        const title = workspace.match(/<title>([\s\S]*?)<\/title>/)?.[1];
        const section = workspace.match(/<span class="nav-current-section">([\s\S]*?)<\/span>/)?.[1];
        const decodeText = text => text.replace(/&#(x[0-9a-f]+|[0-9]+);/gi, (_, code) => String.fromCodePoint(code[0].toLowerCase() === 'x' ? parseInt(code.slice(1), 16) : Number(code)))
            .replace(/&quot;/g, '"').replace(/&apos;|&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
        assert.equal(decodeText(title), 'WinMNG ' + fixture.name, 'module name becomes page title');
        assert.equal(decodeText(section), fixture.name, 'module name becomes navbar section');
        assert.ok(!title.includes('<img') && !section.includes('<img'), 'module labels are escaped in document contexts');
        assert.match(workspace, /id="module-tab-interface"/, 'module workspace has a primary interface panel');
        assert.match(workspace, /href="(?:\/|&#x2f;)module_store"[^>]*data-section="modules"/i, 'Store stays a fixed navigation tab');
        assert.doesNotMatch(workspace, /drawer-module-add|drawer-module-grip|← Modules/, 'module tab has no back or reorder buttons');
        assert.equal((await fetch(base + '/app_modules/missing_module', { headers: { cookie } })).status, 404, 'missing module does not render an empty workspace');
        const detail = await api('/api/modules/detail?id=smoke_module');
        assert.equal(detail.manifest.html, fixture.html);
        assert.equal(detail.config.message, 'module-ok');
        const action = await api('/api/modules/action', {
            id: 'smoke_module', action_id: 'run', values: { message: 'action-ok', unlock: true }
        });
        assert.equal(action.status, 'ok');
        assert.ok((await api('/api/modules/logs?id=smoke_module')).lines.some(line => line.includes('action-ok')),
            'foreground action output remains available after opening the Output tab');
        const saved = await api('/api/modules/detail?id=smoke_module');
        assert.equal(saved.config.message, 'action-ok');
        const gui = await api('/api/modules/gui_fragment?id=smoke_module');
        assert.match(gui.fragment, /Inline module UI/);
        const frame = await fetch(base + '/app_modules/smoke_module/gui_frame', { headers: { cookie } });
        assert.equal(frame.status, 200, 'inline module GUI frame');
        assert.match(await frame.text(), /Inline module UI/);
        console.log('Standalone binary: embedded pages/CSS/settings, bounded process windows/search/sort, home config, JSON module UI, action and authentication passed.');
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
