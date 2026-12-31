//! Serves the embedded single-page web UI.
//!
//! The UI assets live in `src/static` and are compiled into the binary with
//! `rust-embed`, so the container needs no separate static file directory.

use axum::extract::OriginalUri;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "src/static"]
struct Asset;

/// Fallback handler: serve the requested asset, or `index.html` for anything
/// else (so the SPA can use client-side routes). API paths 404.
pub async fn static_handler(OriginalUri(uri): OriginalUri) -> Response {
    let path = uri.path().trim_start_matches('/');

    if path.is_empty() {
        return serve("index.html");
    }
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    if path.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad path").into_response();
    }

    match Asset::get(path) {
        Some(file) => {
            let mime = mime_from_path(path);
            let mut headers = header::HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static(mime),
            );
            // Assets are content-hashless but embedded; short cache is fine.
            headers.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("public, max-age=60"),
            );
            (headers, file.data.into_owned()).into_response()
        }
        None => serve("index.html"),
    }
}

fn serve(name: &str) -> Response {
    match Asset::get(name) {
        Some(file) => {
            let mut headers = header::HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("text/html; charset=utf-8"),
            );
            (headers, file.data.into_owned()).into_response()
        }
        None => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "UI assets are missing from the binary",
        )
            .into_response(),
    }
}

fn mime_from_path(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}