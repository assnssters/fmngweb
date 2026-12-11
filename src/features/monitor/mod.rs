mod backend;
pub use backend::*;

pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "monitor",
    path: "/monitor",
    label: "Remote Desktop",
    translation_key: "nav.desktop",
    icon: "fa-desktop",
    order: 30,
};

pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/monitor", axum::routing::get(page))
        .merge(backend::router())
}
async fn page(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(&state, "monitor.html", minijinja::context! {})
}
