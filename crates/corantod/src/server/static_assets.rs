use axum::extract::{Request, State};
use axum::http::header::ACCEPT;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::error::HttpError;

use super::AppState;

pub(super) async fn static_assets_handler(State(state): State<AppState>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let wants_html = req
        .headers()
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));

    let index_path = state.http.static_dir.join("index.html");
    let serve_dir = ServeDir::new(&state.http.static_dir);
    let is_spa_fallback = is_spa_navigation_request(&method, &path, wants_html);

    let fallback_req = if is_spa_fallback {
        Request::builder()
            .method(method)
            .uri("/index.html")
            .body(axum::body::Body::empty())
            .ok()
    } else {
        None
    };

    match serve_dir.oneshot(req).await {
        Ok(resp) if resp.status() != StatusCode::NOT_FOUND => resp.into_response(),
        Ok(_) if is_spa_fallback => {
            if let Some(index_req) = fallback_req {
                match ServeFile::new(index_path).oneshot(index_req).await {
                    Ok(resp) => resp.into_response(),
                    Err(_) => {
                        HttpError::not_found("not_found", "static asset not found").into_response()
                    }
                }
            } else {
                HttpError::not_found("not_found", "static asset not found").into_response()
            }
        }
        Ok(_) => HttpError::not_found("not_found", "static asset not found").into_response(),
        Err(_) => {
            HttpError::internal("static_error", "failed to serve static asset").into_response()
        }
    }
}

/// Only `GET`/`HEAD` requests explicitly accepting `text/html` without a
/// non-HTML asset file extension fall back to the SPA `index.html`.
/// Known SPA application route prefixes (`/items/`, `/settings`, `/workbench`)
/// always fall back even when a dynamic segment (such as an item ID) contains
/// a dot.
pub(super) fn is_spa_navigation_request(method: &Method, path: &str, wants_html: bool) -> bool {
    if !wants_html || !matches!(*method, Method::GET | Method::HEAD) {
        return false;
    }
    if path.starts_with("/items/")
        || path == "/settings"
        || path.starts_with("/settings/")
        || path == "/workbench"
    {
        return true;
    }
    let last_segment = path.rsplit('/').next().unwrap_or("");
    if let Some((_stem, ext)) = last_segment.rsplit_once('.') {
        if !ext.is_empty() && !ext.eq_ignore_ascii_case("html") {
            return false;
        }
    }
    true
}

pub(super) async fn missing_static_assets_handler(req: Request) -> Response {
    let message =
        "Coranto frontend assets are not built yet. Run the frontend build or pass --static-dir.";
    let wants_json = req
        .headers()
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("application/json"));

    if wants_json {
        HttpError::service_unavailable("frontend_not_built", message).into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, message).into_response()
    }
}
