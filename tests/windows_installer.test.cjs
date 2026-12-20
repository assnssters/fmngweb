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
    'foreach ($file in (Get-ChildItem installer/windows/*.ps1, installer/windows*_smoke.ps1)) {',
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
  const dataComponent = source.match(/<Component Id="PrivateServiceData"[^>]*>[\s\S]*?<\/Component>/)?.[0];
  assert.ok(dataComponent, 'service data ACL component is present');
  assert.doesNotMatch(dataComponent, /Permanent="yes"/);
  assert.match(dataComponent, /<RegistryValue[^>]*Name="DataAclComponent"[^>]*KeyPath="yes"/);
  assert.match(dataComponent, /<CreateFolder><PermissionEx/);
  assert.doesNotMatch(dataComponent, /<File\b|<RemoveFile\b|<RemoveFolder\b/);
  // ExeCommand custom actions are the supported way to run the installed binary;
  // script and DLL custom actions remain forbidden.
  assert.doesNotMatch(source, /<RemoveFile|<RemoveFolder|<CustomAction[^>]*(Script|DllEntry)/);
});

test('repair restores installed roots and choices while fresh installs accept explicit CLI values', () => {
  const source = read('Product.wxs');
  for (const property of ['INSTALLFOLDER', 'DATADIR', 'INSTALLSERVICE', 'ADDTOPATH']) {
    assert.match(source, new RegExp('<Property Id="' + property + '" Secure="yes"'));
  }
  for (const property of ['INSTALLSERVICE', 'ADDTOPATH']) {
    assert.match(source, new RegExp('<SetProperty Id="' + property + '"[^>]*Condition="NOT ' + property));
  }
  assert.match(source, /Condition="INSTALLSERVICE = &quot;1&quot;"/);
  assert.match(source, /Condition="INSTALLSERVICE &lt;&gt; &quot;1&quot;"/);
  assert.match(source, /Condition="ADDTOPATH = &quot;1&quot;"/);
  assert.match(source, /AllowSameVersionUpgrades="yes"/);
  const ui = read('UI.wxs');
  assert.match(ui, /Type="PathEdit"[^>]*Property="INSTALLFOLDER"/);
});

test('elevated execution retains searched installation state after the full UI sequence', { skip: !powershell }, () => {
  // AppSearch runs only once for a full-UI installation. Its previous-state
  // properties must cross to the elevated execute session alongside the user's
  // choices, where restoration and maintenance guards still reference them.
  const script = [
    "$ErrorActionPreference = 'Stop'",
    "[xml]$xml = Get-Content -LiteralPath installer/windows/Product.wxs -Raw",
    "$ns = New-Object System.Xml.XmlNamespaceManager($xml.NameTable)",
    "$ns.AddNamespace('w', 'http://wixtoolset.org/schemas/v4/wxs')",
    "@($xml.SelectNodes('//w:Property[w:RegistrySearch]', $ns) | ForEach-Object { @{ Id = $_.Id; Secure = $_.Secure } }) | ConvertTo-Json -Compress",
  ].join('\n');
  const parsed = cp.spawnSync(powershell, ['-NoProfile', '-Command', script], { cwd: root, encoding: 'utf8' });
  assert.equal(parsed.status, 0, parsed.stdout + parsed.stderr);
  const searches = JSON.parse(parsed.stdout);
  assert.deepEqual(searches.map(property => property.Id).sort(), [
    'OTHERARCHINSTALLFOLDER', 'PREVIOUSDATADIR', 'PREVIOUSINSTALLFOLDER', 'PREVIOUSPATH',
    'PREVIOUSRELAYMODE', 'PREVIOUSRELAYURL', 'PREVIOUSSERVICE',
  ]);
  for (const property of searches) {
    assert.match(property.Id, /^[A-Z][A-Z0-9_]*$/, 'searched state must use a public MSI property');
    assert.equal(property.Secure, 'yes', property.Id + ' must survive elevated UI-to-execute transfer');
  }
});

test('maintenance rejects changed choices in UI and quiet execution before component costing', { skip: !powershell }, () => {
  const script = [
    "$ErrorActionPreference = 'Stop'",
    "[xml]$xml = Get-Content -LiteralPath installer/windows/Product.wxs -Raw",
    "$ns = New-Object System.Xml.XmlNamespaceManager($xml.NameTable)",
    "$ns.AddNamespace('w', 'http://wixtoolset.org/schemas/v4/wxs')",
    "function Attributes($nodes) { @($nodes | ForEach-Object { $entry = @{}; foreach ($attribute in $_.Attributes) { $entry[$attribute.Name] = $attribute.Value }; $entry }) }",
    `@{
      Guard = (Attributes ($xml.SelectNodes('//w:CustomAction[@Id="RejectMaintenanceChoiceChange"]', $ns)))
      UI = (Attributes ($xml.SelectNodes('//w:InstallUISequence/w:Custom[@Action="RejectMaintenanceChoiceChange"]', $ns)))
      Execute = (Attributes ($xml.SelectNodes('//w:InstallExecuteSequence/w:Custom[@Action="RejectMaintenanceChoiceChange"]', $ns)))
      Defaults = (Attributes ($xml.SelectNodes('//w:SetProperty', $ns)))
    } | ConvertTo-Json -Depth 6 -Compress`,
  ].join('\n');
  const parsed = cp.spawnSync(powershell, ['-NoProfile', '-Command', script], { cwd: root, encoding: 'utf8' });
  assert.equal(parsed.status, 0, parsed.stdout + parsed.stderr);
  const authored = JSON.parse(parsed.stdout);
  for (const [property, previous, actionId] of [
    ['INSTALLFOLDER', 'PREVIOUSINSTALLFOLDER', 'SetINSTALLFOLDER'],
    ['DATADIR', 'PREVIOUSDATADIR', 'RestoreDataDirectory'],
  ]) {
    const restore = authored.Defaults.find(action => (action.Action || 'Set' + action.Id) === actionId);
    assert.ok(restore, property + ' restore action exists');
    assert.equal(restore.Value, '[' + previous + ']');
    assert.equal(restore.Condition, previous + ' AND (Installed OR NOT ' + property + ')');
    assert.equal(restore.Sequence, 'first');
  }
  const list = value => Array.isArray(value) ? value : [value];
  const guards = list(authored.Guard);
  assert.equal(guards.length, 1);
  assert.match(guards[0].Error, /Repair keeps the installed PATH and service choices/);
  assert.equal(guards[0].ExeCommand, undefined);
  assert.equal(guards[0].DllEntry, undefined);
  for (const sequence of [list(authored.UI), list(authored.Execute)]) {
    assert.equal(sequence.length, 1);
    assert.equal(sequence[0].After, 'DefaultPathChoiceZero');
    assert.equal(sequence[0].Condition, 'Installed AND NOT (REMOVE ~= "ALL") AND (ADDTOPATH <> PREVIOUSPATH OR INSTALLSERVICE <> PREVIOUSSERVICE)');
  }
  // Following only before-costing anchors ensures saved/default values exist
  // when both UI and quiet repair evaluate the guard.
  const actions = new Map(authored.Defaults.map(action => [action.Action || 'Set' + action.Id, action]));
  let action = 'DefaultPathChoiceZero';
  const visited = new Set();
  while (action !== 'AppSearch') {
    assert.ok(!visited.has(action), 'property initialization has no cycle');
    visited.add(action);
    const initializer = actions.get(action);
    assert.ok(initializer, action + ' is initialized before costing');
    assert.equal(initializer.Sequence, 'first');
    action = initializer.After;
  }
  // A saved 0 must be restored, not replaced by the default 1.
  const zero = actions.get('DefaultPathChoiceZero');
  assert.equal(zero.Value, '0');
  assert.equal(zero.Condition, 'NOT ADDTOPATH AND PREVIOUSPATH');
  assert.doesNotMatch(read('Product.wxs'), /Transitive="yes"/);
});

test('authored MSI checkboxes display and submit default, restored and changed choices', { skip: !powershell }, () => {
  // Exercise the authored properties/events using MSI presence semantics: even
  // the string 0 is a checked checkbox. This is an authoring regression check,
  // not a substitute for opening the MSI on native Windows.
  const script = [
    "$ErrorActionPreference = 'Stop'",
    "[xml]$xml = Get-Content -LiteralPath installer/windows/UI.wxs -Raw",
    "$ns = New-Object System.Xml.XmlNamespaceManager($xml.NameTable)",
    "$ns.AddNamespace('w', 'http://wixtoolset.org/schemas/v4/wxs')",
    "function Attributes($nodes) { @($nodes | ForEach-Object { $entry = @{}; foreach ($attribute in $_.Attributes) { $entry[$attribute.Name] = $attribute.Value }; $entry }) }",
    `@{
      CheckBoxes = (Attributes ($xml.SelectNodes('//w:Control[@Type="CheckBox"]', $ns)))
      Initializers = (Attributes ($xml.SelectNodes('//w:SetProperty', $ns)))
      Shows = (Attributes ($xml.SelectNodes('//w:Show', $ns)))
      Events = (Attributes ($xml.SelectNodes('//w:Control[@Id="Install"]/w:Publish', $ns)))
    } | ConvertTo-Json -Depth 6 -Compress`,
  ].join('\n');
  const parsed = cp.spawnSync(powershell, ['-NoProfile', '-Command', script], { cwd: root, encoding: 'utf8' });
  assert.equal(parsed.status, 0, parsed.stdout + parsed.stderr);
  const authored = JSON.parse(parsed.stdout);
  const condition = (expression, properties) => {
    if (!expression) return true;
    const equals = expression.match(/^(\w+) = "([^"]*)"$/);
    if (equals) return (properties[equals[1]] || '') === equals[2];
    const absent = expression.match(/^NOT (\w+)$/);
    if (absent) return !properties[absent[1]];
    if (/^\w+$/.test(expression)) return !!properties[expression];
    const conjunction = expression.match(/^(\w+) AND (NOT )?(\w+)$/);
    if (conjunction) {
      const left = !!properties[conjunction[1]];
      const right = !!properties[conjunction[3]];
      return left && (conjunction[2] ? !right : right);
    }
    throw new Error('Unsupported authored MSI condition: ' + expression);
  };
  const options = [['ADDTOPATH', 'PathOption'], ['INSTALLSERVICE', 'ServiceOption']];
  for (const initialPath of ['0', '1']) for (const initialService of ['0', '1']) {
    const initial = { ADDTOPATH: initialPath, INSTALLSERVICE: initialService };
    let after = 'CostFinalize';
    const initializers = [...authored.Initializers];
    while (initializers.length) {
      const index = initializers.findIndex(action => action.After === after);
      assert.notEqual(index, -1, 'UI initialization must be ordered after CostFinalize');
      const [action] = initializers.splice(index, 1);
      assert.equal(action.Sequence, 'ui');
      if (condition(action.Condition, initial)) initial[action.Id] = action.Value;
      after = action.Action || 'Set' + action.Id;
    }
    assert.equal(authored.Shows.find(show => show.Dialog === 'WinMNGInstallDlg').After, after);
    for (const [executionProperty, controlId] of options) {
      const control = authored.CheckBoxes.find(checkbox => checkbox.Id === controlId);
      assert.ok(control, controlId);
      assert.notEqual(control.Property, executionProperty, 'persisted 0 must not directly drive a checkbox');
      assert.equal(!!initial[control.Property], initial[executionProperty] === '1', controlId + ' initial state');
    }
    // Accept unchanged settings, then independently toggle either or both.
    for (const togglePath of [false, true]) for (const toggleService of [false, true]) {
      const properties = { ...initial };
      for (const [[, controlId], toggle] of [[options[0], togglePath], [options[1], toggleService]]) {
        const control = authored.CheckBoxes.find(checkbox => checkbox.Id === controlId);
        if (toggle) {
          if (properties[control.Property]) delete properties[control.Property];
          else properties[control.Property] = control.CheckBoxValue;
        }
      }
      let returned = false;
      for (const event of [...authored.Events].sort((left, right) => Number(left.Order) - Number(right.Order))) {
        if (!condition(event.Condition, properties)) continue;
        assert.equal(returned, false, 'choices must be submitted before closing the dialog');
        if (event.Property) properties[event.Property] = event.Value;
        if (event.Event === 'EndDialog') returned = true;
      }
      assert.ok(returned);
      assert.equal(properties.ADDTOPATH, togglePath ? (initialPath === '1' ? '0' : '1') : initialPath);
      assert.equal(properties.INSTALLSERVICE, toggleService ? (initialService === '1' ? '0' : '1') : initialService);
    }
  }
});

test('UI exposes password, relay mode, version display and a maintenance dialog', () => {
  const ui = read('UI.wxs');
  // A PasswordEdit control may be written as its own type or as an Edit with
  // Password="yes"; both mask the value and bind it to WINMNG_PASSWORD.
  assert.match(ui, /<Control[^>]*Type="PasswordEdit"[^>]*Property="WINMNG_PASSWORD"|<Control[^>]*Type="Edit"[^>]*Property="WINMNG_PASSWORD"[^>]*Password="yes"/);
  assert.match(ui, /<Control[^>]*Type="Edit"[^>]*Property="WINMNG_RELAY"/);
  assert.match(ui, /<Control[^>]*Type="RadioButtonGroup"[^>]*Property="WINMNG_RELAY_MODE"/);
  for (const mode of ['add', 'remove']) {
    assert.match(ui, new RegExp('<RadioButton Value="' + mode + '"'));
  }
  assert.match(ui, /Property="WINMNG_RELAY_MODE" Value="none"/);
  assert.match(ui, /\$\(var\.Version\)/, 'UI shows the package version');
  assert.match(ui, /\[ProductVersion\]/, 'maintenance dialog shows the installed version');
  const maintenance = ui.match(/<Dialog Id="WinMNGMaintenanceDlg"[\s\S]*?<\/Dialog>/)?.[0];
  assert.ok(maintenance, 'maintenance dialog is present');
  assert.match(maintenance, /<Control Id="Repair"[^>]*Type="PushButton"/);
  assert.match(maintenance, /<Control Id="Remove"[^>]*Type="PushButton"/);
  assert.match(maintenance, /REINSTALL" Value="ALL"/);
  assert.match(maintenance, /Property="REMOVE" Value="ALL"/);
  assert.match(ui, /<Show Dialog="WinMNGMaintenanceDlg"[^>]*Condition="Installed/);
});

test('MSI runs the installed executable for password and relay changes without script actions', () => {
  const source = read('Product.wxs');
  // User-supplied secrets and choices cross to the execute sequence securely.
  for (const property of ['WINMNG_PASSWORD', 'WINMNG_RELAY', 'WINMNG_RELAY_MODE']) {
    assert.match(source, new RegExp('<Property Id="' + property + '"[^>]*Secure="yes"'));
  }
  // Persisted relay state lives beside the other install choices.
  for (const name of ['RelayUrl', 'RelayMode']) {
    assert.match(source, new RegExp('<RegistryValue Name="' + name + '"[^>]*Value="\\['), name + ' is persisted');
  }
  assert.match(source, /<RegistryValue Name="RelayUrl"[^>]*Value="\[WINMNG_RELAY\]"/);
  assert.match(source, /<RegistryValue Name="RelayMode"[^>]*Value="\[WINMNG_RELAY_MODE\]"/);
  assert.match(source, /Key="Software\\WinMNG\\\$\(var\.Architecture\)"/);

  const actions = [...source.matchAll(/<CustomAction\b[^>]*\/?>/g)].map(match => match[0]);
  const byId = id => {
    const action = actions.find(candidate => new RegExp('Id="' + id + '"').test(candidate));
    assert.ok(action, id + ' custom action exists');
    return action;
  };
  for (const id of ['SetPassword', 'AddRelay', 'RemoveRelay', 'RemoveRelayOnUninstall']) {
    const action = byId(id);
    assert.match(action, /ExeCommand=/, id + ' runs the installed executable');
    assert.match(action, /Execute="deferred"/, id + ' is deferred');
    assert.match(action, /Impersonate="no"/, id + ' runs without impersonation');
    assert.match(action, /FileRef="ServiceExe"|Directory="INSTALLFOLDER"|BinaryRef|<FileRef/, id + ' targets the installed winmng.exe');
  }
  assert.match(byId('SetPassword'), /--setpass/);
  assert.match(byId('AddRelay'), /--add-relay/);
  assert.match(byId('RemoveRelay'), /--remove-relay/);
  assert.match(byId('RemoveRelayOnUninstall'), /--remove-relay/);
  // Password is at least 8 characters, matching the service setup. Accept any
  // authored guard (a condition or an error custom action) that names the
  // property and the minimum length.
  const passwordGuards = [...`${source}\n${read('UI.wxs')}`.matchAll(/<[^>]*WINMNG_PASSWORD[^>]*>/g)]
    .map(match => match[0])
    .filter(element => /Error=|WINMNG_PASSWORD &lt;/.test(element));
  assert.ok(passwordGuards.length, 'password length guard is authored');
  // MSI compares strings, so "shorter than 8 characters" is authored either as
  // an explicit 8 or as the sort key "7 chars~" (greater than any 7-char value).
  for (const guard of passwordGuards) {
    assert.match(guard, /WINMNG_PASSWORD &lt; &quot;(7 chars~|8)&quot;|\b8\b/, 'password guard enforces the 8 character minimum');
  }
  // Guard in both UI and execute sequences so a quiet install is covered too.
  assert.match(source, /<InstallUISequence>[\s\S]*?RejectShortPassword[\s\S]*?<\/InstallUISequence>/);
  assert.match(source, /<InstallExecuteSequence>[\s\S]*?RejectShortPassword[\s\S]*?<\/InstallExecuteSequence>/);
  // The uninstall relay removal runs only for a full uninstall.
  const execute = source.match(/<InstallExecuteSequence>[\s\S]*?<\/InstallExecuteSequence>/)?.[0] || '';
  assert.match(execute, /<Custom Action="RemoveRelayOnUninstall"[^>]*Condition="REMOVE ~= &quot;ALL&quot;|REMOVE="ALL"/);
  assert.doesNotMatch(source, /<CustomAction[^>]*(Script=|DllEntry=|ScriptSink)/);
  assert.doesNotMatch(source, /<RemoveFile\b|<RemoveFolder\b/);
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
    // A Windows checkout may use CRLF line endings; only other control
    // characters indicate an encoding-corrupted blob.
    const text = read(name).replace(/\r\n/g, '\n');
    assert.doesNotMatch(text, /[\x00-\x08\x0b-\x1f\x7f-\x9f]/, name + ' contains corrupted control characters');
    assert.doesNotMatch(text.replace(/\n/g, ''), /\r/, name + ' contains stray carriage returns');
  }
});

test('builder rejects mismatched PE, invalid versions and existing outputs before invoking tools', { skip: !powershell }, () => {
  const script = "$ErrorActionPreference = 'Stop'\n$env:OS = 'Windows_NT'\n$script:dotnetCalls = 0\nfunction global:dotnet { $script:dotnetCalls++; throw 'dotnet should not be reached during validation' }\n$builder = (Resolve-Path installer/windows/build.ps1).Path\n$folder = Join-Path ([IO.Path]::GetTempPath()) ('winmng-PE-' + [guid]::NewGuid().ToString('N'))\nNew-Item -ItemType Directory -Path $folder | Out-Null\n$fixture = Join-Path $folder 'winmng.exe'\n$output = Join-Path $folder 'test.msi'\n$bytes = New-Object byte[] 128\n[BitConverter]::GetBytes([uint16]0x5A4D).CopyTo($bytes, 0)\n[BitConverter]::GetBytes([uint32]64).CopyTo($bytes, 0x3c)\n[BitConverter]::GetBytes([uint32]0x4550).CopyTo($bytes, 64)\nfunction Reject($Architecture, $Version, $Expected) {\n    try { & $builder -Binary $fixture -Architecture $Architecture -Version $Version -Output $output; throw 'did not reject' }\n    catch { if ($_.Exception.Message -notmatch $Expected) { throw } }\n}\ntry {\n    foreach ($machine in @([uint16]0x8664, [uint16]0xAA64)) {\n        [BitConverter]::GetBytes($machine).CopyTo($bytes, 68)\n        [IO.File]::WriteAllBytes($fixture, $bytes)\n        $arch = if ($machine -eq 0x8664) { 'x64' } else { 'arm64' }\n        Reject $(if ($arch -eq 'x64') { 'arm64' } else { 'x64' }) '2.0.0' 'does not match'\n        [IO.File]::WriteAllText($output, 'keep-existing-output')\n        Reject $arch '2.0.0' 'already exists'\n        if ([IO.File]::ReadAllText($output) -ne 'keep-existing-output') { throw 'Output was overwritten' }\n        Remove-Item -LiteralPath $output\n    }\n    Reject 'x64' '1.2' 'three-part MSI version'\n    Reject 'x64' '256.0.0' 'exceed'\n    [IO.File]::WriteAllBytes($fixture, @(1,2,3,4))\n    Reject 'x64' '2.0.0' 'not a Windows PE'\n    if ($script:dotnetCalls -ne 0) { throw 'Validation called dotnet' }\n    if (Test-Path -LiteralPath $output) { throw 'Validation created output' }\n    Write-Host 'PE architecture, invalid format, version, and output validation passed'\n} finally { Remove-Item -LiteralPath $folder -Recurse -Force }\n";
  const result = cp.spawnSync(powershell, ['-NoProfile', '-Command', script], { cwd: root, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stdout + result.stderr);
});
