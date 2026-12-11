mod backend;
pub use backend::*;

pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "dashboard",
    path: "/",
    label: "Task Manager",
    translation_key: "nav.monitor",
    icon: "fa-server",
    order: 0,
};

pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/", axum::routing::get(page))
        .merge(backend::router())
}
async fn page(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(&state, "index.html", minijinja::context! {})
}
