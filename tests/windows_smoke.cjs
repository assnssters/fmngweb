// Native Windows runtime regression for both GNU and MSVC executables.
// All copied binaries, files, processes and configuration use temporary state.
// node tests/windows_smoke.cjs ./target/x86_64-pc-windows-msvc/release/winmng.exe
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { ShellSocket } = require('./shell_ownership_smoke.cjs');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(40);
    }
    throw new Error('Timed out: ' + label);
}
const normalize = value => path.resolve(value.replace(/^\\\\\?\\/, '')).toLowerCase();
function alive(pid) {
    try { process.kill(pid, 0); return true; }
    catch (error) { if (error.code === 'ESRCH') return false; throw error; }
}
async function run(program, args, options = {}) {
    const child = spawn(program, args, { ...options, stdio: 'pipe' });
    let output = '';
    let timer;
    child.stdout.on('data', bytes => { output += bytes; });
    child.stderr.on('data', bytes => { output += bytes; });
    const result = await Promise.race([
        once(child, 'exit').then(([code]) => ({ code, output })),
        new Promise((_, reject) => { timer = setTimeout(() => reject(new Error('Timed out running ' + path.basename(program))), 30000); })
    ]).finally(() => {
        clearTimeout(timer);
        if (child.exitCode === null && child.signalCode === null) child.kill();
    });
    return result;
}

async function main() {
    assert.equal(process.platform, 'win32', 'this smoke must run natively on Windows');
    assert.ok(process.argv[2], 'provide a freshly built Windows executable');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-windows-'));
    const workspace = path.join(temporary, "Tiếng Việt ' & !");
    const bin = path.join(workspace, 'bin');
    const home = path.join(workspace, 'home');
    const data = path.join(workspace, 'data');
    const terminalHome = path.join(workspace, 'terminal');
    const executable = path.join(bin, 'winmng.exe');
    const sockets = [];
    const sessions = new Set();
    let server, descendant, api;
    let logs = '';
    try {
        await Promise.all([bin, home, data, terminalHome].map(directory => fs.mkdir(directory, { recursive: true })));
        await fs.copyFile(path.resolve(process.argv[2]), executable);
        const env = { ...process.env, HOME: home, USERPROFILE: home,
            COMSPEC: path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'cmd.exe') };
        delete env.HOST; delete env.PORT;
        const setup = await run(executable, ['--root', data, '--setpass', 'temporary-windows-smoke-password'], { cwd: bin, env });
        assert.equal(setup.code, 0, setup.output);
        const configuration = JSON.stringify({ host: '127.0.0.1', port: 0, terminal_home: terminalHome });
        await fs.writeFile(path.join(data, 'config.json'), configuration);
        const password = await fs.readFile(path.join(data, 'pass.hash'));
        server = spawn(executable, ['--root', data], { cwd: bin, env, stdio: 'pipe' });
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        server.on('error', error => { logs += error.stack; });
        const base = await until(() => {
            assert.equal(server.exitCode, null, 'server stays running: ' + logs);
            return logs.match(/listening on (http:\/\/\S+)/)?.[1];
        }, 'redirected listener output after any LocalSystem handoff');
        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual', signal: AbortSignal.timeout(5000),
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=temporary-windows-smoke-password'
        });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        api = async (route, body, method = body === undefined ? 'GET' : 'POST', headers = {}) => fetch(base + route, {
            method, signal: AbortSignal.timeout(10000),
            headers: { cookie, 'content-type': 'application/json', ...headers },
            body: body === undefined ? undefined : JSON.stringify(body)
        });
        async function json(route, body, method) {
            const response = await api(route, body, method);
            const text = await response.text();
            assert.equal(response.status, 200, route + ': ' + text);
            return JSON.parse(text);
        }
        const filename = path.join(terminalHome, "Dữ liệu ' & !.txt");
        const content = 'Tiếng Việt 😀\r\nNội dung giữ nguyên 0123456789';
        await json('/api/files/write', { path: filename, content: 'old contents' });
        await json('/api/files/write', { path: filename, content });
        assert.equal(await fs.readFile(filename, 'utf8'), content, 'Windows replace keeps UTF-8 contents');
        assert.equal((await json('/api/files/read', { path: filename })).content, content);
        const listing = await json('/api/files/list', { path: terminalHome });
        assert.equal(normalize(listing.path), normalize(terminalHome), 'native Windows directory survives canonicalization');
        assert.ok(listing.items.some(item => item.name === path.basename(filename) && item.is_file));
        const download = await api('/api/files/download?path=' + encodeURIComponent(filename));
        assert.equal(download.status, 200);
        assert.equal(await download.text(), content);
        const range = await api('/api/files/download?path=' + encodeURIComponent(filename), undefined, 'GET', { range: 'bytes=0-6' });
        assert.equal(range.status, 206);
        assert.deepEqual(Buffer.from(await range.arrayBuffer()), Buffer.from(content).subarray(0, 7));
        const renamed = await json('/api/files/rename', { old_path: filename, new_name: "Đổi tên ' & !.txt" });
        assert.equal(await fs.readFile(renamed.new_path, 'utf8'), content);
        await json('/api/files/delete', { paths: [renamed.new_path] });
        assert.equal(await fs.stat(renamed.new_path).then(() => true, () => false), false);

        const executed = await json('/api/shell/exec', { cmd: 'echo native-exec-ok', cwd: terminalHome });
        assert.equal(executed.returncode, 0, JSON.stringify(executed));
        assert.match(executed.stdout, /native-exec-ok/);
        async function create() {
            const { id } = await json('/api/shell/sessions', { type: 'user' });
            sessions.add(id);
            return id;
        }
        async function connect(id) {
            const socket = new ShellSocket(base.replace(/^http/, 'ws') + '/ws/shell?sid=' + encodeURIComponent(id) + '&output_ack=true&control=true', cookie);
            sockets.push(socket);
            // Only the grid controller should answer ConPTY's cursor query.
            // A joining participant also receives the query in the replay.
            let probe = '';
            socket.onOutput = text => {
                if (!socket.state?.controlled) return;
                probe += text;
                while (probe.includes('\x1b[6n')) {
                    socket.send('\x1b[1;1R');
                    probe = probe.slice(probe.indexOf('\x1b[6n') + 4);
                }
                probe = probe.slice(-3);
            };
            await until(() => socket.negotiated && socket.state, 'ConPTY WebSocket and controller negotiation');
            assert.deepEqual(socket.errors, []);
            return socket;
        }
        const id = await create();
        const owner = await connect(id);
        const peer = await connect(id);
        await until(() => owner.state.participants === 2 && peer.state.participants === 2, 'both clients see each other');
        assert.ok(owner.state.shared_input && peer.state.shared_input);
        assert.equal(owner.state.controlled, true);
        assert.equal(peer.state.controlled, false);
        assert.equal(peer.state.controller_key, null);
        owner.send('\x01101;31');
        await until(() => owner.state.cols === 101 && peer.state.rows === 31, 'ConPTY resize acknowledgement');
        owner.send('@echo off\r');
        owner.send('chcp 65001 >nul\r');
        owner.send('cd>terminal-cwd.txt\r');
        const cwdFile = path.join(terminalHome, 'terminal-cwd.txt');
        await until(() => fs.readFile(cwdFile, 'utf8').then(text => text.trim(), () => ''), 'configured terminal_home');
        assert.equal(normalize((await fs.readFile(cwdFile, 'utf8')).trim()), normalize(terminalHome));
        owner.send('echo Tiếng Việt 😀>unicode-input.txt\r');
        const unicodeFile = path.join(terminalHome, 'unicode-input.txt');
        await until(() => fs.readFile(unicodeFile, 'utf8').then(text => text.includes('😀'), () => false), 'UTF-8 ConPTY input reaches CMD');
        assert.equal((await fs.readFile(unicodeFile, 'utf8')).trim(), 'Tiếng Việt 😀');
        owner.send('type unicode-input.txt\r');
        await until(() => peer.output.includes('Tiếng Việt 😀'), 'UTF-8 ConPTY output reaches both clients');
        peer.send('\x0171;21');
        peer.send('echo shared>peer-write.txt\r', 2);
        owner.send('echo complete>owner-barrier.txt\r');
        await until(() => fs.stat(path.join(terminalHome, 'owner-barrier.txt')).then(() => true, () => false), 'controller command completes');
        await until(() => fs.readFile(path.join(terminalHome, 'peer-write.txt'), 'utf8').then(text => text.trim() === 'shared', () => false), 'binary input reaches CMD before takeover');
        peer.send('\x02control:take');
        await until(() => peer.state.controlled && !owner.state.controlled, 'Windows terminal takeover');
        assert.equal(peer.state.cols, 101, 'peer could not resize before takeover');
        peer.send('\x01107;35');
        await until(() => owner.state.cols === 107 && owner.state.rows === 35, 'new controller resizes ConPTY');
        owner.send('echo takeover>takeover.txt\r');
        await until(() => fs.stat(path.join(terminalHome, 'takeover.txt')).then(() => true, () => false), 'former controller still executes CMD');

        const pidFile = path.join(terminalHome, 'descendant.pid');
        const script = `$PID | Set-Content -LiteralPath '${pidFile.replaceAll("'", "''")}' -Encoding UTF8; while ($true) { Start-Sleep -Seconds 1 }`;
        peer.send('powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand ' + Buffer.from(script, 'utf16le').toString('base64') + '\r');
        descendant = await until(() => fs.readFile(pidFile, 'utf8').then(text => Number(text.replace(/^\uFEFF/, '').trim()), () => 0), 'terminal descendant PID');
        assert.ok(Number.isInteger(descendant) && descendant > 0 && alive(descendant));
        await json('/api/shell/sessions/' + id + '?controller_key=' + encodeURIComponent(peer.state.controller_key), undefined, 'DELETE');
        sessions.delete(id);
        await until(() => !alive(descendant), 'deleting terminal terminates its Windows descendants');
        descendant = undefined;
        assert.ok(!(await json('/api/shell/sessions')).some(session => session.id === id));
        // Repeated creation/exit exercises ConPTY and job-handle release.
        for (let index = 0; index < 3; index++) {
            const nextId = await create();
            const next = await connect(nextId);
            next.send('exit\r');
            await until(async () => !(await json('/api/shell/sessions')).some(session => session.id === nextId), 'CMD exit removes the session');
            sessions.delete(nextId);
        }
        assert.deepEqual(await fs.readFile(path.join(data, 'pass.hash')), password);
        assert.equal(await fs.readFile(path.join(data, 'config.json'), 'utf8'), configuration, 'startup preserves configuration bytes');
        assert.deepEqual(await fs.readdir(bin), ['winmng.exe'], 'binary runs without source assets');
        for (const socket of sockets) assert.deepEqual(socket.errors, []);
        assert.doesNotMatch(logs, /panicked/);
        server.kill();
        await until(() => server.exitCode !== null || server.signalCode !== null, 'launcher exits');
        await until(() => fetch(base + '/login', { signal: AbortSignal.timeout(1000) }).then(() => false, () => true), 'stopping launcher also closes the manager listener');
        console.log('Windows native smoke passed: standalone Unicode paths, UTF-8 file CRUD/download/ranges, CMD execution, ConPTY shared input/Unicode/resize/takeover, descendant cleanup, repeated session exit and launcher shutdown.');
    } catch (error) {
        throw new Error(error.message + '\nServer output:\n' + logs, { cause: error });
    } finally {
        for (const socket of sockets) socket.close();
        if (api) for (const id of sessions) await api('/api/shell/sessions/' + id, undefined, 'DELETE').catch(() => {});
        if (descendant && alive(descendant)) await run('taskkill.exe', ['/PID', String(descendant), '/T', '/F']).catch(() => {});
        if (server && server.exitCode === null && server.signalCode === null) {
            await run('taskkill.exe', ['/PID', String(server.pid), '/T', '/F']).catch(() => server.kill());
            await Promise.race([once(server, 'exit'), pause(5000)]);
        }
        // A failed shutdown regression may leave the replacement alive after
        // its launcher has exited. Only target the child reported by this run.
        const replacement = Number(logs.match(/running as LocalSystem \(PID (\d+)\)/)?.[1]);
        if (replacement && alive(replacement)) await run('taskkill.exe', ['/PID', String(replacement), '/T', '/F']).catch(() => {});
        await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
