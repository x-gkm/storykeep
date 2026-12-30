//! `/api/boxes/{id}/items`: notes and images inside a box.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, types::Json};
use storykeep_shared::{
    BoxItem, CommentRequest, CreateItemRequest, ImageInfo, ItemComment, ItemContent, ItemTransform,
    PublicUser, ServerEvent, TrashedFrom, TrashedItem, UpdateItemRequest, limits,
};
use uuid::Uuid;
use warp::{Filter, filters::BoxedFilter, http::StatusCode, reply::Response};

use super::{boxes, images, json, json_body, json_status, no_content, run, with_state};
use crate::{
    auth::{Session, auth, csrf},
    error::{AppError, AppResult},
    state::AppState,
    validate,
};

struct ItemRow {
    id: Uuid,
    box_id: Uuid,
    author_id: Uuid,
    author_display_name: String,
    kind: String,
    title: Option<String>,
    body: Option<String>,
    caption: Option<String>,
    image_id: Option<Uuid>,
    image_content_type: Option<String>,
    image_size_bytes: Option<i64>,
    image_width: Option<i32>,
    image_height: Option<i32>,
    transform: Option<Json<ItemTransform>>,
    /// `None`: no hearts.
    hearts: Option<Json<Vec<PublicUser>>>,
    comments: Option<Json<Vec<ItemComment>>>,
    sealed_until: Option<DateTime<Utc>>,
    seal_opened_at: Option<DateTime<Utc>>,
    lat: Option<f64>,
    lon: Option<f64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    deleted_at: Option<DateTime<Utc>>,
}

impl ItemRow {
    fn into_api(self) -> AppResult<BoxItem> {
        let seal = boxes::seal(self.sealed_until, self.seal_opened_at);
        let content = match self.kind.as_str() {
            "note" => ItemContent::Note {
                title: self.title.unwrap_or_default(),
                // A sealed letter shows only what is written on the outside.
                body: match seal {
                    Some(s) if s.is_shut() => String::new(),
                    _ => self.body.unwrap_or_default(),
                },
            },
            "place" => ItemContent::Place {
                name: self.title.unwrap_or_default(),
                lat: self.lat.unwrap_or_default(),
                lon: self.lon.unwrap_or_default(),
            },
            "image" => {
                let (Some(id), Some(content_type), Some(size_bytes)) = (
                    self.image_id,
                    self.image_content_type,
                    self.image_size_bytes,
                ) else {
                    return Err(AppError::Internal(anyhow::anyhow!(
                        "image item {} without image",
                        self.id
                    )));
                };
                ItemContent::Image {
                    image: ImageInfo {
                        id,
                        content_type,
                        size_bytes,
                        width: self.image_width,
                        height: self.image_height,
                        url: ImageInfo::url_for(id),
                    },
                    caption: self.caption.unwrap_or_default(),
                }
            }
            other => {
                return Err(AppError::Internal(anyhow::anyhow!(
                    "bad item kind {other:?}"
                )));
            }
        };
        Ok(BoxItem {
            id: self.id,
            box_id: self.box_id,
            author: PublicUser {
                id: self.author_id,
                display_name: self.author_display_name,
            },
            content,
            transform: self.transform.map(|t| t.0),
            hearts: self.hearts.map(|h| h.0).unwrap_or_default(),
            seal,
            comments: self.comments.map(|c| c.0).unwrap_or_default(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

/// Which items of the given boxes to load.
#[derive(Default)]
struct Pick {
    /// Only this one.
    id: Option<Uuid>,
    /// Only those lying on top of the lid.
    on_lid: bool,
    /// The deleted ones instead of the ones there.
    deleted: bool,
}

/// Oldest first. Caller must have checked visibility.
async fn load(db: impl PgExecutor<'_>, box_ids: &[Uuid], pick: Pick) -> AppResult<Vec<ItemRow>> {
    Ok(sqlx::query_as!(
        ItemRow,
        r#"SELECT i.id, i.box_id, i.author_id, u.display_name AS author_display_name,
                  i.kind, i.title, i.body, i.caption, i.image_id,
                  im.content_type AS "image_content_type?", im.size_bytes AS "image_size_bytes?",
                  im.width AS "image_width?", im.height AS "image_height?",
                  i.transform AS "transform: Json<ItemTransform>",
                  (SELECT jsonb_agg(jsonb_build_object('id', hu.id, 'display_name', hu.display_name)
                                    ORDER BY h.created_at, hu.id)
                   FROM item_hearts h JOIN users hu ON hu.id = h.user_id
                   WHERE h.item_id = i.id) AS "hearts: Json<Vec<PublicUser>>",
                  (SELECT jsonb_agg(jsonb_build_object(
                              'id', c.id, 'body', c.body, 'created_at', c.created_at,
                              'author', jsonb_build_object('id', cu.id, 'display_name', cu.display_name))
                                    ORDER BY c.created_at, c.id)
                   FROM item_comments c JOIN users cu ON cu.id = c.author_id
                   WHERE c.item_id = i.id) AS "comments: Json<Vec<ItemComment>>",
                  i.sealed_until, i.seal_opened_at, i.lat, i.lon,
                  i.created_at, i.updated_at, i.deleted_at
           FROM box_items i
           JOIN users u ON u.id = i.author_id
           LEFT JOIN images im ON im.id = i.image_id
           WHERE i.box_id = ANY($1)
             AND ($2::uuid IS NULL OR i.id = $2)
             AND (NOT $3::bool OR i.transform->>'surface' = 'lid_top')
             AND (i.deleted_at IS NOT NULL) = $4::bool
           ORDER BY i.created_at, i.id"#,
        box_ids,
        pick.id,
        pick.on_lid,
        pick.deleted,
    )
    .fetch_all(db)
    .await?)
}

/// All items of a box, oldest first. Caller must have checked visibility.
pub async fn load_for_box(db: impl PgExecutor<'_>, box_id: Uuid) -> AppResult<Vec<BoxItem>> {
    load(db, &[box_id], Pick::default())
        .await?
        .into_iter()
        .map(ItemRow::into_api)
        .collect()
}

/// Items lying on top of the lids of `box_ids` (oldest first), by box. Caller must have
/// checked visibility.
pub async fn load_on_lids(
    db: impl PgExecutor<'_>,
    box_ids: &[Uuid],
) -> AppResult<std::collections::HashMap<Uuid, Vec<BoxItem>>> {
    let pick = Pick {
        on_lid: true,
        ..Pick::default()
    };
    let mut by_box = std::collections::HashMap::<Uuid, Vec<BoxItem>>::new();
    for row in load(db, box_ids, pick).await? {
        let item = row.into_api()?;
        by_box.entry(item.box_id).or_default().push(item);
    }
    Ok(by_box)
}

async fn load_one(db: impl PgExecutor<'_>, box_id: Uuid, item_id: Uuid) -> AppResult<BoxItem> {
    let pick = Pick {
        id: Some(item_id),
        ..Pick::default()
    };
    load(db, &[box_id], pick)
        .await?
        .pop()
        .ok_or(AppError::NotFound)?
        .into_api()
}

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let create = warp::path!("boxes" / Uuid / "items")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|bid, s, sess, body| run(create(s, sess, bid, body)));

    let update = warp::path!("boxes" / Uuid / "items" / Uuid)
        .and(warp::patch())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|bid, iid, s, sess, body| run(update(s, sess, bid, iid, body)));

    let delete = warp::path!("boxes" / Uuid / "items" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, iid, s, sess| run(delete(s, sess, bid, iid)));

    let place = warp::path!("boxes" / Uuid / "items" / Uuid / "transform")
        .and(warp::put())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|bid, iid, s, sess, body| run(place(s, sess, bid, iid, body)));

    let trash = warp::path!("boxes" / Uuid / "trash")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, s, sess| run(trash(s, sess, bid)));

    let restore = warp::path!("boxes" / Uuid / "items" / Uuid / "restore")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, iid, s, sess| run(restore(s, sess, bid, iid)));

    let open = warp::path!("boxes" / Uuid / "items" / Uuid / "open")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, iid, s, sess| run(open(s, sess, bid, iid)));

    let heart = warp::path!("boxes" / Uuid / "items" / Uuid / "heart")
        .and(
            warp::put()
                .map(|| true)
                .or(warp::delete().map(|| false))
                .unify(),
        )
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, iid, on, s, sess| run(heart(s, sess, bid, iid, on)));

    let comment = warp::path!("boxes" / Uuid / "items" / Uuid / "comments")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(json_body())
        .and_then(|bid, iid, s, sess, body| run(comment(s, sess, bid, iid, body)));

    let uncomment = warp::path!("boxes" / Uuid / "items" / Uuid / "comments" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, iid, cid, s, sess| run(uncomment(s, sess, bid, iid, cid)));

    let all_trash = warp::path!("trash" / "items")
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|s, sess| run(all_trash(s, sess)));

    let purge = warp::path!("boxes" / Uuid / "trash" / Uuid)
        .and(warp::delete())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|bid, iid, s, sess| run(purge(s, sess, bid, iid)));

    let extras = trash
        .or(all_trash)
        .unify()
        .or(purge)
        .unify()
        .or(open)
        .unify()
        .or(restore)
        .unify()
        .or(heart)
        .unify()
        .or(comment)
        .unify()
        .or(uncomment)
        .unify()
        .boxed();

    create
        .or(extras)
        .unify()
        .or(update)
        .unify()
        .or(place)
        .unify()
        .or(delete)
        .unify()
        .boxed()
}

async fn create(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    req: CreateItemRequest,
) -> AppResult<Response> {
    let me = sess.user_id;
    boxes::require_add(&state.db, box_id, me).await?;
    let id = Uuid::new_v4();
    match req {
        CreateItemRequest::Note {
            title,
            body,
            transform,
            opens_at,
        } => {
            if let Some(t) = &transform {
                validate::transform(t)?;
            }
            if let Some(at) = opens_at {
                validate::opens_at(at)?;
            }
            let title = validate::note_title(&title)?;
            let body = validate::note_body(&body)?;
            if title.is_empty() && body.trim().is_empty() {
                return Err(AppError::bad_request("a note needs a title or a body"));
            }
            sqlx::query!(
                r#"INSERT INTO box_items (id, box_id, author_id, kind, title, body, transform, sealed_until)
                   VALUES ($1, $2, $3, 'note', $4, $5, $6, $7)"#,
                id,
                box_id,
                me,
                title,
                body,
                transform.as_ref().map(Json) as _,
                opens_at,
            )
            .execute(&state.db)
            .await?;
        }
        CreateItemRequest::Place {
            name,
            lat,
            lon,
            transform,
        } => {
            if let Some(t) = &transform {
                validate::transform(t)?;
            }
            let name = validate::place_name(&name)?;
            validate::position(lat, lon)?;
            sqlx::query!(
                r#"INSERT INTO box_items (id, box_id, author_id, kind, title, lat, lon, transform)
                   VALUES ($1, $2, $3, 'place', $4, $5, $6, $7)"#,
                id,
                box_id,
                me,
                name,
                lat,
                lon,
                transform.as_ref().map(Json) as _,
            )
            .execute(&state.db)
            .await?;
        }
        CreateItemRequest::Image {
            image_id,
            caption,
            transform,
        } => {
            if let Some(t) = &transform {
                validate::transform(t)?;
            }
            let caption = validate::caption(&caption)?;
            let owned = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM images WHERE id = $1 AND owner_id = $2) AS "e!""#,
                image_id,
                me
            )
            .fetch_one(&state.db)
            .await?;
            if !owned {
                return Err(AppError::bad_request(
                    "image_id must refer to an image you uploaded",
                ));
            }
            sqlx::query!(
                r#"INSERT INTO box_items (id, box_id, author_id, kind, image_id, caption, transform)
                   VALUES ($1, $2, $3, 'image', $4, $5, $6)"#,
                id,
                box_id,
                me,
                image_id,
                caption,
                transform.as_ref().map(Json) as _,
            )
            .execute(&state.db)
            .await?;
        }
    }
    let item = load_one(&state.db, box_id, id).await?;
    publish(
        &state,
        &sess,
        box_id,
        ServerEvent::ItemCreated { item: item.clone() },
    )
    .await?;
    Ok(json_status(&item, StatusCode::CREATED))
}

/// Loads the item and checks the caller may modify it (see `BoxRole::can_edit_item`).
async fn load_editable(
    state: &AppState,
    me: Uuid,
    box_id: Uuid,
    item_id: Uuid,
) -> AppResult<BoxItem> {
    let role = boxes::role_inside(&state.db, box_id, me).await?;
    let item = load_one(&state.db, box_id, item_id).await?;
    if !role.can_edit_item(item.author.id == me) {
        return Err(AppError::forbidden(
            "you may not change this item in this box",
        ));
    }
    Ok(item)
}

async fn update(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
    req: UpdateItemRequest,
) -> AppResult<Response> {
    let item = load_editable(&state, sess.user_id, box_id, item_id).await?;
    if item.is_sealed() {
        return Err(AppError::conflict("this letter is sealed"));
    }
    let changed = match item.content {
        ItemContent::Note { title, body } => {
            let title = match req.title {
                Some(t) => validate::note_title(&t)?,
                None => title,
            };
            let body = match req.body {
                Some(b) => validate::note_body(&b)?,
                None => body,
            };
            if title.is_empty() && body.trim().is_empty() {
                return Err(AppError::bad_request("a note needs a title or a body"));
            }
            sqlx::query!(
                r#"UPDATE box_items SET title = $2, body = $3, updated_at = now()
                   WHERE id = $1 AND ($4::timestamptz IS NULL OR updated_at = $4)"#,
                item_id,
                title,
                body,
                req.base_updated_at,
            )
            .execute(&state.db)
            .await?
            .rows_affected()
        }
        ItemContent::Image { .. } => {
            if let Some(c) = req.caption {
                let caption = validate::caption(&c)?;
                sqlx::query!(
                    r#"UPDATE box_items SET caption = $2, updated_at = now()
                       WHERE id = $1 AND ($3::timestamptz IS NULL OR updated_at = $3)"#,
                    item_id,
                    caption,
                    req.base_updated_at,
                )
                .execute(&state.db)
                .await?
                .rows_affected()
            } else {
                1
            }
        }
        ItemContent::Place { name, .. } => {
            let name = validate::place_name(req.title.as_deref().unwrap_or(&name))?;
            sqlx::query!(
                r#"UPDATE box_items SET title = $2, updated_at = now()
                   WHERE id = $1 AND ($3::timestamptz IS NULL OR updated_at = $3)"#,
                item_id,
                name,
                req.base_updated_at,
            )
            .execute(&state.db)
            .await?
            .rows_affected()
        }
    };
    if changed == 0 {
        // Deleted meanwhile (404), or edited by somebody else.
        load_one(&state.db, box_id, item_id).await?;
        return Err(AppError::conflict("somebody else changed this meanwhile"));
    }
    updated(&state, &sess, box_id, item_id).await
}

/// Answers with the changed item, and tells the others.
async fn updated(
    state: &AppState,
    sess: &Session,
    box_id: Uuid,
    item_id: Uuid,
) -> AppResult<Response> {
    let item = load_one(&state.db, box_id, item_id).await?;
    publish(
        state,
        sess,
        box_id,
        ServerEvent::ItemUpdated { item: item.clone() },
    )
    .await?;
    Ok(json(&item))
}

/// Tells everybody with the box on their table (but the request's own socket).
async fn publish(
    state: &AppState,
    sess: &Session,
    box_id: Uuid,
    event: ServerEvent,
) -> AppResult<()> {
    let members = boxes::members(&state.db, box_id).await?;
    state.events.publish(members, &event, sess.client);
    Ok(())
}

/// Takes the item out of the box; it can be put back for a while (see [`restore`]).
async fn delete(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
) -> AppResult<Response> {
    load_editable(&state, sess.user_id, box_id, item_id).await?;
    sqlx::query!(
        "UPDATE box_items SET deleted_at = now() WHERE id = $1 AND deleted_at IS NULL",
        item_id
    )
    .execute(&state.db)
    .await?;
    publish(
        &state,
        &sess,
        box_id,
        ServerEvent::ItemDeleted { box_id, item_id },
    )
    .await?;
    Ok(no_content())
}

/// Moves an item inside its box. Any member but a viewer may do this: a shared box is
/// one box, so everybody sees (and can rearrange) the same contents.
async fn place(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
    transform: ItemTransform,
) -> AppResult<Response> {
    boxes::require_add(&state.db, box_id, sess.user_id).await?;
    validate::transform(&transform)?;
    let updated = sqlx::query!(
        "UPDATE box_items SET transform = $3 WHERE id = $2 AND box_id = $1 AND deleted_at IS NULL",
        box_id,
        item_id,
        Json(&transform) as _,
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(AppError::NotFound);
    }
    self::updated(&state, &sess, box_id, item_id).await
}

/// The deleted items the caller may put back (those they may delete), last deleted first.
async fn trash(state: AppState, sess: Session, box_id: Uuid) -> AppResult<Response> {
    let role = boxes::role_inside(&state.db, box_id, sess.user_id).await?;
    let pick = Pick {
        deleted: true,
        ..Pick::default()
    };
    let mut items = Vec::new();
    for row in load(&state.db, &[box_id], pick).await? {
        let Some(deleted_at) = row.deleted_at else {
            continue;
        };
        if role.can_edit_item(row.author_id == sess.user_id) {
            items.push(TrashedItem {
                item: row.into_api()?,
                deleted_at,
            });
        }
    }
    items.sort_by_key(|t| std::cmp::Reverse(t.deleted_at));
    Ok(json(&items))
}

/// The same for all the boxes on the caller's table, for one list of everything deleted.
async fn all_trash(state: AppState, sess: Session) -> AppResult<Response> {
    let me = sess.user_id;
    let candidates = sqlx::query!(
        r#"SELECT b.id, b.name FROM memory_boxes b
           WHERE b.deleted_at IS NULL
             AND (b.owner_id = $1
                  OR EXISTS (SELECT 1 FROM box_shares s WHERE s.box_id = b.id AND s.user_id = $1))
             AND EXISTS (SELECT 1 FROM box_items i
                         WHERE i.box_id = b.id AND i.deleted_at IS NOT NULL)"#,
        me
    )
    .fetch_all(&state.db)
    .await?;
    let mut boxes = HashMap::new();
    for b in candidates {
        match boxes::role_inside(&state.db, b.id, me).await {
            Ok(role) => {
                boxes.insert(b.id, (b.name, role));
            }
            // A sealed capsule keeps to itself; one just gone has nothing to show.
            Err(AppError::Conflict(_) | AppError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    let ids: Vec<Uuid> = boxes.keys().copied().collect();
    let pick = Pick {
        deleted: true,
        ..Pick::default()
    };
    let mut items = Vec::new();
    for row in load(&state.db, &ids, pick).await? {
        let (Some(deleted_at), Some((name, role))) = (row.deleted_at, boxes.get(&row.box_id))
        else {
            continue;
        };
        if role.can_edit_item(row.author_id == me) {
            items.push(TrashedFrom {
                box_id: row.box_id,
                box_name: name.clone(),
                gone: TrashedItem {
                    item: row.into_api()?,
                    deleted_at,
                },
            });
        }
    }
    items.sort_by_key(|t| std::cmp::Reverse(t.gone.deleted_at));
    Ok(json(&items))
}

/// Deletes a deleted item for good, its picture too: that frees its uploader's space.
async fn purge(state: AppState, sess: Session, box_id: Uuid, item_id: Uuid) -> AppResult<Response> {
    let role = boxes::role_inside(&state.db, box_id, sess.user_id).await?;
    let item = sqlx::query!(
        r#"SELECT author_id, image_id FROM box_items
           WHERE id = $1 AND box_id = $2 AND deleted_at IS NOT NULL"#,
        item_id,
        box_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    if !role.can_edit_item(item.author_id == sess.user_id) {
        return Err(AppError::forbidden(
            "you may not change this item in this box",
        ));
    }
    sqlx::query!(
        "DELETE FROM box_items WHERE id = $1 AND deleted_at IS NOT NULL",
        item_id
    )
    .execute(&state.db)
    .await?;
    if let Some(image) = item.image_id {
        images::remove_unused(&state, image).await?;
    }
    Ok(no_content())
}

/// Puts a deleted item back where it was.
async fn restore(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
) -> AppResult<Response> {
    let role = boxes::role_inside(&state.db, box_id, sess.user_id).await?;
    let author = sqlx::query_scalar!(
        r#"SELECT author_id FROM box_items
           WHERE id = $1 AND box_id = $2 AND deleted_at IS NOT NULL"#,
        item_id,
        box_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    if !role.can_edit_item(author == sess.user_id) {
        return Err(AppError::forbidden(
            "you may not change this item in this box",
        ));
    }
    let restored = sqlx::query!(
        "UPDATE box_items SET deleted_at = NULL WHERE id = $1 AND deleted_at IS NOT NULL",
        item_id
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    let item = load_one(&state.db, box_id, item_id).await?;
    if restored > 0 {
        publish(
            &state,
            &sess,
            box_id,
            ServerEvent::ItemCreated { item: item.clone() },
        )
        .await?;
    }
    Ok(json(&item))
}

/// Breaks the seal of a letter whose time has come, for everybody and for good.
async fn open(state: AppState, sess: Session, box_id: Uuid, item_id: Uuid) -> AppResult<Response> {
    boxes::require_add(&state.db, box_id, sess.user_id).await?;
    let opened = sqlx::query!(
        r#"UPDATE box_items SET seal_opened_at = now(), updated_at = now()
           WHERE id = $1 AND box_id = $2 AND deleted_at IS NULL
             AND sealed_until <= now() AND seal_opened_at IS NULL"#,
        item_id,
        box_id
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    if opened == 0 && load_one(&state.db, box_id, item_id).await?.is_sealed() {
        return Err(AppError::forbidden("it is not time to open this yet"));
    }
    updated(&state, &sess, box_id, item_id).await
}

/// Gives the item a heart, or takes it back. Anybody in the box may.
async fn heart(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
    on: bool,
) -> AppResult<Response> {
    let me = sess.user_id;
    boxes::role_inside(&state.db, box_id, me).await?;
    load_one(&state.db, box_id, item_id).await?;
    if on {
        sqlx::query!(
            "INSERT INTO item_hearts (item_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
            item_id,
            me
        )
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query!(
            "DELETE FROM item_hearts WHERE item_id = $1 AND user_id = $2",
            item_id,
            me
        )
        .execute(&state.db)
        .await?;
    }
    updated(&state, &sess, box_id, item_id).await
}

async fn comment(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
    req: CommentRequest,
) -> AppResult<Response> {
    boxes::require_add(&state.db, box_id, sess.user_id).await?;
    let item = load_one(&state.db, box_id, item_id).await?;
    let body = validate::comment(&req.body)?;
    if item.comments.len() >= limits::COMMENTS_PER_ITEM {
        return Err(AppError::bad_request("this item has too many comments"));
    }
    sqlx::query!(
        "INSERT INTO item_comments (id, item_id, author_id, body) VALUES ($1, $2, $3, $4)",
        Uuid::new_v4(),
        item_id,
        sess.user_id,
        body
    )
    .execute(&state.db)
    .await?;
    updated(&state, &sess, box_id, item_id).await
}

/// Removes a comment: one's own, or anybody's for the box owner and its editors.
async fn uncomment(
    state: AppState,
    sess: Session,
    box_id: Uuid,
    item_id: Uuid,
    comment_id: Uuid,
) -> AppResult<Response> {
    let role = boxes::role_inside(&state.db, box_id, sess.user_id).await?;
    let item = load_one(&state.db, box_id, item_id).await?;
    let comment = item
        .comments
        .iter()
        .find(|c| c.id == comment_id)
        .ok_or(AppError::NotFound)?;
    if comment.author.id != sess.user_id && !role.can_edit() {
        return Err(AppError::forbidden("this comment is somebody else's"));
    }
    sqlx::query!("DELETE FROM item_comments WHERE id = $1", comment_id)
        .execute(&state.db)
        .await?;
    updated(&state, &sess, box_id, item_id).await
}
