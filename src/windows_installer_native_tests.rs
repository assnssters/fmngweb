// Windows API/helper tests only: no MSI execution, SCM changes, elevation,
// parent-process environment changes, or access to application/user data.
// The raw MSI transport probe spawns only this test executable, not msiexec.

use super::*;
use std::{
    fs::OpenOptions,
    os::windows::fs::OpenOptionsExt,
    sync::{Barrier, mpsc},
    thread,
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE},
    System::Environment::GetCommandLineW,
};

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> io::Result<Self> {
        for _ in 0..16 {
            let path = std::env::temp_dir().join(format!(
                "winmng-installer-test-{}-{}",
                std::process::id(),
                crate::random_id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Could not create a unique installer test directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        // Only remove the directory this fixture successfully created.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_published(directory: &Path, expected: &Status) -> io::Result<Vec<u8>> {
    let bytes = fs::read(directory.join("status.json"))?;
    let actual: Status = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    assert_eq!(
        serde_json::to_value(&actual).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(bytes, serde_json::to_vec(expected).unwrap());
    assert!(
        !directory.join("status.tmp").exists(),
        "A successful publication must consume its temporary file"
    );
    Ok(bytes)
}

fn service_fixture(directory: &Path) -> io::Result<(Installed, Vec<String>)> {
    let install_folder = directory.join("Program Files & Tiếng Việt");
    let data_folder = directory.join("Dữ liệu & !");
    fs::create_dir(&install_folder)?;
    fs::create_dir(&data_folder)?;
    let executable = install_folder.join("winmng.exe");
    // This is just a local path-identity fixture, never an executable to run.
    fs::write(&executable, b"installer service configuration test fixture")?;
    // Product.wxs uses --root "[DATADIR]." (DATADIR ends with a separator).
    let root = format!(r"{}\.", data_folder.display());
    let command = format!(
        "{} --windows-service --root {}",
        quote(executable.to_str().expect("Unicode fixture path")),
        quote(&root)
    );
    let arguments = command_line(&command)?;
    Ok((
        Installed {
            install_folder,
            data_folder,
            service: true,
            path: false,
        },
        arguments,
    ))
}

#[test]
fn command_line_roundtrips_quoted_unicode_metacharacters_and_empty_arguments() -> io::Result<()> {
    // Keep argv[0] a valid executable spelling; embedded quotes are arguments,
    // not executable names. Nothing in this test is executed by a shell.
    let args = [
        r"C:\Thư mục & !\winmng.exe",
        "",
        "plain",
        " spaces before and after ",
        "tab\tand\nnewline",
        "Tiếng Việt 日本語 😀 e\u{301}",
        "& | < > ^ %PATH% !delayed! $(command) ; 'single' `backtick`",
        "embedded \"double\" quotes",
        r#"backslash\"quote"#,
        r"C:\dữ liệu with spaces\",
        r"C:\two trailing slashes\\",
        "",
        "--last",
    ];
    let line = args.map(quote).join(" ");
    assert_eq!(command_line(&line)?, args);
    Ok(())
}

#[test]
fn command_line_roundtrips_backslash_runs_before_quotes_and_at_argument_end() -> io::Result<()> {
    for count in 0..=8 {
        let slashes = "\\".repeat(count);
        let args = [
            r"C:\Native tests\winmng.exe".to_owned(),
            format!("prefix{slashes}\"suffix"),
            format!("two quotes{slashes}\"\"after"),
            format!("with spaces {slashes}"),
            format!("\"{slashes}\""),
            slashes.clone(),
            format!("trailing quote\"{slashes}"),
        ];
        let line = args
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(command_line(&line)?, args, "Backslash run: {count}");
    }
    Ok(())
}

#[test]
fn msi_raw_command_line_child_probe() -> io::Result<()> {
    let Some(expected) = std::env::var_os("WINMNG_MSI_RAW_TEST_EXPECTED") else {
        // The parent test explicitly selects this probe in a child process.
        return Ok(());
    };
    // Read what CreateProcessW delivered, not Rust argv/CommandLineToArgvW's
    // CRT interpretation. This checks transport only, not native MSI parsing.
    let actual = unsafe { pointer_string(GetCommandLineW()) }?;
    assert_eq!(OsStr::new(&actual), expected);
    println!("WINMNG_MSI_RAW_TEST_OK");
    Ok(())
}

#[test]
fn msi_raw_arg_reaches_native_process_unchanged_without_crt_reserialization() -> io::Result<()> {
    let executable = plain_path(&std::env::current_exe()?)?;
    let probe = "windows_installer::native::tests::msi_raw_command_line_child_probe";
    for (package, log, root) in [
        (r"C:\staged\package.msi", r"C:\staged\msi.log", None),
        (
            r"C:\Tiếng Việt 日本語 😀\new package.msi",
            r"C:\logs & ^ %PATH% !delayed!\install log.txt",
            Some(r"C:\dữ liệu with spaces\"),
        ),
        (
            r"C:\legal $(); 'single' `backtick` +,;=@[]{}\new.msi",
            r"C:\log WINMNG_PASSWORD=other ADDTOPATH=1\install.log",
            Some(r"C:\data WINMNG_PASSWORD=other ADDTOPATH=1\"),
        ),
        // Deliberately include trailing separators on file-parameter spellings
        // too: no filesystem/MSI access is performed, only exact raw transport.
        (r"C:\trailing package\", r"C:\trailing log\", Some(r"C:\")),
        (
            r"C:\two trailing slashes\\",
            r"C:\two trailing slashes\\",
            Some(r"C:\two trailing slashes\\"),
        ),
        (
            "C:/forward slashes/new.msi",
            "C:/logs/new.log",
            Some("C:/data/"),
        ),
    ] {
        let tail = msi_arguments(
            &executable,
            Path::new(package),
            Path::new(log),
            root.map(Path::new),
        )?;
        let production = msi_command(
            &executable,
            Path::new(package),
            Path::new(log),
            root.map(Path::new),
        )?;
        assert_eq!(production.get_program(), executable.as_os_str());
        assert_eq!(
            production.get_args().collect::<Vec<_>>(),
            [OsStr::new(&tail)]
        );
        // Harness controls precede the MSI tail so even a trailing backslash's
        // *CRT* interpretation cannot swallow the exact-test selector. Use the
        // same raw_arg transport as msi_command with its production-built tail.
        let expected = format!(
            "\"{}\" --exact {probe} --nocapture {tail}",
            executable.to_str().expect("Validated executable")
        );
        let mut child = Command::new(&executable)
            .args(["--exact", probe, "--nocapture"])
            .raw_arg(&tail)
            .env("WINMNG_MSI_RAW_TEST_EXPECTED", &expected)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 20_000) } != WAIT_OBJECT_0 {
            child.kill()?; // Only this owned test subprocess, never an app/SCM PID.
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Raw MSI test subprocess timed out",
            ));
        }
        let output = child.wait_with_output()?;
        assert!(
            output.status.success(),
            "Raw command-line probe failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("WINMNG_MSI_RAW_TEST_OK"),
            "The native child probe must actually execute, not match zero tests"
        );
    }
    Ok(())
}

#[test]
fn msi_raw_builder_rejects_non_unicode_windows_paths_in_all_slots() {
    let bad = PathBuf::from(OsString::from_wide(&[
        b'C' as u16,
        b':' as u16,
        b'\\' as u16,
        0xd800,
    ]));
    let good = Path::new(r"C:\fixture");
    for slot in 0..4 {
        let mut paths = [good; 4];
        paths[slot] = &bad;
        assert_eq!(
            msi_command(paths[0], paths[1], paths[2], Some(paths[3]))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput,
            "slot {slot}"
        );
    }
}

#[test]
fn plain_path_converts_canonical_verbatim_temp_directories_to_ordinary_paths() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let child = directory.path().join("Tiếng Việt & ! (dữ liệu)");
    fs::create_dir(&child)?;
    let canonical = fs::canonicalize(&child)?;
    let canonical_text = canonical.to_str().expect("Unicode test directory");
    let ordinary_text = canonical_text
        .strip_prefix(r"\\?\")
        .expect("Windows canonicalization must produce a verbatim path");
    assert_eq!(
        ordinary_text.as_bytes().get(1),
        Some(&b':'),
        "This test requires a local drive-letter temporary directory"
    );

    let ordinary = plain_path(&canonical)?;
    assert_eq!(ordinary, Path::new(ordinary_text));
    assert!(!ordinary.to_string_lossy().starts_with(r"\\?\"));
    assert_eq!(fs::canonicalize(&ordinary)?, canonical);
    assert_eq!(plain_path(&ordinary)?, ordinary);
    Ok(())
}

#[test]
fn plain_path_rejects_unc_and_device_namespaces() {
    // An invalid hostname character makes the metadata probe fail locally,
    // without resolving/contacting an actual UNC server or requiring SMB.
    let host = format!("winmng|{}", crate::random_id());
    let paths = [
        format!(r"\\{host}\share\data"),
        format!(r"\\?\UNC\{host}\share\data"),
        r"\\.\NUL".to_owned(),
        r"\\?\GLOBALROOT\Device\Null".to_owned(),
        format!(r"\\.\pipe\winmng-test-{}", crate::random_id()),
    ];
    for path in paths {
        assert!(
            plain_path(Path::new(&path)).is_err(),
            "Installer accepted a non-drive-letter namespace: {path:?}"
        );
    }
}

#[test]
fn plain_path_rejects_msi_property_and_receipt_ambiguities() {
    for path in [
        "C:\\new\" DATADIR=other",
        "C:\\new\0ignored",
        "C:\\new\r\nStatus: forged",
        "C:\\new<name>",
        "C:\\new|name",
        "C:\\new?name",
        "C:\\new*name",
        "C:\\new:stream",
    ] {
        assert!(
            plain_path(Path::new(path)).is_err(),
            "Accepted ambiguous Windows path: {path:?}"
        );
    }
}

#[test]
fn verify_service_configuration_accepts_wix_root_dot_and_system_account_case() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let (expected, arguments) = service_fixture(directory.path())?;
    assert!(arguments[3].ends_with(r"\."));
    for account in [
        "LocalSystem",
        "lOcAlSyStEm",
        r"NT AUTHORITY\SYSTEM",
        r"nt authority\system",
    ] {
        verify_service_configuration(SERVICE_WIN32_OWN_PROCESS, account, &arguments, &expected)?;
    }
    let mut ordinary_root = arguments;
    ordinary_root[3] = expected.data_folder.to_str().unwrap().into();
    verify_service_configuration(
        SERVICE_WIN32_OWN_PROCESS,
        "LocalSystem",
        &ordinary_root,
        &expected,
    )?;
    Ok(())
}

#[test]
fn verify_service_configuration_rejects_changed_identity_mode_or_arguments() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let (expected, arguments) = service_fixture(directory.path())?;

    for account in [
        "",
        "LocalService",
        "NetworkService",
        r".\Administrator",
        r"DOMAIN\LocalSystem",
    ] {
        assert!(
            verify_service_configuration(SERVICE_WIN32_OWN_PROCESS, account, &arguments, &expected)
                .is_err(),
            "Accepted a different service account: {account:?}"
        );
    }
    for service_type in [
        0,
        SERVICE_WIN32_SHARE_PROCESS,
        SERVICE_WIN32_OWN_PROCESS | 0x100, // SERVICE_INTERACTIVE_PROCESS
    ] {
        assert!(
            verify_service_configuration(service_type, "LocalSystem", &arguments, &expected)
                .is_err(),
            "Accepted a different service type: {service_type:#x}"
        );
    }

    let other_install = directory.path().join("manual install");
    let other_root = directory.path().join("different data");
    fs::create_dir(&other_install)?;
    fs::create_dir(&other_root)?;
    let other_executable = other_install.join("winmng.exe");
    fs::write(&other_executable, b"not the MSI-owned executable")?;

    let mut wrong_executable = arguments.clone();
    wrong_executable[0] = other_executable.to_str().unwrap().into();
    let mut wrong_root = arguments.clone();
    wrong_root[3] = other_root.to_str().unwrap().into();
    let mut extra_arguments = arguments.clone();
    extra_arguments.push("--allow-remote-input".into());
    let mut missing_mode = arguments.clone();
    missing_mode.remove(1);
    let mut wrong_mode = arguments.clone();
    wrong_mode[1] = "--background".into();
    let mut wrong_root_flag = arguments.clone();
    wrong_root_flag[2] = "--data-directory".into();
    let mut missing_root = arguments;
    missing_root.pop();

    for (description, changed) in [
        (
            "different executable with the same basename",
            wrong_executable,
        ),
        ("different root", wrong_root),
        ("extra arguments", extra_arguments),
        ("missing service mode", missing_mode),
        ("different mode", wrong_mode),
        ("different root flag", wrong_root_flag),
        ("missing root value", missing_root),
        ("empty command line", Vec::new()),
    ] {
        let error = verify_service_configuration(
            SERVICE_WIN32_OWN_PROCESS,
            "LocalSystem",
            &changed,
            &expected,
        )
        .expect_err(description);
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{description}");
    }
    Ok(())
}

#[test]
fn write_status_atomically_replaces_json_and_preserves_open_snapshots() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let initial = Status::new("ready", None, None);
    write_status(directory.path(), &initial)?;
    let mut previous = assert_published(directory.path(), &initial)?;

    for next in [
        Status::new(
            "failed",
            Some(1603),
            Some("Tiếng Việt 😀 & ! \\\"quoted\\\"\n".repeat(128)),
        ),
        Status::new("done", Some(3010), None),
        Status::new("done", Some(0), None),
    ] {
        let mut snapshot = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(directory.path().join("status.json"))?;
        write_status(directory.path(), &next)?;
        let mut snapshot_bytes = Vec::new();
        snapshot.read_to_end(&mut snapshot_bytes)?;
        assert_eq!(
            snapshot_bytes, previous,
            "Replacing the published name must not truncate an existing reader's file"
        );
        previous = assert_published(directory.path(), &next)?;
    }
    Ok(())
}

#[test]
fn write_status_retries_a_reader_lock_released_after_150ms() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let initial = Status::new("ready", None, None);
    let next = Status::new("installing", None, None);
    write_status(directory.path(), &initial)?;
    let previous = assert_published(directory.path(), &initial)?;
    let published = directory.path().join("status.json");
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&published)?;
    let barrier = Barrier::new(2);
    let hold = Duration::from_millis(150);

    let (result, elapsed, while_locked) = thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let started = Instant::now();
            barrier.wait();
            let result = write_status(directory.path(), &next);
            (result, started.elapsed())
        });
        barrier.wait();
        thread::sleep(hold);
        let while_locked = fs::read(&published);
        // Release before joining or asserting, including failure paths.
        drop(lock);
        let (result, elapsed) = writer.join().expect("Status writer panicked");
        (result, elapsed, while_locked)
    });

    assert_eq!(while_locked?, previous);
    result?;
    assert!(
        elapsed >= hold,
        "Publication completed while locked: {elapsed:?}"
    );
    // Leave scheduling headroom for loaded Windows CI, not an exact sleep test.
    assert!(
        elapsed < Duration::from_secs(6),
        "Retry was not bounded: {elapsed:?}"
    );
    assert_published(directory.path(), &next)?;
    Ok(())
}

#[test]
fn write_status_times_out_without_corrupting_json_and_succeeds_after_unlock() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let initial = Status::new(
        "ready",
        None,
        Some("previous valid JSON — giữ nguyên".into()),
    );
    let blocked = Status::new("restarting", Some(3010), None);
    write_status(directory.path(), &initial)?;
    let previous = assert_published(directory.path(), &initial)?;
    let published = directory.path().join("status.json");
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&published)?;

    let (outcome, while_locked) = thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let path = directory.path();
        let blocked = &blocked;
        let writer = scope.spawn(move || {
            let started = Instant::now();
            let result = write_status(path, blocked);
            let _ = tx.send((result, started.elapsed()));
        });
        // Keep the handle open for the entire two-second retry budget. If a
        // regression retries indefinitely, release it before joining/failing.
        let outcome = rx.recv_timeout(Duration::from_secs(6));
        let while_locked = fs::read(&published);
        drop(lock);
        writer.join().expect("Status writer panicked");
        (outcome, while_locked)
    });

    let (result, elapsed) = outcome.expect("Status publication exceeded its bounded retry budget");
    let error = result.expect_err("A reader without FILE_SHARE_DELETE must block replacement");
    assert!(
        matches!(error.raw_os_error(), Some(code) if code == ERROR_SHARING_VIOLATION as i32 || code == ERROR_ACCESS_DENIED as i32),
        "Unexpected replacement failure: {error}"
    );
    assert!(
        elapsed >= Duration::from_secs(2),
        "Retry stopped too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(6),
        "Retry was not bounded: {elapsed:?}"
    );
    let unchanged = while_locked?;
    assert_eq!(unchanged, previous);
    let _: Status = serde_json::from_slice(&unchanged).map_err(io::Error::other)?;

    // A different next status must supersede any temporary bytes left behind
    // by the failed publication, not accidentally publish the blocked status.
    let next = Status::new("done", Some(0), None);
    write_status(directory.path(), &next)?;
    assert_published(directory.path(), &next)?;
    Ok(())
}

#[test]
fn worker_json_reads_reject_oversized_files_but_allow_the_exact_limit() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let file = directory.path().join("bounded.json");
    let mut bytes = vec![b' '; MAX_PLAN as usize];
    bytes[..2].copy_from_slice(b"{}");
    fs::write(&file, &bytes)?;
    assert_eq!(
        read_json::<serde_json::Value>(&file)?,
        serde_json::json!({})
    );
    bytes.push(b' ');
    fs::write(&file, &bytes)?;
    assert_eq!(
        read_json::<serde_json::Value>(&file).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    Ok(())
}

#[test]
fn optional_log_export_never_clobbers_an_existing_destination() -> io::Result<()> {
    let directory = TempDirectory::new()?;
    let source = directory.path().join("private.log");
    let destination = directory.path().join("export.log");
    let bytes = b"Synthetic MSI log\r\n";
    fs::write(&source, bytes)?;
    fs::write(&destination, b"original fixture")?;
    assert!(export_log(&source, &destination).is_err());
    assert_eq!(fs::read(&destination)?, b"original fixture");
    assert_eq!(fs::read(&source)?, bytes);
    let new = directory.path().join("new.log");
    export_log(&source, &new)?;
    assert_eq!(fs::read(new)?, bytes);
    Ok(())
}
