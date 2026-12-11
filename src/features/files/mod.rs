mod backend;
pub use backend::*;

pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "files",
    path: "/file_manager",
    label: "File Manager",
    translation_key: "nav.files",
    icon: "fa-folder-open",
    order: 20,
};
pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/file_manager", axum::routing::get(page))
        .merge(backend::router())
}
async fn page(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(&state, "file_manager.html", minijinja::context! {})
}
