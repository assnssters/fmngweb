// Run natively on Windows: node tests/shell_windows_smoke.cjs <winmng.exe>
// This never changes the code page: a fresh CMD must already preserve UTF-8.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { stripVTControlCharacters } = require('node:util');
const { ShellSocket } = require('./shell_ownership_smoke.cjs');

const CMD_PROMPT = 'WINMNG_SHELL_READY>';
function cmdReady(socket) {
    // CMD's OSC window title contains `/K "chcp 65001 >nul"`. A raw `>`
    // therefore does not prove that CMD has finished its startup command.
    // Node's VT stripper does not handle every ST-terminated OSC, so remove
    // both complete and pending OSC strings before inspecting screen text.
    const screen = socket.output.replace(/\x1b\][\s\S]*?(?:\x07|\x1b\\|$)/g, '');
    return socket.negotiated && socket.state?.controlled &&
        stripVTControlCharacters(screen).includes(CMD_PROMPT);
}
function answerConPtyQueries(socket) {
    let pending = '';
    const answered = { cursor:0, attributes:0 };
    socket.onOutput = text => {
        if (!socket.state?.controlled) { pending = ''; return; }
        pending += text;
        // ConPTY requests both CPR and primary device attributes at startup.
        // Answer as xterm does, including when a query spans PTY/WS messages.
        const query = /\x1b\[(6n|0?c)/g;
        let match, consumed = 0;
        while ((match = query.exec(pending))) {
            if (match[1] === '6n') {
                socket.send('\x1b[1;1R');
                answered.cursor++;
            } else {
                socket.send('\x1b[?1;2c');
                answered.attributes++;
            }
            consumed = query.lastIndex;
        }
        pending = pending.slice(consumed).slice(-3);
    };
    return answered;
}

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
        PROMPT:'WINMNG_SHELL_READY$G', WINMNG_SHELL_PROBE_ROOT:temporary,
        COMSPEC:path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'cmd.exe') };
    delete env.HOST; delete env.PORT;
    let server, socket, answered, logs = '';
    const read = (name, directory = root) => fs.readFile(path.join(directory, name), 'utf8').catch(() => '');
    async function fileDiagnostic(directory, name) {
        const bytes = await fs.readFile(path.join(directory, name)).catch(() => null);
        return { name, bytes:bytes?.length ?? null,
            text:bytes?.subarray(0, 2048).toString('utf8'), hex:bytes?.subarray(0, 2048).toString('hex') };
    }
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
        answered = answerConPtyQueries(socket);
        await until(() => cmdReady(socket), 'CMD startup prompt (not OSC title)');
        assert.equal(socket.state.windows_pty?.backend, 'conpty');
        assert.ok(socket.state.windows_pty.buildNumber === null || socket.state.windows_pty.buildNumber > 0);
        // Use absolute diagnostic files outside terminal_home so an incorrect
        // working directory is reported directly, not as a code-page timeout.
        // Expanding a quoted environment variable also avoids interpreting a
        // temporary directory's %, &, or other CMD metacharacters as commands.
        socket.send('chcp>"%WINMNG_SHELL_PROBE_ROOT%\\codepage.txt"\r');
        const codepage = await until(() => read('codepage.txt', temporary), 'CMD code-page query completes');
        assert.match(codepage, /\b65001\b/, 'UTF-8 code page without manual setup');
        socket.send('cd>"%WINMNG_SHELL_PROBE_ROOT%\\terminal-cwd.txt"\r');
        const cwd = await until(() => read('terminal-cwd.txt', temporary), 'CMD reports its working directory');
        const normalize = value => path.win32.normalize(value.trim().replace(/^\\\\\?\\/, '')).toLowerCase();
        assert.doesNotMatch(cwd, /^\\\\[?.]\\/, 'CMD receives an ordinary drive-letter directory');
        // os.tmpdir() can contain RUNNER~1 while Rust canonicalization expands
        // it to runneradmin. Compare resolved directories, not DOS 8.3 aliases.
        assert.equal(normalize(await fs.realpath(cwd.trim())), normalize(await fs.realpath(root)),
            'CMD starts in the configured Unicode terminal_home');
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
        const diagnostics = {
            root, comspec:env.COMSPEC, httpStatus:socket?.httpStatus,
            readyState:socket?.readyState, negotiated:socket?.negotiated,
            states:socket?.states, answered,
            errors:socket?.errors.map(value => value.message),
            files:await fs.readdir(root).catch(() => []),
            probes:await Promise.all([
                fileDiagnostic(temporary, 'terminal-cwd.txt'), fileDiagnostic(temporary, 'codepage.txt'),
                ...['unicode.txt', 'telex.txt', 'size.txt'].map(name => fileDiagnostic(root, name))
            ]),
            // JSON escaping preserves the VT stream without executing terminal
            // control sequences in CI logs, and keeps diagnostics bounded.
            terminalOutput:socket?.output.slice(-16000)
        };
        throw new Error(error.message + '\nShell diagnostics:\n' + JSON.stringify(diagnostics, null, 2) +
            '\nServer output:\n' + logs, { cause:error });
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
module.exports = { answerConPtyQueries, cmdReady };
if (require.main === module) main().catch(error => { console.error(error); process.exitCode = 1; });
