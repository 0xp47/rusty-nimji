use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nimji_core::NimjiError;
use serde::Serialize;

/// Uniform success JSON envelope returned by all REST endpoints.
#[derive(Debug, Serialize)]
pub struct ApiOk<T: Serialize> {
    pub ok: bool,
    pub data: T,
}

impl<T: Serialize> ApiOk<T> {
    pub fn new(data: T) -> Json<Self> {
        Json(Self { ok: true, data })
    }
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    code: &'static str,
    message: String,
}

#[derive(Debug, Serialize)]
struct ApiErrorEnvelope {
    ok: bool,
    error: ErrorBody,
}

/// Uniform API error type mapping domain and HTTP validation failures to structured JSON responses.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "BAD_REQUEST",
            message: message.into(),
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "UNAUTHORIZED",
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "INTERNAL_ERROR",
            message: message.into(),
        }
    }
}

impl From<NimjiError> for ApiError {
    fn from(err: NimjiError) -> Self {
        match err {
            NimjiError::MissingConfig(msg) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "MISSING_CONFIG",
                message: msg,
            },
            NimjiError::InvalidConfig(msg) => Self::bad_request(msg),
            NimjiError::SignedOutSession(msg) => Self {
                status: StatusCode::UNAUTHORIZED,
                code: "SIGNED_OUT_SESSION",
                message: msg,
            },
            NimjiError::HttpStatus { status, body } => Self {
                status: StatusCode::BAD_GATEWAY,
                code: "UPSTREAM_HTTP_ERROR",
                message: format!("Upstream Gemini returned HTTP {status}: {body}"),
            },
            NimjiError::ImageUpload(msg) => Self {
                status: StatusCode::BAD_GATEWAY,
                code: "IMAGE_UPLOAD_FAILED",
                message: msg,
            },
            NimjiError::ImageDownload(msg) => Self {
                status: StatusCode::BAD_GATEWAY,
                code: "IMAGE_DOWNLOAD_FAILED",
                message: msg,
            },
            other => Self::internal(other.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let payload = ApiErrorEnvelope {
            ok: false,
            error: ErrorBody {
                code: self.code,
                message: self.message,
            },
        };
        (self.status, Json(payload)).into_response()
    }
}
