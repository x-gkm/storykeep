//! `/api/boxes`, `/api/users/{id}/boxes` and box sharing.

use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, PgPool, types::Json};
use storykeep_shared::{
    Appearance, BoxDetail, BoxPlacement, BoxRole, BoxShare, BoxStyle, CreateBoxRequest, MemoryBox,
    PublicUser, Seal, SealRequest, ServerEvent, ShareRequest, TrashedBox, UpdateBoxRequest, limits,
};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, http::StatusCode, reply::Response};

use super::{
    connections::are_connected, images, items, json, json_body, json_status, no_content, run,
    with_state,
};
use crate::{
    auth::{Session, auth, csrf},
    error::{AppError, AppResult},
    state::AppState,
    validate,
};

struct BoxRow {
    id: Uuid,
    owner_id: Uuid,
    owner_display_name: String,
    name: String,
    style: String,
    appearance: Json<Appearance>,
    item_count: i64,
    placement: Option<Json<BoxPlacement>>,
    /// The caller's `box_shares.role`; `None` for the owner.
    share_role: Option<String>,
    sealed_until: Option<DateTime<Utc>>,
    seal_opened_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub fn seal(until: Option<DateTime<Utc>>, opened_at: Option<DateTime<Utc>>) -> Option<Seal> {
    until.map(|opens_at| Seal {
        opens_at,
        opened_at,
    })
}

/// The caller's role from the box's owner and their share, if any.
fn role_of(owner: Uuid, me: Uuid, share: Option<&str>) -> AppResult<BoxRole> {
    if owner == me {
        return Ok(BoxRole::Owner);
    }
    share
        .and_then(BoxRole::parse_shared)
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("bad share role {share:?}")))
}

impl BoxRow {
    fn into_api(self, me: Uuid) -> AppResult<MemoryBox> {
        let style = BoxStyle::parse(&self.style).ok_or_else(|| {
            AppError::Internal(anyhow::anyhow!(
                "bad style {:?} in box {}",
                self.style,
                self.id
            ))
        })?;
        let role = role_of(self.owner_id, me, self.share_role.as_deref())?;
        Ok(MemoryBox {
            id: self.id,
            owner: PublicUser {
                id: self.owner_id,
                display_name: self.owner_display_name,
            },
            name: self.name,
            style,
            appearance: self.appearance.0,
            role,
            item_count: self.item_count,
            placement: self.placement.map(|p| p.0),
            on_lid: Vec::new(),
            seal: seal(self.sealed_until, self.seal_opened_at),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

/// Loads a box visible to `me` (owned or shared), else 404.
pub async fn load_visible(db: &PgPool, id: Uuid, me: Uuid) -> AppResult<MemoryBox> {
    let mut b = sqlx::query_as!(
        BoxRow,
        r#"SELECT b.id, b.owner_id, u.display_name AS owner_display_name, b.name, b.style,
                  b.appearance AS "appearance: Json<Appearance>",
                  (SELECT count(*) FROM box_items i WHERE i.box_id = b.id AND i.deleted_at IS NULL) AS "item_count!",
                  p.placement AS "placement?: Json<BoxPlacement>",
                  s.role AS "share_role?", b.sealed_until, b.seal_opened_at,
                  b.created_at, b.updated_at
           FROM memory_boxes b JOIN users u ON u.id = b.owner_id
           LEFT JOIN box_placements p ON p.box_id = b.id AND p.user_id = $2
           LEFT JOIN box_shares s ON s.box_id = b.id AND s.user_id = $2
           WHERE b.id = $1 AND b.deleted_at IS NULL
             AND (b.owner_id = $2 OR s.user_id IS NOT NULL)"#,
        id,
        me
    )
    .fetch_optional(db)
    .await?
    .ok_or(AppError::NotFound)?
    .into_api(me)?;
    b.on_lid = items::load_on_lids(db, &[id])
        .await?
        .remove(&id)
        .unwrap_or_default();
    Ok(b)
}

/// The caller's role for a box, or 404 if they can't see it.
pub async fn role(db: impl PgExecutor<'_>, id: Uuid, me: Uuid) -> AppResult<BoxRole> {
    let row = sqlx::query!(
        r#"SELECT b.owner_id, s.role AS "share_role?" FROM memory_boxes b
           LEFT JOIN box_shares s ON s.box_id = b.id AND s.user_id = $2
           WHERE b.id = $1 AND b.deleted_at IS NULL
             AND (b.owner_id = $2 OR s.user_id IS NOT NULL)"#,
        id,
        me
    )
    .fetch_optional(db)
    .await?
    .ok_or(AppError::NotFound)?;
    role_of(row.owner_id, me, row.share_role.as_deref())
}

/// Everybody the box is on the table of: its owner and the users it is shared with.
pub async fn members(db: impl PgExecutor<'_>, id: Uuid) -> AppResult<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        r#"SELECT owner_id AS "user_id!" FROM memory_boxes WHERE id = $1
           UNION
           SELECT user_id AS "user_id!" FROM box_shares WHERE box_id = $1"#,
        id
    )
    .fetch_all(db)
    .await?)
}

/// 404 if invisible, 403 if only shared with them.
async fn require_owner(db: impl PgExecutor<'_>, id: Uuid, me: Uuid) -> AppResult<()> {
    match role(db, id, me).await? {
        BoxRole::Owner => Ok(()),
        _ => Err(AppError::forbidden("only the box owner can do this")),
    }
}

/// The caller's role towards what is *in* the box: like [`role`], but 409 while it is a
/// time capsule still shut. Everything about items goes through here.
pub async fn role_inside(db: &PgPool, id: Uuid, me: Uuid) -> AppResult<BoxRole> {
    let role = role(db, id, me).await?;
    let shut = sqlx::query_scalar!(
        r#"SELECT sealed_until IS NOT NULL AND seal_opened_at IS NULL AS "shut!"
           FROM memory_boxes WHERE id = $1"#,
        id
    )
    .fetch_one(db)
    .await?;
    if shut {
        return Err(AppError::conflict("this time capsule is sealed"));
    }
    Ok(role)
}

/// 404 if invisible, 403 if they may only look, 409 while sealed.
pub async fn require_add(db: &PgPool, id: Uuid, me: Uuid) -> AppResult<()> {
    if role_inside(db, id, me).await?.can_add() {
        Ok(())
    } else {
        Err(AppError::forbidden("you can only look at this box"))
    }
}

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let list = warp::path!("boxes")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|s, sess| run(list(s, sess)));

    let create = warp::path!("boxes")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|s, sess, body| run(create(s, sess, body)));

    let get = warp::path!("boxes" / Uuid)
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, s, sess| run(detail(s, sess, id)));

    let update = warp::path!("boxes" / Uuid)
        .and(warp::patch())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|id, s, sess, body| run(update(s, sess, id, body)));

    let delete = warp::path!("boxes" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, s, sess| run(delete(s, sess, id)));

    let seal = warp::path!("boxes" / Uuid / "seal")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|id, s, sess, body| run(seal_box(s, sess, id, body)));

    let open = warp::path!("boxes" / Uuid / "open")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, s, sess| run(open_box(s, sess, id)));

    let trash = warp::path!("trash")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|s, sess| run(trash(s, sess)));

    let purge = warp::path!("trash" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, s, sess| run(purge(s, sess, id)));

    let restore = warp::path!("boxes" / Uuid / "restore")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, s, sess| run(restore(s, sess, id)));

    let share = warp::path!("boxes" / Uuid / "shares" / Uuid)
        .and(warp::put())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|id, uid, s, sess, body| run(share(s, sess, id, uid, body)));

    let unshare = warp::path!("boxes" / Uuid / "shares" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|id, uid, s, sess| run(unshare(s, sess, id, uid)));

    let place = warp::path!("boxes" / Uuid / "placement")
        .and(warp::put())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|id, s, sess, body| run(place(s, sess, id, body)));

    let unplace = warp::path!("boxes" / Uuid / "placement")
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state))
        .and_then(|id, s, sess| run(unplace(s, sess, id)));

    list.or(create)
        .unify()
        .or(get)
        .unify()
        .or(update)
        .unify()
        .or(delete)
        .unify()
        .or(seal)
        .unify()
        .or(open)
        .unify()
        .or(trash)
        .unify()
        .or(purge)
        .unify()
        .or(restore)
        .unify()
        .or(share)
        .unify()
        .or(unshare)
        .unify()
        .or(place)
        .unify()
        .or(unplace)
        .unify()
        .boxed()
}

async fn list(state: AppState, sess: Session) -> AppResult<Response> {
    let me = sess.user_id;
    let rows = sqlx::query_as!(
        BoxRow,
        r#"SELECT b.id, b.owner_id, u.display_name AS owner_display_name, b.name, b.style,
                  b.appearance AS "appearance: Json<Appearance>",
                  (SELECT count(*) FROM box_items i WHERE i.box_id = b.id AND i.deleted_at IS NULL) AS "item_count!",
                  p.placement AS "placement?: Json<BoxPlacement>",
                  s.role AS "share_role?", b.sealed_until, b.seal_opened_at,
                  b.created_at, b.updated_at
           FROM memory_boxes b JOIN users u ON u.id = b.owner_id
           LEFT JOIN box_placements p ON p.box_id = b.id AND p.user_id = $1
           LEFT JOIN box_shares s ON s.box_id = b.id AND s.user_id = $1
           WHERE b.deleted_at IS NULL AND (b.owner_id = $1 OR s.user_id IS NOT NULL)
           ORDER BY b.created_at, b.id"#,
        me
    )
    .fetch_all(&state.db)
    .await?;
    let mut boxes = rows
        .into_iter()
        .map(|r| r.into_api(me))
        .collect::<AppResult<Vec<_>>>()?;
    let ids: Vec<Uuid> = boxes.iter().map(|b| b.id).collect();
    let mut on_lids = items::load_on_lids(&state.db, &ids).await?;
    for b in &mut boxes {
        b.on_lid = on_lids.remove(&b.id).unwrap_or_default();
    }
    Ok(json(&boxes))
}

async fn create(state: AppState, sess: Session, req: CreateBoxRequest) -> AppResult<Response> {
    let name = validate::box_name(&req.name)?;
    validate::appearance(&req.appearance)?;
    let id = Uuid::new_v4();
    sqlx::query!(
        r#"INSERT INTO memory_boxes (id, owner_id, name, style, appearance)
           VALUES ($1, $2, $3, $4, $5)"#,
        id,
        sess.user_id,
        name,
        req.style.as_str(),
        Json(&req.appearance) as _,
    )
    .execute(&state.db)
    .await?;
    let b = load_visible(&state.db, id, sess.user_id).await?;
    // My other tabs.
    state
        .events
        .publish([sess.user_id], &ServerEvent::Boxes, sess.client);
    Ok(json_status(&b, StatusCode::CREATED))
}

async fn detail(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let me = sess.user_id;
    let memory_box = load_visible(&state.db, id, me).await?;
    // Of a time capsule still shut only what lies on its lid shows.
    let items = if memory_box.is_sealed() {
        memory_box.on_lid.clone()
    } else {
        items::load_for_box(&state.db, id).await?
    };
    let shared_with = if memory_box.role == BoxRole::Owner {
        sqlx::query!(
            r#"SELECT u.id, u.display_name, s.role FROM box_shares s JOIN users u ON u.id = s.user_id
               WHERE s.box_id = $1 ORDER BY s.created_at, u.id"#,
            id
        )
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(|r| {
            Ok(BoxShare {
                role: role_of(me, r.id, Some(&r.role))?,
                user: PublicUser {
                    id: r.id,
                    display_name: r.display_name,
                },
            })
        })
        .collect::<AppResult<_>>()?
    } else {
        Vec::new()
    };
    Ok(json(&BoxDetail {
        memory_box,
        items,
        shared_with,
    }))
}

async fn update(
    state: AppState,
    sess: Session,
    id: Uuid,
    req: UpdateBoxRequest,
) -> AppResult<Response> {
    let me = sess.user_id;
    if !role(&state.db, id, me).await?.can_edit() {
        return Err(AppError::forbidden(
            "only the box owner and its editors can do this",
        ));
    }
    let name = req.name.as_deref().map(validate::box_name).transpose()?;
    if let Some(a) = &req.appearance {
        validate::appearance(a)?;
    }
    sqlx::query!(
        r#"UPDATE memory_boxes SET
             name = COALESCE($2, name),
             style = COALESCE($3, style),
             appearance = COALESCE($4, appearance),
             updated_at = now()
           WHERE id = $1"#,
        id,
        name,
        req.style.map(|s| s.as_str()),
        req.appearance.as_ref().map(Json) as _,
    )
    .execute(&state.db)
    .await?;
    updated(&state, &sess, id).await
}

/// Off everybody's table, but the owner can put it back for a while (see [`restore`]).
async fn delete(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let me = sess.user_id;
    require_owner(&state.db, id, me).await?;
    let members = members(&state.db, id).await?;
    sqlx::query!(
        "UPDATE memory_boxes SET deleted_at = now() WHERE id = $1 AND owner_id = $2",
        id,
        me
    )
    .execute(&state.db)
    .await?;
    state
        .events
        .publish(members, &ServerEvent::Boxes, sess.client);
    Ok(no_content())
}

/// Makes the box a time capsule. There is no way back but waiting: not for its owner
/// either. Only once, ever.
async fn seal_box(
    state: AppState,
    sess: Session,
    id: Uuid,
    req: SealRequest,
) -> AppResult<Response> {
    require_owner(&state.db, id, sess.user_id).await?;
    validate::opens_at(req.opens_at)?;
    let sealed = sqlx::query!(
        r#"UPDATE memory_boxes SET sealed_until = $2, updated_at = now()
           WHERE id = $1 AND sealed_until IS NULL"#,
        id,
        req.opens_at
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    if sealed == 0 {
        return Err(AppError::conflict("a box can be a time capsule only once"));
    }
    updated(&state, &sess, id).await
}

/// Opens a time capsule whose time has come, for everybody and for good. Anybody in the
/// box but a viewer may.
async fn open_box(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    if !role(&state.db, id, sess.user_id).await?.can_add() {
        return Err(AppError::forbidden("you can only look at this box"));
    }
    let opened = sqlx::query!(
        r#"UPDATE memory_boxes SET seal_opened_at = now(), updated_at = now()
           WHERE id = $1 AND sealed_until <= now() AND seal_opened_at IS NULL"#,
        id
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    if opened == 0 && load_visible(&state.db, id, sess.user_id).await?.is_sealed() {
        return Err(AppError::forbidden("it is not time to open this yet"));
    }
    updated(&state, &sess, id).await
}

/// Answers with the changed box, and tells the others.
async fn updated(state: &AppState, sess: &Session, id: Uuid) -> AppResult<Response> {
    let memory_box = load_visible(&state.db, id, sess.user_id).await?;
    state.events.publish(
        members(&state.db, id).await?,
        &ServerEvent::BoxUpdated {
            memory_box: memory_box.clone(),
        },
        sess.client,
    );
    Ok(json(&memory_box))
}

/// The caller's deleted boxes, last deleted first.
async fn trash(state: AppState, sess: Session) -> AppResult<Response> {
    let boxes = sqlx::query_as!(
        TrashedBox,
        r#"SELECT b.id, b.name, b.deleted_at AS "deleted_at!",
                  (SELECT count(*) FROM box_items i
                   WHERE i.box_id = b.id AND i.deleted_at IS NULL) AS "item_count!"
           FROM memory_boxes b
           WHERE b.owner_id = $1 AND b.deleted_at IS NOT NULL
           ORDER BY b.deleted_at DESC, b.id"#,
        sess.user_id
    )
    .fetch_all(&state.db)
    .await?;
    Ok(json(&boxes))
}

/// Deletes a deleted box for good, with everything in it.
async fn purge(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let mut tx = state.db.begin().await?;
    let pictures = sqlx::query_scalar!(
        r#"SELECT DISTINCT i.image_id AS "id!" FROM box_items i
           JOIN memory_boxes b ON b.id = i.box_id
           WHERE b.id = $1 AND b.owner_id = $2 AND b.deleted_at IS NOT NULL
             AND i.image_id IS NOT NULL"#,
        id,
        sess.user_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let deleted = sqlx::query!(
        "DELETE FROM memory_boxes WHERE id = $1 AND owner_id = $2 AND deleted_at IS NOT NULL",
        id,
        sess.user_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if deleted == 0 {
        return Err(AppError::NotFound);
    }
    for picture in pictures {
        images::remove_unused(&state, picture).await?;
    }
    Ok(no_content())
}

/// Puts a deleted box back, with everything in it and everybody it was shared with.
async fn restore(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let restored = sqlx::query!(
        r#"UPDATE memory_boxes SET deleted_at = NULL
           WHERE id = $1 AND owner_id = $2 AND deleted_at IS NOT NULL"#,
        id,
        sess.user_id
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    if restored == 0 {
        return Err(AppError::NotFound);
    }
    let memory_box = load_visible(&state.db, id, sess.user_id).await?;
    state.events.publish(
        members(&state.db, id).await?,
        &ServerEvent::Boxes,
        sess.client,
    );
    Ok(json(&memory_box))
}

/// Removes for good what was deleted more than `limits::TRASH_DAYS` ago (the pictures
/// go with the next `images::gc_orphans`).
pub async fn empty_trash(state: &AppState) -> AppResult<u64> {
    let days = limits::TRASH_DAYS as i32;
    let items = sqlx::query!(
        "DELETE FROM box_items WHERE deleted_at < now() - make_interval(days => $1)",
        days
    )
    .execute(&state.db)
    .await?;
    let boxes = sqlx::query!(
        "DELETE FROM memory_boxes WHERE deleted_at < now() - make_interval(days => $1)",
        days
    )
    .execute(&state.db)
    .await?;
    Ok(items.rows_affected() + boxes.rows_affected())
}

/// Shares the box with a friend, or changes what they may do in it.
async fn share(
    state: AppState,
    sess: Session,
    id: Uuid,
    user: Uuid,
    req: ShareRequest,
) -> AppResult<Response> {
    let me = sess.user_id;
    require_owner(&state.db, id, me).await?;
    if user == me {
        return Err(AppError::bad_request("you already own this box"));
    }
    if req.role == BoxRole::Owner {
        return Err(AppError::bad_request("a box has only one owner"));
    }
    if !are_connected(&state.db, me, user).await? {
        return Err(AppError::forbidden(
            "boxes can only be shared with accepted connections",
        ));
    }
    let mut tx = state.db.begin().await?;
    // One at a time, or two shares at once could both take the last place.
    sqlx::query!("SELECT id FROM memory_boxes WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?;
    let others = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM box_shares WHERE box_id = $1 AND user_id <> $2"#,
        id,
        user
    )
    .fetch_one(&mut *tx)
    .await?;
    let known = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM box_shares WHERE box_id = $1 AND user_id = $2) AS "known!""#,
        id,
        user
    )
    .fetch_one(&mut *tx)
    .await?;
    if !known && others >= limits::BOX_PEOPLE_MAX as i64 {
        return Err(AppError::conflict(format!(
            "a box can be shared with at most {} people",
            limits::BOX_PEOPLE_MAX
        )));
    }
    sqlx::query!(
        r#"INSERT INTO box_shares (box_id, user_id, role) VALUES ($1, $2, $3)
           ON CONFLICT (box_id, user_id) DO UPDATE SET role = EXCLUDED.role"#,
        id,
        user,
        req.role.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    publish_share_change(&state, &sess, id, user);
    Ok(no_content())
}

/// The owner takes the box off someone's table, or someone it is shared with takes it off
/// their own (`user` = themselves).
async fn unshare(state: AppState, sess: Session, id: Uuid, user: Uuid) -> AppResult<Response> {
    let me = sess.user_id;
    // When I leave a box shared with me, its owner is told (the box itself stays theirs).
    let leaving_owner = match role(&state.db, id, me).await? {
        BoxRole::Owner => None,
        _ if user == me => Some(load_visible(&state.db, id, me).await?.owner.id),
        _ => return Err(AppError::forbidden("only the box owner can do this")),
    };
    let mut tx = state.db.begin().await?;
    sqlx::query!(
        "DELETE FROM box_shares WHERE box_id = $1 AND user_id = $2",
        id,
        user
    )
    .execute(&mut *tx)
    .await?;
    // The box left their table, and so did its spot on it.
    sqlx::query!(
        "DELETE FROM box_placements WHERE box_id = $1 AND user_id = $2",
        id,
        user
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    match leaving_owner {
        // Gone from my table (my other tabs); the owner's list of who has it changed.
        Some(owner) => {
            state.events.publish([me], &ServerEvent::Boxes, sess.client);
            state
                .events
                .publish([owner], &ServerEvent::BoxShares { box_id: id }, None);
        }
        None => publish_share_change(&state, &sess, id, user),
    }
    Ok(no_content())
}

/// The box came onto or left `user`'s table, or they may do more or less in it; my other tabs show who it is shared with.
fn publish_share_change(state: &AppState, sess: &Session, box_id: Uuid, user: Uuid) {
    state.events.publish([user], &ServerEvent::Boxes, None);
    state.events.publish(
        [sess.user_id],
        &ServerEvent::BoxShares { box_id },
        sess.client,
    );
}

/// Puts a box somewhere on the caller's own table (any member).
async fn place(
    state: AppState,
    sess: Session,
    id: Uuid,
    placement: BoxPlacement,
) -> AppResult<Response> {
    role(&state.db, id, sess.user_id).await?;
    validate::placement(&placement)?;
    sqlx::query!(
        r#"INSERT INTO box_placements (box_id, user_id, placement) VALUES ($1, $2, $3)
           ON CONFLICT (box_id, user_id)
           DO UPDATE SET placement = EXCLUDED.placement, updated_at = now()"#,
        id,
        sess.user_id,
        Json(&placement) as _,
    )
    .execute(&state.db)
    .await?;
    // My table only: my other tabs.
    state
        .events
        .publish([sess.user_id], &ServerEvent::Boxes, sess.client);
    Ok(no_content())
}

/// Lets the client lay the box out automatically again.
async fn unplace(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    role(&state.db, id, sess.user_id).await?;
    sqlx::query!(
        "DELETE FROM box_placements WHERE box_id = $1 AND user_id = $2",
        id,
        sess.user_id
    )
    .execute(&state.db)
    .await?;
    state
        .events
        .publish([sess.user_id], &ServerEvent::Boxes, sess.client);
    Ok(no_content())
}
