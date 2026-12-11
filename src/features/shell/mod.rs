mod backend;
pub use backend::*;

pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "shell",
    path: "/shell",
    label: "Console",
    translation_key: "nav.console",
    icon: "fa-terminal",
    order: 10,
};
pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/shell", axum::routing::get(page))
        .merge(backend::router())
}
async fn page(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(&state, "shell.html", minijinja::context! {})
}
