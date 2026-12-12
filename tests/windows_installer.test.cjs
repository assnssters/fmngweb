const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const cp = require('node:child_process');
const { test } = require('node:test');
const root = path.resolve(__dirname, '..');
const read = name => fs.readFileSync(path.join(root, 'installer/windows', name), 'utf8');
const candidates = process.platform === 'win32' ? ['pwsh.exe', 'powershell.exe'] : ['pwsh', '/tmp/fmngweb-pwsh/pwsh'];
const powershell = candidates.find(exe => cp.spawnSync(exe, ['-NoProfile', '-Command', 'exit 0']).status === 0);

test('installer PowerShell and XML parse without errors', { skip: !powershell }, () => {
  const script = [
    "$ErrorActionPreference = 'Stop'",
    'foreach ($file in (Get-ChildItem installer/windows/*.ps1)) {',
    '  $errors = $null',
    '  $null = [System.Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$null, [ref]$errors)',
    '  if ($errors) { throw ($errors | Out-String) }',
    '}',
    'foreach ($file in (Get-ChildItem installer/windows/*.wxs)) {',
    '  $xml = New-Object System.Xml.XmlDocument',
    '  $xml.Load($file.FullName)',
    "  if ($xml.DocumentElement.LocalName -ne 'Wix') { throw 'Missing WiX root' }",
    '}',
  ].join('\n');
  const result = cp.spawnSync(powershell, ['-NoProfile', '-Command', script], { cwd: root, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stdout + result.stderr);
});

test('MSI uses native service and PATH tables, explicit protected persistent service data', () => {
  const source = read('Product.wxs');
  assert.match(source, /Scope="perMachine"/);
  assert.match(source, /<Launch Condition="Privileged"/);
  assert.match(source, /<ServiceInstall[\s\S]*?Name="WinMNG"[\s\S]*?Start="auto" Account="LocalSystem"/);
  assert.match(source, /Arguments="--windows-service --root &quot;\[DATADIR\]\.&quot;"/);
  assert.match(source, /<ServiceControl[^>]*Start="install" Stop="both" Remove="uninstall" Wait="yes"/);
  assert.match(source, /<Environment[^>]*Name="PATH"[^>]*Part="last" System="yes"/);
  assert.match(source, /Sddl="D:P\(A;OICI;FA;;;SY\)\(A;OICI;FA;;;BA\)"/);
  assert.match(source, /Id="PrivateServiceData"[^>]*Permanent="yes"/);
  assert.doesNotMatch(source, /<RemoveFile|<RemoveFolder|<CustomAction[^>]*(ExeCommand|Script|DllEntry)/);
});

test('repair restores install/data roots and option choices without overriding explicit CLI values', () => {
  const source = read('Product.wxs');
  for (const property of ['INSTALLFOLDER', 'DATADIR', 'INSTALLSERVICE', 'ADDTOPATH']) {
    assert.match(source, new RegExp('<Property Id="' + property + '" Secure="yes"'));
    assert.match(source, new RegExp('<SetProperty Id="' + property + '"[^>]*Condition="NOT ' + property));
  }
  assert.match(source, /Condition="INSTALLSERVICE = &quot;1&quot;"/);
  assert.match(source, /Condition="INSTALLSERVICE &lt;&gt; &quot;1&quot;"/);
  assert.match(source, /Condition="ADDTOPATH = &quot;1&quot;"/);
  assert.match(source, /AllowSameVersionUpgrades="yes"/);
  const ui = read('UI.wxs');
  assert.match(ui, /Type="PathEdit"[^>]*Property="INSTALLFOLDER"/);
  assert.match(ui, /Type="CheckBox"[^>]*Property="ADDTOPATH" CheckBoxValue="1"/);
  assert.match(ui, /Type="CheckBox"[^>]*Property="INSTALLSERVICE" CheckBoxValue="1"/);
  assert.match(ui, /Property="ADDTOPATH" Value="0" Condition="NOT ADDTOPATH"/);
  assert.match(ui, /Property="INSTALLSERVICE" Value="0" Condition="NOT INSTALLSERVICE"/);
});

test('MSI builder is pinned, checks PE architecture and publishes only MSI', () => {
  const source = read('build.ps1');
  assert.match(source, /\$wixVersion = '5\.0\.2'/);
  assert.match(source, /0xAA64/);
  assert.match(source, /0x8664/);
  assert.match(source, /ReadUInt16\(\) -ne \$expected/);
  assert.match(source, /'-pdbtype', 'none'/);
  assert.match(source, /Move-Item -LiteralPath \(Join-Path \$stage 'winmng\.msi'\)/);
  assert.match(read('package.ps1'), /'\.\.\\\.\.'/);
  assert.match(read('package.ps1'), /target\\\$Target\\release\\winmng\.exe/);
  assert.match(read('package.ps1'), /version\\s\*/);
  assert.match(read('install-service.ps1'), /\$serviceBinaryPath = .*--windows-service/);
  for (const name of ['build.ps1', 'package.ps1', 'README.md', 'Product.wxs', 'UI.wxs']) {
    assert.doesNotMatch(read(name), /[\x00-\x08\x0b-\x1f\x7f-\x9f]/, name + ' contains corrupted control characters');
  }
});
