//! Compile-time frontend assets.
//!
//! The release binary runs from a clean directory without external client
//! files. `--root` selects writable data, while these source files remain the
//! canonical editable client assets and are included again on the next build.

/// Relay web pages are standalone embedded HTML so the relay has no runtime asset dependency.
pub const RELAY_HOME: &str = include_str!("ui/relay_home.html");
pub const RELAY_SETTINGS: &str = include_str!("ui/relay_settings.html");
pub const RELAY_ADMIN: &str = include_str!("ui/relay_admin.html");

/// The templates used by the manager's MiniJinja environment.
pub const TEMPLATES: &[(&str, &str)] = &[
    ("document.html", include_str!("ui/document.html")),
    ("base.html", include_str!("ui/base.html")),
    ("public.html", include_str!("ui/public.html")),
    ("login.html", include_str!("ui/login.html")),
    ("error.html", include_str!("ui/error.html")),
];

/// Return a built-in static asset as `(content_type, bytes)`.
///
/// The path is deliberately limited to the known asset list. This avoids
/// turning a URL into a filesystem lookup and keeps the binary's asset API
/// allocation-free. Both `/static/style.css` and `style.css` are accepted so
/// callers can pass either a routed path or a relative asset name.
pub fn static_asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = path.strip_prefix("static/").unwrap_or(path);
    match path {
        "style.css" => Some((
            "text/css; charset=utf-8",
            include_bytes!("../static/style.css") as &'static [u8],
        )),
        "settings.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/settings.js") as &'static [u8],
        )),
        "navigation.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/navigation.js") as &'static [u8],
        )),
        #[cfg(winmng_feature = "monitor")]
        "remote-media.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/remote-media.js"),
        )),
        #[cfg(winmng_feature = "monitor")]
        "remote-snapshot.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/remote-snapshot.js"),
        )),
        #[cfg(winmng_feature = "monitor")]
        "remote-tools.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/remote-tools.js"),
        )),
        "file-picker.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/file-picker.js") as &'static [u8],
        )),
        "file-picker.css" => Some((
            "text/css; charset=utf-8",
            include_bytes!("../static/file-picker.css") as &'static [u8],
        )),
        "public.css" => Some(("text/css; charset=utf-8", include_bytes!("ui/public.css"))),
        "login.css" => Some(("text/css; charset=utf-8", include_bytes!("ui/login.css"))),
        "public.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("ui/public.js"),
        )),
        "vendor/fontawesome.min.css" => Some((
            "text/css; charset=utf-8",
            include_bytes!("../static/vendor/fontawesome.min.css") as &'static [u8],
        )),
        "vendor/licenses/tabler-LICENSE.md" => Some((
            "text/markdown; charset=utf-8",
            include_bytes!("../static/vendor/licenses/tabler-LICENSE.md") as &'static [u8],
        )),
        "vendor/licenses/ace-LICENSE.txt" => Some((
            "text/plain; charset=utf-8",
            include_bytes!("../static/vendor/licenses/ace-LICENSE.txt") as &'static [u8],
        )),
        "vendor/licenses/fontawesome-LICENSE.txt" => Some((
            "text/plain; charset=utf-8",
            include_bytes!("../static/vendor/licenses/fontawesome-LICENSE.txt") as &'static [u8],
        )),
        "vendor/licenses/chartjs-LICENSE.md" => Some((
            "text/markdown; charset=utf-8",
            include_bytes!("../static/vendor/licenses/chartjs-LICENSE.md") as &'static [u8],
        )),
        "vendor/licenses/xterm-LICENSE.txt" => Some((
            "text/plain; charset=utf-8",
            include_bytes!("../static/vendor/licenses/xterm-LICENSE.txt") as &'static [u8],
        )),
        "vendor/licenses/xterm-addon-fit-LICENSE.txt" => Some((
            "text/plain; charset=utf-8",
            include_bytes!("../static/vendor/licenses/xterm-addon-fit-LICENSE.txt")
                as &'static [u8],
        )),
        "vendor/UPSTREAM_SHA256.json" => Some((
            "application/json; charset=utf-8",
            include_bytes!("../static/vendor/UPSTREAM_SHA256.json") as &'static [u8],
        )),
        "vendor/README.md" => Some((
            "text/markdown; charset=utf-8",
            include_bytes!("../static/vendor/README.md") as &'static [u8],
        )),
        "vendor/tabler.min.css" => Some((
            "text/css; charset=utf-8",
            include_bytes!("../static/vendor/tabler.min.css") as &'static [u8],
        )),
        "vendor/xterm.min.css" => Some((
            "text/css; charset=utf-8",
            include_bytes!("../static/vendor/xterm.min.css") as &'static [u8],
        )),
        "vendor/chart.umd.min.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/chart.umd.min.js") as &'static [u8],
        )),
        "vendor/xterm.min.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/xterm.min.js") as &'static [u8],
        )),
        "vendor/xterm-addon-fit.min.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/xterm-addon-fit.min.js") as &'static [u8],
        )),
        "vendor/webfonts/fa-solid-900.woff2" => Some((
            "font/woff2",
            include_bytes!("../static/vendor/webfonts/fa-solid-900.woff2") as &'static [u8],
        )),
        "vendor/webfonts/fa-regular-400.woff2" => Some((
            "font/woff2",
            include_bytes!("../static/vendor/webfonts/fa-regular-400.woff2") as &'static [u8],
        )),
        "vendor/webfonts/fa-brands-400.woff2" => Some((
            "font/woff2",
            include_bytes!("../static/vendor/webfonts/fa-brands-400.woff2") as &'static [u8],
        )),
        "vendor/webfonts/fa-v4compatibility.woff2" => Some((
            "font/woff2",
            include_bytes!("../static/vendor/webfonts/fa-v4compatibility.woff2") as &'static [u8],
        )),
        "vendor/ace/ace.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/ace.js") as &'static [u8],
        )),
        "vendor/ace/ext-modelist.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/ext-modelist.js") as &'static [u8],
        )),
        "vendor/ace/ext-searchbox.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/ext-searchbox.js") as &'static [u8],
        )),
        "vendor/ace/ext-settings_menu.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/ext-settings_menu.js") as &'static [u8],
        )),
        "vendor/ace/ext-prompt.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/ext-prompt.js") as &'static [u8],
        )),
        "vendor/ace/theme-github_dark.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/theme-github_dark.js") as &'static [u8],
        )),
        "vendor/ace/mode-javascript.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-javascript.js") as &'static [u8],
        )),
        "vendor/ace/mode-json.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-json.js") as &'static [u8],
        )),
        "vendor/ace/mode-html.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-html.js") as &'static [u8],
        )),
        "vendor/ace/mode-css.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-css.js") as &'static [u8],
        )),
        "vendor/ace/mode-scss.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-scss.js") as &'static [u8],
        )),
        "vendor/ace/mode-sh.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-sh.js") as &'static [u8],
        )),
        "vendor/ace/mode-rust.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-rust.js") as &'static [u8],
        )),
        "vendor/ace/mode-python.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-python.js") as &'static [u8],
        )),
        "vendor/ace/mode-c_cpp.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-c_cpp.js") as &'static [u8],
        )),
        "vendor/ace/mode-yaml.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-yaml.js") as &'static [u8],
        )),
        "vendor/ace/mode-markdown.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-markdown.js") as &'static [u8],
        )),
        "vendor/ace/mode-sql.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-sql.js") as &'static [u8],
        )),
        "vendor/ace/mode-text.js" => Some((
            "text/javascript; charset=utf-8",
            include_bytes!("../static/vendor/ace/mode-text.js") as &'static [u8],
        )),
        _ => crate::builtins::STATIC_ASSETS
            .iter()
            .find_map(|(name, bytes)| {
                if *name != path {
                    return None;
                }
                let mime = match name.rsplit('.').next().unwrap_or("") {
                    "css" => "text/css; charset=utf-8",
                    "js" => "text/javascript; charset=utf-8",
                    "svg" => "image/svg+xml",
                    "png" => "image/png",
                    _ => "application/octet-stream",
                };
                Some((mime, *bytes))
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_templates_are_embedded_and_named() {
        assert_eq!(TEMPLATES.len(), 5);
        for (name, source) in TEMPLATES.iter().chain(crate::builtins::TEMPLATES) {
            assert!(name.ends_with(".html"));
            assert!(!source.is_empty(), "embedded template {name} is empty");
        }
    }

    #[test]
    fn css_lookup_accepts_routed_and_relative_paths_only() {
        let (mime, bytes) = static_asset("/static/style.css").unwrap();
        assert_eq!(mime, "text/css; charset=utf-8");
        assert!(bytes.starts_with(b":root"));
        assert_eq!(static_asset("style.css"), Some((mime, bytes)));
        assert!(static_asset("../style.css").is_none());
        assert!(static_asset("static/../style.css").is_none());
        assert!(static_asset("/static/unknown.css").is_none());
    }

    #[test]
    fn settings_script_is_embedded() {
        let (mime, bytes) = static_asset("/static/settings.js").unwrap();
        assert_eq!(mime, "text/javascript; charset=utf-8");
        assert!(!bytes.is_empty());
        assert_eq!(static_asset("settings.js"), Some((mime, bytes)));
        assert!(static_asset("../settings.js").is_none());
    }
}
