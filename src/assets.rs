//! Compile-time frontend assets.
//!
//! The release binary runs from a clean directory without external client
//! files. `--root` selects writable data, while these source files remain the
//! canonical editable client assets and are included again on the next build.

/// The templates used by the manager's MiniJinja environment.
pub const TEMPLATES: &[(&str, &str)] = &[
    ("base.html", include_str!("../base.html")),
    ("login.html", include_str!("../login.html")),
    ("index.html", include_str!("../index.html")),
    ("file_manager.html", include_str!("../file_manager.html")),
    ("shell.html", include_str!("../shell.html")),
    ("monitor.html", include_str!("../monitor.html")),
    ("settings.html", include_str!("../settings.html")),
    ("app_modules.html", include_str!("../app_modules.html")),
    (
        "app_module_detail.html",
        include_str!("../app_module_detail.html"),
    ),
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
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_templates_are_embedded_and_named() {
        assert_eq!(TEMPLATES.len(), 9);
        for (name, source) in TEMPLATES {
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
