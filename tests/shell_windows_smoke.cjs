// Run natively on Windows: node tests/shell_windows_smoke.cjs <winmng.exe>
// This deliberately never sends chcp: a fresh CMD must already preserve UTF-8.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { ShellSocket } = require('./shell_ownership_smoke.cjs');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label) {
    const deadline = Date.now() + 20000;
    while (Date.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(20);
    }
    throw new Error('Timed out: ' + label);
}
async function main() {
    assert.equal(process.platform, 'win32', 'ConPTY must be verified on native Windows');
    assert.ok(process.argv[2], 'provide a freshly built Windows executable');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-shell-'));
    const root = path.join(temporary, 'Tiếng Việt');
    const binary = path.resolve(process.argv[2]);
    const env = { ...process.env, HOME:root, USERPROFILE:root,
        COMSPEC:path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'cmd.exe') };
    delete env.HOST; delete env.PORT;
    let server, socket, logs = '';
    try {
        await fs.mkdir(root);
        const setup = spawn(binary, ['--root', root, '--setpass', 'shell-smoke-password'], { env, stdio:'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0);
        await fs.writeFile(path.join(root, 'config.json'), JSON.stringify({ terminal_home:root }));
        server = spawn(binary, ['--root', root, '--host', '127.0.0.1', '--port', '0'], { env, stdio:'pipe' });
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        const base = await until(() => logs.match(/listening on (http:\/\/\S+)/)?.[1], 'listener');
        const login = await fetch(base + '/login', { method:'POST', redirect:'manual',
            headers:{ 'content-type':'application/x-www-form-urlencoded' }, body:'password=shell-smoke-password' });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        const created = await fetch(base + '/api/shell/sessions', { method:'POST',
            headers:{ cookie, 'content-type':'application/json' }, body:'{}' });
        assert.equal(created.status, 200);
        const { id } = await created.json();
        socket = new ShellSocket(base.replace(/^http/, 'ws') + '/ws/shell?sid=' + id + '&output_ack=true&control=true', cookie);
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
        await until(() => socket.negotiated && socket.state && socket.output.includes('>'), 'CMD startup');
        assert.equal(socket.state.windows_pty?.backend, 'conpty');
        assert.ok(socket.state.windows_pty.buildNumber === null || socket.state.windows_pty.buildNumber > 0);
        const read = name => fs.readFile(path.join(root, name), 'utf8').catch(() => '');
        socket.send('chcp>codepage.txt\r');
        await until(async () => /65001/.test(await read('codepage.txt')), 'UTF-8 code page without manual setup');
        socket.send('echo Tiếng Việt 🎉>unicode.txt\r');
        await until(async () => (await read('unicode.txt')).trim() === 'Tiếng Việt 🎉', 'Unicode input and redirection');
        socket.send('echo ba\x7fá\x7fash>telex.txt\r');
        await until(async () => (await read('telex.txt')).trim() === 'bash', 'Telex replacement through ConPTY');
        socket.output = '';
        socket.send('type unicode.txt\r');
        await until(() => socket.output.includes('Tiếng Việt 🎉'), 'UTF-8 VT output');
        for (const [cols, rows] of [[100, 40], [70, 20], [120, 45]]) {
            socket.send(`\x01${cols};${rows}`);
            await until(() => socket.state.cols === cols && socket.state.rows === rows, 'ConPTY resize');
            socket.send(`echo ${cols}x${rows}>size.txt\r`);
            await until(async () => (await read('size.txt')).trim() === `${cols}x${rows}`, 'input after resize');
        }
        assert.deepEqual(socket.errors, []);
        const deleted = await fetch(base + '/api/shell/sessions/' + id + '?controller_key=' +
            encodeURIComponent(socket.state.controller_key), { method:'DELETE', headers:{ cookie } });
        assert.equal(deleted.status, 200);
        console.log('Windows shell passed: automatic UTF-8, Unicode/Telex input, VT output and repeated resize.');
    } catch (error) {
        throw new Error(error.message + '\nServer output:\n' + logs, { cause:error });
    } finally {
        socket?.close();
        if (server && server.exitCode === null && server.signalCode === null) {
            const kill = spawn('taskkill.exe', ['/PID', String(server.pid), '/T', '/F'], { stdio:'ignore' });
            await once(kill, 'exit');
            await Promise.race([once(server, 'exit'), pause(5000)]);
        }
        const replacement = Number(logs.match(/running as LocalSystem \(PID (\d+)\)/)?.[1]);
        if (replacement) {
            const kill = spawn('taskkill.exe', ['/PID', String(replacement), '/T', '/F'], { stdio:'ignore' });
            await once(kill, 'exit');
        }
        await fs.rm(temporary, { recursive:true, force:true, maxRetries:10, retryDelay:200 });
    }
}
if (require.main === module) main().catch(error => { console.error(error); process.exitCode = 1; });
