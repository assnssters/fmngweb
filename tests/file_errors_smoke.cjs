// Linux file API runtime regression; every fixture and server uses temporary data.
// node tests/file_errors_smoke.cjs ./target/release/winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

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

async function main() {
    assert.notEqual(process.platform, 'win32', 'this regression uses POSIX special files');
    assert.ok(process.argv[2], 'provide a freshly built binary path');
    const binary = path.resolve(process.argv[2]);
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-file-errors-'));
    const data = path.join(temporary, 'data');
    const home = path.join(temporary, 'home');
    const fixtures = path.join(temporary, 'files');
    let server, localSocket;
    let logs = '';
    try {
        await Promise.all([fs.mkdir(data), fs.mkdir(home), fs.mkdir(fixtures)]);
        const env = { ...process.env, HOME: home, USERPROFILE: home };
        delete env.HOST; delete env.PORT;
        const setup = spawn(binary, ['--root', data, '--setpass', 'file-errors-smoke-password'], { env, stdio: 'pipe' });
        assert.equal((await once(setup, 'exit'))[0], 0, 'password setup stays isolated');
        const ordinary = path.join(fixtures, 'Tiếng Việt \' " <file>.txt');
        await fs.writeFile(ordinary, 'Nội dung Việt 0123456789');
        const regularLink = path.join(fixtures, 'regular-link');
        const pipe = path.join(fixtures, 'pipe');
        const pipeLink = path.join(fixtures, 'pipe-link');
        const socketPath = path.join(fixtures, 'socket');
        const brokenLink = path.join(fixtures, 'broken-link');
        await fs.symlink(ordinary, regularLink);
        await fs.symlink(path.join(fixtures, 'absent-target'), brokenLink);
        const mkfifo = spawn('mkfifo', [pipe], { stdio: 'pipe' });
        assert.equal((await once(mkfifo, 'exit'))[0], 0, 'temporary FIFO fixture');
        await fs.symlink(pipe, pipeLink);
        localSocket = net.createServer(socket => socket.destroy());
        localSocket.listen(socketPath); await once(localSocket, 'listening');
        server = spawn(binary, ['--root', data, '--host', '127.0.0.1', '--port', '0'], { env, stdio: 'pipe' });
        server.stdout.on('data', bytes => { logs += bytes; });
        server.stderr.on('data', bytes => { logs += bytes; });
        const base = await until(() => logs.match(/listening on (http:\/\/\S+)/)?.[1], 'temporary server listener');
        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=file-errors-smoke-password'
        });
        assert.ok([302, 303].includes(login.status));
        const cookie = login.headers.get('set-cookie').split(';')[0];
        async function api(route, body, method = body === undefined ? 'GET' : 'POST', headers = {}) {
            return fetch(base + route, {
                method, signal: AbortSignal.timeout(3000),
                headers: { cookie, 'content-type': 'application/json', ...headers },
                body: body === undefined ? undefined : JSON.stringify(body)
            });
        }
        const driveResponse = await api('/api/files/drives');
        assert.equal(driveResponse.status, 200);
        const { drives } = await driveResponse.json();
        assert.ok(drives.some(drive => drive.path === '/'), 'native Linux root stays visible');
        for (const drive of drives) {
            assert.equal((await fs.stat(drive.path)).isDirectory(), true, 'only directories appear as drives: ' + drive.path);
            const entries = await fs.opendir(drive.path);
            await entries.close();
            assert.ok(drive.path.startsWith('/'), 'Linux drives retain native absolute paths');
        }
        for (const mountedFile of ['/etc/hostname', '/etc/hosts', '/etc/resolv.conf']) {
            const metadata = await fs.stat(mountedFile).catch(() => null);
            if (metadata?.isFile()) assert.ok(!drives.some(drive => drive.path === mountedFile), 'file bind mount is hidden: ' + mountedFile);
        }
        const listed = await api('/api/files/list', { path: fixtures });
        assert.equal(listed.status, 200);
        const { items } = await listed.json();
        for (const name of ['pipe', 'pipe-link', 'socket', 'broken-link']) {
            const entry = items.find(item => item.name === name);
            assert.ok(entry, 'special entry remains visible in its directory: ' + name);
            assert.equal(entry.is_dir, false);
            assert.equal(entry.is_file, false, 'special entry cannot masquerade as a regular file: ' + name);
        }
        assert.equal(items.find(item => item.name === 'regular-link')?.is_file, true, 'regular symlink remains downloadable');
        const invalid = [pipe, pipeLink, socketPath, brokenLink, fixtures, path.join(fixtures, 'missing')];
        if (process.platform === 'linux') invalid.push('/dev/null');
        let rejected = 0;
        for (const filename of invalid) {
            for (const mode of ['GET', 'HEAD', 'editor']) {
                const started = Date.now();
                const response = mode === 'editor'
                    ? await api('/api/files/read', { path: filename })
                    : await api('/api/files/download?path=' + encodeURIComponent(filename), undefined, mode);
                assert.ok(response.status >= 400 && response.status < 600, `${mode} rejects ${filename}: ${response.status}`);
                assert.ok(Date.now() - started < 2500, `${mode} never waits for a FIFO writer or special file`);
                if (mode !== 'HEAD') {
                    assert.match(response.headers.get('content-type') || '', /json/);
                    const error = await response.json();
                    assert.ok(typeof error.error === 'string' && error.error.length > 0, 'errors retain a user-readable message');
                }
                rejected++;
            }
        }
        const editor = await api('/api/files/read', { path: regularLink });
        assert.equal(editor.status, 200);
        assert.equal((await editor.json()).content, 'Nội dung Việt 0123456789');
        const downloaded = await api('/api/files/download?path=' + encodeURIComponent(regularLink));
        assert.equal(downloaded.status, 200);
        assert.match(downloaded.headers.get('content-disposition'), /^attachment;/);
        assert.equal(await downloaded.text(), 'Nội dung Việt 0123456789');
        const ranged = await api('/api/files/download?path=' + encodeURIComponent(ordinary), undefined, 'GET', { range: 'bytes=0-2' });
        assert.equal(ranged.status, 206, 'normal downloads keep range support');
        assert.deepEqual(Buffer.from(await ranged.arrayBuffer()), Buffer.from('Nội dung Việt 0123456789').subarray(0, 3));
        assert.equal((await api('/api/files/drives')).status, 200, 'server stays responsive after special-file attempts');
        assert.doesNotMatch(logs, /panicked/);
        console.log(`File errors smoke passed: ${drives.length} browsable native drives, file bind mounts hidden, ${rejected} prompt special/missing/directory failures, regular symlinks and streamed/ranged downloads preserved.`);
    } catch (error) {
        throw new Error(error.message + '\nServer output:\n' + logs, { cause: error });
    } finally {
        if (server && server.exitCode === null && server.signalCode === null) {
            server.kill('SIGTERM');
            await Promise.race([once(server, 'exit'), pause(2000)]);
            if (server.exitCode === null && server.signalCode === null) { server.kill('SIGKILL'); await once(server, 'exit'); }
        }
        if (localSocket) await new Promise(resolve => localSocket.close(resolve));
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
