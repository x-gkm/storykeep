//! `/api/me` and `/api/users/find`.

use serde::Deserialize;
use sqlx::PgPool;
use storykeep_shared::{
    ChangePasswordRequest, DeleteAccountRequest, Me, PublicUser, ServerEvent, UpdateMeRequest,
};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, reply::Response};

use super::{json, json_body, no_content, run, with_cookie, with_state};
use crate::{
    account,
    auth::{
        Session, auth, csrf, password,
        session::{self, session_cookie},
    },
    error::{AppError, AppResult, is_unique_violation},
    limit,
    state::AppState,
    validate,
};

pub const FIND_NAME_CONSTRAINT: &str = "users_find_name_key";
pub const USERNAME_CONSTRAINT: &str = "users_username_key";

pub async fn load_me(db: &PgPool, id: Uuid) -> AppResult<Me> {
    sqlx::query_as!(
        Me,
        r#"SELECT id, username::text AS "username!", display_name,
                  find_name::text AS "find_name!", created_at
           FROM users WHERE id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    .ok_or(AppError::Unauthorized)
}

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let more = state.clone();
    let get_me = warp::path!("me")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|s, sess| run(get_me(s, sess)));

    let patch_me = warp::path!("me")
        .and(warp::patch())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|s, sess, body| run(patch_me(s, sess, body)));

    let find = warp::path!("users" / "find")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state))
        .and(warp::query::<FindQuery>())
        .and_then(|s, sess, q| run(find_user(s, sess, q)));

    let password = warp::path!("me" / "password")
        .and(warp::post())
        .and(csrf())
        .and(with_state(more.clone()))
        .and(auth(more.clone()))
        .and(json_body())
        .and_then(|s, sess, body| run(change_password(s, sess, body)));

    let sign_out = warp::path!("me" / "sessions")
        .and(warp::delete())
        .and(csrf())
        .and(with_state(more.clone()))
        .and(auth(more.clone()))
        .and_then(|s, sess| run(end_other_sessions(s, sess)));

    let delete = warp::path!("me")
        .and(warp::delete())
        .and(csrf())
        .and(with_state(more.clone()))
        .and(auth(more))
        .and(json_body())
        .and_then(|s, sess, body| run(delete_me(s, sess, body)));

    get_me
        .or(patch_me)
        .unify()
        .or(password)
        .unify()
        .or(sign_out)
        .unify()
        .or(delete)
        .unify()
        .or(find)
        .unify()
        .boxed()
}

/// Fails unless `given` is the caller's password.
async fn check_password(state: &AppState, user: Uuid, given: String) -> AppResult<()> {
    let key = user.to_string();
    state.limiter.check(limit::PASSWORD, &key)?;
    let hash = sqlx::query_scalar!("SELECT password_hash FROM users WHERE id = $1", user)
        .fetch_optional(&state.db)
        .await?;
    if !password::verify(given, hash).await? {
        // Not 401: the session is fine.
        return Err(AppError::forbidden("that is not your password"));
    }
    state.limiter.reset(limit::PASSWORD, &key);
    Ok(())
}

async fn change_password(
    state: AppState,
    sess: Session,
    req: ChangePasswordRequest,
) -> AppResult<Response> {
    validate::password(&req.new)?;
    check_password(&state, sess.user_id, req.current).await?;
    for ended in account::set_password(&state.db, sess.user_id, req.new, &sess.token_hash).await? {
        state.events.end_session(&ended);
    }
    Ok(no_content())
}

async fn end_other_sessions(state: AppState, sess: Session) -> AppResult<Response> {
    for ended in session::delete_others(&state.db, sess.user_id, &sess.token_hash).await? {
        state.events.end_session(&ended);
    }
    Ok(no_content())
}

async fn delete_me(
    state: AppState,
    sess: Session,
    req: DeleteAccountRequest,
) -> AppResult<Response> {
    check_password(&state, sess.user_id, req.password).await?;
    let others = who_sees(&state.db, sess.user_id).await?;
    account::delete(&state, sess.user_id).await?;
    for event in [ServerEvent::Connections, ServerEvent::Boxes] {
        state.events.publish(others.iter().copied(), &event, None);
    }
    Ok(with_cookie(
        no_content(),
        &session::clear_cookie(state.cookie_secure),
    ))
}

/// Returns the caller and re-issues the cookie so its Max-Age slides along
/// with the server-side expiry (the client calls this on startup).
async fn get_me(state: AppState, sess: Session) -> AppResult<Response> {
    let me = load_me(&state.db, sess.user_id).await?;
    Ok(with_cookie(
        json(&me),
        &session_cookie(&sess.token, state.cookie_secure),
    ))
}

async fn patch_me(state: AppState, sess: Session, req: UpdateMeRequest) -> AppResult<Response> {
    let display_name = req
        .display_name
        .as_deref()
        .map(validate::display_name)
        .transpose()?;
    let find_name = req
        .find_name
        .as_deref()
        .map(validate::find_name)
        .transpose()?;
    sqlx::query!(
        r#"UPDATE users SET
             display_name = COALESCE($2, display_name),
             find_name = COALESCE($3::text::citext, find_name)
           WHERE id = $1"#,
        sess.user_id,
        display_name,
        find_name
    )
    .execute(&state.db)
    .await
    .map_err(|e| {
        if is_unique_violation(&e, FIND_NAME_CONSTRAINT) {
            AppError::conflict("find_name is already taken")
        } else {
            e.into()
        }
    })?;
    if display_name.is_some() {
        let others = who_sees(&state.db, sess.user_id).await?;
        for event in [ServerEvent::Connections, ServerEvent::Boxes] {
            state
                .events
                .publish(others.iter().copied(), &event, sess.client);
        }
    }
    Ok(json(&load_me(&state.db, sess.user_id).await?))
}

/// Everybody shown the name of `me`: connections (asked or accepted) and whoever has a
/// box in common with them (its owner's and its items' authors' names are on it).
async fn who_sees(db: &PgPool, me: Uuid) -> AppResult<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        r#"WITH mine AS (
             SELECT id FROM memory_boxes WHERE owner_id = $1
             UNION
             SELECT box_id FROM box_shares WHERE user_id = $1
           ), others AS (
             SELECT requester_id AS id FROM connections WHERE addressee_id = $1
             UNION
             SELECT addressee_id FROM connections WHERE requester_id = $1
             UNION
             SELECT owner_id FROM memory_boxes WHERE id IN (SELECT id FROM mine)
             UNION
             SELECT user_id FROM box_shares WHERE box_id IN (SELECT id FROM mine)
           )
           SELECT id AS "id!" FROM others WHERE id <> $1"#,
        me
    )
    .fetch_all(db)
    .await?)
}

#[derive(Debug, Deserialize)]
struct FindQuery {
    name: String,
}

async fn find_user(state: AppState, sess: Session, q: FindQuery) -> AppResult<Response> {
    state
        .limiter
        .check(limit::FIND, &sess.user_id.to_string())?;
    let name = validate::one_way(&q.name);
    let user = sqlx::query_as!(
        PublicUser,
        "SELECT id, display_name FROM users WHERE find_name = $1::text::citext",
        name
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(json(&user))
}
