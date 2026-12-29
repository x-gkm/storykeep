//! `/api/me` and `/api/users/find`.

use serde::Deserialize;
use sqlx::PgPool;
use storykeep_shared::{Me, PublicUser, ServerEvent, UpdateMeRequest};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, reply::Response};

use super::{json, json_body, run, with_cookie, with_state};
use crate::{
    auth::{Session, auth, csrf, session::session_cookie},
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

    get_me.or(patch_me).unify().or(find).unify().boxed()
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
    let name = q.name.trim();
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
