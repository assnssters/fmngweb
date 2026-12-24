mod backend;
mod lua;
pub use backend::*;
pub use lua::{run_lua_main, run_lua_function};

pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "modules",
    path: "/module_store",
    label: "Module Store",
    translation_key: "nav.modules",
    icon: "fa-puzzle-piece",
    order: 40,
};
pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/module_store", axum::routing::get(page))
        .route("/module_store/{id}", axum::routing::get(detail))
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
    let manifest = state.modules.manifest(&id).await?;
    let name = manifest["name"].as_str().unwrap_or(&id);
    crate::render(
        &state,
        "app_module_detail.html",
        minijinja::context! { module_id => id, module_name => name },
    )
}
