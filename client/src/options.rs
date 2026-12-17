use crate::renderer::RenderPreference;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Options {
    pub endpoint: String,
    pub verify_cert: bool,
    pub render: RenderPreference,
    pub decoder: String,
    pub password_file: Option<PathBuf>,
    pub smoke_ui: Option<PathBuf>,
    pub smoke_api: bool,
    pub initial_tab: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            verify_cert: false,
            render: RenderPreference::Auto,
            decoder: "auto".into(),
            password_file: None,
            smoke_ui: None,
            smoke_api: false,
            initial_tab: "dashboard".into(),
        }
    }
}

impl Options {
    pub fn parse() -> Result<Option<Self>, String> {
        Self::from_args(std::env::args().skip(1))
    }

    fn from_args(args: impl IntoIterator<Item = String>) -> Result<Option<Self>, String> {
        let mut options = Self {
            decoder: "auto".into(),
            initial_tab: "dashboard".into(),
            ..Default::default()
        };
        let mut args = args.into_iter();
        while let Some(argument) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("{argument} requires a value"))
            };
            match argument.as_str() {
                "--connect" => options.endpoint = value()?,
                "--verify-cert" => options.verify_cert = true,
                "--render" => options.render = RenderPreference::parse(&value()?)?,
                "--decoder" => {
                    options.decoder = value()?;
                    if !matches!(options.decoder.as_str(), "auto" | "cpu" | "gpu") {
                        return Err("Decoder must be auto, cpu or gpu".into());
                    }
                }
                "--password-file" => options.password_file = Some(value()?.into()),
                "--smoke-ui" => options.smoke_ui = Some(value()?.into()),
                "--smoke-api" => options.smoke_api = true,
                "--tab" => {
                    options.initial_tab = value()?;
                    if !matches!(
                        options.initial_tab.as_str(),
                        "dashboard" | "files" | "terminal" | "remote" | "modules" | "settings"
                    ) {
                        return Err("Unknown tab".into());
                    }
                }
                "--help" | "-h" => {
                    println!(
                        "WinMNG native client — Android / Windows / Linux\n\n  --connect IP[:PORT] or URL   Default port: 8765; HTTPS then HTTP\n  --verify-cert              Validate TLS certificates\n  --render auto|cpu|gpu       wgpu adapter selection\n  --decoder auto|cpu|gpu      Remote video decoding\n  --password-file PATH       Read a password without storing it\n  --tab TAB                  Initial native tab\n  --smoke-api                Check authenticated APIs and PTY then exit\n  --smoke-ui REPORT.json     Render and save native UI evidence then exit"
                    );
                    return Ok(None);
                }
                _ => return Err(format!("Unknown argument: {argument}")),
            }
        }
        if options.smoke_api && options.endpoint.is_empty() {
            return Err("--smoke-api requires --connect".into());
        }
        Ok(Some(options))
    }

    pub fn password(&self) -> Result<String, std::io::Error> {
        match &self.password_file {
            Some(path) => {
                let metadata = std::fs::metadata(path)?;
                if metadata.len() > 4096 {
                    return Err(std::io::Error::other("Password file exceeds 4096 bytes"));
                }
                Ok(std::fs::read_to_string(path)?
                    .trim_end_matches(['\r', '\n'])
                    .into())
            }
            None => Ok(String::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_modes_and_missing_values() {
        for args in [
            vec!["--render", "bogus"],
            vec!["--connect"],
            vec!["--decoder", "html"],
            vec!["--smoke-api"],
        ] {
            assert!(Options::from_args(args.into_iter().map(str::to_owned)).is_err());
        }
    }
}
