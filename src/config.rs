//! Small, persistent server settings in the user's data directory.
use serde::{Deserialize, Serialize};
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    path::Path,
};

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub relay_port: u16,
    pub server: Option<String>,
    pub terminal_home: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            // Keep the web service away from privileged ports by default. Both
            // values remain configurable through config.json or CLI flags.
            port: 8765,
            relay_port: 8766,
            server: None,
            terminal_home: None,
        }
    }
}

pub fn load(root: &Path) -> io::Result<Config> {
    let path = root.join("config.json");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            let config = Config::default();
            file.write_all(&serde_json::to_vec_pretty(&config)?)?;
            file.sync_all()?;
            Ok(config)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let file = std::fs::File::open(&path)?;
            const LIMIT: u64 = 64 * 1024;
            let mut bytes = Vec::new();
            file.take(LIMIT + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > LIMIT {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "config.json exceeds 64 KiB",
                ));
            }
            serde_json::from_slice(&bytes).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", path.display()),
                )
            })
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_defaults_and_preserves_custom_configuration() {
        let root = std::env::temp_dir().join(format!("winmng-config-{}", crate::random_id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(load(&root).unwrap().port, 8765);
        let custom = br#"{"port":12345,"server":"https://relay.example"}"#;
        std::fs::write(root.join("config.json"), custom).unwrap();
        let config = load(&root).unwrap();
        assert_eq!(config.port, 12345);
        assert_eq!(config.host, "0.0.0.0");
        assert_eq!(std::fs::read(root.join("config.json")).unwrap(), custom);
        std::fs::remove_dir_all(root).unwrap();
    }
}
