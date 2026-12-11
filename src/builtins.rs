//! Built-in source features. Cargo discovers directories; runtime needs no source files.
#[derive(Clone, Copy, serde::Serialize)]
pub struct Section {
    pub id: &'static str,
    pub path: &'static str,
    pub label: &'static str,
    pub translation_key: &'static str,
    pub icon: &'static str,
    pub order: u8,
}

include!(concat!(env!("OUT_DIR"), "/feature_registry.rs"));

pub fn sections() -> Vec<Section> {
    let mut sections = SECTIONS.to_vec();
    sections.sort_by_key(|section| section.order);
    sections
}

pub fn enabled(name: &str) -> bool {
    SECTIONS.iter().any(|section| section.id == name)
}

pub fn home() -> &'static str {
    SECTIONS
        .iter()
        .min_by_key(|section| section.order)
        .map_or("/", |section| section.path)
}
