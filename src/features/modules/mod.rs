mod backend;
pub use backend::*;

pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "modules",
    path: "/app_modules",
    label: "App Modules",
    translation_key: "nav.modules",
    icon: "fa-puzzle-piece",
    order: 40,
};
pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/app_modules", axum::routing::get(page))
        .merge(backend::router())
        .route("/app_modules/{id}", axum::routing::get(detail))
}
async fn page(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(&state, "app_modules.html", minijinja::context! {})
}

async fn detail(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(
        &state,
        "app_module_detail.html",
        minijinja::context! { module_id => id },
    )
}
