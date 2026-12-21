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
  assert.match(source, /<ServiceControl[^>]*Name="WinMNG"[^>]*Stop="both"/);
  assert.match(source, /<ServiceControl[^>]*Name="WinMNG"[^>]*Start="install"/);
  assert.match(source, /<ServiceControl[^>]*Name="WinMNG"[^>]*Stop="uninstall"[^>]*Remove="uninstall"/);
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
    const comparison = expression.match(/^(\w+) <> "(\w*)"$/);
    if (comparison) return (properties[comparison[1]] || '') !== comparison[2];
    // Property-to-property comparison, e.g. "A <> B".
    const leftRight = expression.match(/^(\w+) <> (\w+)$/);
    if (leftRight) return (properties[leftRight[1]] || '') !== (properties[leftRight[2]] || '');
    // Equality is checked after the bare-property form: "A = A" is a
    // self-comparison used by the password confirmation.
    const equal = expression.match(/^(\w+) = (\w+)$/);
    if (equal) return !!properties[equal[1]] && properties[equal[1]] === properties[equal[2]];
    const conjunction = expression.match(/^(\w+) AND (NOT )?(\w+)$/);
    if (conjunction) {
      const left = !!properties[conjunction[1]];
      const right = !!properties[conjunction[3]];
      return left && (conjunction[2] ? !right : right);
    }
    // Composite expressions from the install button: OR, and chains with a
    // final comparison such as "A AND B AND A <> B".
    if (expression.includes(' OR ')) return expression.split(' OR ').some(part => condition(part.trim(), properties));
    const parts = expression.split(' AND ');
    if (parts.length > 2) return parts.every(part => condition(part, properties));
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
      // A typed relay is always added, never removed.
      if (properties.WINMNG_RELAY) assert.equal(properties.WINMNG_RELAY_MODE, 'add');
      assert.equal(properties.ADDTOPATH, togglePath ? (initialPath === '1' ? '0' : '1') : initialPath);
      assert.equal(properties.INSTALLSERVICE, toggleService ? (initialService === '1' ? '0' : '1') : initialService);
    }
  }
  // The password and its confirmation: both must match (or be empty) before
  // the dialog closes, and no length is rejected.
  const submit = (password, confirm) => {
    const properties = { WINMNG_PASSWORD: password, WINMNG_PASSWORD_CONFIRM: confirm };
    const spawned = [];
    let returned = false;
    for (const event of [...authored.Events].sort((left, right) => Number(left.Order) - Number(right.Order))) {
      if (!condition(event.Condition, properties)) continue;
      if (event.Event === 'SpawnDialog') spawned.push(event.Value);
      if (event.Event === 'EndDialog') returned = true;
    }
    return { returned, spawned };
  };
  for (const [password, confirm] of [['secret', 'secret'], ['x'.repeat(300), 'x'.repeat(300)], ['', ''], ['short', 'short']]) {
    assert.deepEqual(submit(password, confirm), { returned: true, spawned: [] }, 'matching password closes the dialog');
  }
  for (const [password, confirm, dialog] of [
    ['secret', 'other', 'PasswordMismatchDlg'],
    ['secret', '', 'PasswordConfirmEmptyDlg'],
  ]) {
    const result = submit(password, confirm);
    assert.equal(result.returned, false, 'a mismatching confirmation keeps the dialog open');
    assert.deepEqual(result.spawned, [dialog], 'a mismatching confirmation opens the expected modal');
  }
});

test('UI exposes password, relay mode, version display and a maintenance dialog', () => {
  const ui = read('UI.wxs');
  // A PasswordEdit control may be written as its own type or as an Edit with
  // Password="yes"; both mask the value and bind it to WINMNG_PASSWORD.
  assert.match(ui, /<Control[^>]*Type="PasswordEdit"[^>]*Property="WINMNG_PASSWORD"|<Control[^>]*Type="Edit"[^>]*Property="WINMNG_PASSWORD"[^>]*Password="yes"/);
  assert.match(ui, /<Control[^>]*Type="Edit"[^>]*Property="WINMNG_RELAY"/);
  // The relay field only adds a relay: there is no add/remove choice.
  assert.doesNotMatch(ui, /RadioButtonGroup|Remove relay/);
  assert.match(ui, /Property="WINMNG_RELAY_MODE" Value="add"/);
  assert.match(ui, /Property="WINMNG_RELAY_MODE" Value="none"/);
  // The password has a label and a confirmation field, without a length hint.
  assert.match(ui, /<Control[^>]*Id="PasswordLabel"[^>]*Text="Password"/);
  assert.match(ui, /<Control[^>]*Id="ConfirmPassword"[^>]*Property="WINMNG_PASSWORD_CONFIRM"/);
  assert.doesNotMatch(ui, /at least 8/);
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
  // The saved mode is the mode actually used (add for a typed relay, kept from
  // a previous install otherwise), not the raw UI property.
  assert.match(source, /<RegistryValue Name="RelayMode"[^>]*Value="\[SAVEDRELAYMODE\]"/);
  assert.match(source, /<SetProperty Id="SAVEDRELAYMODE"[^>]*Value="add"[^>]*Condition="NEWRELAY"/);
  assert.match(source, /<SetProperty Id="NEWRELAY"[^>]*Condition="[^"]*WINMNG_RELAY &lt;&gt; PREVIOUSRELAYURL"/, 'an unchanged relay is not re-added');
  assert.match(source, /<SetProperty Id="SAVEDRELAYMODE"[^>]*Value="\[PREVIOUSRELAYMODE\]"[^>]*Condition="NOT NEWRELAY AND PREVIOUSRELAYMODE"/);
  assert.match(source, /Key="Software\\WinMNG\\\$\(var\.Architecture\)"/);

  const actions = [...source.matchAll(/<CustomAction\b[^>]*\/?>/g)].map(match => match[0]);
  const byId = id => {
    const action = actions.find(candidate => new RegExp('Id="' + id + '"').test(candidate));
    assert.ok(action, id + ' custom action exists');
    return action;
  };
  for (const id of ['SetPassword', 'AddRelay', 'RemoveRelayOnUninstall']) {
    const action = byId(id);
    assert.match(action, /ExeCommand=/, id + ' runs the installed executable');
    assert.match(action, /Execute="deferred"/, id + ' is deferred');
    assert.match(action, /Impersonate="no"/, id + ' runs without impersonation');
    // A type 34 action is tied to the INSTALLFOLDER directory, not to the
    // ServiceExe file component, which is absent when INSTALLSERVICE is 0.
    assert.match(action, /Directory="INSTALLFOLDER"/, id + ' targets the installed winmng.exe');
    assert.doesNotMatch(action, /FileRef=/, id + ' must not depend on a conditional file component');
  }
  assert.match(byId('SetPassword'), /--setpass/);
  assert.match(byId('SetPassword'), /HideTarget="yes"/);
  assert.match(byId('SetPassword'), /Return="check"/);
  assert.match(byId('AddRelay'), /--add-relay/);
  assert.match(byId('AddRelay'), /Return="ignore"/, 'an unreachable relay must not abort the install');
  assert.match(byId('RemoveRelayOnUninstall'), /--remove-relay/);
  assert.match(byId('RemoveRelayOnUninstall'), /Return="ignore"/);
  // There is no password length minimum (matching winmng), so no guard rejects
  // a short password.
  assert.doesNotMatch(source, /RejectShortPassword/);
  assert.doesNotMatch(`${source}\n${read('UI.wxs')}`, /WINMNG_PASSWORD &lt;(?!&gt;)/);
  // The confirmation is never persisted or stored anywhere: it is only a UI
  // property compared by the Install button.
  assert.match(source, /<Property Id="WINMNG_PASSWORD_CONFIRM"[^>]*Hidden="yes"/);
  assert.doesNotMatch(source.replace(/<Property Id="WINMNG_PASSWORD_CONFIRM"[^>]*\/>/, ''), /WINMNG_PASSWORD_CONFIRM/);
  // The uninstall relay removal runs only for a full uninstall.
  const execute = source.match(/<InstallExecuteSequence>[\s\S]*?<\/InstallExecuteSequence>/)?.[0] || '';
  // The password is only applied when nonempty (empty keeps the current one).
  const passwordRuns = [...execute.matchAll(/<Custom Action="Set(?:SetPasswordData|Password)"[^>]*>/g)].map(match => match[0]);
  assert.equal(passwordRuns.length, 2);
  for (const run of passwordRuns) assert.match(run, /Condition="WINMNG_PASSWORD AND/);
  assert.match(execute, /<Custom Action="RemoveRelayOnUninstall"[^>]*Condition="REMOVE ~= &quot;ALL&quot;|REMOVE="ALL"/);
  assert.doesNotMatch(source, /<CustomAction[^>]*(Script=|DllEntry=|ScriptSink)/);
  assert.doesNotMatch(source, /<RemoveFile\b|<RemoveFolder\b/);
});

test('service and deferred actions are sequenced without depending on optional actions', () => {
  const source = read('Product.wxs');
  const execute = source.match(/<InstallExecuteSequence>[\s\S]*?<\/InstallExecuteSequence>/)?.[0] || '';
  // Every "After" anchor of a scheduled action must exist in this sequence,
  // otherwise Windows Installer fails with an "installer error" (1603).
  const scheduled = [...execute.matchAll(/<Custom\b[^>]*Action="([^"]+)"[^>]*>/g)];
  const names = new Set([...source.matchAll(/<CustomAction\b[^>]*Id="([^"]+)"/g)].map(match => match[1]));
  // SetProperty actions are sequence entries too (they get Id/Action names).
  for (const match of source.matchAll(/<SetProperty\b[^>]*>/g)) {
    for (const name of match[0].matchAll(/(?:Id|Action)="([^"]+)"/g)) names.add(name[1]);
  }
  // Standard actions used as anchors in this product.
  const standard = new Set(['InstallFiles', 'InstallValidate', 'InstallInitialize', 'InstallServices', 'StartServices']);
  const inSequence = new Set(scheduled.map(match => match[1]));
  const setProperties = [...source.matchAll(/<SetProperty\b[^>]*>/g)].map(match => match[0]);
  const setPropertyNames = new Set();
  for (const element of setProperties) {
    for (const name of element.matchAll(/(?:Id|Action)="([^"]+)"/g)) setPropertyNames.add(name[1]);
  }
  for (const [, action] of scheduled) {
    const element = execute.match(new RegExp('<Custom[^>]*Action="' + action + '"[^>]*>'))[0];
    const after = element.match(/After="([^"]+)"/)?.[1];
    if (!after) continue;
    assert.ok(names.has(after) || standard.has(after), action + ' follows an action that exists (' + after + ')');
    // An anchor that is itself a custom action must be scheduled here.
    if (names.has(after)) assert.ok(inSequence.has(after) || setPropertyNames.has(after), action + ' anchor ' + after + ' is scheduled');
  }
  // The password/relay actions run after the files they execute are installed.
  for (const action of ['SetSetPasswordData', 'SetPassword', 'SetAddRelayData', 'AddRelay']) {
    assert.match(execute, new RegExp('<Custom Action="' + action + '"[^>]*After="'), action + ' has a sequence anchor');
  }
  assert.match(execute, /<Custom Action="SetSetPasswordData"[^>]*After="InstallFiles"/);
  // The uninstall relay removal runs before RemoveFiles (while the exe exists)
  // and, like every deferred action, before InstallFinalize: a deferred action
  // outside InstallInitialize..InstallFinalize fails the whole install with
  // error 2762 ("Unable to schedule operation").
  // WiX rejects After together with Before, so the removal chain is anchored
  // by the last action and the data action is sequenced before it.
  const removeData = execute.match(/<Custom Action="SetRemoveRelayOnUninstallData"[^>]*>/)[0];
  assert.match(removeData, /Before="RemoveRelayOnUninstall"/, 'relay removal data precedes the removal');
  const removeRelay = execute.match(/<Custom Action="RemoveRelayOnUninstall"[^>]*>/)[0];
  // RemoveFiles is anchored inside InstallInitialize..InstallFinalize and
  // keeps the executable available; InstallFinalize alone would be too late.
  assert.match(removeRelay, /Before="RemoveFiles"/, 'relay removal runs while the executable still exists');
  assert.doesNotMatch(removeData + removeRelay, /After="InstallValidate"/, 'no deferred action is left unanchored after InstallValidate');
  // Every deferred custom action must be inside InstallInitialize..InstallFinalize.
  for (const match of scheduled) {
    const element = execute.match(new RegExp('<Custom[^>]*Action="' + match[1] + '"[^>]*>'))[0];
    const after = element.match(/After="([^"]+)"/)?.[1];
    const before = element.match(/Before="([^"]+)"/)?.[1];
    if (['WinMNGUITestAbort'].includes(match[1])) continue;
    assert.ok(before || (after && after !== 'InstallFinalize'), match[1] + ' is anchored inside the execute sequence');
  }
  // No action starts the service by custom action any more; ServiceControl
  // stops/starts it and no sequence entry references a missing action.
  assert.doesNotMatch(source, /Id="StartWinMNG"/);
  assert.doesNotMatch(source, /Action="StartWinMNG"/);
  assert.doesNotMatch(source, /Id="RemoveRelay"/);
  assert.doesNotMatch(source, /Action="RemoveRelay"/);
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
