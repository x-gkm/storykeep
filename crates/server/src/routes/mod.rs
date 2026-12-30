//! HTTP routes. Each area exposes `routes(state)`; `api()` combines them under
//! `/api` with a rejection handler that renders `ApiError` JSON.
//!
//! Convention: every route matches path and method *before* checking CSRF, auth
//! or the body, so a rejection from one route never masks another route's match.

pub mod auth;
pub mod boxes;
pub mod connections;
pub mod events;
pub mod images;
pub mod items;
pub mod presence;
pub mod static_files;
pub mod users;

use std::{convert::Infallible, future::Future};

use bytes::Bytes;
use serde::{Serialize, de::DeserializeOwned};
use warp::{
    Filter, Rejection, Reply,
    filters::BoxedFilter,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    reply::Response,
};

use crate::{
    error::{AppError, AppResult, handle_rejection, reject},
    headers,
    state::AppState,
};

/// Max JSON request body size.
pub const MAX_JSON_BYTES: u64 = 256 * 1024;

pub fn with_state(
    state: AppState,
) -> impl Filter<Extract = (AppState,), Error = Infallible> + Clone {
    warp::any().map(move || state.clone())
}

/// Parses a JSON body (≤ `MAX_JSON_BYTES`), rejecting with a 400 `ApiError`.
pub fn json_body<T: DeserializeOwned + Send + 'static>()
-> impl Filter<Extract = (T,), Error = Rejection> + Clone {
    warp::body::content_length_limit(MAX_JSON_BYTES)
        .and(warp::body::bytes())
        .and_then(|body: Bytes| async move {
            serde_json::from_slice::<T>(&body)
                .map_err(|e| reject(AppError::bad_request(format!("invalid JSON body: {e}"))))
        })
}

/// Awaits a handler and turns its `AppError` into a rejection.
pub async fn run<F>(fut: F) -> Result<Response, Rejection>
where
    F: Future<Output = AppResult<Response>>,
{
    fut.await.map_err(reject)
}

pub fn json<T: Serialize>(value: &T) -> Response {
    warp::reply::json(value).into_response()
}

pub fn json_status<T: Serialize>(value: &T, status: StatusCode) -> Response {
    warp::reply::with_status(warp::reply::json(value), status).into_response()
}

pub fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

pub fn with_cookie(mut resp: Response, cookie: &str) -> Response {
    if let Ok(v) = header::HeaderValue::from_str(cookie) {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    resp
}

fn health() -> BoxedFilter<(Response,)> {
    warp::path!("health")
        .and(warp::get())
        .map(|| "ok".into_response())
        .boxed()
}

/// All `/api` routes, without the `/api` prefix and without error recovery.
fn api_routes(state: AppState) -> BoxedFilter<(Response,)> {
    health()
        .or(auth::routes(state.clone()))
        .unify()
        .or(users::routes(state.clone()))
        .unify()
        .or(connections::routes(state.clone()))
        .unify()
        .or(boxes::routes(state.clone()))
        .unify()
        .or(items::routes(state.clone()))
        .unify()
        .or(presence::routes(state.clone()))
        .unify()
        .or(images::routes(state.clone()))
        .unify()
        .or(events::routes(state))
        .unify()
        .boxed()
}

/// `/api/...`: always answers (errors become `ApiError` JSON); other paths are
/// left to the next filter.
pub fn api(state: AppState) -> BoxedFilter<(Response,)> {
    let routes = api_routes(state)
        .recover(handle_rejection)
        .map(Reply::into_response)
        .map(|mut r: Response| {
            r.headers_mut()
                .entry(header::CACHE_CONTROL)
                .or_insert(header::HeaderValue::from_static("no-store"));
            r
        });
    warp::path("api").and(routes).boxed()
}

/// The whole app: `/api` plus the client's files (SPA) if `client` is given.
pub fn app(state: AppState, client: Option<static_files::Client>) -> BoxedFilter<(Response,)> {
    let api = api(state);
    let log = warp::log::custom(|info| {
        tracing::info!(
            method = %info.method(),
            path = info.path(),
            status = info.status().as_u16(),
            elapsed_ms = info.elapsed().as_millis() as u64,
            "request"
        );
    });
    let policy = client
        .as_ref()
        .and_then(static_files::index_html)
        .and_then(|page| HeaderValue::from_str(&headers::policy(&page)).ok());
    let routes = match client {
        Some(client) => api.or(static_files::routes(client)).unify().boxed(),
        None => api,
    };
    routes
        .with(log)
        .map(Reply::into_response)
        .and(warp::header::headers_cloned())
        .map(move |mut r: Response, request: HeaderMap| {
            headers::add(policy.as_ref(), &request, &mut r);
            r
        })
        .boxed()
}
