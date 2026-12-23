// Defensive local-only integration test. Deliberately waits the real 120 seconds.
// node tests/security_smoke.cjs ./target/debug/winmng
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { performance } = require('node:perf_hooks');

const pause = ms => new Promise(resolve => setTimeout(resolve, Math.max(0, ms)));
const fixtureHash = 'pbkdf2:sha256:1$salt$120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b';
async function until(check, label) {
    const deadline = performance.now() + 20000;
    while (performance.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(100);
    }
    throw new Error(`Timed out: ${label}`);
}
async function stop(child) {
    if (child.exitCode !== null || child.signalCode !== null) return;
    const exited = once(child, 'exit');
    child.kill('SIGTERM');
    const force = setTimeout(() => child.kill('SIGKILL'), 5000);
    force.unref();
    await exited;
    clearTimeout(force);
}

async function main() {
    assert.ok(process.argv[2], 'provide the debug binary path');
    const binary = path.resolve(process.argv[2]);
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-security-'));
    const children = [];
    const env = { ...process.env, HOME: temporary, USERPROFILE: temporary, WINMNG_RELAY_TOKEN: 'local-security-fixture-only' };
    function start(args) {
        const child = spawn(binary, args, { cwd: temporary, env, stdio: ['ignore', 'pipe', 'pipe'] });
        child.output = '';
        child.stdout.on('data', bytes => { child.output += bytes; });
        child.stderr.on('data', bytes => { child.output += bytes; });
        children.push(child);
        return child;
    }
    const request = (url, options = {}) => fetch(url, { redirect: 'manual', signal: AbortSignal.timeout(8000), ...options });
    const managerLogin = (base, password) => request(base + '/login', {
        method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' },
        body: new URLSearchParams({ password }).toString()
    });
    const adminLogin = (base, password) => request(base + '/api/admin/login', {
        method: 'POST', headers: { 'content-type': 'application/json', origin: base },
        body: JSON.stringify({ password })
    });
    async function checkLocked(response, json = false) {
        assert.equal(response.status, 429);
        assert.ok(!response.headers.has('set-cookie'));
        const remaining = Number(response.headers.get('retry-after'));
        assert.ok(remaining >= 1 && remaining <= 120);
        if (json) {
            const data = await response.json();
            assert.equal(data.locked, true);
            assert.equal(data.retry_after, remaining);
        } else {
            assert.match(await response.text(), /Too many incorrect passwords/);
        }
    }
    try {
        const relayRoot = path.join(temporary, 'relay');
        const managerRoot = path.join(temporary, 'manager');
        for (const root of [relayRoot, managerRoot]) {
            await fs.mkdir(root);
            await fs.writeFile(path.join(root, 'pass.hash'), fixtureHash, { mode: 0o600 });
        }
        const relay = start(['--root', relayRoot, '--relay', '--host', '127.0.0.1', '--port', '0']);
        const relayBase = await until(() => relay.output.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'relay listen');
        assert.equal(new URL(relayBase).hostname, '127.0.0.1');
        const manager = start(['--root', managerRoot, '--host', '127.0.0.1', '--port', '0', '--server', relayBase]);
        const direct = await until(() => manager.output.match(/listening on (http:\/\/[^\s]+)/)?.[1], 'manager listen');
        const clients = async () => (await (await request(relayBase + '/api/clients')).json()).clients;
        const id = await until(async () => (await clients()).find(item => item.online)?.id, 'manager registration');
        const proxied = `${relayBase}/winmng/${id}/web`;
        const admin = await adminLogin(relayBase, 'password');
        assert.equal(admin.status, 200);
        const adminCookie = admin.headers.get('set-cookie').split(';')[0];
        assert.equal((await request(relayBase + '/api/admin/settings', {
            method: 'PUT', headers: { 'content-type': 'application/json', cookie: adminCookie },
            body: JSON.stringify({ padding: 'x'.repeat(20000) })
        })).status, 413, 'settings JSON is bounded even with a valid cookie');

        for (let attempt = 1; attempt <= 4; attempt++) {
            assert.equal((await managerLogin(attempt % 2 ? direct : proxied, 'wrong')).status, 200);
            assert.equal((await adminLogin(relayBase, 'wrong')).status, 401);
        }
        const managerLocked = await managerLogin(proxied, 'wrong');
        assert.equal(managerLocked.headers.get('retry-after'), '120');
        const managerStart = performance.now();
        await checkLocked(managerLocked);
        const adminLocked = await adminLogin(relayBase, 'wrong');
        assert.equal(adminLocked.headers.get('retry-after'), '120');
        const adminStart = performance.now();
        await checkLocked(adminLocked, true);
        await checkLocked(await request(direct + '/login'));
        await checkLocked(await request(proxied + '/login'));
        await checkLocked(await managerLogin(direct, 'password'));
        await checkLocked(await adminLogin(relayBase, 'password'), true);
        await checkLocked(await request(direct + '/login', { headers: { 'x-forwarded-for': '192.0.2.99' } }));

        // An uninitialized outbound-only manager must not expose setup via relay.
        const bootstrapRoot = path.join(temporary, 'bootstrap');
        const bootstrap = start(['--root', bootstrapRoot, '--outbound-only', '--server', relayBase]);
        const bootstrapBase = await until(() => bootstrap.output.match(/private relay endpoint (http:\/\/[^\s]+)/)?.[1], 'private setup listener');
        assert.equal((await clients()).filter(item => item.online).length, 1);
        assert.match(await (await request(bootstrapBase + '/login')).text(), /Set password/);
        const setup = await request(bootstrapBase + '/login', {
            method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=local-bootstrap&confirm_password=local-bootstrap',
            // First-run setup uses the real password KDF, unlike the fast test
            // fixture above. Debug builds on a busy host can exceed 8 seconds.
            signal: AbortSignal.timeout(90000)
        });
        assert.equal(setup.status, 303);
        await until(async () => (await clients()).filter(item => item.online).length === 2, 'relay registration after local setup');

        // Check close to the deadline, then send rejected requests which must
        // not prolong the original lock. No shortened timer or test backdoor.
        await pause(Math.max(managerStart, adminStart) + 119000 - performance.now());
        await checkLocked(await managerLogin(proxied, 'password'));
        await checkLocked(await adminLogin(relayBase, 'password'), true);
        await pause(Math.max(managerStart, adminStart) + 121000 - performance.now());
        assert.equal((await request(direct + '/login')).status, 200);
        assert.equal((await managerLogin(proxied, 'password')).status, 303);
        assert.equal((await adminLogin(relayBase, 'password')).status, 200);
        for (let attempt = 1; attempt <= 4; attempt++) {
            assert.equal((await managerLogin(direct, 'wrong')).status, 200);
            assert.equal((await adminLogin(relayBase, 'wrong')).status, 401);
        }
        assert.equal((await managerLogin(direct, 'password')).status, 303);
        assert.equal((await adminLogin(relayBase, 'password')).status, 200);
        console.log('Security smoke passed: 5 failures, real 120s expiry/no extension, success reset, refresh/forwarded-header resistance, direct/relay shared manager lock, independent admin lock, bounded settings, local bootstrap before registration.');
    } catch (error) {
        for (const child of children) console.error(child.output);
        throw error;
    } finally {
        await Promise.all(children.map(stop));
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
