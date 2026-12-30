//! `PUT /api/presence`: who has which box open right now. Kept in memory only, with the
//! event sockets (see `crate::events`).

use storykeep_shared::{BoxPresence, PresenceRequest, PublicUser, ServerEvent};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, reply::Response};

use super::{boxes, json, json_body, run, with_state};
use crate::{
    auth::{Session, auth, csrf},
    error::{AppError, AppResult},
    state::AppState,
};

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    warp::path!("presence")
        .and(warp::put())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state))
        .and(json_body())
        .and_then(|s, sess, body| run(set(s, sess, body)))
        .boxed()
}

/// Answers with everybody in the caller's boxes, so a tab that just connected knows.
async fn set(state: AppState, sess: Session, req: PresenceRequest) -> AppResult<Response> {
    let me = sess.user_id;
    if let Some(id) = req.box_id {
        boxes::role(&state.db, id, me).await?;
    }
    let old = sess
        .client
        .and_then(|c| state.events.set_viewing(me, c, req.box_id))
        .ok_or_else(|| AppError::bad_request("presence needs an open event socket"))?;
    if old != req.box_id {
        for id in [old, req.box_id].into_iter().flatten() {
            announce(&state, id).await?;
        }
    }
    let (_, open) = state.events.viewing();
    let ids: Vec<Uuid> = open.iter().map(|(b, _)| *b).collect();
    let mine = sqlx::query_scalar!(
        r#"SELECT b.id FROM memory_boxes b
           LEFT JOIN box_shares s ON s.box_id = b.id AND s.user_id = $2
           WHERE b.id = ANY($1) AND b.deleted_at IS NULL
             AND (b.owner_id = $2 OR s.user_id IS NOT NULL)"#,
        &ids,
        me
    )
    .fetch_all(&state.db)
    .await?;
    let mut all = Vec::new();
    for id in mine {
        all.push(who(&state, id).await?.1);
    }
    Ok(json(&all))
}

/// The box's members, and those of them who have it open.
async fn who(state: &AppState, box_id: Uuid) -> AppResult<(Vec<Uuid>, BoxPresence)> {
    let members = boxes::members(&state.db, box_id).await?;
    let (version, open) = state.events.viewing();
    let here: Vec<Uuid> = open
        .into_iter()
        .filter(|(b, u)| *b == box_id && members.contains(u))
        .map(|(_, u)| u)
        .collect();
    let mut users: Vec<PublicUser> = Vec::new();
    if !here.is_empty() {
        users = sqlx::query_as!(
            PublicUser,
            "SELECT id, display_name FROM users WHERE id = ANY($1) ORDER BY display_name, id",
            &here
        )
        .fetch_all(&state.db)
        .await?;
    }
    Ok((
        members,
        BoxPresence {
            box_id,
            version,
            users,
        },
    ))
}

/// Tells everybody with the box on their table who has it open.
pub async fn announce(state: &AppState, box_id: Uuid) -> AppResult<()> {
    let (members, presence) = who(state, box_id).await?;
    state
        .events
        .publish(members, &ServerEvent::Presence(presence), None);
    Ok(())
}
