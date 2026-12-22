// Native relay + two outbound-only managers. No npm dependencies or real data.
// node tests/relay_smoke.cjs ./target/release/winmng
// RELAY_SMOKE_TLS_MANAGER=1 also exercises a HTTPS manager's private relay bridge.
// RELAY_SMOKE_TLS_RELAY=1 trusts a temporary relay certificate for HTTPS/WSS.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const tls = require('node:tls');
const https = require('node:https');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const { once } = require('node:events');

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, label, timeout = 20000) {
    const deadline = Date.now() + timeout;
    let last;
    while (Date.now() < deadline) {
        try { const result = await check(); if (result) return result; }
        catch (error) { last = error; }
        await pause(100);
    }
    throw new Error(`Timed out: ${label}${last ? ` (${last.message})` : ''}`);
}
async function stop(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    child.kill('SIGTERM');
    await until(() => child.exitCode !== null || child.signalCode !== null, 'shutdown', 10000)
        .catch(() => child.kill('SIGKILL'));
}

// A small RFC6455 client allows cookies and binary frames using Node core only.
async function websocket(url, cookie, ca) {
    const target = new URL(url);
    const secure = target.protocol === 'wss:';
    const socket = secure
        ? tls.connect({ host: target.hostname, port: target.port, ca })
        : net.createConnection({ host: target.hostname, port: target.port });
    await once(socket, secure ? 'secureConnect' : 'connect');
    const key = crypto.randomBytes(16).toString('base64');
    let buffer = Buffer.alloc(0), opened = false, failure;
    const messages = [], packets = [];
    function send(payload, opcode = 1) {
        payload = Buffer.from(payload);
        assert.ok(payload.length < 65536, 'bounded smoke input');
        const mask = crypto.randomBytes(4);
        const header = Buffer.alloc(payload.length < 126 ? 6 : 8);
        header[0] = 0x80 | opcode;
        if (payload.length < 126) header[1] = 0x80 | payload.length;
        else { header[1] = 0x80 | 126; header.writeUInt16BE(payload.length, 2); }
        mask.copy(header, header.length - 4);
        const encoded = Buffer.from(payload);
        for (let i = 0; i < encoded.length; i++) encoded[i] ^= mask[i % 4];
        socket.write(Buffer.concat([header, encoded]));
    }
    socket.on('data', bytes => {
        buffer = Buffer.concat([buffer, bytes]);
        if (!opened) {
            const end = buffer.indexOf('\r\n\r\n');
            if (end < 0) return;
            const header = buffer.subarray(0, end).toString();
            try {
                assert.match(header, /^HTTP\/1\.1 101 /);
                const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
                assert.ok(header.toLowerCase().includes('sec-websocket-accept: ' + accept.toLowerCase()));
            } catch (error) { failure = error; socket.destroy(); return; }
            buffer = buffer.subarray(end + 4); opened = true;
        }
        while (buffer.length >= 2) {
            const opcode = buffer[0] & 15;
            let length = buffer[1] & 127, start = 2;
            if (length === 126) { if (buffer.length < 4) break; length = buffer.readUInt16BE(2); start = 4; }
            else if (length === 127) { if (buffer.length < 10) break; length = Number(buffer.readBigUInt64BE(2)); start = 10; }
            if (length > 16 * 1024 * 1024) { failure = new Error('Oversized WS frame'); socket.destroy(); break; }
            if (buffer.length < start + length) break;
            const payload = buffer.subarray(start, start + length);
            buffer = buffer.subarray(start + length);
            if (opcode === 9) send(payload, 10);
            else if (opcode === 8) { socket.end(); break; }
            else if ([0, 1, 2].includes(opcode)) {
                messages.push(Buffer.from(payload));
                packets.push({ opcode, payload: Buffer.from(payload) });
            }
        }
    });
    socket.on('error', error => { failure = error; });
    socket.write(`GET ${target.pathname}${target.search} HTTP/1.1\r\nHost: ${target.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: ${key}\r\nOrigin: ${secure ? 'https' : 'http'}://${target.host}\r\nCookie: ${cookie}\r\n\r\n`);
    await until(() => { if (failure) throw failure; return opened; }, 'WS handshake');
    return {
        send,
        async includes(expected) {
            await until(() => { if (failure) throw failure; return Buffer.concat(messages).toString().includes(expected); }, `WS output ${expected}`);
        },
        async jsonMessage() {
            const packet = await until(() => {
                if (failure) throw failure;
                return packets.find(packet => packet.payload[0] === 123);
            }, 'JSON WebSocket message');
            assert.equal(packet.opcode, 1, 'JSON remains a text message through the binary-capable relay');
            return JSON.parse(packet.payload.toString());
        },
        close() { socket.destroy(); }
    };
}

async function main() {
    const binary = path.resolve(process.argv[2] || './winmng');
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-relay-'));
    const children = [], sockets = [];
    let relay, first, second;
    const state = path.join(temporary, 'relay-state.json');
    const token = crypto.randomBytes(24).toString('hex');
    const roots = [path.join(temporary, 'first'), path.join(temporary, 'second')];
    const relayRoot = path.join(temporary, 'relay');
    const tlsManager = process.env.RELAY_SMOKE_TLS_MANAGER === '1';
    const tlsRelay = process.env.RELAY_SMOKE_TLS_RELAY === '1';
    let relayCA;
    const env = { ...process.env, HOME: temporary, USERPROFILE: temporary, WINMNG_RELAY_TOKEN: token };
    function start(args) {
        const child = spawn(binary, args, { cwd: temporary, env, stdio: ['ignore', 'pipe', 'pipe'] });
        child.output = '';
        child.stdout.on('data', bytes => { child.output += bytes; });
        child.stderr.on('data', bytes => { child.output += bytes; });
        children.push(child);
        return child;
    }
    async function setup(root, password) {
        const process = start(['--root', root, '--setpass', password]);
        const [code] = await once(process, 'exit');
        assert.equal(code, 0, process.output);
    }
    async function certificate(root) {
        await fs.mkdir(root, { recursive: true });
        const cert = path.join(root, 'test-cert.pem'), key = path.join(root, 'test-key.pem');
        const openssl = spawn(process.env.OPENSSL || 'openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost,IP:127.0.0.1', '-addext', 'basicConstraints=critical,CA:FALSE', '-addext', 'keyUsage=critical,digitalSignature,keyEncipherment', '-addext', 'extendedKeyUsage=serverAuth', '-keyout', key, '-out', cert], { stdio: 'ignore' });
        assert.equal((await once(openssl, 'exit'))[0], 0, 'temporary test certificate');
        return { cert, key };
    }
    async function fetch(input, init = {}) {
        if (!tlsRelay) return globalThis.fetch(input, init);
        return new Promise((resolve, reject) => {
            const request = https.request(input, { method: init.method || 'GET', headers: init.headers, ca: relayCA, signal: init.signal }, response => {
                const chunks = [];
                response.on('data', chunk => chunks.push(chunk));
                response.on('error', reject);
                response.on('end', () => {
                    const bytes = Buffer.concat(chunks), headers = new Headers();
                    for (const [name, values] of Object.entries(response.headers)) {
                        for (const value of Array.isArray(values) ? values : [values]) if (value !== undefined) headers.append(name, value);
                    }
                    resolve({ status: response.statusCode, headers, text: async () => bytes.toString(), json: async () => JSON.parse(bytes.toString()) });
                });
            });
            request.on('error', reject);
            request.end(init.body);
        });
    }
    try {
        await setup(roots[0], 'relay-first-password');
        await setup(roots[1], 'relay-second-password');
        await setup(relayRoot, 'relay-admin-password');
        let relayArgs = [];
        if (tlsRelay) {
            const { cert, key } = await certificate(path.join(temporary, 'relay'));
            relayCA = await fs.readFile(cert);
            env.WINMNG_RELAY_CA_CERT = cert;
            relayArgs = ['--protocol', 'https', '--tls-cert', cert, '--tls-key', key];
        }
        relay = start(['--root', relayRoot, '--relay', '--host', '127.0.0.1', '--port', '0', '--state-file', state, ...relayArgs]);
        const base = await until(() => relay.output.match(/listening on (https?:\/\/[^\s]+)/)?.[1], 'relay listen');
        const relayPort = new URL(base).port;
        first = start(['--root', roots[0], '--outbound-only', '--server', base]);
        let secondArgs = ['--outbound-only'];
        if (tlsManager) {
            const { cert, key } = await certificate(roots[1]);
            secondArgs = ['--host', '127.0.0.1', '--port', '0', '--protocol', 'https', '--tls-cert', cert, '--tls-key', key];
        }
        second = start(['--root', roots[1], ...secondArgs, '--server', base]);
        const list = () => fetch(base + '/api/clients', { signal: AbortSignal.timeout(5000) }).then(response => response.json()).then(value => value.clients);
        await until(async () => (await list()).filter(client => client.online).length === 2, 'two outbound managers online');
        const id = (await fs.readFile(path.join(roots[0], 'winmng_client_id.txt'), 'utf8')).trim();
        const otherId = (await fs.readFile(path.join(roots[1], 'winmng_client_id.txt'), 'utf8')).trim();
        assert.match(id, /^[A-Za-z0-9_-]{8}$/, 'new relay client ID is exactly 8 route-safe characters');
        assert.match(otherId, /^[A-Za-z0-9_-]{8}$/);
        assert.notEqual(id, otherId, 'independent clients receive different IDs');
        const clients = await list();
        const firstClient = clients.find(client => client.id === id);
        assert.ok(firstClient?.hostname, 'relay exposes hostname metadata');
        assert.ok(Number.isInteger(firstClient?.cpu_cores) && firstClient.cpu_cores > 0, 'relay stores CPU core metadata');
        assert.ok(Number.isFinite(firstClient?.ram_gb) && firstClient.ram_gb > 0, 'relay stores RAM metadata');
        assert.match(first.output, /outbound-only/);
        const home = await (await fetch(base)).text();
        assert.ok(home.includes('WinMNG Relay') && home.includes('Registered machines'));
        assert.ok(home.includes('/static/style.css'), 'relay uses the embedded WinMNG theme');
        assert.ok(!home.includes('tabler.min.css'), 'relay no longer depends on the Tabler stylesheet');
        assert.equal((await fetch(base + '/static/style.css')).status, 200);
        assert.ok(home.includes('item.connect_url') && home.includes("relay.enter"));
        assert.equal(firstClient.connect_url, `/winmng/${id}/web/`, 'client API provides the relay route');
        const statsResponse = await fetch(base + '/api/stats');
        assert.equal(statsResponse.status, 200);
        const stats = await statsResponse.json();
        assert.equal(stats.total, 2, 'relay stats count registered machines');
        assert.equal(stats.online, 2, 'relay stats count online machines');
        assert.equal(stats.offline, 0, 'relay stats count offline machines');
        assert.equal(stats.offline_retention_days, 18, 'offline machines are retained for 18 days');
        assert.ok(stats.refresh_ms >= 10000 && stats.refresh_ms <= 15000, 'relay list refresh stays between 10 and 15 seconds');
        assert.equal(stats.stagger_ms, 300, 'per-machine checks are staggered by 300 ms');
        const settingsPage = await fetch(base + '/settings');
        assert.equal(settingsPage.status, 200);
        const settingsHtml = await settingsPage.text();
        assert.match(settingsHtml, /Your configuration/, 'settings page is the user configuration');
        assert.ok(settingsHtml.includes('href="/admin"'), 'settings page links to the admin page');
        assert.equal((await fetch(base + '/admin')).status, 200, 'admin page is served');
        assert.equal((await fetch(base + '/api/admin/settings')).status, 401, 'relay settings require admin authentication');
        assert.equal((await fetch(base + '/api/clients/' + id, { method: 'DELETE' })).status, 401, 'deleting a machine requires admin authentication');
        const adminLogin = await fetch(base + '/api/admin/login', {
            method: 'POST',
            headers: { 'content-type': 'application/json', origin: base },
            body: JSON.stringify({ password: 'relay-admin-password' })
        });
        assert.equal(adminLogin.status, 200, 'relay admin password authenticates');
        const adminCookie = adminLogin.headers.get('set-cookie').split(';')[0];
        assert.match(adminLogin.headers.get('set-cookie'), /HttpOnly; SameSite=Strict/);
        assert.equal((await fetch(base + '/api/clients/' + id, { method: 'DELETE', headers: { cookie: adminCookie, origin: base } })).status, 409, 'online machine is not deleted');
        const adminSettings = await fetch(base + '/api/admin/settings', { headers: { cookie: adminCookie } });
        assert.equal(adminSettings.status, 200);
        assert.equal((await adminSettings.json()).http.protocol, 'http');
        const savedSettings = await fetch(base + '/api/admin/settings', {
            method: 'PUT',
            headers: { cookie: adminCookie, origin: base, 'content-type': 'application/json' },
            body: JSON.stringify({ http: { protocol: 'http', cert_path: null, key_path: null } })
        });
        assert.equal(savedSettings.status, 200, 'authenticated relay settings save');
        assert.equal((await savedSettings.json()).restart_required, true);
        assert.equal((await fetch(base + '/api/admin/settings', {
            method: 'PUT', headers: { origin: 'https://other.example', 'content-type': 'application/json', cookie: adminCookie },
            body: JSON.stringify({ http: { protocol: 'http', cert_path: null, key_path: null } })
        })).status, 403, 'relay settings deny cross-origin mutations');
        assert.equal((await fetch(base + '/api/clients?q=' + id)).status, 200);
        assert.equal((await (await fetch(base + '/api/clients?q=' + id)).json()).clients.length, 1);
        const prefix = base + `/winmng/${id}/web`;
        const protectedApi = await fetch(prefix + '/api/rdp/settings', { redirect: 'manual' });
        assert.equal(protectedApi.status, 401, 'remote APIs remain authenticated');
        const auth = await fetch(prefix + '/login', {
            method: 'POST', redirect: 'manual',
            headers: { 'content-type': 'application/x-www-form-urlencoded', origin: base },
            body: 'password=relay-first-password'
        });
        assert.ok([302, 303].includes(auth.status), `login ${auth.status}`);
        assert.match(auth.headers.get('location'), new RegExp(`/winmng/${id}/web/`));
        assert.ok(auth.headers.get('set-cookie').includes(`Path=/winmng/${id}/`));
        const cookie = auth.headers.get('set-cookie').split(';')[0];
        const metrics = await websocket(base.replace(/^http/, 'ws') + `/winmng/${id}/wsp/ws/metrics`, cookie, relayCA);
        sockets.push(metrics);
        assert.equal(typeof await metrics.jsonMessage(), 'object', 'metrics JSON survives relay unchanged');
        metrics.close();
        for (const route of ['/monitor', '/settings', '/shell']) {
            const page = await fetch(prefix + route, { headers: { cookie } });
            assert.equal(page.status, 200, route);
            const html = await page.text();
            assert.ok(html.includes(`const base='/winmng/${id}/web'`), 'embedded relay URL bootstrap');
            assert.ok(html.includes(`/winmng/${id}/web/static/style.css`), `rewritten embedded assets ${route}: ${html.match(/<link[^>]+>/g)?.join(' ')}`);
        }
        assert.equal((await fetch(prefix + '/static/settings.js')).status, 200);
        assert.equal((await fetch(base + `/winmng/${otherId}/web/api/rdp/settings`, { headers: { cookie }, redirect: 'manual' })).status, 401, 'sessions isolated per manager');
        const otherPrefix = base + `/winmng/${otherId}/web`;
        const otherAuth = await fetch(otherPrefix + '/login', { method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/x-www-form-urlencoded', origin: base }, body: 'password=relay-second-password' });
        assert.ok([302, 303].includes(otherAuth.status));
        const otherCookie = otherAuth.headers.get('set-cookie').split(';')[0];
        assert.equal((await fetch(otherPrefix + '/api/rdp/settings', { headers: { cookie: otherCookie } })).status, 200, 'second manager accessible through its private relay bridge');
        if (tlsManager) assert.match(second.output, /listening on https:\/\/127\.0\.0\.1:/, 'public manager uses HTTPS while relay uses private HTTP bridge');
        assert.equal((await fetch(prefix + '/api/rdp/settings', { method: 'PUT', headers: { cookie, origin: 'https://other.example', 'content-type': 'application/json' }, body: '{}' })).status, 403, 'cross-origin mutations denied');
        const session = await (await fetch(prefix + '/api/shell/sessions', { method: 'POST', headers: { cookie, origin: base, 'content-type': 'application/json' }, body: '{}' })).json();
        assert.ok(session.id, 'PTY created via relay');
        const socket = await websocket(base.replace(/^http/, 'ws') + `/winmng/${id}/wsp/ws/shell?sid=${session.id}`, cookie, relayCA);
        sockets.push(socket);
        const suffix = crypto.randomBytes(4).toString('hex');
        const marker = 'relay-native-' + suffix;
        socket.send(Buffer.from(`printf '%s%s %s\\n' 'relay-native-' '${suffix}' 'Tiếng Việt 🦀'\r`), 2);
        await socket.includes(marker + ' Tiếng Việt 🦀');
        socket.close();
        assert.equal((await fetch(prefix + '/api/shell/sessions/' + session.id, { method: 'DELETE', headers: { cookie, origin: base } })).status, 200);
        const beforeId = await fs.readFile(path.join(roots[0], 'winmng_client_id.txt'), 'utf8');
        await stop(first);
        await until(async () => (await list()).find(client => client.id === id)?.online === false, 'client offline immediately');
        assert.equal((await fetch(prefix + '/api/rdp/settings', { headers: { cookie } })).status, 503);
        first = start(['--root', roots[0], '--outbound-only', '--server', base]);
        await until(async () => (await list()).find(client => client.id === id)?.online, 'client reconnect preserves ID');
        assert.equal(await fs.readFile(path.join(roots[0], 'winmng_client_id.txt'), 'utf8'), beforeId);
        await stop(first);
        // Offline machine can be removed by the admin, and stays removed.
        assert.equal((await fetch(base + '/api/clients/' + id, { method: 'DELETE', headers: { cookie: adminCookie, origin: base } })).status, 200, 'offline machine is deleted');
        await until(async () => !(await list()).some(client => client.id === id), 'deleted machine leaves the list');
        await fs.rm(path.join(roots[0], 'config.json'), { force: true });
        first = start(['--root', roots[0], '--outbound-only', '--server', base]);
        await until(async () => (await list()).find(client => client.id === id)?.online, 'client ID persists after config deletion');
        assert.equal((await fs.readFile(path.join(roots[0], 'winmng_client_id.txt'), 'utf8')).trim(), id);
        await stop(relay);
        relay = start(['--root', relayRoot, '--relay', '--host', '127.0.0.1', '--port', relayPort, '--state-file', state, ...relayArgs]);
        await until(async () => (await list()).filter(client => client.online).length === 2, 'both clients reconnect after relay restart', 30000);
        assert.ok(!(await fs.readFile(state, 'utf8')).includes(token), 'token excluded from relay state');
        assert.ok(children.every(child => !child.output.includes(token)), 'token excluded from output');
        console.log(`Relay smoke passed: ${tlsRelay ? 'HTTPS/WSS relay' : 'HTTP relay'}, ${tlsManager ? 'outbound-only and HTTPS managers' : 'two outbound-only clients'}, WinMNG-theme web Connect, stats, admin list/delete, auth isolation, UTF-8 binary WS, offline/reconnect, relay restart.`);
    } catch (error) {
        for (const child of children) console.error(child.output);
        throw error;
    } finally {
        for (const socket of sockets) socket.close();
        await Promise.all(children.map(stop));
        await fs.rm(temporary, { recursive: true, force: true });
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
