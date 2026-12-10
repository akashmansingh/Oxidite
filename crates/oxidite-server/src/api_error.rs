//! Structured HTTP API error design and backward-compatible pagination helpers.

use axum::{
    Json,
    http::{HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Serialize;

pub const API_VERSION_HEADER: &str = "x-api-version";
pub const API_CURRENT_VERSION: &str = "1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ApiErrorCode {
    Unauthorized,
    Forbidden,
    NotFound,
    BadRequest,
    Conflict,
    RateLimited,
    PayloadTooLarge,
    UnsupportedMediaType,
    BadGateway,
    GatewayTimeout,
    ServiceUnavailable,
    InternalError,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiErrorDetail {
    pub code: ApiErrorCode,
    pub message: String,
    pub status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiErrorBody {
    pub error: ApiErrorDetail,
}

/// Consistent structured API error carrying an HTTP status code, machine-readable `ApiErrorCode`,
/// and safe human-readable message (never leaks internal stack traces or secrets).
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: ApiErrorCode,
    pub message: String,
    pub request_id: Option<String>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            request_id: None,
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorCode::Unauthorized,
            message,
        )
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, ApiErrorCode::Forbidden, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, message)
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ApiErrorCode::BadRequest, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, ApiErrorCode::Conflict, message)
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            ApiErrorCode::RateLimited,
            message,
        )
    }

    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ApiErrorCode::ServiceUnavailable,
            message,
        )
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ApiErrorCode::InternalError,
            message,
        )
    }

    #[must_use]
    pub fn with_request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }
}

impl From<StatusCode> for ApiError {
    fn from(status: StatusCode) -> Self {
        let (code, msg) = match status {
            StatusCode::UNAUTHORIZED => (ApiErrorCode::Unauthorized, "Authentication required"),
            StatusCode::FORBIDDEN => (ApiErrorCode::Forbidden, "Permission denied"),
            StatusCode::NOT_FOUND => (ApiErrorCode::NotFound, "Resource not found"),
            StatusCode::BAD_REQUEST => (ApiErrorCode::BadRequest, "Invalid request"),
            StatusCode::CONFLICT => (ApiErrorCode::Conflict, "Resource conflict"),
            StatusCode::TOO_MANY_REQUESTS => (ApiErrorCode::RateLimited, "Rate limit exceeded"),
            StatusCode::PAYLOAD_TOO_LARGE => (ApiErrorCode::PayloadTooLarge, "Payload too large"),
            StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                (ApiErrorCode::UnsupportedMediaType, "Unsupported media type")
            }
            StatusCode::BAD_GATEWAY => (ApiErrorCode::BadGateway, "Upstream operation failed"),
            StatusCode::GATEWAY_TIMEOUT => (ApiErrorCode::GatewayTimeout, "Operation timed out"),
            StatusCode::SERVICE_UNAVAILABLE => {
                (ApiErrorCode::ServiceUnavailable, "Service unavailable")
            }
            _ => (ApiErrorCode::InternalError, "Internal server error"),
        };
        Self::new(status, code, msg)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ApiErrorBody {
            error: ApiErrorDetail {
                code: self.code,
                message: self.message,
                status: self.status.as_u16(),
                request_id: self.request_id.clone(),
            },
        };
        let mut resp = (self.status, Json(body)).into_response();
        if let Some(ref rid) = self.request_id
            && let Ok(val) = HeaderValue::from_str(rid)
        {
            resp.headers_mut()
                .insert(HeaderName::from_static("x-request-id"), val);
        }
        resp
    }
}

/// Paginated JSON envelope returned when clients pass `?envelope=true`.
#[derive(Debug, Clone, Serialize)]
pub struct PaginatedResponse<T> {
    pub items: Vec<T>,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

/// Slices a collection according to bounded `(offset, limit)` and returns either:
/// - a plain JSON array `Vec<T>` (default, 100% backward-compatible with existing clients), OR
/// - a `PaginatedResponse<T>` envelope when `envelope == true`.
///
/// In both modes, `X-Total-Count`, `X-Limit`, `X-Offset`, and `X-Has-More` headers are attached.
pub fn paginated_json_response<T: Serialize>(
    all_items: Vec<T>,
    limit: Option<usize>,
    offset: Option<usize>,
    envelope: bool,
) -> Response {
    let total = all_items.len();
    let eff_limit = limit.unwrap_or(200).clamp(1, 200);
    let eff_offset = offset.unwrap_or(0).min(total);
    let page: Vec<T> = all_items
        .into_iter()
        .skip(eff_offset)
        .take(eff_limit)
        .collect();
    let has_more = eff_offset.saturating_add(page.len()) < total;

    let mut resp = if envelope {
        Json(PaginatedResponse {
            items: page,
            total,
            limit: eff_limit,
            offset: eff_offset,
            has_more,
        })
        .into_response()
    } else {
        Json(page).into_response()
    };

    let headers = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&total.to_string()) {
        headers.insert(HeaderName::from_static("x-total-count"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&eff_limit.to_string()) {
        headers.insert(HeaderName::from_static("x-limit"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&eff_offset.to_string()) {
        headers.insert(HeaderName::from_static("x-offset"), v);
    }
    headers.insert(
        HeaderName::from_static("x-has-more"),
        HeaderValue::from_static(if has_more { "true" } else { "false" }),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_error_maps_status_codes_and_pagination_headers() {
        let err = ApiError::unauthorized("Invalid token").with_request_id("req-1");
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp.headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok()),
            Some("req-1")
        );

        let paged = paginated_json_response(vec![1, 2, 3, 4, 5], Some(2), Some(2), true);
        assert_eq!(
            paged
                .headers()
                .get("x-total-count")
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );
        assert_eq!(
            paged
                .headers()
                .get("x-has-more")
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
    }
}
