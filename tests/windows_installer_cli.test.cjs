// Source contracts only: native SCM/MSI/ConPTY behavior needs Windows smoke.
const assert = require('node:assert/strict');
const cp = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');

const root = path.resolve(__dirname, '..');
const read = file => fs.readFileSync(path.join(root, file), 'utf8');
const production = source => source.split(/^\s*#\[cfg\(test\)\]/m)[0];
const installer = production(read('src/windows_installer.rs'));
const main = production(read('src/main.rs'));
const shell = production(read('src/features/shell/backend.rs'));
const smokePath = path.join(root, 'installer/windows_background_smoke.ps1');
const smoke = fs.readFileSync(smokePath, 'utf8');
const shellSmoke = read('tests/windows_msi_shell_smoke.cjs');
const shellBridge = smoke.match(/^function Invoke-ShellUpdate \{[\s\S]*?^\}/m)?.[0];

// Rustfmt places a multiline function's final brace at its declaration's
// indentation. Select the native implementation after the portable stub.
function fn(source, name) {
  const declarations = [...source.matchAll(new RegExp(
    '^([ \\t]*)(?:pub(?:\\([^)]*\\))?\\s+)?(?:async\\s+|unsafe\\s+)?(?:extern\\s+"[^"]+"\\s+)?fn\\s+' + name + '\\b', 'gm'))];
  assert.ok(declarations.length, 'function exists: ' + name);
  const declaration = declarations.at(-1);
  const closing = new RegExp('^' + declaration[1] + '\\}', 'gm');
  closing.lastIndex = declaration.index + declaration[0].length;
  const end = closing.exec(source);
  assert.ok(end, 'multiline function closes: ' + name);
  return source.slice(declaration.index, end.index + end[0].length);
}

function assertBefore(source, first, second, message) {
  const a = source.search(first);
  const b = source.search(second);
  assert.ok(a >= 0 && b > a, message);
}

function hasCode(source, expected, message = expected) {
  // Ignore only formatting/trailing call commas, not guards or error handling.
  const normalize = text => text.replace(/\s+/g, '').replace(/,(?=\))/g, '');
  assert.ok(normalize(source).includes(normalize(expected)), message);
}

function transactionRestart(worker) {
  // Passing the publication Result, rather than using `?` on it, is what
  // guarantees that a status-write error cannot skip the restart callback.
  hasCode(worker, `restart_after_publication(
    write_status(directory, &Status::new("restarting", msi_code, None)),
    || restart(plan, &prepared),
  )?`, 'restart executes through the publication-recovery contract');
  return worker.search(/restart_after_publication\(/);
}

test('MSI CLI dispatch stays separate from server, elevation and data initialization', () => {
  const parser = fn(main, 'options_from');
  for (const flag of ['--install-msi', '--msi-log', '--install-msi-worker']) {
    assert.ok(parser.includes('"' + flag + '" =>'), flag + ' is parsed explicitly');
  }
  assert.match(parser, /--msi-log requires --install-msi/);
  assert.match(parser, /--install-msi cannot be combined/);
  assert.match(parser, /--install-msi-worker must stand alone/);
  assert.match(parser, /!cfg!\(windows\)/);
  const dispatch = fn(main, 'start');
  const worker = dispatch.indexOf('windows_installer::worker(');
  const launch = dispatch.indexOf('windows_installer::launch(');
  const runtime = dispatch.indexOf('run_runtime(');
  assert.ok(worker >= 0 && launch > worker && runtime > launch, 'both installer modes return before the normal server runtime');
  assert.match(dispatch, /windows_installer::launch\(\s*msi,\s*opts\.root\.as_deref\(\),\s*opts\.msi_log\.as_deref\(\)/);
  assert.doesNotMatch(dispatch.slice(0, launch), /data_root\(|config::load\(|try_relaunch_as_system\(|detach\(/);
  assert.match(main, /winmng --install-msi FILE \[--root PATH\] \[--msi-log FILE\]/);
});

test('MSI execution is quiet, reboot-suppressed and never replays credential or relay setters', () => {
  const args = fn(installer, 'msi_arguments');
  for (const flag of ['/qn', '/norestart', 'REBOOT=ReallySuppress', 'MSIRESTARTMANAGERCONTROL=DisableShutdown', 'WINMNG_PASSWORD="" WINMNG_RELAY_MODE=none', '/L*v']) {
    assert.ok(args.includes(flag), flag + ' is always serialized literally');
  }
  for (const property of ['INSTALLFOLDER=', 'INSTALLSERVICE=', 'ADDTOPATH=', 'WINMNG_RELAY=']) {
    assert.ok(!args.includes(property), property + ' must remain owned by MSI saved choices');
  }
  assert.match(args, /if let Some\(root\) = fresh_root/);
  hasCode(args, String.raw`(r#" DATADIR=""#, msi_path(root)?, "\"")`);
  const run = fn(installer, 'run_msi');
  assert.match(run, /msi_command\(\s*&system_executable\("msiexec\.exe"\)\?/);
  const command = fn(installer, 'msi_command');
  hasCode(command, 'let arguments = msi_arguments(executable, msi, log, fresh_root)?');
  hasCode(command, 'let mut command = Command::new(executable)');
  hasCode(command, 'command.raw_arg(arguments)');
  assert.doesNotMatch(command + run, /\.args?\(|\.raw_arg\([^)]*(?:quote\(|format!)/, 'MSI command line is never CRT-quoted/reescaped');
  assert.doesNotMatch(args, /WINMNG_PASSWORD= WINMNG_RELAY_MODE=|quote\(/);
  assert.match(run, /CREATE_NO_WINDOW/);
  assert.doesNotMatch(command + run, /cmd\.exe|powershell|ShellExecute|runas/i);
  // Exclude Rust tests that intentionally mention forbidden paths/arguments.
  assert.doesNotMatch(installer, /"(?:--setpass|--reg-pass-once-file|--reset-id|--add-relay|--remove-relay)"/);
  assert.doesNotMatch(installer, /(?:config|auth)::(?:load|update|save\w*)\(/);
  assert.doesNotMatch(installer, /\.join\("(?:config\.json|pass\.hash|winmng_client_id\.txt|modules|svtwinmng(?:\/svtwinmng_state\.json)?)"\)/);
  assert.doesNotMatch(installer, /Reg(?:SetValue|CreateKey|DeleteKey)/);
});

test('raw MSI serialization validates every path and bounds the full UTF-16 command line before allocation', () => {
  const args = fn(installer, 'msi_arguments');
  for (const parameter of ['executable', 'msi', 'log', 'root']) {
    assert.ok(args.includes('msi_path(' + parameter + ')?'), parameter + ' is validated before raw_arg');
  }
  hasCode(args, String.raw`r#"/i ""#, msi_path(msi)?`);
  hasCode(args, String.raw`msi_path(log)?, "\""`);
  hasCode(args, 'std::iter::once(executable).chain(parts).flat_map(str::encode_utf16).take(MAX_MSI_COMMAND_LINE).count() > MAX_MSI_COMMAND_LINE - 4');
  assert.match(installer, /MAX_MSI_COMMAND_LINE: usize = 32767/);
  assertBefore(args, /MAX_MSI_COMMAND_LINE - 4/, /Ok\(parts\.concat\(\)\)/, 'argv[0] quotes, separator and terminating NUL are reserved before output allocation');
  const validate = fn(installer, 'msi_path');
  hasCode(validate, 'path.to_str().ok_or_else(');
  hasCode(validate, `text.chars().any(|ch| ch.is_control() || ch == '"')`);
  assert.match(validate, /u8::is_ascii_alphabetic/);
  assert.match(validate, /text\.as_bytes\(\)\.get\(1\) != Some\(&b':'\)/);
  hasCode(validate, String.raw`text[3..].contains(['<', '>', ':', '"', '|', '?', '*'])`);
  hasCode(validate, `.any(|part| part.ends_with(['.', ' ']))`);
  hasCode(fn(installer, 'plain_path'), 'msi_path(Path::new(text))?');
  const launch = fn(installer, 'launch');
  assertBefore(launch, /msi_arguments\(/, /CreateServiceW\(/, 'invalid/oversized command lines fail before worker handoff');
});

test('native MSI transport regression inspects GetCommandLineW rather than CRT argv without executing MSI', () => {
  const native = read('src/windows_installer_native_tests.rs');
  const probe = fn(native, 'msi_raw_command_line_child_probe');
  hasCode(probe, 'pointer_string(GetCommandLineW())');
  hasCode(probe, 'assert_eq!(OsStr::new(&actual), expected)');
  assert.doesNotMatch(probe, /command_line\(|std::env::args/);
  const parent = fn(native, 'msi_raw_arg_reaches_native_process_unchanged_without_crt_reserialization');
  hasCode(parent, 'plain_path(&std::env::current_exe()?)?');
  assert.match(parent, /msi_command\(/);
  assert.match(parent, /production\.get_args\(\)/);
  hasCode(parent, '.args(["--exact", probe, "--nocapture"]).raw_arg(&tail)');
  assert.match(parent, /WaitForSingleObject\(child\.as_raw_handle\(\), 20_000\)/);
  assert.match(parent, /contains\("WINMNG_MSI_RAW_TEST_OK"\)/, 'zero matched tests cannot masquerade as transport success');
  assert.doesNotMatch(parent, /Command::new\([^)]*msiexec|run_msi\(|cmd\.exe|powershell/i);
});

test('an elevated SCM broker, not a detached shell child, owns the staged transaction', () => {
  const launch = fn(installer, 'launch');
  assert.match(launch, /service_identity\(\)\.is_admin/);
  assert.match(launch, /no UAC prompt is opened/);
  assert.match(launch, /CreateServiceW\(/);
  assert.match(launch, /SERVICE_WIN32_OWN_PROCESS/);
  assert.match(launch, /SERVICE_DEMAND_START/);
  assert.match(launch, /StartServiceW\(/);
  assert.match(launch, /DeleteService\(/);
  assert.match(launch, /fs::copy\(std::env::current_exe\(\)\?/);
  assert.match(launch, /fs::copy\(&msi,/);
  assert.match(launch, /WaitForSingleObject\(ready\.as_raw_handle\(\)/);
  assert.ok(launch.indexOf('WaitForSingleObject(ready.') < launch.indexOf('println!("Status:'), 'receipt follows worker readiness');
  assert.match(launch, /println!\("MSI log:/);
  assert.doesNotMatch(launch, /DETACHED_PROCESS|Command::new|ShellExecute|CREATE_BREAKAWAY_FROM_JOB/);
  const worker = fn(installer, 'worker');
  assert.match(worker, /running_as_system/);
  assert.match(worker, /StartServiceCtrlDispatcherW\(/);
  const service = fn(installer, 'service_main');
  const deletion = service.indexOf('DeleteService(');
  assert.ok(deletion >= 0 && deletion < service.indexOf('SetEvent('), 'worker obtains and marks its own service for cleanup before readiness');
  assert.match(installer, /D:P\(A;OICI;FA;;;SY\)\(A;OICI;FA;;;BA\)/, 'staging has a protected SYSTEM/admin ACL');
});

test('MSI logging stays private and an optional post-transaction copy cannot overwrite files', () => {
  const launch = fn(installer, 'launch');
  assert.match(launch, /log\.exists\(\)/);
  assert.match(launch, /directory\.join\("msi\.log"\)/);
  assert.match(launch, /MSI log copy after completion:/);
  const copy = fn(installer, 'export_log');
  assert.match(copy, /\.create_new\(true\)/);
  assert.doesNotMatch(copy, /\.truncate\(true\)|\.create\(true\)/);
  const worker = fn(installer, 'service_main');
  const restart = transactionRestart(worker);
  const exportCopy = worker.indexOf('export_log(');
  assert.ok(restart >= 0 && exportCopy > restart, 'requested log export follows the installation/restart transaction');
  assertBefore(worker, /\|\|\s*restart\(plan,\s*&prepared\)/, /export_log\(/, 'log copy follows the restart callback, not just its status publication');
  assert.match(worker, /result\.is_err\(\)[\s\S]*?let _ = export_log\(/, 'failure log export does not replace the original MSI error');
});

test('saved MSI roots and explicit opt-outs are read without silently migrating service data', () => {
  assert.match(installer, /Software\\WinMNG\\/);
  assert.match(installer, /RRF_SUBKEY_WOW6464KEY/);
  const installed = fn(installer, 'installed');
  for (const name of ['InstallFolder', 'DataFolder', 'Service', 'Path']) {
    assert.ok(installed.includes('"' + name + '"'), name + ' is read from stable MSI registration');
  }
  assert.match(installed, /"0"\s*=>\s*Ok\(false\)/);
  assert.match(installed, /"1"\s*=>\s*Ok\(true\)/);
  const selected = fn(installer, 'selected_root');
  assert.match(selected, /!same\(root,\s*&context\.root\)\?/);
  assert.match(selected, /explicit\.or_else\([\s\S]*?context\.root/);
  assert.match(selected, /previous\.service[\s\S]*?!same\(root,\s*&previous\.data_folder\)\?/);
  assert.match(selected, /data is never migrated implicitly/);
  const launch = fn(installer, 'launch');
  assert.match(launch, /selected_root\(\s*explicit,\s*source\.as_ref\(\),\s*previous\.as_ref\(\),\s*same_path,?\s*\)\?/);
  const guard = launch.indexOf('selected_root(');
  assert.ok(guard >= 0 && guard < launch.indexOf('private_directory(') && guard < launch.indexOf('CreateServiceW('), 'root mismatch is rejected before staging or creating a worker service');
  assert.match(launch, /fresh_root\s*=\s*if previous\.is_none\(\)/, 'existing MSI DATADIR is not overridden with the console runtime root');
  hasCode(launch, 'selected_root(explicit, source.as_ref(), previous.as_ref(), same_path)?.map(|root| plain_path(&root)).transpose()?');
  hasCode(fn(installer, 'current_context'), 'root: plain_path(root)?');
  assert.match(launch, /home_dir\(\)[\s\S]*?\.join\("\.winmng"\)/);
});

test('live SCM ownership, executable, LocalSystem account and DATADIR are verified before touching a service', () => {
  const validate = fn(installer, 'validate_service');
  hasCode(validate, 'Service::open(&manager, "WinMNG", SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS)');
  hasCode(validate, 'previous.filter(|previous| previous.service).ok_or_else(');
  assert.match(validate, /QueryServiceConfigW\(service\.0,\s*config,/);
  assert.match(fn(installer, 'command_line'), /CommandLineToArgvW\(/);
  assert.match(validate, /command_line\(&unsafe \{ pointer_string\(config\.lpBinaryPathName\)/);
  hasCode(validate, 'verify_service_configuration(config.dwServiceType, &account, &arguments, expected)?');
  const configuration = fn(installer, 'verify_service_configuration');
  hasCode(configuration, 'service_type != SERVICE_WIN32_OWN_PROCESS');
  hasCode(configuration, '!(account.eq_ignore_ascii_case("LocalSystem") || account.eq_ignore_ascii_case(r"NT AUTHORITY\\SYSTEM"))');
  hasCode(configuration, 'arguments.len() != 4');
  hasCode(configuration, 'arguments[1] != "--windows-service"');
  hasCode(configuration, 'arguments[2] != "--root"');
  hasCode(configuration, '!same_path(Path::new(&arguments[0]), &expected.install_folder.join("winmng.exe"))?');
  hasCode(configuration, '!same_path(Path::new(&arguments[3]), &expected.data_folder)?');
  hasCode(configuration, 'return Err(invalid(');
  hasCode(validate, '!same_path(&image(process.as_raw_handle())?, &expected.install_folder.join("winmng.exe"))?');
  hasCode(validate, 'source.pid != pid || !same_path(&source.root, &expected.data_folder)?');
  const launch = fn(installer, 'launch');
  hasCode(launch, 'validate_service(previous.as_ref(), source.as_ref())?');
  assertBefore(launch, /validate_service\(/, /private_directory\(/, 'a stale registry cannot authorize service replacement or staging');
  hasCode(fn(installer, 'prepare'), 'validate_service(plan.previous.as_ref(), plan.source.as_ref())?');
  const worker = fn(installer, 'service_main');
  hasCode(worker, 'validate_service(plan.previous.as_ref(), plan.source.as_ref())?');
  assertBefore(worker, /validate_service\(/, /stop_source\(/, 'SCM ownership is checked again immediately before the transaction');
});

test('Shell passes a verified graceful handoff and console restart retains the source token', () => {
  assert.match(main, /windows_installer::initialize_context\(\s*&root,\s*&host,\s*port,\s*opts\.windows_service,?\s*\)/);
  assert.match(main, /windows_installer::stop_requested\(\)/);
  assert.match(shell, /windows_installer::shell_context\(\)[\s\S]*?command\.env\("WINMNG_INSTALL_CONTEXT",\s*context\)/);
  assert.match(fn(installer, 'initialize_context'), /private_event\(/);
  hasCode(fn(installer, 'verified_process'), 'open_verified(context.pid, context.created, &context.executable)');
  const verify = fn(installer, 'open_verified');
  hasCode(verify, 'created(process.as_raw_handle())? != creation');
  hasCode(verify, '!same_path(&image(process.as_raw_handle())?, executable)?');
  const stop = fn(installer, 'stop_source');
  assert.match(stop, /SetEvent\(/);
  assert.match(stop, /WaitForSingleObject\(/);
  assert.match(installer, /DuplicateTokenEx\(/);
  const restart = fn(installer, 'restart_console');
  assert.match(restart, /CreateProcessAsUserW\(/);
  assert.match(restart, /console_root/);
  assert.match(restart, /context\.args/);
  assert.doesNotMatch(installer, /TerminateProcess\(|taskkill|Stop-Process|kill_by_name/i);
});

test('console owners and agents require verified identities and are waited for, never killed', () => {
  const owner = fn(installer, 'current_owner');
  assert.match(fn(installer, 'parent_pid'), /CreateToolhelp32Snapshot\(TH32CS_SNAPPROCESS/);
  assert.match(fn(installer, 'parent_pid'), /th32ParentProcessID/);
  hasCode(owner, 'parent_pid(std::process::id())? != pid');
  hasCode(owner, '!same_path(&executable, &std::env::current_exe()?)?');
  hasCode(owner, 'creation >= created(unsafe { GetCurrentProcess() })?');
  const prepare = fn(installer, 'prepare');
  hasCode(prepare, 'parent_pid(source.pid)? != owner.pid || owner.created >= source.created');
  hasCode(prepare, '!same_path(&owner.executable, &source.executable)?');
  hasCode(prepare, 'open_verified(owner.pid, owner.created, &owner.executable)');
  const agents = fn(installer, 'check_unhandled_consoles');
  for (const flag of ['--agent-parent-pid', '--agent-session', '--agent-token', '--agent-port']) {
    assert.ok(agents.includes('"' + flag + '"'), 'agent identity requires ' + flag);
  }
  hasCode(agents, 'agent_owner == Some(source.pid)');
  hasCode(agents, 'service_pid != 0 && agent_owner == Some(service_pid)');
  hasCode(agents, 'if !(agent_mode && (source_agent || service_agent)) { return Err');
  hasCode(agents, 'created(process.as_raw_handle())? < source.created');
  hasCode(agents, '!same_path(&image(process.as_raw_handle())?, &executable)?');
  assert.match(agents, /console_agents\.push\(process\)/);
  hasCode(prepare, 'source_agents = check_unhandled_consoles(plan, service_pid)?');
  const stop = fn(installer, 'stop_source');
  assertBefore(stop, /SetEvent\(/, /WaitForSingleObject\(process\.as_raw_handle\(\)/, 'signal only the verified source and wait for its exit');
  assert.match(stop, /prepared\.source_owner\.iter\(\)\.chain\(&prepared\.source_agents\)/);
  assert.match(stop, /WaitForSingleObject\(dependent\.as_raw_handle\(\),\s*10_000\)/);
});

test('console restart preserves the desktop and consumes its readiness environment before threads start', () => {
  const capture = fn(installer, 'current_context');
  hasCode(capture, 'desktop: current_desktop()?');
  hasCode(capture, 'owner: current_owner()?');
  const desktop = fn(installer, 'current_desktop');
  assert.match(desktop, /GetProcessWindowStation\(/);
  assert.match(desktop, /GetThreadDesktop\(GetCurrentThreadId\(\)\)/);
  const restart = fn(installer, 'restart_console');
  assert.match(restart, /wide\(&context\.desktop\)/);
  assertBefore(restart, /startup\.lpDesktop = desktop\.as_mut_ptr\(\)/, /CreateProcessAsUserW\(/, 'restart uses the captured desktop, not the SCM worker desktop');
  const consume = fn(installer, 'prepare_process_environment');
  assert.match(consume, /RESTART_READY\.get_or_init\(/);
  assertBefore(consume, /std::env::var_os\(READY_ENV\)/, /std::env::remove_var\(READY_ENV\)/, 'cache and remove the one-shot readiness environment');
  assert.match(consume, /SYSTEM_OWNER_PID\.get_or_init\([\s\S]*?WINMNG_SYSTEM_PARENT_CONSOLE/);
  const start = fn(main, 'start');
  assertBefore(start, /windows_installer::prepare_process_environment\(/, /options\(/, 'consume process handoffs before options or runtime/SCM dispatch');
  assertBefore(start, /windows_installer::prepare_process_environment\(/, /run_runtime\(/, 'no environment mutation after runtime workers are started');
  const initialize = fn(installer, 'initialize_context');
  assert.match(initialize, /RESTART_READY\.get\(\)/);
  assert.doesNotMatch(initialize, /std::env::(?:var(?:_os)?|remove_var)\(READY_ENV\)/);
  assert.match(initialize, /OpenEventW\(EVENT_MODIFY_STATE[\s\S]*?SetEvent\(/);
  hasCode(main, 'if !opts.windows_service && !windows_installer::is_console_restart() && windows_agent::automatic_system(&root).await?');
  hasCode(fn(installer, 'is_console_restart'), 'RESTART_READY.get().is_some_and(Option::is_some)');
});

test('status publication is bounded and cannot strand a stopped console or service', () => {
  const publish = fn(installer, 'write_status');
  hasCode(publish, 'fs::write(directory.join("status.tmp"),');
  hasCode(publish, 'fs::rename(directory.join("status.tmp"), directory.join("status.json"))');
  hasCode(publish, 'deadline = Instant::now() + Duration::from_secs(2)');
  assert.match(publish, /ERROR_SHARING_VIOLATION/);
  assert.match(publish, /ERROR_ACCESS_DENIED/);
  assert.match(publish, /Instant::now\(\) < deadline[\s\S]*?std::thread::sleep/);
  assert.doesNotMatch(publish, /fs::(?:write|remove_file)\(\s*directory\.join\("status\.json"\)/);
  const worker = fn(installer, 'service_main');
  hasCode(worker, 'write_status(directory, &Status::new("installing", None, None))?');
  assertBefore(worker, /Status::new\(\s*"installing"/, /stop_source\(/, 'installing publication must succeed before stopping the original app');
  transactionRestart(worker);
  const recover = fn(installer, 'restart_after_publication');
  assertBefore(recover, /let restarted = restart\(\)/, /match \(publication,\s*restarted\)/, 'restart runs even when publication already failed');
  assert.match(recover, /\(Err\(error\),\s*Ok\(\(\)\)\) => Err/);
  assert.match(recover, /\(Err\(error\),\s*Err\(recovery\)\) => Err/);
  assert.doesNotMatch(recover, /publication\?/);
  const failed = fn(installer, 'failed_with_recovery');
  assertBefore(failed, /WaitForSingleObject\(process\.as_raw_handle\(\),\s*0\)/, /match restart\(plan,\s*prepared\)/, 'recovery checks whether the original console still lives before restarting');
  assert.match(failed, /source\| !source\.service/);
  assert.match(failed, /return io::Error::other\(format!\(\s*"\{error\}; originating console has not exited/);
  assert.match(failed, /\{error\}; restart recovery: \{recovery\}/);
  assert.match(worker, /if let Err\(error\) = stop_source\(plan,\s*&prepared\)\s*\{\s*return Err\(failed_with_recovery\(/);
  assert.match(worker, /Err\(error\) => \{\s*return Err\(failed_with_recovery\(/);
});

test('completed status follows MSI success and restart, retaining diagnostics but removing private inputs', () => {
  const status = installer.match(/struct Status\s*\{([^}]+)\}/)?.[1];
  assert.ok(status, 'status JSON has an explicit typed schema');
  assert.match(status, /state:\s*String/);
  assert.match(status, /msi_exit_code:\s*Option<i32>/);
  assert.match(status, /reboot_required:\s*bool/);
  assert.match(status, /error:\s*Option<String>/);
  for (const state of ['queued', 'installing', 'restarting', 'completed', 'failed']) {
    assert.match(installer, new RegExp('Status::new\\(\\s*"' + state + '"'), state + ' is reported explicitly');
  }
  assert.match(fn(installer, 'successful_exit'), /matches!\(code,\s*0\s*\|\s*1641\s*\|\s*3010\)/);
  const worker = fn(installer, 'service_main');
  const success = worker.indexOf('successful_exit(');
  const restarting = worker.search(/Status::new\(\s*"restarting"/);
  const restart = transactionRestart(worker);
  const completed = worker.search(/Status::new\(\s*"completed"/);
  assert.ok(success >= 0 && restarting > success, 'MSI errors cannot enter the restarting-success path');
  assert.ok(restart >= success && restarting > restart && completed > restarting, 'completed follows the guarded restart transaction');
  assertBefore(worker, /\|\|\s*restart\(plan,\s*&prepared\)/, /Status::new\(\s*"completed"/, 'completed follows the restart callback itself');
  assert.match(worker, /Status::new\(\s*"failed",\s*msi_code,\s*Some\(error\.to_string\(\)\),?\s*\)/);
  assert.match(worker, /remove_file\(directory\.join\("package\.msi"\)\)/);
  assert.match(worker, /remove_file\(directory\.join\("plan\.json"\)\)/);
  assert.match(worker, /SERVICE_STOPPED/);
  assert.doesNotMatch(worker, /remove_file\([^\n]*"(?:status\.json|msi\.log|worker\.exe)"|remove_dir_all/);
});

test('native smoke refuses existing installs, checks exact fixtures and preserves failure artifacts', () => {
  assert.match(smoke, /\$env:OS -ne 'Windows_NT'/);
  assert.match(smoke, /IsInRole\(\[Security\.Principal\.WindowsBuiltInRole\]::Administrator\)/);
  assert.match(smoke, /Refusing.*existing WinMNG/);
  assert.match(smoke, /Registry64[\s\S]*?Registry32/);
  for (const name of ['PreviousMsi', 'config.json', 'pass.hash', 'winmng_client_id.txt', 'svtwinmng_state.json', 'module_config.json']) {
    assert.ok(smoke.includes(name), 'native fixture/input: ' + name);
  }
  assert.match(smoke, /\$Binary \+ '" --install-msi/);
  assert.match(smoke, /System32\\cmd\.exe/);
  assert.match(smoke, /state -eq 'completed'\) \{ throw 'CMD exited/);
  assert.match(smoke, /services\.exe/);
  assert.match(smoke, /S-1-5-18/);
  assert.match(smoke, /ToBase64String\(\$actual\)[\s\S]*?ToBase64String\(\$expected\)/);
  assert.match(smoke, /winmng_session/);
  assert.match(smoke, /Saved MSI choice changed/);
  assert.match(smoke, /No PTY-close verification/);
  const failure = smoke.slice(smoke.lastIndexOf('\n} catch {'));
  assert.match(failure, /artifacts retained/);
  assert.doesNotMatch(failure, /Remove-Item|Invoke-Msi/);
  assert.doesNotMatch(smoke, /Stop-Process|taskkill|Remove-Service|sc\.exe\s+delete/i);
});

test('optional Shell smoke replaces CMD for the upgrade and keeps shared checks after completion', () => {
  assert.match(smoke, /\[switch\]\$FromShell/);
  assert.match(smoke, /GetFullPath\(\(Join-Path \$PSScriptRoot '\.\.\\tests\\windows_msi_shell_smoke\.cjs'\)\)/);
  const dependencyGuard = smoke.indexOf('-FromShell requires tests/');
  assert.ok(dependencyGuard >= 0 && dependencyGuard < smoke.indexOf("'baseline-install'"), 'missing helper fails before installing');
  const dispatch = smoke.slice(smoke.indexOf('    $clock = [Diagnostics.Stopwatch]::StartNew()'), smoke.indexOf('    $clock.Stop()'));
  assert.match(dispatch, /if \(\$FromShell\) \{[\s\S]*?\$receipt = Invoke-ShellUpdate\s+\$statusPath = \$receipt\.statusPath\s+\} else \{/);
  assert.match(dispatch, /System32\\cmd\.exe/);
  assert.equal((smoke.match(/Invoke-Msi @\('\/i'/g) || []).length, 1, 'only the baseline is installed directly, not another post-update MSI');
  assert.ok(shellBridge, 'Shell bridge exists');
  assert.match(shellBridge, /@\(\$shellHelper, \$base, \$Binary, \$Msi\)/);
  assert.match(shellBridge, /SetEnvironmentVariable\('WINMNG_MSI_SMOKE_PASSWORD', \$password, 'Process'\)/);
  assert.match(shellBridge, /finally \{[\s\S]*?SetEnvironmentVariable\('WINMNG_MSI_SMOKE_PASSWORD', \[NullString\]::Value, 'Process'\)[\s\S]*?SetEnvironmentVariable\('WINMNG_MSI_SMOKE_PASSWORD', \$inheritedPassword, 'Process'\)/);
  assert.match(shellBridge, /if \(\$process\.ExitCode -ne 0\) \{ throw/);
  assert.match(shellBridge, /ReadAllText\(\$stdout\) \| ConvertFrom-Json/);
  assert.match(shellBridge, /'statusPath', 'status', 'beforeClose'/);
  assert.match(shellBridge, /status\.state -cne 'completed'/);
  assert.match(shellBridge, /beforeClose\.state -notin @\('queued', 'installing', 'restarting'\)/);
  const liveChecks = smoke.match(/^    if \(-not \$FromShell\) \{([\s\S]*?)^    \} elseif/m)?.[1];
  assert.ok(liveChecks, 'live-worker checks run only in CMD mode');
  assert.match(liveChecks, /throw 'CMD exited/);
  assert.match(liveChecks, /S-1-5-18/);
  assert.match(liveChecks, /services\.exe/);
  assert.match(smoke, /elseif \(-not \$state -or \$state\.state -ne 'completed'\)/);
  const common = smoke.slice(smoke.indexOf('    $workerDeadline ='));
  assert.match(common, /Get-Service -Name 'WinMNGUpdate-\*'/);
  assert.match(common, /Get-OwnedWorker/);
  assert.match(common, /Saved MSI choice changed/);
  assert.match(common, /Assert-ServiceLogin\s+Assert-Fixtures/);
  assert.match(common, /Assert-OwnedChoices \(Get-Choices\)[\s\S]*?'owned-uninstall'/);
  assert.match(smoke, /\$handoff = if \(\$FromShell\) \{ 'ConPTY DELETE 200[\s\S]*?\} else \{ 'CMD handoff only; No PTY-close verification'/);
});

test('fresh MSI smoke skips the baseline, forwards a Unicode/spaced root and checks native defaults without skipping preservation', () => {
  assert.match(smoke, /\[switch\]\$FreshInstall/);
  assert.match(smoke, /if \(\$FreshInstall -and \(\$PSBoundParameters\.ContainsKey\('PreviousMsi'\) -or \$PSBoundParameters\.ContainsKey\('FromShell'\)\)\) \{ throw/);
  assert.match(smoke, /\$data = Join-Path \$temporary 'Dữ liệu riêng'/);
  assert.match(smoke, /^    if \(-not \$FreshInstall\) \{\s*#[\s\S]*?Invoke-Msi @\('\/i',[\s\S]*?'baseline-install'[\s\S]*?Assert-ServiceLogin\s*\}\s*Assert-Fixtures/m);
  assert.match(smoke, /\$rootArgument = if \(\$FreshInstall\) \{ ' --root "' \+ \$data \+ '"' \} else \{ '' \}/);
  const choices = smoke.match(/^function Assert-OwnedChoices\([^\n]*\) \{[\s\S]*?^\}/m)?.[0];
  assert.ok(choices, 'ownership and default checks exist');
  assert.match(choices, /DataFolder\.TrimEnd\('\\'\) -ine \$data\.TrimEnd\('\\'\)/);
  assert.match(choices, /\$expectedPathChoice = if \(\$FreshInstall\) \{ '1' \} else \{ '0' \}/);
  assert.match(choices, /\$Choices\.Service -cne '1' -or \$Choices\.Path -cne \$expectedPathChoice/);
  assert.match(choices, /\$ownedEntries\.Count -ne 1/);
  assert.match(choices, /\$unrelatedEntries -join ';'[\s\S]*?-cne \$originalPath\.TrimEnd/);
  assert.match(choices, /Test-Path -LiteralPath \$defaultData/);
  assert.match(smoke, /^    if \(-not \$FreshInstall\) \{\s*foreach \(\$property in \$before\.PSObject\.Properties\) \{[\s\S]*?Saved MSI choice changed[\s\S]*?^    \}\s*Assert-ServiceLogin\s*Assert-Fixtures/m);
  assert.match(smoke, /Invoke-Msi @\('\/x', \$newPackage\.ProductCode\) 'owned-uninstall'[\s\S]*?Assert-Fixtures/);
});

test('legacy Shell smoke still requires a real resized Windows console and explicit destruction', () => {
  assert.match(shellSmoke, /if \('windows_pty' in socket\.state\)/);
  assert.match(shellSmoke, /windows_pty\?\.backend, 'conpty'/);
  assert.match(shellSmoke, /\[Console\]::IsOutputRedirected -or \[Console\]::WindowWidth -ne 360/);
  assert.match(shellSmoke, /native console probe ran before the MSI command/);
  assertBefore(shellSmoke, /ACTIVE\.includes\(beforeClose\.state\)/, /await removeSession\(10000\)/, 'native-console compatibility never skips the active-update check');
  assert.match(shellSmoke, /assert\.equal\(removed\.status, 200/);
  assert.match(shellSmoke, /assert\.equal\(removedBody\.ended, true/);
  assertBefore(shellSmoke, /sessionDeleted = true/, /independent local completion wait/, 'completion is checked after explicit destruction');
});

const candidates = process.platform === 'win32'
  ? ['pwsh.exe', 'powershell.exe']
  : ['pwsh', '/tmp/fmngweb-pwsh/pwsh', '/tmp/opencode/pwsh/pwsh'];
const powershell = candidates.find(exe => cp.spawnSync(exe, ['-NoProfile', '-Command', 'exit 0']).status === 0);

test('background MSI smoke parses as PowerShell without executing an install', { skip: !powershell }, () => {
  const result = cp.spawnSync(powershell, ['-NoProfile', '-NonInteractive', '-Command',
    '$errors = $null; $null = [System.Management.Automation.Language.Parser]::ParseFile($env:WINMNG_SMOKE_PARSE_FILE, [ref]$null, [ref]$errors); if ($errors) { throw ($errors | Out-String) }'],
  { cwd: root, encoding: 'utf8', env: { ...process.env, WINMNG_SMOKE_PARSE_FILE: smokePath } });
  assert.equal(result.status, 0, result.stdout + result.stderr);
});

test('Shell bridge restores process credentials and rejects helper failures (mocked; no install)', { skip: !powershell }, () => {
  assert.ok(shellBridge, 'Shell bridge exists');
  const resolveNode = smoke.match(/^    \$node = .*Get-Command node.*$/m)?.[0];
  assert.ok(resolveNode, 'Shell smoke resolves the Node executable before installing the baseline');
  const tempRoot = process.platform !== 'win32' && fs.existsSync('/tmp/opencode') ? '/tmp/opencode' : os.tmpdir();
  const temporary = fs.mkdtempSync(path.join(tempRoot, 'winmng-shell-bridge-'));
  const script = `
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
${shellBridge}
$temporary = $env:WINMNG_SMOKE_BRIDGE_DIR
$stdout = Join-Path $temporary 'stdout.json'
$stderr = Join-Path $temporary 'stderr.txt'
$shellHelper = Join-Path $temporary 'helper with spaces.cjs'
$Binary = Join-Path $temporary 'new binary.exe'
$Msi = Join-Path $temporary 'new package.msi'
$base = 'http://127.0.0.1:12345'
function Get-Command {
    param($Name, $CommandType, $ErrorAction)
    if ($Name -cne 'node' -or $CommandType -cne 'Application' -or $ErrorAction -cne 'Stop') { throw 'Unexpected executable lookup.' }
    [pscustomobject]@{ Source = 'first node.exe' }
    [pscustomobject]@{ Source = 'another node.exe' }
}
${resolveNode}
if ($node -isnot [string] -or $node -cne 'first node.exe') { throw 'Expected only the first Node application on PATH.' }
$password = 'synthetic-fixture-password'
function Start-Process {
    param($FilePath, [string[]]$ArgumentList, $WorkingDirectory, $RedirectStandardOutput, $RedirectStandardError, [switch]$PassThru)
    if ($FilePath -cne $node -or $WorkingDirectory -cne $temporary -or -not $PassThru) { throw 'Unexpected helper process invocation.' }
    if ([Environment]::GetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', 'Process') -cne $password) { throw 'Synthetic process password was not inherited.' }
    $expected = @($shellHelper, $base, $Binary, $Msi) | ForEach-Object { '"' + $_ + '"' }
    if (($ArgumentList -join [char]0) -cne ($expected -join [char]0)) { throw 'Helper CLI arguments changed or leaked a password.' }
    if ($script:mode -eq 'spawn') { throw 'mock spawn failure' }
    $document = @{ statusPath = 'mock-status.json'; status = @{ state = 'completed' }; beforeClose = @{ state = 'queued' } }
    if ($script:mode -eq 'incomplete') { $document.status.state = 'installing' }
    if ($script:mode -eq 'missing') { $document.Remove('beforeClose') }
    if ($script:mode -eq 'terminal') { $document.beforeClose.state = 'completed' }
    [IO.File]::WriteAllText($RedirectStandardOutput, ($document | ConvertTo-Json -Depth 5))
    $process = [pscustomobject]@{ ExitCode = $(if ($script:mode -eq 'exit') { 7 } else { 0 }); Id = 123 }
    $process | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { param($Timeout) return $script:mode -ne 'timeout' }
    return $process
}
$original = [Environment]::GetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', 'Process')
try {
    foreach ($prior in @([NullString]::Value, '', 'synthetic-outer-password')) {
        foreach ($script:mode in @('success', 'spawn', 'exit', 'timeout', 'incomplete', 'missing', 'terminal')) {
            [Environment]::SetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', $prior, 'Process')
            $expectedPassword = [Environment]::GetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', 'Process')
            $failure = $null
            try { $receipt = Invoke-ShellUpdate } catch { $failure = $_.Exception.Message }
            if ([Environment]::GetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', 'Process') -cne $expectedPassword) { throw 'Process password was not restored.' }
            $expectedError = switch ($script:mode) {
                'spawn' { 'mock spawn failure' }
                'exit' { 'Shell helper failed with exit code 7' }
                'timeout' { 'Shell helper did not finish within 12 minutes' }
                'incomplete' { 'did not report a completed update' }
                'missing' { 'receipt field missing: beforeClose' }
                'terminal' { 'did not report a nonterminal before-close observation' }
                default { $null }
            }
            if ($script:mode -eq 'success') {
                if ($failure -or $receipt.statusPath -cne 'mock-status.json') { throw "Valid receipt failed: $failure" }
            } elseif (-not $failure -or -not $failure.Contains($expectedError)) { throw "Helper failure was not enforced ($script:mode): $failure" }
        }
    }
} finally { [Environment]::SetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', $original, 'Process') }
'Mock Shell bridge cases passed (no native process or install).'
`;
  try {
    const result = cp.spawnSync(powershell, ['-NoProfile', '-NonInteractive', '-Command', script],
      { cwd: root, encoding: 'utf8', env: { ...process.env, WINMNG_SMOKE_BRIDGE_DIR: temporary } });
    assert.equal(result.status, 0, result.stdout + result.stderr);
  } finally {
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});

for (const [mode, flags] of [['CMD', []], ['Shell', ['-FromShell']], ['fresh', ['-FreshInstall']]]) {
  test('background MSI smoke rejects Linux before inputs or installs (' + mode + ')', { skip: !powershell || process.platform === 'win32' }, () => {
    const result = cp.spawnSync(powershell, ['-NoProfile', '-NonInteractive', '-File', smokePath,
      '-Binary', 'missing-new.exe', '-Msi', 'missing-new.msi', ...flags],
    { cwd: root, encoding: 'utf8', env: { ...process.env, OS: 'Linux' } });
    assert.notEqual(result.status, 0);
    assert.match(result.stdout + result.stderr, /requires native Windows/);
    assert.doesNotMatch(result.stdout + result.stderr, /Cannot find path|MSI baseline-install failed/);
  });
}

for (const conflict of [['-PreviousMsi', 'missing-old.msi'], ['-FromShell']]) {
  test('fresh smoke rejects incompatible ' + conflict[0] + ' before any input/Windows access', { skip: !powershell }, () => {
    const result = cp.spawnSync(powershell, ['-NoProfile', '-NonInteractive', '-File', smokePath,
      '-Binary', 'missing-new.exe', '-Msi', 'missing-new.msi', '-FreshInstall', ...conflict],
    { cwd: root, encoding: 'utf8', env: { ...process.env, OS: 'Linux' } });
    assert.notEqual(result.status, 0);
    assert.match(result.stdout + result.stderr, /-FreshInstall cannot be combined with -PreviousMsi or -FromShell/);
    assert.doesNotMatch(result.stdout + result.stderr, /requires native Windows|Cannot find path|MSI baseline-install failed/);
  });
}
