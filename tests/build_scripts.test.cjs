const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { test } = require('node:test');

const repository = path.resolve(__dirname, '..');
const candidates = [
  process.env.WINMNG_TEST_POWERSHELL,
  ...(process.platform === 'win32' ? ['powershell.exe', 'pwsh.exe'] : ['pwsh']),
].filter(Boolean);
const powershell = candidates.find(executable => spawnSync(executable, ['-NoProfile', '-Command', 'exit 0']).status === 0);
const temporaryParent = fs.existsSync('/tmp/opencode') ? '/tmp/opencode' : os.tmpdir();

// Load function definitions without running rustup, downloading tools or building Cargo.
const loadFunctions = `
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Get-Location) 'build-windows.ps1'), [ref]$null, [ref]$errors)
if ($errors) { throw ($errors | Out-String) }
foreach ($statement in $ast.EndBlock.Statements) {
    if ($statement -is [System.Management.Automation.Language.FunctionDefinitionAst]) {
        . ([scriptblock]::Create($statement.Extent.Text))
    }
}
`;

function runPowerShell(script, environment = {}) {
  const result = spawnSync(powershell, ['-NoProfile', '-Command', loadFunctions + script], {
    cwd: repository, encoding: 'utf8', timeout: 30000, env: { ...process.env, ...environment },
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
}

test('portable build tool downloads reject damaged/incomplete archives and reuse complete verified caches', { skip: !powershell }, t => {
  const temporary = fs.mkdtempSync(path.join(temporaryParent, 'winmng-build-tools-test-'));
  t.after(() => fs.rmSync(temporary, { recursive: true, force: true }));
  runPowerShell(`
$env:LOCALAPPDATA = $env:WINMNG_BUILD_TEST_ROOT
Add-Type -AssemblyName System.IO.Compression.FileSystem
$source = Join-Path $env:LOCALAPPDATA "source with spaces ' tiếng Việt"
$bin = Join-Path $source 'package/bin'
New-Item -ItemType Directory -Path $bin -Force | Out-Null
[IO.File]::WriteAllText((Join-Path $bin 'tool.exe'), 'verified executable')
$script:payload = Join-Path $env:LOCALAPPDATA 'payload.zip'
[IO.Compression.ZipFile]::CreateFromDirectory($source, $script:payload)
function FileHash($File) {
    $sha = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($File)
    try { [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
    finally { $stream.Dispose(); $sha.Dispose() }
}
$script:downloads = 0
function Invoke-WebRequest {
    param([switch]$UseBasicParsing, [string]$Uri, [string]$OutFile)
    $script:downloads++
    Copy-Item -LiteralPath $script:payload -Destination $OutFile
}
function Reject($Action, $Pattern) {
    $rejected = $false
    try { & $Action | Out-Null }
    catch { if ($_.Exception.Message -notmatch $Pattern) { throw }; $rejected = $true }
    if (-not $rejected) { throw 'Invalid archive was accepted' }
}
$hash = FileHash $script:payload
$options = @{ Name = 'fixture'; Url = 'https://example.invalid/tool.zip'; ExpectedHash = $hash; DirectoryName = 'fixture'; ArchiveRoot = 'package'; RequiredFiles = @('bin/tool.exe') }
$installed = Get-PortableArchive @options
if ((Get-PortableArchive @options) -ne $installed -or $script:downloads -ne 1) { throw 'Verified cache was downloaded again' }
Remove-Item -LiteralPath (Join-Path $installed 'bin/tool.exe')
$null = Get-PortableArchive @options
if ($script:downloads -ne 2) { throw 'Incomplete cache was reused' }
$options.ExpectedHash = '0' * 64
Reject { Get-PortableArchive @options } 'checksum does not match'
if ([IO.File]::ReadAllText((Join-Path $installed 'bin/tool.exe')) -ne 'verified executable') { throw 'Checksum failure replaced existing cache' }

# An authentic ZIP that lacks an executable must also preserve the old cache.
$script:payload = Join-Path $env:LOCALAPPDATA 'incomplete.zip'
Remove-Item -LiteralPath (Join-Path $bin 'tool.exe')
[IO.File]::WriteAllText((Join-Path $bin 'other.txt'), 'incomplete')
[IO.Compression.ZipFile]::CreateFromDirectory($source, $script:payload)
$options.ExpectedHash = FileHash $script:payload
Reject { Get-PortableArchive @options } 'archive is incomplete'
if ((Get-Content -LiteralPath (Join-Path $installed '.winmng-archive-sha256') -Raw).Trim() -ne $hash) { throw 'Invalid archive replaced cache marker' }
if ([IO.File]::ReadAllText((Join-Path $installed 'bin/tool.exe')) -ne 'verified executable') { throw 'Incomplete archive replaced existing cache' }
$cacheRoot = Split-Path $installed
if (@(Get-ChildItem -LiteralPath $cacheRoot -Filter '.download-*' -Force).Count -ne 0) { throw 'Download staging was left behind' }

# Ninja's upstream ZIP has no containing directory.
$rootlessSource = Join-Path $env:LOCALAPPDATA 'rootless'
New-Item -ItemType Directory -Path $rootlessSource | Out-Null
[IO.File]::WriteAllText((Join-Path $rootlessSource 'ninja.exe'), 'rootless executable')
$script:payload = Join-Path $env:LOCALAPPDATA 'rootless.zip'
[IO.Compression.ZipFile]::CreateFromDirectory($rootlessSource, $script:payload)
$rootless = Get-PortableArchive -Name 'rootless' -Url 'https://example.invalid/ninja.zip' -ExpectedHash (FileHash $script:payload) -DirectoryName 'rootless-cache' -RequiredFiles @('ninja.exe')
if ([IO.File]::ReadAllText((Join-Path $rootless 'ninja.exe')) -ne 'rootless executable') { throw 'Rootless archive failed' }
`, { WINMNG_BUILD_TEST_ROOT: temporary });
});

test('Windows bootstrap provides CMake/NASM/Ninja on restricted PATH and only needs NASM for x64', { skip: !powershell }, () => {
  runPowerShell(`
$script:downloads = @()
$script:available = @()
function Get-Command {
    param([string]$Name, [string]$ErrorAction)
    if ($script:available -contains $Name) { return @{ Name = $Name; Source = $Name } }
}
function Get-PortableArchive {
    param([string]$Name, [string]$Url, [string]$ExpectedHash, [string]$DirectoryName, [string]$ArchiveRoot, [string[]]$RequiredFiles)
    if ($ExpectedHash -notmatch '^[0-9a-f]{64}$' -or $Url -notlike 'https://*') { throw 'Missing pinned HTTPS download' }
    $script:downloads += @{ Name = $Name; Url = $Url }
    return (Join-Path ([IO.Path]::GetTempPath()) $DirectoryName)
}
$env:PROCESSOR_ARCHITECTURE = 'AMD64'
$env:PROCESSOR_ARCHITEW6432 = ''
$Target = 'x86_64-pc-windows-gnu'
Initialize-NativeBuildTools
if (($script:downloads.Name -join ',') -ne 'CMake 3.31.8,NASM 2.16.03,Ninja 1.13.1') { throw 'GNU build needs all three tools' }
if ($env:CMAKE_GENERATOR_x86_64_pc_windows_gnu -ne 'Ninja') { throw 'GNU CMake needs a portable build generator' }
$script:downloads = @()
$Target = 'x86_64-pc-windows-msvc'
Initialize-NativeBuildTools
if (($script:downloads.Name -join ',') -ne 'CMake 3.31.8,NASM 2.16.03') { throw 'MSVC x64 bootstrap is incorrect' }
$script:downloads = @()
$env:PROCESSOR_ARCHITECTURE = 'ARM64'
$Target = 'aarch64-pc-windows-msvc'
$script:available = @('clang-cl')
$env:CC_aarch64_pc_windows_msvc = ''
Initialize-NativeBuildTools
if (($script:downloads.Name -join ',') -ne 'CMake 3.31.8,Ninja 1.13.1' -or $script:downloads[0].Url -notlike '*windows-arm64.zip' -or $script:downloads[1].Url -notlike '*ninja-winarm64.zip') { throw 'ARM64 should need native CMake/Ninja and no NASM' }
if ($env:CC_aarch64_pc_windows_msvc -ne 'clang-cl' -or $env:CMAKE_GENERATOR_aarch64_pc_windows_msvc -ne 'Ninja') { throw 'ARM64 SIMD needs clang-cl with Ninja' }
$script:available = @()
$rejected = $false
try { Initialize-NativeBuildTools } catch { if ($_.Exception.Message -notmatch 'requires LLVM clang-cl') { throw }; $rejected = $true }
if (-not $rejected) { throw 'ARM64 accepted a missing NEON compiler' }
$script:downloads = @()
$script:available = @('cmake', 'nasm', 'ninja')
$Target = 'x86_64-pc-windows-gnu'
Initialize-NativeBuildTools
if ($script:downloads.Count -ne 0) { throw 'Existing build tools were downloaded again' }
`);
});

test('Unix builder fails before Cargo when CMake or x86 NASM is absent, while ARM64 needs no NASM', {
  skip: process.platform === 'win32',
}, t => {
  const temporary = fs.mkdtempSync(path.join(temporaryParent, 'winmng-build-script-test-'));
  t.after(() => fs.rmSync(temporary, { recursive: true, force: true }));
  const script = path.join(temporary, 'build.sh');
  fs.copyFileSync(path.join(repository, 'build.sh'), script);
  const bin = path.join(temporary, 'bin');
  fs.mkdirSync(bin);
  for (const command of ['dirname', 'sed', 'mkdir', 'mktemp', 'cp', 'chmod', 'mv', 'rm']) {
    const resolved = spawnSync('/bin/sh', ['-c', 'command -v "$1"', 'sh', command], { encoding: 'utf8' });
    assert.equal(resolved.status, 0, resolved.stderr);
    fs.symlinkSync(resolved.stdout.trim(), path.join(bin, command));
  }
  const writeTool = (name, source = 'exit 0') => fs.writeFileSync(path.join(bin, name), '#!/bin/bash\n' + source + '\n', { mode: 0o755 });
  writeTool('rustc');
  writeTool('cargo', `
printf 'called' > cargo-called
while (( $# )); do
  case "$1" in --target) selected_target=$2; shift ;; --target-dir) selected_dir=$2; shift ;; esac
  shift
done
mkdir -p "$selected_dir/$selected_target/release"
printf 'binary fixture' > "$selected_dir/$selected_target/release/winmng"
`);
  const run = target => spawnSync('/bin/bash', [script, target], {
    encoding: 'utf8', env: { ...process.env, PATH: bin, CARGO_TARGET_DIR: path.join(temporary, 'target') },
  });
  let result = run('x86_64-unknown-linux-musl');
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /Missing cmake/);
  assert.ok(!fs.existsSync(path.join(temporary, 'cargo-called')));
  writeTool('cmake');
  result = run('x86_64-unknown-linux-musl');
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /Missing nasm/);
  assert.ok(!fs.existsSync(path.join(temporary, 'cargo-called')));
  result = run('aarch64-unknown-linux-musl');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.equal(fs.readFileSync(path.join(temporary, 'winmng'), 'utf8'), 'binary fixture');
  writeTool('nasm');
  result = run('x86_64-unknown-linux-musl');
  assert.equal(result.status, 0, result.stdout + result.stderr);
});
