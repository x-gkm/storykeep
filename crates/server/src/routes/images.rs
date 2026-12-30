//! `/api/images`: upload (multipart) and fetch image bytes.

use std::time::Duration;

use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::TryStreamExt;
use sqlx::PgExecutor;
use storykeep_shared::{
    ALLOWED_IMAGE_TYPES, ImageInfo, ImageUsage, MAX_IMAGE_BYTES, MAX_USER_IMAGE_BYTES,
};
use uuid::Uuid;
use warp::{
    Filter, Reply,
    filters::{BoxedFilter, multipart::FormData},
    http::{HeaderValue, StatusCode, header},
    reply::Response,
};

use super::{json, json_status, run, with_state};
use crate::{
    auth::{Session, auth, csrf},
    error::{AppError, AppResult},
    state::AppState,
};

/// Allowance for multipart boundaries/headers on top of the file itself.
const MULTIPART_OVERHEAD: u64 = 64 * 1024;

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let usage_state = state.clone();
    let upload = warp::path!("images")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and(warp::multipart::form().max_length(MAX_IMAGE_BYTES as u64 + MULTIPART_OVERHEAD))
        .and_then(|s, sess, form| run(upload(s, sess, form)));

    let get = warp::path!("images" / Uuid)
        .and(warp::get())
        .and(with_state(state.clone()))
        .and(auth(state))
        .and_then(|id, s, sess| run(get(s, sess, id)));

    let usage = warp::path!("images" / "usage")
        .and(warp::get())
        .and(with_state(usage_state.clone()))
        .and(auth(usage_state))
        .and_then(|s, sess| run(usage(s, sess)));

    upload.or(usage).unify().or(get).unify().boxed()
}

/// Reads the `file` field, enforcing `MAX_IMAGE_BYTES`.
async fn read_file_field(mut form: FormData) -> AppResult<Bytes> {
    let bad = |e: warp::Error| AppError::bad_request(format!("invalid multipart body: {e}"));
    while let Some(part) = form.try_next().await.map_err(bad)? {
        if part.name() != "file" {
            continue;
        }
        let mut buf = BytesMut::new();
        let stream = part.stream();
        futures_util::pin_mut!(stream);
        while let Some(mut chunk) = stream.try_next().await.map_err(bad)? {
            if buf.len() + chunk.remaining() > MAX_IMAGE_BYTES {
                return Err(AppError::PayloadTooLarge);
            }
            while chunk.has_remaining() {
                let c = chunk.chunk();
                let n = c.len();
                buf.put_slice(c);
                chunk.advance(n);
            }
        }
        return Ok(buf.freeze());
    }
    Err(AppError::bad_request("missing multipart field `file`"))
}

/// Sniffs the real image type from the bytes.
fn sniff(data: &[u8]) -> AppResult<(&'static str, Option<i32>, Option<i32>)> {
    use imagesize::ImageType;
    let unsupported = || {
        AppError::UnsupportedMediaType(format!(
            "unsupported image type; allowed: {}",
            ALLOWED_IMAGE_TYPES.join(", ")
        ))
    };
    let content_type = match imagesize::image_type(data).map_err(|_| unsupported())? {
        ImageType::Png => "image/png",
        ImageType::Jpeg => "image/jpeg",
        ImageType::Webp => "image/webp",
        ImageType::Gif => "image/gif",
        _ => return Err(unsupported()),
    };
    if !ALLOWED_IMAGE_TYPES.contains(&content_type) {
        return Err(unsupported());
    }
    let size = imagesize::blob_size(data)
        .map_err(|_| AppError::bad_request("could not read image dimensions"))?;
    Ok((
        content_type,
        i32::try_from(size.width).ok(),
        i32::try_from(size.height).ok(),
    ))
}

async fn upload(state: AppState, sess: Session, form: FormData) -> AppResult<Response> {
    let data = read_file_field(form).await?;
    if data.is_empty() {
        return Err(AppError::bad_request("empty file"));
    }
    let (content_type, width, height) = sniff(&data)?;
    let id = Uuid::new_v4();
    let key = format!("images/{id}");
    let size_bytes = data.len() as i64;

    check_room(&state.db, sess.user_id, size_bytes).await?;
    state.storage.put(&key, content_type, data).await?;
    let insert = async {
        // One upload of a user at a time from here, or two could both fit into the same room.
        let mut tx = state.db.begin().await?;
        sqlx::query!(
            "SELECT id FROM users WHERE id = $1 FOR UPDATE",
            sess.user_id
        )
        .fetch_one(&mut *tx)
        .await?;
        check_room(&mut *tx, sess.user_id, size_bytes).await?;
        sqlx::query!(
            r#"INSERT INTO images (id, owner_id, s3_key, content_type, size_bytes, width, height)
               VALUES ($1, $2, $3, $4, $5, $6, $7)"#,
            id,
            sess.user_id,
            key,
            content_type,
            size_bytes,
            width,
            height
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, AppError>(())
    }
    .await;
    if let Err(e) = insert {
        if let Err(del) = state.storage.delete(&key).await {
            tracing::warn!(error = ?del, key, "failed to clean up orphaned object");
        }
        return Err(e);
    }

    let info = ImageInfo {
        id,
        content_type: content_type.to_owned(),
        size_bytes,
        width,
        height,
        url: ImageInfo::url_for(id),
    };
    Ok(json_status(&info, StatusCode::CREATED))
}

async fn get(state: AppState, sess: Session, id: Uuid) -> AppResult<Response> {
    let row = sqlx::query!(
        r#"SELECT im.s3_key, im.content_type FROM images im
           WHERE im.id = $1
             AND (im.owner_id = $2 OR EXISTS (
                   SELECT 1 FROM box_items i JOIN memory_boxes b ON b.id = i.box_id
                   WHERE i.image_id = im.id AND i.deleted_at IS NULL AND b.deleted_at IS NULL
                     -- In a time capsule still shut, only what lies on its lid.
                     AND (b.sealed_until IS NULL OR b.seal_opened_at IS NOT NULL
                          OR i.transform->>'surface' = 'lid_top')
                     AND (b.owner_id = $2 OR EXISTS (
                           SELECT 1 FROM box_shares s WHERE s.box_id = b.id AND s.user_id = $2))))"#,
        id,
        sess.user_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let (len, mut pieces) = state.storage.get(&row.s3_key).await?;
    let pieces = futures_util::stream::poll_fn(move |cx| pieces.poll_recv(cx));
    let mut resp = warp::reply::stream(pieces).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&row.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    if let Some(len) = len {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

/// Deletes images that no item references and that are older than `min_age`
/// (uploads not attached to a box, or whose items/boxes were deleted). The object goes
/// before its row: if the store fails the row is still there, to try again next time.
pub async fn gc_orphans(state: &AppState, min_age: Duration) -> AppResult<u64> {
    let min_age_secs = min_age.as_secs_f64();
    let ids = sqlx::query_scalar!(
        r#"SELECT o.id FROM images o
           WHERE o.created_at < now() - make_interval(secs => $1)
             AND NOT EXISTS (SELECT 1 FROM box_items i WHERE i.image_id = o.id)
           ORDER BY random()
           LIMIT 500"#,
        min_age_secs
    )
    .fetch_all(&state.db)
    .await?;
    let mut n = 0;
    for id in ids {
        n += u64::from(remove_unused(state, id).await?);
    }
    Ok(n)
}

/// Deletes an image, object and row, unless something still uses it. False if it is still
/// there: used, being worked on, or the store failed (then the hourly clean-up tries again).
pub async fn remove_unused(state: &AppState, id: Uuid) -> AppResult<bool> {
    // Locked until the row is gone, so nothing starts using the image meanwhile.
    let mut tx = state.db.begin().await?;
    let key = sqlx::query_scalar!(
        r#"SELECT o.s3_key FROM images o WHERE o.id = $1 FOR UPDATE SKIP LOCKED"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(key) = key else {
        return Ok(false);
    };
    // Now that it is locked: it may have been put in a box since.
    let used = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM box_items WHERE image_id = $1) AS "e!""#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if used {
        return Ok(false);
    }
    if let Err(e) = state.storage.delete(&key).await {
        tracing::warn!(error = ?e, key, "failed to delete orphaned image object");
        return Ok(false);
    }
    sqlx::query!("DELETE FROM images WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

async fn used_bytes(db: impl PgExecutor<'_>, user: Uuid) -> AppResult<u64> {
    let used = sqlx::query_scalar!(
        r#"SELECT COALESCE(sum(size_bytes), 0)::bigint AS "used!" FROM images WHERE owner_id = $1"#,
        user
    )
    .fetch_one(db)
    .await?;
    Ok(used as u64)
}

/// Fails if `more` bytes don't fit into what `user` may still upload.
async fn check_room(db: impl PgExecutor<'_>, user: Uuid, more: i64) -> AppResult<()> {
    if used_bytes(db, user).await? + more as u64 > MAX_USER_IMAGE_BYTES {
        return Err(AppError::forbidden("your space for photos is full"));
    }
    Ok(())
}

async fn usage(state: AppState, sess: Session) -> AppResult<Response> {
    Ok(json(&ImageUsage {
        used: used_bytes(&state.db, sess.user_id).await?,
        limit: MAX_USER_IMAGE_BYTES,
    }))
}
