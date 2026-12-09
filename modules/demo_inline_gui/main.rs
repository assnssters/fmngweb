//! Native replacement for the bundled demo's former Python entry point.
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read, Write},
    thread,
    time::Duration,
};
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
fn load_config() -> Value {
    let Ok(file) = File::open("module_config.json") else {
        return Value::Null;
    };
    if file
        .metadata()
        .map(|m| !m.is_file() || m.len() > MAX_CONFIG_BYTES)
        .unwrap_or(true)
    {
        return Value::Null;
    }
    let mut bytes = Vec::new();
    if file
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_CONFIG_BYTES
    {
        return Value::Null;
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}
pub fn run() -> Result<(), String> {
    println!("demo_inline_gui started");
    loop {
        let config = load_config();
        let message = config["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("(no message)");
        let repeat = config["repeat"].as_u64().unwrap_or(1).clamp(1, 1000);
        for i in 0..repeat {
            println!("[cfg] {message:?} ({}/{repeat})", i + 1);
        }
        io::stdout().flush().map_err(|e| e.to_string())?;
        thread::sleep(Duration::from_secs(4));
    }
}
