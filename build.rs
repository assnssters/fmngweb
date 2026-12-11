use std::{env, fs, path::PathBuf};

fn main() {
    let source = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("src/features");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rustc-check-cfg=cfg(winmng_feature, values(any()))");
    let mut features = Vec::new();
    if source.is_dir() {
        for entry in fs::read_dir(&source).expect("read source features") {
            let path = entry.expect("feature entry").path();
            if path.is_dir() && path.join("mod.rs").is_file() {
                let name = path
                    .file_name()
                    .unwrap()
                    .to_str()
                    .expect("UTF-8 feature name")
                    .to_owned();
                assert!(
                    name.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                    "invalid feature name: {name}"
                );
                features.push((name, path));
            }
        }
    }
    features.sort_by(|a, b| a.0.cmp(&b.0));
    let mut modules = String::new();
    let mut registry = String::from("pub const SECTIONS: &[Section] = &[\n");
    let mut templates = Vec::new();
    let mut static_assets = Vec::new();
    for (name, path) in &features {
        println!("cargo:rustc-cfg=winmng_feature=\"{name}\"");
        modules.push_str(&format!(
            "#[path = {:?}]\nmod {name};\n",
            path.join("mod.rs")
        ));
        registry.push_str(&format!("crate::{name}::SECTION,\n"));
        let mut entries = fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>();
        entries.sort();
        for file in entries {
            if file.extension().is_some_and(|ext| ext == "html") {
                templates.push((file.file_name().unwrap().to_str().unwrap().to_owned(), file));
            }
        }
        let assets = path.join("static");
        if assets.is_dir() {
            for entry in fs::read_dir(assets).expect("read feature static assets") {
                let file = entry.unwrap().path();
                if file.is_file() {
                    static_assets.push((
                        format!(
                            "features/{name}/{}",
                            file.file_name().unwrap().to_str().unwrap()
                        ),
                        file,
                    ));
                }
            }
        }
    }
    registry
        .push_str("] ;\npub fn router() -> axum::Router<crate::AppState> {\naxum::Router::new()\n");
    for (name, _) in &features {
        registry.push_str(&format!(".merge(crate::{name}::router())\n"));
    }
    registry.push_str("}\npub const TEMPLATES: &[(&str, &str)] = &[\n");
    templates.sort_by(|a, b| a.0.cmp(&b.0));
    for pair in templates.windows(2) {
        assert_ne!(pair[0].0, pair[1].0, "duplicate feature template");
    }
    for (name, file) in templates {
        registry.push_str(&format!("({name:?}, include_str!({file:?})),\n"));
    }
    registry.push_str("];\npub const STATIC_ASSETS: &[(&str, &[u8])] = &[\n");
    static_assets.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, file) in static_assets {
        registry.push_str(&format!("({name:?}, include_bytes!({file:?})),\n"));
    }
    registry.push_str("];\n");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(output.join("feature_modules.rs"), modules).unwrap();
    fs::write(output.join("feature_registry.rs"), registry).unwrap();
}
