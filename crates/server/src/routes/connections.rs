//! `/api/connections`: requests between users found by `find_name`.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor};
use storykeep_shared::{ConnectRequest, Connection, ConnectionStatus, PublicUser, ServerEvent};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, http::StatusCode, reply::Response};

use super::{json, json_body, json_status, no_content, run, with_state};
use crate::{
    auth::{Session, auth, csrf},
    error::{AppError, AppResult, is_unique_violation},
    limit,
    state::AppState,
};

const PAIR_CONSTRAINT: &str = "connections_pair_idx";

struct ConnRow {
    id: Uuid,
    requester_id: Uuid,
    status: String,
    created_at: DateTime<Utc>,
    other_id: Uuid,
    other_display_name: String,
}

impl ConnRow {
    fn into_api(self, me: Uuid) -> AppResult<Connection> {
        let status = match self.status.as_str() {
            "pending" => ConnectionStatus::Pending,
            "accepted" => ConnectionStatus::Accepted,
            other => {
                return Err(AppError::Internal(anyhow::anyhow!(
                    "bad connection status {other:?}"
                )));
            }
        };
        Ok(Connection {
            id: self.id,
            user: PublicUser {
                id: self.other_id,
                display_name: self.other_display_name,
            },
            status,
            outgoing: self.requester_id == me,
            created_at: self.created_at,
        })
    }
}

/// Loads a connection the caller is part of.
async fn load(db: impl PgExecutor<'_>, id: Uuid, me: Uuid) -> AppResult<Connection> {
    let row = sqlx::query_as!(
        ConnRow,
        r#"SELECT c.id, c.requester_id, c.status, c.created_at,
                  o.id AS other_id, o.display_name AS other_display_name
           FROM connections c
           JOIN users o ON o.id = CASE WHEN c.requester_id = $2
                                       THEN c.addressee_id ELSE c.requester_id END
           WHERE c.id = $1 AND (c.requester_id = $2 OR c.addressee_id = $2)"#,
        id,
        me
    )
    .fetch_optional(db)
    .await?
    .ok_or(AppError::NotFound)?;
    row.into_api(me)
}

/// True if `a` and `b` have an accepted connection.
pub async fn are_connected(db: impl PgExecutor<'_>, a: Uuid, b: Uuid) -> AppResult<bool> {
    let row = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM connections
             WHERE status = 'accepted'
               AND ((requester_id = $1 AND addressee_id = $2)
                 OR (requester_id = $2 AND addressee_id = $1))
           ) AS "exists!""#,
        a,
        b
    )
    .fetch_one(db)
    .await?;
    Ok(row)
}

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let list = warp::path!("connections")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|s, sess| run(list(s, sess)));

    let create = warp::path!("connections")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|s, sess, body| run(create(s, sess, body)));

    let accept = warp::path!("connections" / Uuid / "accept")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, s, sess| run(accept(s, sess, id)));

    let delete = warp::path!("connections" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state))
        .and_then(|id, s, sess| run(delete(s, sess, id)));

    list.or(create)
        .unify()
        .or(accept)
        .unify()
        .or(delete)
        .unify()
        .boxed()
}

async fn list(state: AppState, sess: Session) -> AppResult<Response> {
    let me = sess.user_id;
    let rows = sqlx::query_as!(
        ConnRow,
        r#"SELECT c.id, c.requester_id, c.status, c.created_at,
                  o.id AS other_id, o.display_name AS other_display_name
           FROM connections c
           JOIN users o ON o.id = CASE WHEN c.requester_id = $1
                                       THEN c.addressee_id ELSE c.requester_id END
           WHERE c.requester_id = $1 OR c.addressee_id = $1
           ORDER BY c.created_at, c.id"#,
        me
    )
    .fetch_all(&state.db)
    .await?;
    let conns = rows
        .into_iter()
        .map(|r| r.into_api(me))
        .collect::<AppResult<Vec<_>>>()?;
    Ok(json(&conns))
}

async fn create(state: AppState, sess: Session, req: ConnectRequest) -> AppResult<Response> {
    let me = sess.user_id;
    state.limiter.check(limit::FIND, &me.to_string())?;
    let target = sqlx::query_scalar!(
        "SELECT id FROM users WHERE find_name = $1::text::citext",
        crate::validate::one_way(&req.find_name)
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    if target == me {
        return Err(AppError::bad_request("you can't connect with yourself"));
    }

    let mut tx = state.db.begin().await?;
    let existing = sqlx::query!(
        r#"SELECT id, requester_id, status FROM connections
           WHERE LEAST(requester_id, addressee_id) = LEAST($1::uuid, $2::uuid)
             AND GREATEST(requester_id, addressee_id) = GREATEST($1::uuid, $2::uuid)
           FOR UPDATE"#,
        me,
        target
    )
    .fetch_optional(&mut *tx)
    .await?;

    let id = match existing {
        None => {
            let id = Uuid::new_v4();
            sqlx::query!(
                r#"INSERT INTO connections (id, requester_id, addressee_id, status)
                   VALUES ($1, $2, $3, 'pending')"#,
                id,
                me,
                target
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                if is_unique_violation(&e, PAIR_CONSTRAINT) {
                    AppError::conflict("a connection with this user already exists")
                } else {
                    e.into()
                }
            })?;
            id
        }
        // They already asked us: accept.
        Some(c) if c.status == "pending" && c.requester_id == target => {
            sqlx::query!(
                "UPDATE connections SET status = 'accepted', accepted_at = now() WHERE id = $1",
                c.id
            )
            .execute(&mut *tx)
            .await?;
            c.id
        }
        Some(c) if c.status == "pending" => {
            return Err(AppError::conflict("connection request already sent"));
        }
        Some(_) => return Err(AppError::conflict("already connected")),
    };
    let conn = load(&mut *tx, id, me).await?;
    tx.commit().await?;
    publish(&state, &sess, conn.user.id, false);
    Ok(json_status(&conn, StatusCode::CREATED))
}

async fn accept(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let me = sess.user_id;
    let conn = load(&state.db, id, me).await?;
    if conn.status == ConnectionStatus::Accepted {
        return Ok(json(&conn));
    }
    if conn.outgoing {
        return Err(AppError::forbidden(
            "only the addressee can accept a connection request",
        ));
    }
    sqlx::query!(
        r#"UPDATE connections SET status = 'accepted', accepted_at = now()
           WHERE id = $1 AND addressee_id = $2"#,
        id,
        me
    )
    .execute(&state.db)
    .await?;
    let conn = load(&state.db, id, me).await?;
    publish(&state, &sess, conn.user.id, false);
    Ok(json(&conn))
}

/// Tells both sides (but the request's own socket) their connections changed, and
/// with `boxes`, that boxes shared between them left their tables.
fn publish(state: &AppState, sess: &Session, other: Uuid, boxes: bool) {
    let both = [sess.user_id, other];
    state
        .events
        .publish(both, &ServerEvent::Connections, sess.client);
    if boxes {
        state.events.publish(both, &ServerEvent::Boxes, sess.client);
    }
}

async fn delete(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let me = sess.user_id;
    let mut tx = state.db.begin().await?;
    let conn = sqlx::query!(
        r#"DELETE FROM connections
           WHERE id = $1 AND (requester_id = $2 OR addressee_id = $2)
           RETURNING requester_id, addressee_id"#,
        id,
        me
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    remove_shares_between(&mut tx, conn.requester_id, conn.addressee_id).await?;
    tx.commit().await?;
    let other = if conn.requester_id == me {
        conn.addressee_id
    } else {
        conn.requester_id
    };
    publish(&state, &sess, other, true);
    Ok(no_content())
}

/// Removes every box share between the two users (both directions), and where they had
/// put those boxes on their tables.
async fn remove_shares_between(db: &mut PgConnection, a: Uuid, b: Uuid) -> AppResult<()> {
    sqlx::query!(
        r#"DELETE FROM box_shares s USING memory_boxes m
           WHERE s.box_id = m.id
             AND ((m.owner_id = $1 AND s.user_id = $2) OR (m.owner_id = $2 AND s.user_id = $1))"#,
        a,
        b
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        r#"DELETE FROM box_placements p USING memory_boxes m
           WHERE p.box_id = m.id
             AND ((m.owner_id = $1 AND p.user_id = $2) OR (m.owner_id = $2 AND p.user_id = $1))"#,
        a,
        b
    )
    .execute(db)
    .await?;
    Ok(())
}
