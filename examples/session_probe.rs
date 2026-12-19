#![cfg_attr(windows, allow(dead_code))]

#[cfg(windows)]
#[path = "../src/session_launch.rs"]
mod session_launch;

#[cfg(windows)]
fn main() {
    use session_launch::{LaunchRequest, launch_in_session, list_sessions, state_name};

    let args = std::env::args().collect::<Vec<_>>();
    match args.get(1).map(String::as_str) {
        Some("list") => match list_sessions() {
            Ok(sessions) => {
                for session in sessions {
                    println!(
                        "{:>3}  {:<13} {}",
                        session.id,
                        state_name(session.state),
                        session.name
                    );
                }
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        },
        Some("run") if args.len() >= 4 => {
            let session_id = match args[2].parse::<u32>() {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("Invalid session ID: {error}");
                    std::process::exit(2);
                }
            };
            let command = args[3..].join(" ");
            match launch_in_session(session_id, &LaunchRequest::new(command)) {
                Ok(outcome) => {
                    println!(
                        "OK via={} pid={} session={}",
                        outcome.via, outcome.pid, outcome.session
                    );
                    for line in outcome.log {
                        println!("  {line}");
                    }
                    if let Err(error) = outcome.process.wait(std::time::Duration::from_secs(30)) {
                        eprintln!("Wait failed: {error}");
                        std::process::exit(1);
                    }
                }
                Err(error) => {
                    eprintln!("FAIL: {error}");
                    std::process::exit(1);
                }
            }
        }
        _ => eprintln!("usage: session_probe list | session_probe run <session_id> <cmdline...>"),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("session_probe is available only on Windows");
}
