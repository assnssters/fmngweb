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

test('Linux installer packages and installs a single compatible executable', {
  skip: !supported || !compiler ? 'Requires Linux x64/ARM64 and a C compiler with static libc' : false,
}, async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'winmng-installer-test-'));
  t.after(() => fs.rmSync(temporary, { recursive: true, force: true }));
  const binary = path.join(temporary, "fixture ' \\ tên");
  const source = path.join(temporary, 'fixture.c');
  fs.writeFileSync(source, `#include <stdio.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
  if (argc > 1 && !strcmp(argv[1], "--wait")) { sleep(30); return 0; }
  puts("WinMNG installer runtime fixture");
  return 0;
}
`);
  const compiled = spawnSync(compiler, ['-static', '-Os', '-s', source, '-o', binary], { encoding: 'utf8' });
  assert.equal(compiled.status, 0, compiled.stderr);
  const target = process.arch === 'x64' ? 'x86_64-unknown-linux-musl' : 'aarch64-unknown-linux-musl';
  const installer = path.join(temporary, "bộ cài ' ; $.sh");
  const packageBinary = (input = binary, selectedTarget = target, output = installer) =>
    spawnSync('sh', [packager, input, selectedTarget, output], { encoding: 'utf8' });
  const packaged = packageBinary();
  assert.equal(packaged.status, 0, packaged.stderr);
  assert.ok(fs.statSync(installer).size < fs.statSync(binary).size, 'payload should be gzip compressed');
  const home = path.join(temporary, 'home');
  const data = path.join(home, '.winmng');
  fs.mkdirSync(data, { recursive: true });
  fs.writeFileSync(path.join(data, 'config.json'), '{"ownerData": true}');
  const prefix = path.join(temporary, "cài đặt ' ; $");
  const destination = path.join(prefix, 'bin/winmng');
  const env = { ...process.env, HOME: home, NO_COLOR: '1' };
  const install = (options = [], archive = installer, environment = env) =>
    spawnSync('sh', [archive, '--prefix', prefix, ...options], { encoding: 'utf8', env: environment, timeout: 10000 });

  await t.test('help describes options without requiring extraction', () => {
    const result = install(['--help']);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /--check/);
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
  await t.test('rejects noninteractive installation unless --yes is supplied', () => {
    const result = install();
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /requires --yes/);
    assert.ok(!fs.existsSync(destination));
  });
  await t.test('rejects a relative prefix', () => {
    const result = spawnSync('sh', [installer, '--prefix', 'relative', '--yes'], { encoding: 'utf8', env });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /absolute/);
  });
  await t.test('installs exact executable at a Unicode and special-character path without touching user data', () => {
    const result = install(['--yes']);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
    assert.equal(fs.statSync(destination).mode & 0o777, 0o755);
    assert.match(result.stdout, /Installed:/);
    assert.doesNotMatch(result.stdout, /\x1b/);
    assert.equal(fs.readFileSync(path.join(data, 'config.json'), 'utf8'), '{"ownerData": true}');
  });
  await t.test('atomically replaces an executable that is running', async () => {
    const process = spawn(destination, ['--wait'], { stdio: 'ignore' });
    try {
      await new Promise((resolve, reject) => { process.once('spawn', resolve); process.once('error', reject); });
      const result = install(['--yes']);
      assert.equal(result.status, 0, result.stderr);
      assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
    } finally { process.kill(); }
  });
  await t.test('rejects the wrong operating system and architecture before writing', () => {
    const stubs = path.join(temporary, 'stubs');
    fs.mkdirSync(stubs);
    const uname = path.join(stubs, 'uname');
    const saved = fs.readFileSync(destination);
    fs.writeFileSync(uname, '#!/bin/sh\nprintf Darwin\n', { mode: 0o755 });
    let result = install(['--yes'], installer, { ...env, PATH: `${stubs}:${env.PATH}` });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Linux only/);
    fs.writeFileSync(uname, `#!/bin/sh
case "$1" in -s) printf Linux ;; *) printf ${process.arch === 'x64' ? 'aarch64' : 'x86_64'} ;; esac
`);
    result = install(['--yes'], installer, { ...env, PATH: `${stubs}:${env.PATH}` });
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
    const result = install(['--yes'], archive);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /checksum/);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
  });
  await t.test('rejects a truncated compressed payload', () => {
    const archive = path.join(temporary, 'truncated.sh');
    const content = fs.readFileSync(installer);
    fs.writeFileSync(archive, content.subarray(0, content.length - 100));
    const result = install(['--yes'], archive);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /damaged|incomplete/);
    assert.deepEqual(fs.readFileSync(destination), fs.readFileSync(binary));
  });
  await t.test('rejects a payload that cannot execute on this host', () => {
    const badBinary = path.join(temporary, 'fails');
    fs.writeFileSync(source, 'int main(void) { return 42; }\n');
    const compiled = spawnSync(compiler, ['-static', '-Os', '-s', source, '-o', badBinary], { encoding: 'utf8' });
    assert.equal(compiled.status, 0, compiled.stderr);
    const archive = path.join(temporary, 'incompatible.sh');
    const result = packageBinary(badBinary, target, archive);
    assert.equal(result.status, 0, result.stderr);
    const failedInstall = install(['--yes'], archive);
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
