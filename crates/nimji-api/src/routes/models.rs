use crate::error::{ApiError, ApiOk};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Query, State};
use nimji_core::ModelCatalog;
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
pub struct ModelsQuery {
    /// Set `?refresh=true` to bypass the in-memory cache and re-query Gemini live.
    #[serde(default)]
    pub refresh: bool,
}

/// `GET /api/v1/models` — Lists unlocked Gemini Web models currently available to this account.
///
/// Locked / upsell-gated models are automatically omitted.
pub async fn list_models(
    State(state): State<AppState>,
    Query(query): Query<ModelsQuery>,
) -> Result<Json<ApiOk<ModelCatalog>>, ApiError> {
    let catalog = state.client.list_models(query.refresh).await?;
    Ok(ApiOk::new(catalog))
}
