//! `/api/auth/{register,login,logout}`.

use storykeep_shared::{LoginRequest, RegisterRequest, SESSION_COOKIE, limits};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, http::StatusCode, reply::Response};

use super::{json, json_body, json_status, no_content, run, with_cookie, with_state};
use crate::{
    auth::{
        csrf, password,
        session::{self, clear_cookie, hash_token, session_cookie},
    },
    error::{AppError, AppResult, is_unique_violation},
    limit,
    routes::users::{FIND_NAME_CONSTRAINT, USERNAME_CONSTRAINT, load_me},
    state::AppState,
    validate,
};

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let register = warp::path!("auth" / "register")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(limit::address(state.clone()))
        .and(json_body())
        .and_then(|s, from, body| run(register(s, from, body)));

    let login = warp::path!("auth" / "login")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(limit::address(state.clone()))
        .and(json_body())
        .and_then(|s, from, body| run(login(s, from, body)));

    let logout = warp::path!("auth" / "logout")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state))
        .and(warp::cookie::optional::<String>(SESSION_COOKIE))
        .and_then(|s, token| run(logout(s, token)));

    register.or(login).unify().or(logout).unify().boxed()
}

async fn register(state: AppState, from: String, req: RegisterRequest) -> AppResult<Response> {
    let username = validate::username(&req.username)?;
    validate::password(&req.password)?;
    let display_name = validate::display_name(&req.display_name)?;
    let find_name = validate::find_name(&req.find_name)?;

    state.limiter.check(limit::REGISTER, &from)?;
    let hash = password::hash(req.password).await?;
    let id = Uuid::new_v4();
    sqlx::query!(
        r#"INSERT INTO users (id, username, password_hash, display_name, find_name)
           VALUES ($1, $2::text::citext, $3, $4, $5::text::citext)"#,
        id,
        username,
        hash,
        display_name,
        find_name
    )
    .execute(&state.db)
    .await
    .map_err(|e| {
        if is_unique_violation(&e, USERNAME_CONSTRAINT) {
            AppError::conflict("username is already taken")
        } else if is_unique_violation(&e, FIND_NAME_CONSTRAINT) {
            AppError::conflict("find_name is already taken")
        } else {
            e.into()
        }
    })?;

    let token = session::create(&state.db, id).await?;
    let me = load_me(&state.db, id).await?;
    Ok(with_cookie(
        json_status(&me, StatusCode::CREATED),
        &session_cookie(&token, state.cookie_secure),
    ))
}

async fn login(state: AppState, from: String, req: LoginRequest) -> AppResult<Response> {
    let username = req.username.trim();
    state.limiter.check(limit::LOGIN_ADDRESS, &from)?;
    // No account has a longer name; don't remember more of it than that.
    let known: String = username.chars().take(limits::USERNAME_MAX + 1).collect();
    let account = format!("{from} {}", known.to_lowercase());
    state.limiter.check(limit::LOGIN_ACCOUNT, &account)?;
    let row = sqlx::query!(
        "SELECT id, password_hash FROM users WHERE username = $1::text::citext",
        username
    )
    .fetch_optional(&state.db)
    .await?;
    let (id, hash) = match row {
        Some(r) => (Some(r.id), Some(r.password_hash)),
        None => (None, None),
    };
    let ok = password::verify(req.password, hash).await?;
    let id = match (ok, id) {
        (true, Some(id)) => id,
        _ => return Err(AppError::InvalidCredentials),
    };
    state.limiter.reset(limit::LOGIN_ACCOUNT, &account);
    let token = session::create(&state.db, id).await?;
    let me = load_me(&state.db, id).await?;
    Ok(with_cookie(
        json(&me),
        &session_cookie(&token, state.cookie_secure),
    ))
}

async fn logout(state: AppState, token: Option<String>) -> AppResult<Response> {
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        let hash = hash_token(&token);
        session::delete(&state.db, &hash).await?;
        state.events.end_session(&hash);
    }
    Ok(with_cookie(
        no_content(),
        &clear_cookie(state.cookie_secure),
    ))
}
