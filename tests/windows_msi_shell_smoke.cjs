// Native, elevated Windows only, against an isolated MSI-installed service.
// The caller owns the service/MSI/data and cleans the returned staging path.
// node tests/windows_msi_shell_smoke.cjs <base> <newbinary.exe> <new.msi>
// Supply the fixture password through WINMNG_MSI_SMOKE_PASSWORD, not argv.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const { stripVTControlCharacters } = require('node:util');
const { ShellSocket } = require('./shell_ownership_smoke.cjs');
const { answerConPtyQueries, cmdReady } = require('./shell_windows_smoke.cjs');

const ACTIVE = ['queued', 'installing', 'restarting'];
const STATES = [...ACTIVE, 'completed', 'failed'];
const MSI_SUCCESS = [0, 1641, 3010];
const STATUS_BYTES = 64 * 1024;
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const nativePath = value => path.win32.normalize(value.replace(/^\\\\\?\\/, '')).toLowerCase();

async function until(check, label, timeout = 20000, interval = 20) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(interval);
    }
    throw new Error('Timed out: ' + label);
}

function screenText(output) {
    // Also discard unfinished/ST-terminated OSC titles, as in cmdReady().
    return stripVTControlCharacters(output.replace(/\x1b\][\s\S]*?(?:\x07|\x1b\\|$)/g, ''));
}

function receipt(output) {
    const lines = screenText(output).split(/\r\n|\r|\n/);
    lines.pop(); // A partial last line is not yet a complete CLI receipt.
    const matches = [...new Set(lines.filter(line => line.startsWith('Status: ')))];
    if (!matches.length) return null;
    assert.equal(matches.length, 1, 'exactly one distinct real CLI Status receipt');
    const file = matches[0].slice('Status: '.length);
    assert.match(file, /^[A-Za-z]:[\\/]/, 'Status receipt is an absolute native Windows path');
    assert.equal(path.win32.basename(file), 'status.json', 'receipt identifies the worker status JSON');
    return file;
}

async function readStatus(file) {
    let handle;
    try {
        handle = await fs.open(file, 'r');
        const bytes = Buffer.alloc(STATUS_BYTES + 1);
        let length = 0;
        while (length < bytes.length) {
            const { bytesRead } = await handle.read(bytes, length, bytes.length - length, length);
            if (!bytesRead) break;
            length += bytesRead;
        }
        assert.ok(length <= STATUS_BYTES, 'status JSON stays bounded');
        let value;
        try { value = JSON.parse(bytes.subarray(0, length).toString('utf8')); }
        catch (error) { if (error instanceof SyntaxError) return null; throw error; }
        assert.ok(value && typeof value === 'object' && !Array.isArray(value), 'status is a JSON object');
        assert.ok(STATES.includes(value.state), 'known worker state');
        assert.ok(value.msi_exit_code === null || Number.isInteger(value.msi_exit_code), 'MSI exit is an integer or null');
        assert.equal(typeof value.reboot_required, 'boolean', 'reboot_required is explicit');
        assert.ok(value.error === null || typeof value.error === 'string', 'error is a string or null');
        return value;
    } catch (error) {
        // The worker atomically replaces status.json. Retry missing/busy reads
        // and partial JSON, but never hide invalid schemas or missing elevation.
        if (['ENOENT', 'EBUSY'].includes(error.code)) return null;
        throw error;
    } finally {
        await handle?.close();
    }
}

/**
 * Explicitly destroys the originating ConPTY session while its MSI update is
 * nonterminal, then watches the protected status file from this Node process.
 * beforeClose is the status snapshot immediately before the successful DELETE.
 * No installation, service, data or staging files are removed by this helper.
 */
async function runShellUpdate({ base, password, binary, msi } = {}) {
    assert.equal(process.platform, 'win32', 'MSI shell smoke requires native Windows and an elevated Node process');
    let cookie = '', controllerKey = '', id, socket, answered, statusPath;
    let beforeClose, lastStatus, deletion, cleanup, result, failure;
    let sessionDeleted = false, phase = 'fixture inputs';
    const redact = value => {
        let text = String(value);
        for (const secret of [password, cookie, cookie.split('=').slice(1).join('='), controllerKey]) {
            if (typeof secret === 'string' && secret) text = text.split(secret).join('[redacted]');
        }
        return text;
    };
    const request = (route, { method = 'GET', body, timeout = 15000 } = {}) => fetch(base + route, {
        method, redirect: 'manual', signal: AbortSignal.timeout(timeout),
        headers: { cookie, ...(body === undefined ? {} : { 'content-type': 'application/json' }) },
        body: body === undefined ? undefined : JSON.stringify(body)
    });
    const requireShell = () => {
        assert.notEqual(socket.readyState, 3, 'shell disconnected before explicit deletion; no destruction proof');
        assert.equal(socket.errors.length, 0, 'no shell transport errors before explicit deletion');
    };
    const removeSession = timeout => request('/api/shell/sessions/' + encodeURIComponent(id) +
        '?controller_key=' + encodeURIComponent(socket?.state?.controller_key || controllerKey),
    { method: 'DELETE', timeout });
    try {
        assert.equal(typeof password, 'string', 'provide the isolated fixture password');
        assert.ok(password.length > 0, 'provide the isolated fixture password');
        assert.equal(typeof base, 'string', 'provide the isolated service base URL');
        const address = new URL(base);
        assert.ok(address.protocol === 'http:' && ['127.0.0.1', 'localhost'].includes(address.hostname) &&
            address.port && address.pathname === '/' && !address.search && !address.hash &&
            !address.username && !address.password, 'use an explicit loopback HTTP origin for the local fixture');
        base = address.origin; // ShellSocket supports plain local HTTP, not TLS.
        for (const file of [binary, msi]) {
            assert.ok(typeof file === 'string' && file && !/[\0\r\n]/.test(file), 'provide native binary/MSI paths');
            assert.equal((await fs.stat(file)).isFile(), true, 'binary/MSI input is an existing file');
        }
        binary = await fs.realpath(binary);
        msi = await fs.realpath(msi);
        const programData = await fs.realpath(process.env.ProgramData || process.env.PROGRAMDATA);
        const existingStages = new Set((await fs.readdir(programData)).map(name => name.toLowerCase()));

        phase = 'login';
        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual', signal: AbortSignal.timeout(90000),
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: new URLSearchParams({ password }).toString()
        });
        assert.ok([302, 303].includes(login.status), 'fixture password authenticates');
        cookie = login.headers.get('set-cookie')?.match(/(?:^|,\s*)(winmng_session=[^;,\s]+)/)?.[1] || '';
        assert.ok(cookie, 'login issues a session cookie');
        await login.body?.cancel();

        phase = 'create and control ConPTY';
        const created = await request('/api/shell/sessions', { method: 'POST', body: { type: 'user' } });
        assert.equal(created.status, 200, 'create the owned smoke shell');
        const createdBody = await created.json();
        assert.ok(typeof createdBody.id === 'string' && createdBody.id, 'new shell has an ID');
        id = createdBody.id;
        socket = new ShellSocket(base.replace(/^http/, 'ws') + '/ws/shell?sid=' + encodeURIComponent(id) +
            '&output_ack=true&control=true', cookie);
        answered = answerConPtyQueries(socket);
        await until(() => { requireShell(); return socket.httpStatus; }, 'authenticated shell upgrade');
        assert.equal(socket.httpStatus, 101, 'authenticated shell upgrade');
        await until(() => { requireShell(); return socket.negotiated && socket.state; }, 'shell control negotiation');
        assert.equal(socket.state.controlled, true, 'new connection controls its shell');
        assert.equal(socket.state.participants, 1, 'only this test participates in its new shell');
        // v2.0.1 already uses ConPTY but predates this metadata field. Validate
        // it whenever present; both old and new baselines must additionally
        // pass the native, resized-console probe in the command below.
        if ('windows_pty' in socket.state) {
            assert.equal(socket.state.windows_pty?.backend, 'conpty', 'native Windows ConPTY metadata');
        }
        controllerKey = socket.state.controller_key;
        assert.ok(typeof controllerKey === 'string' && controllerKey.length >= 16, 'controller capability received');
        socket.send('\x01360;40');
        await until(() => { requireShell(); return socket.state.cols === 360 && socket.state.rows === 40; }, 'wide receipt grid');
        socket.send('prompt WINMNG_SHELL_READY$G\r');
        await until(() => { requireShell(); return cmdReady(socket); }, 'visible CMD prompt, not an OSC title');

        phase = 'launch installer by Enter';
        const literal = value => "'" + value.replace(/'/g, "''") + "'";
        const script = [
            "$ErrorActionPreference = 'Stop'",
            '[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)',
            '$OutputEncoding = [Console]::OutputEncoding',
            "if ([Console]::IsOutputRedirected -or [Console]::WindowWidth -ne 360) { throw 'Shell is not a native 360-column Windows console' }",
            "[Console]::WriteLine('WINMNG_NATIVE_CONSOLE_OK')",
            '$binary = ' + literal(binary),
            '$msi = ' + literal(msi),
            '& $binary --install-msi $msi',
            'exit $LASTEXITCODE'
        ].join('\r\n');
        // Only fixed CMD syntax and base64 cross CMD. Unicode, %, &, !, quotes
        // and backticks in either path remain literal PowerShell string data.
        // The script waits only for the CLI receipt, never for the installer.
        const command = '"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"' +
            ' -NoLogo -NoProfile -NonInteractive -OutputFormat Text -EncodedCommand ' +
            Buffer.from(script, 'utf16le').toString('base64');
        assert.ok(command.length < 8000, 'encoded command fits the native CMD command-line limit');
        socket.output = '';
        socket.send(command + '\r');
        statusPath = await until(() => { requireShell(); return receipt(socket.output); }, 'real CLI Status receipt', 90000);
        assert.ok(screenText(socket.output).includes('WINMNG_NATIVE_CONSOLE_OK'), 'native console probe ran before the MSI command');
        const stage = path.win32.dirname(statusPath);
        assert.equal(nativePath(path.win32.dirname(stage)), nativePath(programData), 'receipt stays in ProgramData staging');
        assert.match(path.win32.basename(stage), /^WinMNG-update-[a-zA-Z0-9-]+$/, 'private worker staging name');
        assert.ok(!existingStages.has(path.win32.basename(stage).toLowerCase()), 'receipt identifies a newly created stage');

        phase = 'explicit shell destruction while update is active';
        beforeClose = await until(async () => {
            requireShell();
            const value = await readStatus(statusPath);
            if (value) lastStatus = value;
            return value;
        }, 'readable worker status before shell deletion', 10000, 10);
        assert.ok(ACTIVE.includes(beforeClose.state), 'update must still be queued/installing/restarting before DELETE, not terminal');
        assert.equal(beforeClose.error, null, 'active handoff has no recorded failure');
        requireShell();
        assert.equal(socket.readyState, 1, 'the originating socket is still open before explicit deletion');
        assert.ok(socket.state.controlled && socket.state.controller_key === controllerKey, 'control remains held before deletion');
        deletion = { attempted: true };
        const removed = await removeSession(10000);
        deletion.httpStatus = removed.status;
        assert.equal(removed.status, 200, 'explicit shell DELETE must succeed before service restart; otherwise no destruction proof');
        const removedBody = await removed.json();
        deletion.ended = removedBody.ended === true;
        assert.equal(removedBody.ended, true, 'DELETE explicitly destroyed the created shell process');
        sessionDeleted = true;
        socket.close();

        phase = 'independent local completion wait';
        // No shell commands, WebSockets, HTTP availability or surviving server
        // connections participate in this wait. Only this local Node process
        // reads status.json after the originating session has been destroyed.
        const status = await until(async () => {
            const value = await readStatus(statusPath);
            if (!value) return null;
            lastStatus = value;
            if (value.state === 'failed') throw new Error('MSI worker reported failed; inspect the bounded status diagnostics');
            return value.state === 'completed' ? value : null;
        }, 'MSI completed after explicit shell destruction', 10 * 60 * 1000, 200);
        assert.ok(MSI_SUCCESS.includes(status.msi_exit_code), 'completed MSI exit is 0, 1641 or 3010');
        assert.equal(status.error, null, 'completed update has no error');
        assert.equal(status.reboot_required, [1641, 3010].includes(status.msi_exit_code), 'reboot flag matches the MSI exit');
        result = { statusPath, status, beforeClose };
    } catch (error) {
        failure = error;
    } finally {
        if (id && cookie && !sessionDeleted) {
            // Best-effort cleanup of only this exact session. A cleanup DELETE
            // never converts a failed proof (including a restart race) to pass.
            try {
                const removed = await removeSession(5000);
                cleanup = { httpStatus: removed.status };
                await removed.body?.cancel();
                if (removed.status === 409 && socket) {
                    // Negotiation may have failed before the controller key
                    // arrived. Disconnect only our socket, then let the normal
                    // server ownership checks decide whether cleanup is safe.
                    socket.close();
                    await pause(100);
                    const retried = await removeSession(5000);
                    cleanup.afterSocketClose = retried.status;
                    await retried.body?.cancel();
                }
            } catch (error) { cleanup = { error: redact(error.message).slice(0, 512) }; }
        }
        socket?.close();
    }
    if (failure) {
        const summary = value => value && ({
            state: value.state, msi_exit_code: value.msi_exit_code, reboot_required: value.reboot_required,
            error: value.error === null ? null : redact(value.error).slice(0, 2048)
        });
        const diagnostics = {
            phase, statusPath: statusPath && redact(statusPath).slice(0, 2048), beforeClose: summary(beforeClose),
            lastStatus: summary(lastStatus), deletion, cleanup,
            socket: socket && {
                httpStatus: socket.httpStatus, readyState: socket.readyState, negotiated: socket.negotiated,
                controlled: socket.state?.controlled, participants: socket.state?.participants,
                cols: socket.state?.cols, rows: socket.state?.rows, answered,
                errors: socket.errors.slice(-4).map(error => redact(error.message).slice(0, 512)),
                terminalOutput: redact(screenText(socket.output).slice(-12000)).slice(-12000)
            }
        };
        // Never include request headers/bodies, cookies, controller keys or a
        // raw error cause. JSON escaping also keeps terminal output inert.
        throw new Error(redact(failure.message || failure).slice(0, 2048) +
            '\nMSI shell diagnostics:\n' + JSON.stringify(diagnostics, null, 2));
    }
    return result;
}

module.exports = { runShellUpdate };
if (require.main === module) {
    (async () => {
        assert.equal(process.argv.length, 5, 'Usage: node tests/windows_msi_shell_smoke.cjs <base> <newbinary> <newmsi>');
        const [base, binary, msi] = process.argv.slice(2);
        const result = await runShellUpdate({ base, binary, msi, password: process.env.WINMNG_MSI_SMOKE_PASSWORD });
        console.log(JSON.stringify(result));
    })().catch(error => { console.error(error.message); process.exitCode = 1; });
}
