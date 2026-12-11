//! Embeds `web/dist` directly into `oxidited.exe` in release builds using `rust-embed` v8,
//! while reading from disk automatically in debug builds (or when `OXIDITE_WEB_DIR` is set).
//!
//! Production behaviors:
//! - Content-hashed `/assets/*` files get `Cache-Control: public, max-age=31536000, immutable`.
//! - `index.html` and `manifest.webmanifest` get `Cache-Control: no-cache` so phones pick up
//!   new frontend bundles immediately after upgrading `oxidited.exe`.
//! - Strong SHA-256 `ETag` with `304 Not Modified` on matching `If-None-Match`.
//! - Strict SPA fallback: NEVER serves `index.html` for `/api/*`, `/ws*`, or missing files
//!   with extensions (e.g., `/logos/missing.svg` properly returns `404` so monogram fallbacks work).
//! - Path traversal protection on optional `OXIDITE_WEB_DIR` runtime overrides.

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, Uri, header};
use rust_embed::Embed;

/// Path is resolved relative to `crates/oxidite-server/Cargo.toml` (`../../web/dist`).
#[derive(Embed)]
#[folder = "../../web/dist"]
struct WebDist;

/// Axum fallback handler serving embedded `web/dist` (or `OXIDITE_WEB_DIR` override).
pub async fn serve_embedded_web(method: Method, uri: Uri, headers: HeaderMap) -> Response<Body> {
    if method != Method::GET && method != Method::HEAD {
        return status_response(StatusCode::METHOD_NOT_ALLOWED);
    }

    let raw_path = uri.path().trim_start_matches('/');

    // Never hijack API or WebSocket paths with SPA index.html
    if raw_path == "api"
        || raw_path.starts_with("api/")
        || raw_path == "ws"
        || raw_path.starts_with("ws/")
    {
        return status_response(StatusCode::NOT_FOUND);
    }

    let requested = if raw_path.is_empty() {
        "index.html"
    } else if raw_path == "console" || raw_path == "console/" {
        "console.html"
    } else {
        if sanitize_relative_path(raw_path).is_none() {
            return status_response(StatusCode::BAD_REQUEST);
        }
        raw_path
    };

    // Optional runtime override (`OXIDITE_WEB_DIR`) for rapid UI testing without recompiling
    if let Ok(override_dir) = std::env::var("OXIDITE_WEB_DIR")
        && !override_dir.trim().is_empty()
    {
        return serve_from_disk(
            Path::new(override_dir.trim()),
            requested,
            method == Method::HEAD,
        )
        .await;
    }

    // 1. Exact embedded file match
    if let Some(file) = WebDist::get(requested) {
        return build_embedded_response(requested, file, &headers, method == Method::HEAD);
    }

    // 2. If the path looks like a missing static asset (has a file extension like `.svg`, `.js`,
    //    `.png`, `.css`, `.map`), return real 404 rather than HTML.
    if looks_like_file_asset(requested) {
        return status_response(StatusCode::NOT_FOUND);
    }

    // 3. SPA route fallback -> serve `index.html`
    match WebDist::get("index.html") {
        Some(index) => {
            build_embedded_response("index.html", index, &headers, method == Method::HEAD)
        }
        None => status_response(StatusCode::NOT_FOUND),
    }
}

fn build_embedded_response(
    path: &str,
    file: rust_embed::EmbeddedFile,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Response<Body> {
    let etag = format!("\"{}\"", hex_encode(&file.metadata.sha256_hash()));
    let cache_control = cache_control_for(path);
    let content_type = mime_for_path(path);

    if let Some(inm) = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        && (inm.trim() == etag || inm.trim() == "*")
    {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag)
            .header(header::CACHE_CONTROL, cache_control)
            .body(Body::empty())
            .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    let body = if is_head {
        Body::empty()
    } else {
        Body::from(file.data.into_owned())
    };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::ETAG, etag)
        .header(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    if path == "sw.js" {
        builder = builder.header("service-worker-allowed", "/");
    }
    builder
        .body(body)
        .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR))
}

async fn serve_from_disk(base: &Path, requested: &str, is_head: bool) -> Response<Body> {
    let Some(rel) = sanitize_relative_path(requested) else {
        return status_response(StatusCode::BAD_REQUEST);
    };

    let Ok(canon_base) = tokio::fs::canonicalize(base).await else {
        return status_response(StatusCode::NOT_FOUND);
    };
    let candidate = canon_base.join(&rel);
    let target = if tokio::fs::metadata(&candidate)
        .await
        .map(|m| m.is_file())
        .unwrap_or(false)
    {
        (requested.to_string(), candidate)
    } else if looks_like_file_asset(requested) {
        return status_response(StatusCode::NOT_FOUND);
    } else {
        ("index.html".to_string(), canon_base.join("index.html"))
    };

    // Prevent symlink escape outside OXIDITE_WEB_DIR
    let Ok(canon_target) = tokio::fs::canonicalize(&target.1).await else {
        return status_response(StatusCode::NOT_FOUND);
    };
    if !canon_target.starts_with(&canon_base) {
        return status_response(StatusCode::FORBIDDEN);
    }

    let Ok(bytes) = tokio::fs::read(&canon_target).await else {
        return status_response(StatusCode::NOT_FOUND);
    };

    let body = if is_head {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_path(&target.0))
        .header(header::CACHE_CONTROL, "no-cache")
        .header(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    if target.0 == "sw.js" {
        builder = builder.header("service-worker-allowed", "/");
    }
    builder
        .body(body)
        .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR))
}

fn sanitize_relative_path(raw: &str) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(seg) => {
                // Never serve hidden dotfiles (e.g. .env, .git/config) or Windows NTFS ADS (`::$DATA`)
                let s = seg.to_str()?;
                if (s.starts_with('.') && s != ".well-known") || s.contains(':') {
                    return None;
                }
                clean.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn looks_like_file_asset(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|seg| seg.contains('.'))
}

fn cache_control_for(path: &str) -> &'static str {
    if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else if path == "index.html"
        || path == "console.html"
        || path == "sw.js"
        || path.ends_with(".webmanifest")
    {
        "no-cache"
    } else {
        "public, max-age=3600"
    }
}

fn mime_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn status_response(status: StatusCode) -> Response<Body> {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .expect("static status response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_cache_headers_and_file_extensions() {
        assert_eq!(
            cache_control_for("assets/index-AbC123.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control_for("index.html"), "no-cache");
        assert_eq!(cache_control_for("console.html"), "no-cache");
        assert_eq!(cache_control_for("manifest.webmanifest"), "no-cache");
        assert!(looks_like_file_asset("logos/codex.svg"));
        assert!(!looks_like_file_asset("sessions/abc123"));
    }

    #[test]
    fn blocks_path_traversal_and_dotfiles_for_disk_override() {
        assert!(sanitize_relative_path("../../etc/passwd").is_none());
        assert!(sanitize_relative_path(".env").is_none());
        assert!(sanitize_relative_path(".git/config").is_none());
        assert!(sanitize_relative_path(".well-known/security.txt").is_some());
        assert!(sanitize_relative_path("assets/app.js").is_some());
    }
}
