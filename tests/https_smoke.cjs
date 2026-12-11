// Native HTTPS, trusted test certificate, configuration and WSS upgrade.
// node tests/https_smoke.cjs ./winmng (requires openssl)
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const https = require('node:https');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const value = await check();
        if (value) return value;
        await pause(50);
    }
    throw new Error(`Timed out: ${label}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'shutdown', 10000)
        .catch(() => child.kill('SIGKILL'));
}
async function run(program, args, env) {
    const child = spawn(program, args, { env, stdio: ['ignore', 'ignore', 'pipe'] });
    let output = '';
    child.stderr.on('data', data => { output += data; });
    const [code] = await once(child, 'exit');
    assert.equal(code, 0, output);
}
function trustedRequest(url, ca, options = {}) {
    return new Promise((resolve, reject) => {
        const request = https.request(url, { ca, ...options, timeout: 10000 }, response => {
            const chunks = [];
            response.on('data', chunk => chunks.push(chunk));
            response.on('end', () => resolve({
                status: response.statusCode, headers: response.headers,
                body: Buffer.concat(chunks).toString('utf8')
            }));
        });
        request.on('error', reject);
        request.on('timeout', () => request.destroy(new Error('HTTPS request timed out')));
        request.end(options.body);
    });
}
function websocketUpgrade(url, ca, cookie) {
    return new Promise((resolve, reject) => {
        const request = https.request(url, {
            ca, timeout: 10000,
            headers: {
                connection: 'Upgrade', upgrade: 'websocket',
                'sec-websocket-version': '13',
                'sec-websocket-key': 'dGhlIHNhbXBsZSBub25jZQ==',
                ...(cookie ? { cookie } : {})
            }
        });
        request.on('upgrade', (response, socket) => {
            assert.equal(response.statusCode, 101);
            assert.equal(response.headers['sec-websocket-accept'], 's3pPLMBiTxaQ9kYGzzhZRbK+xOo=');
            socket.destroy();
            resolve();
        });
        request.on('response', response => {
            response.resume();
            reject(new Error(`WSS upgrade returned ${response.statusCode}`));
        });
        request.on('error', reject);
        request.on('timeout', () => request.destroy(new Error('WSS upgrade timed out')));
        request.end();
    });
}

async function main() {
    const binary = path.resolve(process.argv[2] || './winmng');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-https-'));
    const env = { ...process.env, HOME: temporary, USERPROFILE: temporary };
    delete env.HOST;
    delete env.PORT;
    let server, output = '';
    try {
        const root = path.join(temporary, 'manager');
        await fs.mkdir(root);
        await run('openssl', [
            'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
            '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost,IP:127.0.0.1',
            '-keyout', path.join(root, 'key.pem'), '-out', path.join(root, 'cert.pem')
        ], env);
        const ca = await fs.readFile(path.join(root, 'cert.pem'));
        await run('openssl', ['genpkey', '-algorithm', 'RSA', '-pkeyopt', 'rsa_keygen_bits:2048', '-out', path.join(root, 'other-key.pem')], env);
        await run(binary, ['--root', root, '--setpass', 'https-smoke-password'], env);
        const beforeHash = await fs.readFile(path.join(root, 'pass.hash'));
        const original = {
            host: '127.0.0.1', port: 0, relay_port: 0,
            custom_operator_setting: { preserve: 'Tiếng Việt' },
            remote_desktop: { fps: 23, allow_input: false },
            relay: { token: 'isolated-test-registration-token' }
        };
        await fs.writeFile(path.join(root, 'config.json'), JSON.stringify(original));
        async function start(args = []) {
            output = '';
            server = spawn(binary, ['--root', root, ...args], { env, stdio: ['ignore', 'pipe', 'pipe'] });
            for (const stream of [server.stdout, server.stderr]) stream.on('data', data => { output += data; });
            return until(() => {
                if (server.exitCode !== null) throw new Error(`Server exited: ${output}`);
                return output.match(/listening on (https?:\/\/[^\s]+)/)?.[1];
            }, 'listener');
        }
        let base = await start();
        assert.ok(base.startsWith('http://'));
        assert.equal((await fetch(base + '/api/server/settings')).status, 401);
        const login = await fetch(base + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=https-smoke-password'
        });
        assert.ok([302, 303].includes(login.status));
        let cookie = login.headers.get('set-cookie').split(';')[0];
        const authHeaders = { cookie, 'content-type': 'application/json' };
        const beforeBad = await fs.readFile(path.join(root, 'config.json'));
        const bad = await fetch(base + '/api/server/settings', {
            method: 'PUT', headers: authHeaders,
            body: JSON.stringify({ http: { protocol: 'https', cert_path: 'missing.pem', key_path: 'key.pem' } })
        });
        assert.equal(bad.status, 400, 'bad TLS paths rejected before saving');
        assert.deepEqual(await fs.readFile(path.join(root, 'config.json')), beforeBad);
        const mismatch = await fetch(base + '/api/server/settings', {
            method: 'PUT', headers: authHeaders,
            body: JSON.stringify({ http: { protocol: 'https', cert_path: 'cert.pem', key_path: 'other-key.pem' } })
        });
        assert.equal(mismatch.status, 400, 'mismatched certificate and key rejected before saving');
        assert.deepEqual(await fs.readFile(path.join(root, 'config.json')), beforeBad);
        const enabled = await fetch(base + '/api/server/settings', {
            method: 'PUT', headers: authHeaders,
            body: JSON.stringify({ http: { protocol: 'https', cert_path: 'cert.pem', key_path: 'key.pem' } })
        });
        assert.equal(enabled.status, 200, await enabled.clone().text());
        assert.equal((await enabled.json()).restart_required, true);
        const saved = JSON.parse(await fs.readFile(path.join(root, 'config.json'), 'utf8'));
        assert.equal(saved.http.protocol, 'https');
        assert.deepEqual(saved.custom_operator_setting, original.custom_operator_setting);
        assert.equal(saved.relay.token, original.relay.token);
        assert.equal(saved.remote_desktop.fps, original.remote_desktop.fps);
        assert.equal(saved.remote_desktop.allow_input, original.remote_desktop.allow_input);
        assert.equal((await fetch(base + '/api/rdp/settings', {
            method: 'PUT', headers: authHeaders, body: JSON.stringify({ fps: 17 })
        })).status, 200);
        assert.equal(JSON.parse(await fs.readFile(path.join(root, 'config.json'), 'utf8')).http.protocol, 'https');
        await stop(server);
        base = await start();
        assert.ok(base.startsWith('https://'), 'restart activates native TLS');
        assert.equal((await trustedRequest(base + '/login', ca)).status, 200);
        assert.equal((await trustedRequest(base + '/api/server/settings', ca)).status, 401);
        const secureLogin = await trustedRequest(base + '/login', ca, {
            method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' },
            body: 'password=https-smoke-password'
        });
        assert.ok([302, 303].includes(secureLogin.status));
        cookie = secureLogin.headers['set-cookie'][0].split(';')[0];
        const settings = await trustedRequest(base + '/api/server/settings', ca, { headers: { cookie } });
        assert.equal(settings.status, 200);
        assert.ok(!settings.body.includes('BEGIN PRIVATE KEY'));
        const capabilities = await trustedRequest(base + '/api/rdp/capabilities', ca, { headers: { cookie } });
        assert.equal(capabilities.status, 200);
        assert.ok(!Object.hasOwn(JSON.parse(capabilities.body), 'sessions'), 'HTTPS capabilities omit virtual desktop creation');
        for (const type of ['x11', 'wayland', 'other']) {
            const removed = await trustedRequest(base + '/api/rdp/sessions', ca, {
                method: 'POST', headers: { cookie, 'content-type': 'application/json' },
                body: JSON.stringify({ type, startup: 'exec unavailable-desktop' })
            });
            assert.equal(removed.status, 404, `${type} desktop creation route is absent over HTTPS`);
        }
        for (const [method, route] of [
            ['GET', '/api/rdp/sessions'], ['GET', '/api/rdp/sessions/removed'],
            ['DELETE', '/api/rdp/sessions/removed'], ['PUT', '/api/rdp/sessions/removed']
        ]) {
            const removed = await trustedRequest(base + route, ca, { method, headers: { cookie } });
            assert.equal(removed.status, 404, `${method} ${route} is absent over HTTPS`);
        }
        for (const route of ['/monitor', '/settings', '/static/settings.js', '/static/style.css']) {
            assert.equal((await trustedRequest(base + route, ca, { headers: { cookie } })).status, 200, route);
        }
        await websocketUpgrade(base + '/ws/metrics', ca, cookie);
        assert.deepEqual(await fs.readFile(path.join(root, 'pass.hash')), beforeHash);
        await stop(server);
        base = await start(['--relay']);
        assert.ok(base.startsWith('https://'));
        assert.equal((await trustedRequest(base + '/', ca)).status, 200);
        await websocketUpgrade(base + '/winmng/ws', ca);
        console.log('HTTPS smoke passed: settings/auth/config preservation, certificate validation, trusted native HTTPS pages, authenticated WSS, HTTPS relay.');
    } catch (error) {
        console.error(output);
        throw error;
    } finally {
        await stop(server);
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
