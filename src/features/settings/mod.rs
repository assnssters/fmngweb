pub const SECTION: crate::builtins::Section = crate::builtins::Section {
    id: "settings",
    path: "/settings",
    label: "Settings",
    translation_key: "nav.settings",
    icon: "fa-cog",
    order: 50,
};

pub fn router() -> axum::Router<crate::AppState> {
    axum::Router::new()
        .route("/settings", axum::routing::get(page))
        .route(
            "/api/server/settings",
            axum::routing::get(server_settings).put(save_server_settings),
        )
}
async fn page(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<axum::response::Html<String>, crate::ApiError> {
    crate::render(&state, "settings.html", minijinja::context! {})
}

use crate::{ApiError, AppState};
use axum::{extract::State, http::StatusCode};
use serde_json::json;

async fn server_settings(
    State(s): State<AppState>,
) -> Result<axum::Json<serde_json::Value>, ApiError> {
    let config = tokio::task::spawn_blocking(move || crate::config::load(&s.root))
        .await
        .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    Ok(axum::Json(
        json!({"http":config.http,"restart_required":true}),
    ))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerSettingsPatch {
    http: crate::config::HttpConfig,
}

async fn save_server_settings(
    State(s): State<AppState>,
    axum::Json(patch): axum::Json<ServerSettingsPatch>,
) -> Result<axum::Json<serde_json::Value>, ApiError> {
    let config = tokio::task::spawn_blocking(move || {
        // Validate now so an invalid key/certificate cannot break the next
        // launch after a successful settings save. Never return key contents.
        crate::transport::load_tls(&s.root, &patch.http)?;
        crate::config::update(&s.root, |config| {
            config.http = patch.http;
            Ok(())
        })
    })
    .await
    .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(axum::Json(
        json!({"http":config.http,"restart_required":true}),
    ))
}
