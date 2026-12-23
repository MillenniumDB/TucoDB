use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tucodb::DatabaseError;

/// Uniform HTTP JSON error payload returned by all `/v1/*` endpoints.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
}

/// Structured API error converted into a JSON HTTP response.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", message)
    }

    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }

    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE", message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(StatusCode::REQUEST_TIMEOUT, "TIMEOUT", message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::from_u16(499).unwrap_or(StatusCode::REQUEST_TIMEOUT),
            "CANCELLED",
            message,
        )
    }

    pub fn service_unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, code, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", message)
    }

    /// Maps an engine [`DatabaseError`] to an [`ApiError`], distinguishing timeout from client
    /// cancellation when `DatabaseError::Interrupted` is returned.
    pub fn from_db(err: DatabaseError, timed_out: bool) -> Self {
        let msg = err.to_string();
        match err {
            DatabaseError::ParseError(_) => Self::bad_request("PARSE_ERROR", msg),
            DatabaseError::MissingParameter(_) | DatabaseError::InvalidParameter(_, _) => {
                Self::bad_request("INVALID_PARAMETER", msg)
            }
            DatabaseError::SchemaError(_) => Self::bad_request("SCHEMA_ERROR", msg),
            DatabaseError::EntityNotFound(_) => Self::not_found("ENTITY_NOT_FOUND", msg),
            DatabaseError::DuplicateNode(_)
            | DatabaseError::DuplicateIndex(_)
            | DatabaseError::DuplicateRecord => Self::conflict("CONFLICT", msg),
            DatabaseError::NodeHasEdges(_) => Self::conflict("NODE_HAS_EDGES", msg),
            DatabaseError::ImportTargetExists(_, _) => Self::conflict("ALREADY_EXISTS", msg),
            DatabaseError::DatabaseLocked(_) => {
                Self::new(StatusCode::LOCKED, "DATABASE_LOCKED", msg)
            }
            DatabaseError::Interrupted => {
                if timed_out {
                    Self::timeout("Query timed out")
                } else {
                    Self::cancelled("Query cancelled")
                }
            }
            DatabaseError::QueryExecution(_) => Self::bad_request("QUERY_EXECUTION", msg),
            DatabaseError::BufferPoolFull => Self::service_unavailable("BUFFER_POOL_FULL", msg),
            DatabaseError::Io(ref io_err)
                if io_err.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                Self::forbidden("READ_ONLY", msg)
            }
            DatabaseError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::NotFound => {
                Self::not_found("NOT_FOUND", msg)
            }
            DatabaseError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::conflict("ALREADY_EXISTS", msg)
            }
            DatabaseError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::InvalidInput => {
                Self::bad_request("INVALID_INPUT", msg)
            }
            _ => Self::internal(msg),
        }
    }
}

impl From<DatabaseError> for ApiError {
    fn from(err: DatabaseError) -> Self {
        Self::from_db(err, false)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message,
            },
        };
        (self.status, Json(body)).into_response()
    }
}
