//! Application error type and the warp rejection handler that turns every
//! failure into an `ApiError` JSON body.

use std::convert::Infallible;

use storykeep_shared::{ApiError, ErrorCode};
use warp::{
    Rejection, Reply,
    http::{HeaderValue, StatusCode, header},
    reject::{
        InvalidHeader, InvalidQuery, LengthRequired, MethodNotAllowed, MissingHeader,
        PayloadTooLarge, UnsupportedMediaType,
    },
};

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),
    #[error("not logged in")]
    Unauthorized,
    #[error("invalid username or password")]
    InvalidCredentials,
    #[error("{0}")]
    Forbidden(String),
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("payload too large")]
    PayloadTooLarge,
    #[error("{0}")]
    UnsupportedMediaType(String),
    /// Seconds until it is worth trying again.
    #[error("too many attempts, try again in {}", wait(*.0))]
    TooManyRequests(u64),
    #[error("internal server error")]
    Internal(#[from] anyhow::Error),
}

fn wait(secs: u64) -> String {
    match secs {
        0..=90 => format!("{secs} seconds"),
        _ => format!("{} minutes", secs.div_ceil(60)),
    }
}

impl warp::reject::Reject for AppError {}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        AppError::Internal(e.into())
    }
}

impl AppError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        AppError::BadRequest(msg.into())
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        AppError::Forbidden(msg.into())
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        AppError::Conflict(msg.into())
    }

    pub fn status_and_code(&self) -> (StatusCode, ErrorCode) {
        match self {
            AppError::BadRequest(_) => (StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
            AppError::Unauthorized | AppError::InvalidCredentials => {
                (StatusCode::UNAUTHORIZED, ErrorCode::Unauthorized)
            }
            AppError::Forbidden(_) => (StatusCode::FORBIDDEN, ErrorCode::Forbidden),
            AppError::NotFound => (StatusCode::NOT_FOUND, ErrorCode::NotFound),
            AppError::Conflict(_) => (StatusCode::CONFLICT, ErrorCode::Conflict),
            AppError::PayloadTooLarge => {
                (StatusCode::PAYLOAD_TOO_LARGE, ErrorCode::PayloadTooLarge)
            }
            AppError::UnsupportedMediaType(_) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ErrorCode::UnsupportedMediaType,
            ),
            AppError::TooManyRequests(_) => {
                (StatusCode::TOO_MANY_REQUESTS, ErrorCode::TooManyRequests)
            }
            AppError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal),
        }
    }

    pub fn into_response(&self) -> warp::reply::Response {
        let (status, code) = self.status_and_code();
        if let AppError::Internal(e) = self {
            tracing::error!(error = ?e, "internal error");
        }
        let mut resp = error_response(status, code, self.to_string());
        if let AppError::TooManyRequests(secs) = self {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(*secs));
        }
        resp
    }
}

/// Converts an `AppError` into a warp rejection.
pub fn reject(e: AppError) -> Rejection {
    warp::reject::custom(e)
}

/// Returns true if this database error is a unique violation on `constraint`.
pub fn is_unique_violation(e: &sqlx::Error, constraint: &str) -> bool {
    e.as_database_error()
        .is_some_and(|d| d.is_unique_violation() && d.constraint().is_some_and(|c| c == constraint))
}

pub fn error_response(
    status: StatusCode,
    code: ErrorCode,
    message: impl Into<String>,
) -> warp::reply::Response {
    let body = ApiError {
        code,
        message: message.into(),
    };
    warp::reply::with_status(warp::reply::json(&body), status).into_response()
}

/// Turns any rejection from the `/api` filter tree into an `ApiError` response.
pub async fn handle_rejection(err: Rejection) -> Result<warp::reply::Response, Infallible> {
    if let Some(e) = err.find::<AppError>() {
        return Ok(e.into_response());
    }
    if err.find::<PayloadTooLarge>().is_some() {
        return Ok(AppError::PayloadTooLarge.into_response());
    }
    if err.find::<LengthRequired>().is_some() {
        return Ok(error_response(
            StatusCode::LENGTH_REQUIRED,
            ErrorCode::BadRequest,
            "a content-length header is required",
        ));
    }
    if err.find::<UnsupportedMediaType>().is_some() {
        return Ok(error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::UnsupportedMediaType,
            "unsupported content type",
        ));
    }
    if err.find::<InvalidQuery>().is_some() {
        return Ok(error_response(
            StatusCode::BAD_REQUEST,
            ErrorCode::BadRequest,
            "invalid query string",
        ));
    }
    if let Some(e) = err.find::<InvalidHeader>() {
        return Ok(error_response(
            StatusCode::BAD_REQUEST,
            ErrorCode::BadRequest,
            format!("invalid header: {}", e.name()),
        ));
    }
    if let Some(e) = err.find::<MissingHeader>() {
        return Ok(error_response(
            StatusCode::BAD_REQUEST,
            ErrorCode::BadRequest,
            format!("missing header: {}", e.name()),
        ));
    }
    if err.is_not_found() {
        return Ok(AppError::NotFound.into_response());
    }
    if err.find::<MethodNotAllowed>().is_some() {
        return Ok(error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            ErrorCode::BadRequest,
            "method not allowed",
        ));
    }
    tracing::warn!(rejection = ?err, "unhandled rejection");
    Ok(error_response(
        StatusCode::BAD_REQUEST,
        ErrorCode::BadRequest,
        "bad request",
    ))
}
