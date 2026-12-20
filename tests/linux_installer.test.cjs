const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync, spawn } = require('node:child_process');

const repository = path.resolve(__dirname, '..');
const packager = path.join(repository, 'installer/linux/package.sh');
const supported = process.platform === 'linux' && ['x64', 'arm64'].includes(process.arch);
const compiler = ['musl-gcc', 'cc'].find(command => spawnSync(command, ['--version']).status === 0);

// The fixture records every invocation's argv into $WINMNG_FIXTURE_LOG so the
// installer's setup calls (--setpass, --add-relay) can be asserted. --wait keeps
// a process alive for the "upgrade a running executable" case.
const fixtureSource = `#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
  const char *log = getenv("WINMNG_FIXTURE_LOG");
  if (log) {
    FILE *file = fopen(log, "a");
    if (file) {
      for (int index = 0; index < argc; index++) {
        fprintf(file, index ? "\\t%s" : "%s", argv[index]);
      }
      fputc('\\n', file);
      fclose(file);
    }
  }
  if (argc > 1 && !strcmp(argv[1], "--wait")) { sleep(30); return 0; }
  puts("WinMNG installer runtime fixture");
  return 0;
}
`;

function readLog(file) {
  if (!fs.existsSync(file)) return [];
  return fs
    .readFileSync(file, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map(line => line.split('\t'));
}

// Wait until the fixture log records a --wait process, so the installer truly
// replaces a running executable instead of racing its startup.
async function waitForRunningProcess(logFile, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (readLog(logFile).some(argv => argv.includes('--wait'))) return true;
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  return false;
}

async function waitForLogCount(logFile, count, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (readLog(logFile).length >= count) return true;
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  return false;
}

test('Linux installer packages and installs a single compatible executable', {
  skip: !supported || !compiler ? 'Requires Linux x64/ARM64 and a C compiler with static libc' : false,
}, async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'winmng-installer-test-'));
  t.after(() => fs.rmSync(temporary, { recursive: true, force: true }));
  const binary = path.join(temporary, "fixture ' \\ tên");
  const source = path.join(temporary, 'fixture.c');
  fs.writeFileSync(source, fixtureSource);
  const compiled = spawnSync(compiler, ['-static', '-Os', '-s', source, '-o', binary], { encoding: 'utf8' });
  assert.equal(compiled.status, 0, compiled.stderr);
  const target = process.arch === 'x64' ? 'x86_64-unknown-linux-musl' : 'aarch64-unknown-linux-musl';
  const installer = path.join(temporary, "bộ cài ' ; $.sh");
  const packageBinary = (input = binary, selectedTarget = target, output = installer) =>
    spawnSync('sh', [packager, input, selectedTarget, output], { encoding: 'utf8' });
  const packaged = packageBinary();
  assert.equal(packaged.status, 0, packaged.stderr);
  const archiveContent = fs.readFileSync(installer);
  const marker = archiveContent.indexOf(Buffer.from('__WINMNG_PAYLOAD_BELOW__\n'));
  assert.ok(marker !== -1, 'payload marker is present');
  const payload = archiveContent.subarray(archiveContent.indexOf(0x0a, marker) + 1);
  assert.equal(payload[0], 0x1f);
  assert.equal(payload[1], 0x8b);
  assert.ok(payload.length < fs.statSync(binary).size, 'payload should be gzip compressed');
  const home = path.join(temporary, 'home');
  const data = path.join(home, '.winmng');
  fs.mkdirSync(data, { recursive: true });
  fs.writeFileSync(path.join(data, 'config.json'), '{"ownerData": true}');
  const prefix = path.join(temporary, "cài đặt ' ; $");
  const destination = path.join(prefix, 'bin/winmng');
  const fixtureLog = path.join(temporary, 'fixture.log');
  const env = { ...process.env, HOME: home, NO_COLOR: '1', WINMNG_FIXTURE_LOG: fixtureLog };
  const install = (options = [], archive = installer, environment = env) =>
    spawnSync('sh', [archive, '--prefix', prefix, ...options], { encoding: 'utf8', env: environment, timeout: 15000 });

  await t.test('help describes options without requiring extraction', () => {
    const result = install(['--help']);
    assert.equal(result.status, 0, result.stderr);
    for (const option of ['--prefix', '--yes', '--check', '--no-color', '--setpass', '--relay', '--no-setup', '--path', '--version', '--uninstall', '--purge', '--quiet', '--help']) {
      assert.match(result.stdout, new RegExp(option.replace('-', '\\-')), option + ' is documented');
    }
    assert.match(result.stdout, /static musl/);
    assert.ok(!fs.existsSync(destination));
  });
  await t.test('check validates runtime and checksum without installing', () => {
    const result = install(['--check']);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /Verified:/);
    assert.ok(!fs.existsSync(destination));
    assert.deepEqual(fs.readdirSync(home), ['.winmng']);
    assert.deepEqual(fs.readdirSync(data), ['config.json']);
  });
  await t.test('default prefix honours PREFIX, then root /usr/local or ~/.local', () => {
    // --version reports the destination without installing, so the default
    // prefix can be checked without writing outside the temporary directory.
    const defaultHome = path.join(temporary, 'default-home');
    fs.mkdirSync(defaultHome, { recursive: true });
    const versionFor = environment => spawnSync('sh', [installer, '--version'], {
      encoding: 'utf8',
      env: { ...env, HOME: defaultHome, ...environment },
      timeout: 15000,
    });
    const envPrefix = path.join(temporary, 'env-prefix');
    const fromEnvironment = versionFor({ PREFIX: envPrefix });
    assert.equal(fromEnvironment.status, 0, fromEnvironment.stderr);
    assert.ok(fromEnvironment.stdout.includes(path.join(envPrefix, 'bin/winmng')), 'PREFIX selects the install root');
    const fallback = versionFor({});
    assert.equal(fallback.status, 0, fallback.stderr);
    if (process.getuid && process.getuid() === 0) {
      assert.match(fallback.stdout, /\/usr\/local\/bin\/winmng/);
    } else {
      assert.ok(fallback.stdout.includes(path.join(defaultHome, '.local/bin/winmng')), 'non-root defaults to ~/.local');
    }
  });
  await t.test('rejects noninteractive installation unless --yes is supplied', () => {
    const result = install(['--no-setup']);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /requires --yes/);
    assert.ok(!fs.existsSync(destination));
  });
  await t.test('rejects a relative prefix', () => {
    const result = spawnSync('sh', [installer, '--prefix', 'relative', '--yes', '--no-setup'], { encoding: 'utf8', env });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /absolute/);
  });
  await t.test('installs exact executable at a Unicode and special-character path without touching user data', () => {
    const result = install(['--yes', '--no-setup']);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
    assert.equal(fs.statSync(destination).mode & 0o777, 0o755);
    assert.match(result.stdout, /Installed:/);
    assert.doesNotMatch(result.stdout, /\x1b/);
    assert.equal(fs.readFileSync(path.join(data, 'config.json'), 'utf8'), '{"ownerData": true}');
  });
  await t.test('check reports the installed state and --quiet suppresses normal output', () => {
    const check = install(['--check']);
    assert.equal(check.status, 0, check.stderr);
    assert.match(check.stdout, /Installed:/);
    assert.match(check.stdout, /Verified:/);
    const quietPrefix = path.join(temporary, 'quiet-prefix');
    const quiet = spawnSync('sh', [installer, '--prefix', quietPrefix, '--yes', '--no-setup', '--quiet'], {
      encoding: 'utf8',
      env,
      timeout: 15000,
    });
    assert.equal(quiet.status, 0, quiet.stderr);
    // --quiet drops the informational banner (verification and the final
    // summary stay so a scripted install is not silent about the outcome).
    assert.doesNotMatch(quiet.stdout, /WinMNG • Linux/);
    assert.doesNotMatch(quiet.stdout, /\x1b/);
    assert.ok(fs.existsSync(path.join(quietPrefix, 'bin/winmng')), 'quiet still installs');
  });
  await t.test('--server is an alias for --relay', () => {
    const aliasHome = path.join(temporary, 'alias-home');
    fs.mkdirSync(path.join(aliasHome, '.winmng'), { recursive: true });
    const log = path.join(temporary, 'alias.log');
    const result = install(['--yes', '--server', '10.0.0.1'], installer, { ...env, HOME: aliasHome, WINMNG_FIXTURE_LOG: log });
    assert.equal(result.status, 0, result.stderr);
    const relay = readLog(log).find(argv => argv.includes('--add-relay'));
    assert.ok(relay, 'setup runs --add-relay');
    assert.equal(relay[relay.indexOf('--add-relay') + 1], '10.0.0.1');
  });
  await t.test('version prints the payload version without installing', () => {
    const versionPrefix = path.join(temporary, 'version-prefix');
    const result = spawnSync('sh', [installer, '--prefix', versionPrefix, '--version'], { encoding: 'utf8', env });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /\d+\.\d+\.\d+/);
    assert.ok(!fs.existsSync(path.join(versionPrefix, 'bin/winmng')));
  });
  await t.test('interactive setup calls the binary for password and relay on the chosen data dir', () => {
    const setupHome = path.join(temporary, 'setup-home');
    const setupData = path.join(setupHome, '.winmng');
    fs.mkdirSync(setupData, { recursive: true });
    const log = path.join(temporary, 'setup.log');
    const result = install(
      ['--yes', '--setpass', 'secret-pass', '--relay', '127.0.0.1:8766'],
      installer,
      { ...env, HOME: setupHome, WINMNG_FIXTURE_LOG: log },
    );
    assert.equal(result.status, 0, result.stderr);
    // Setup runs on the user's data directory, which defaults to ~/.winmng.
    const calls = readLog(log);
    const password = calls.find(argv => argv.includes('--setpass'));
    assert.ok(password, 'setup runs --setpass');
    assert.equal(password[password.indexOf('--setpass') + 1], 'secret-pass');
    const relay = calls.find(argv => argv.includes('--add-relay'));
    assert.ok(relay, 'setup runs --add-relay');
    assert.equal(relay[relay.indexOf('--add-relay') + 1], '127.0.0.1:8766');
    for (const call of [password, relay]) {
      assert.equal(call[call.indexOf('--root') + 1], setupData, 'setup uses the chosen data dir');
    }
  });
  await t.test('--path adds a guarded PATH block that --uninstall removes', () => {
    const pathPrefix = path.join(temporary, 'path-prefix');
    const pathHome = path.join(temporary, 'path-home');
    fs.mkdirSync(pathHome, { recursive: true });
    const profile = path.join(pathHome, '.profile');
    fs.writeFileSync(profile, '# existing profile\n');
    const run = options => spawnSync('sh', [installer, '--prefix', pathPrefix, ...options], {
      encoding: 'utf8',
      env: { ...env, HOME: pathHome, SHELL: '/bin/sh' },
      timeout: 15000,
    });
    assert.equal(run(['--yes', '--no-setup', '--path']).status, 0);
    const added = fs.readFileSync(profile, 'utf8');
    assert.match(added, />>> WinMNG installer >>>/);
    assert.ok(added.includes(path.join(pathPrefix, 'bin')), 'block names the prefix bin directory');
    // Running it again is idempotent, and the block is a guarded case statement
    // so the PATH is not duplicated.
    assert.equal(run(['--yes', '--no-setup', '--path']).status, 0);
    assert.equal(fs.readFileSync(profile, 'utf8'), added);
    assert.equal(run(['--uninstall', '--yes']).status, 0);
    const removed = fs.readFileSync(profile, 'utf8');
    assert.doesNotMatch(removed, /WinMNG installer/);
    assert.match(removed, /# existing profile/, 'the rest of the profile is kept');
  });
  await t.test('stops a running server before replacing it and restarts it', async () => {
    // Start the installed fixture and let the log confirm it is running.
    const log = path.join(temporary, 'running.log');
    const runningEnv = { ...env, WINMNG_FIXTURE_LOG: log };
    const running = spawn(destination, ['--wait'], { stdio: 'ignore', env: runningEnv });
    try {
      assert.ok(await waitForRunningProcess(log), 'fixture process started');
      const before = readLog(log).length;
      const result = install(['--yes', '--no-setup'], installer, runningEnv);
      assert.equal(result.status, 0, result.stderr);
      assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
      // The old server is stopped and a fresh one is started from the new binary.
      assert.ok(await waitForLogCount(log, before + 1), 'server restarted after replacement');
    } finally { running.kill(); }
  });
  await t.test('uninstall removes the binary but keeps data unless --purge', () => {
    // Use a separate prefix and data dir so the installed fixture stays for the
    // later preservation checks.
    const uninstallPrefix = path.join(temporary, 'uninstall-prefix');
    const uninstallHome = path.join(temporary, 'uninstall-home');
    const uninstallData = path.join(uninstallHome, '.winmng');
    fs.mkdirSync(uninstallData, { recursive: true });
    fs.writeFileSync(path.join(uninstallData, 'config.json'), '{"ownerData": true}');
    const run = options => spawnSync('sh', [installer, '--prefix', uninstallPrefix, ...options], {
      encoding: 'utf8',
      env: { ...env, HOME: uninstallHome },
      timeout: 15000,
    });
    const installed = run(['--yes', '--no-setup']);
    assert.equal(installed.status, 0, installed.stderr);
    const installedBinary = path.join(uninstallPrefix, 'bin/winmng');
    assert.ok(fs.existsSync(installedBinary));
    const keep = run(['--uninstall', '--yes']);
    assert.equal(keep.status, 0, keep.stderr);
    assert.ok(!fs.existsSync(installedBinary), 'binary removed');
    assert.equal(fs.readFileSync(path.join(uninstallData, 'config.json'), 'utf8'), '{"ownerData": true}');
    const purge = run(['--uninstall', '--purge', '--yes']);
    assert.equal(purge.status, 0, purge.stderr);
    assert.ok(!fs.existsSync(uninstallData), 'data removed with --purge');
  });
  await t.test('rejects the wrong operating system and architecture before writing', () => {
    const stubs = path.join(temporary, 'stubs');
    fs.mkdirSync(stubs);
    const uname = path.join(stubs, 'uname');
    const saved = fs.readFileSync(destination);
    fs.writeFileSync(uname, '#!/bin/sh\nprintf Darwin\n', { mode: 0o755 });
    let result = install(['--yes', '--no-setup'], installer, { ...env, PATH: `${stubs}:${env.PATH}` });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Linux only/);
    fs.writeFileSync(uname, `#!/bin/sh
case "$1" in -s) printf Linux ;; *) printf ${process.arch === 'x64' ? 'aarch64' : 'x86_64'} ;; esac
`);
    result = install(['--yes', '--no-setup'], installer, { ...env, PATH: `${stubs}:${env.PATH}` });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /this machine is/);
    assert.deepEqual(fs.readFileSync(destination), saved);
  });
  await t.test('rejects a damaged checksum while preserving the installed executable', () => {
    const archive = path.join(temporary, 'bad-checksum.sh');
    const content = fs.readFileSync(installer);
    const corrupted = Buffer.from(content);
    const offset = content.indexOf(Buffer.from("EXPECTED_SHA256='")) + "EXPECTED_SHA256='".length;
    corrupted[offset] = content[offset] === 48 ? 49 : 48;
    fs.writeFileSync(archive, corrupted);
    const result = install(['--yes', '--no-setup'], archive);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /checksum/);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
  });
  await t.test('rejects a truncated compressed payload', () => {
    const archive = path.join(temporary, 'truncated.sh');
    const content = fs.readFileSync(installer);
    fs.writeFileSync(archive, content.subarray(0, content.length - 100));
    const result = install(['--yes', '--no-setup'], archive);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /damaged|incomplete/);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
  });
  await t.test('rejects a payload that cannot execute on this host', () => {
    const badBinary = path.join(temporary, 'fails');
    const failSource = path.join(temporary, 'fails.c');
    fs.writeFileSync(failSource, 'int main(void) { return 42; }\n');
    const compiledFail = spawnSync(compiler, ['-static', '-Os', '-s', failSource, '-o', badBinary], { encoding: 'utf8' });
    assert.equal(compiledFail.status, 0, compiledFail.stderr);
    const archive = path.join(temporary, 'incompatible.sh');
    const result = packageBinary(badBinary, target, archive);
    assert.equal(result.status, 0, result.stderr);
    const failedInstall = install(['--yes', '--no-setup'], archive);
    assert.notEqual(failedInstall.status, 0);
    assert.match(failedInstall.stderr, /cannot run here/);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
  });
  await t.test('packaging rejects an architecture mismatch and dynamic libc', () => {
    const mismatch = packageBinary(binary, process.arch === 'x64' ? 'aarch64-unknown-linux-musl' : 'x86_64-unknown-linux-musl');
    assert.notEqual(mismatch.status, 0);
    assert.match(mismatch.stderr, /architecture/);
    const dynamicBinary = path.join(temporary, 'dynamic');
    const dynamic = spawnSync(compiler, [source, '-o', dynamicBinary], { encoding: 'utf8' });
    assert.equal(dynamic.status, 0, dynamic.stderr);
    const result = packageBinary(dynamicBinary);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /dynamic ELF interpreter|shared-library/);
  });
  await t.test('packaging rejects an existing output directory without leaving an archive inside it', () => {
    const output = path.join(temporary, 'output directory.sh');
    fs.mkdirSync(output);
    const result = packageBinary(binary, target, output);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Output must be a file/);
    assert.deepEqual(fs.readdirSync(output), []);
  });
});
