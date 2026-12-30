//! Thin wrappers over browser APIs (fetch, file input, image decoding).
//!
//! Everything here is `async` + `!Send` and is driven by `wasm_bindgen_futures::spawn_local`.

use crate::lang::{t, tf};
use storykeep_shared::{ALLOWED_IMAGE_TYPES, ApiError, CLIENT_ID_HEADER, MAX_IMAGE_BYTES};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, File, FormData, Headers, HtmlImageElement, HtmlInputElement, ImageBitmap, HtmlCanvasElement,
    CanvasRenderingContext2d, Request, RequestCredentials, RequestInit, Response,
};

/// Header the server requires on state-changing requests (CSRF protection).
const CSRF_HEADER: (&str, &str) = ("X-Requested-With", "storykeep");

/// Largest edge of decoded image textures (keeps GPU memory and upload time small).
const MAX_TEXTURE_EDGE: u32 = 1024;

/// Why a request failed. `status == 0` means a network / browser level error.
#[derive(Debug, Clone)]
pub struct HttpFailure {
    pub status: u16,
    pub message: String,
}

impl HttpFailure {
    pub fn network(err: impl Into<String>) -> Self {
        Self {
            status: 0,
            message: err.into(),
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }
}

impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Longest wait for an answer, and for one to an upload (seconds).
const PATIENCE: u32 = 20;
const UPLOAD_PATIENCE: u32 = 180;

/// Gives up on a request after `secs`: on a network that went away it would never end.
fn give_up_after(init: &RequestInit, secs: u32) {
    init.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(secs * 1000)));
}

/// A request that got no answer at all. (What the browser says about it is in English and
/// for programmers.)
fn unreachable(e: JsValue) -> HttpFailure {
    let failure = js_err("network error", e);
    bevy::log::warn!("{failure}");
    if failure.message.starts_with("network error") {
        HttpFailure::network(t("Server is unreachable"))
    } else {
        failure
    }
}

fn js_err(prefix: &str, v: JsValue) -> HttpFailure {
    let name = js_sys::Reflect::get(&v, &"name".into()).ok();
    if name.and_then(|n| n.as_string()).as_deref() == Some("TimeoutError") {
        return HttpFailure::network(t("The server took too long to answer"));
    }
    let detail = v
        .as_string()
        .or_else(|| {
            v.dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
        })
        .unwrap_or_else(|| format!("{v:?}"));
    HttpFailure::network(format!("{prefix}: {detail}"))
}

pub enum Body {
    Empty,
    Json(String),
    Form(FormData),
}

/// Where the chosen language is remembered in this browser.
const LANGUAGE_KEY: &str = "storykeep-language";

/// The language chosen here before, else the browser's own.
pub fn restore_language() {
    use crate::lang::{Lang, set};
    let browser = || web_sys::window().and_then(|w| w.navigator().language());
    let code = recall(LANGUAGE_KEY).or_else(browser);
    set(if code.is_some_and(|c| c.starts_with("tr")) {
        Lang::Tr
    } else {
        Lang::En
    });
}

pub fn choose_language(lang: crate::lang::Lang) {
    crate::lang::set(lang);
    remember(LANGUAGE_KEY, lang.code());
    if let Some(root) = document().and_then(|d| d.document_element()) {
        let _ = root.set_attribute("lang", lang.code());
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// Keeps a small setting in this browser (if it lets us).
pub fn remember(key: &str, value: &str) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(key, value);
    }
}

pub fn forget(key: &str) {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(key);
    }
}

pub fn recall(key: &str) -> Option<String> {
    storage()?.get_item(key).ok().flatten()
}

thread_local! {
    /// The id of the open event socket ([`storykeep_shared::ServerEvent::Hello`]), sent
    /// on every request so its changes aren't echoed back over the socket.
    static CLIENT_ID: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Remembers (or forgets) the event socket's id for [`fetch`].
pub fn set_client_id(id: Option<uuid::Uuid>) {
    CLIENT_ID.with(|c| *c.borrow_mut() = id.map(|id| id.to_string()));
}

/// Performs a request against the same-origin API and returns the response on 2xx.
/// Non-2xx responses are turned into an [`HttpFailure`] with the server's `ApiError` message.
pub async fn fetch(method: &str, path: &str, body: Body) -> Result<Response, HttpFailure> {
    let window = web_sys::window().ok_or_else(|| HttpFailure::network("no window"))?;
    let init = RequestInit::new();
    init.set_method(method);
    init.set_credentials(RequestCredentials::SameOrigin);
    give_up_after(
        &init,
        if matches!(body, Body::Form(_)) {
            UPLOAD_PATIENCE
        } else {
            PATIENCE
        },
    );
    let headers = Headers::new().map_err(|e| js_err("headers", e))?;
    headers
        .set("Accept", "application/json")
        .map_err(|e| js_err("headers", e))?;
    if method != "GET" && method != "HEAD" {
        headers
            .set(CSRF_HEADER.0, CSRF_HEADER.1)
            .map_err(|e| js_err("headers", e))?;
        if let Some(id) = CLIENT_ID.with(|c| c.borrow().clone()) {
            headers
                .set(CLIENT_ID_HEADER, &id)
                .map_err(|e| js_err("headers", e))?;
        }
    }
    match &body {
        Body::Empty => {}
        Body::Json(json) => {
            headers
                .set("Content-Type", "application/json")
                .map_err(|e| js_err("headers", e))?;
            init.set_body(&JsValue::from_str(json));
        }
        // The browser sets the multipart boundary itself.
        Body::Form(form) => init.set_body(form),
    }
    init.set_headers(&headers);

    let request = Request::new_with_str_and_init(path, &init).map_err(|e| js_err("request", e))?;
    let response: Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|e| unreachable(e))?
        .dyn_into()
        .map_err(|e| unreachable(e))?;

    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    let text = response_text(&response).await.unwrap_or_default();
    let message = serde_json::from_str::<ApiError>(&text)
        .map(|e| crate::lang::server(&e.message))
        .unwrap_or_else(|_| match status {
            401 => t("Not logged in").to_owned(),
            502..=504 => t("Server is unreachable").to_owned(),
            _ => tf("Request failed (HTTP {})", &[&status]),
        });
    Err(HttpFailure { status, message })
}

pub async fn response_text(response: &Response) -> Result<String, HttpFailure> {
    let promise = response.text().map_err(|e| js_err("read body", e))?;
    let value = JsFuture::from(promise)
        .await
        .map_err(|e| js_err("read body", e))?;
    Ok(value.as_string().unwrap_or_default())
}

pub async fn response_blob(response: &Response) -> Result<Blob, HttpFailure> {
    let promise = response.blob().map_err(|e| js_err("read body", e))?;
    JsFuture::from(promise)
        .await
        .map_err(|e| js_err("read body", e))?
        .dyn_into()
        .map_err(|e| js_err("read body", e))
}

/// RGBA8 (unpremultiplied, sRGB) pixels of a decoded image.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes any browser-supported image with `createImageBitmap`, downscaled so the longest
/// edge is at most [`MAX_TEXTURE_EDGE`]. Avoids shipping image decoders in the wasm bundle.
pub async fn decode_image(blob: Blob) -> Result<DecodedImage, HttpFailure> {
    let window = web_sys::window().ok_or_else(|| HttpFailure::network("no window"))?;
    let promise = window
        .create_image_bitmap_with_blob(&blob)
        .map_err(|e| js_err("decode image", e))?;
    let bitmap: ImageBitmap = JsFuture::from(promise)
        .await
        .map_err(|e| js_err("decode image", e))?
        .dyn_into()
        .map_err(|e| js_err("decode image", e))?;

    let (w, h) = (bitmap.width().max(1), bitmap.height().max(1));
    let scale = (MAX_TEXTURE_EDGE as f32 / w.max(h) as f32).min(1.0);
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);

    let result = (|| {
        let ctx = canvas_2d(tw, th).map_err(HttpFailure::network)?;
        ctx.draw_image_with_image_bitmap_and_dw_and_dh(&bitmap, 0.0, 0.0, tw as f64, th as f64)
            .map_err(|e| js_err("draw image", e))?;
        let data = ctx
            .get_image_data(0.0, 0.0, tw as f64, th as f64)
            .map_err(|e| js_err("read pixels", e))?;
        Ok(DecodedImage {
            width: tw,
            height: th,
            rgba: data.data().0,
        })
    })();
    bitmap.close();
    result
}

/// Gets something from another site: without cookies or headers of ours.
pub async fn fetch_elsewhere(url: &str) -> Result<Response, HttpFailure> {
    let window = web_sys::window().ok_or_else(|| HttpFailure::network("no window"))?;
    let init = RequestInit::new();
    init.set_credentials(RequestCredentials::Omit);
    give_up_after(&init, PATIENCE);
    let response: Response = JsFuture::from(window.fetch_with_str_and_init(url, &init))
        .await
        .map_err(|e| unreachable(e))?
        .dyn_into()
        .map_err(|e| unreachable(e))?;
    if response.ok() {
        Ok(response)
    } else {
        Err(HttpFailure {
            status: response.status(),
            message: format!("HTTP {}", response.status()),
        })
    }
}

async fn bitmap_from(url: &str) -> Result<ImageBitmap, HttpFailure> {
    let blob = response_blob(&fetch_elsewhere(url).await?).await?;
    let window = web_sys::window().ok_or_else(|| HttpFailure::network("no window"))?;
    let promise = window
        .create_image_bitmap_with_blob(&blob)
        .map_err(|e| js_err("decode image", e))?;
    JsFuture::from(promise)
        .await
        .map_err(|e| js_err("decode image", e))?
        .dyn_into()
        .map_err(|e| js_err("decode image", e))
}

/// The map around a place, with a pin on it: the picture on its card.
pub async fn render_map(lat: f64, lon: f64) -> Result<DecodedImage, HttpFailure> {
    use crate::map::{ATTRIBUTION, CARD_ZOOM, TILE, project, tile_url};
    let (w, h) = (640_u32, 480_u32);
    let failed = |e: String| HttpFailure::network(e);
    let ctx = canvas_2d(w, h).map_err(failed)?;
    let n = 1_i64 << CARD_ZOOM;
    let [x, y] = project(lat, lon).map(|v| v * n as f64 * TILE);
    let (left, top) = (x - w as f64 / 2.0, y - h as f64 / 2.0);
    let range = |from: f64, size: u32| {
        (from / TILE).floor() as i64..=((from + size as f64) / TILE).floor() as i64
    };
    for ty in range(top, h) {
        if !(0..n).contains(&ty) {
            continue;
        }
        for tx in range(left, w) {
            let tile = bitmap_from(&tile_url(CARD_ZOOM, tx.rem_euclid(n), ty)).await?;
            ctx.draw_image_with_image_bitmap(
                &tile,
                tx as f64 * TILE - left,
                ty as f64 * TILE - top,
            )
            .map_err(|e| js_err("map", e))?;
            tile.close();
        }
    }
    // Printed, not on a screen: a little yellowed.
    ctx.set_fill_style_str("rgba(190,150,90,0.14)");
    ctx.fill_rect(0.0, 0.0, w as f64, h as f64);
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    ctx.set_fill_style_str("#8c261a");
    ctx.begin_path();
    ctx.move_to(cx - 17.0, cy - 40.0);
    ctx.line_to(cx + 17.0, cy - 40.0);
    ctx.line_to(cx, cy);
    ctx.fill();
    for (r, color) in [(21.0, "#8c261a"), (8.0, "#f6efe2")] {
        ctx.set_fill_style_str(color);
        ctx.begin_path();
        ctx.arc(cx, cy - 50.0, r, 0.0, std::f64::consts::TAU)
            .map_err(|e| js_err("map", e))?;
        ctx.fill();
    }
    ctx.set_font("13px sans-serif");
    ctx.set_fill_style_str("rgba(255,255,255,0.75)");
    ctx.fill_rect(w as f64 - 118.0, h as f64 - 20.0, 118.0, 20.0);
    ctx.set_fill_style_str("#333");
    ctx.fill_text(ATTRIBUTION, w as f64 - 112.0, h as f64 - 6.0)
        .map_err(|e| js_err("map", e))?;
    Ok(DecodedImage {
        width: w,
        height: h,
        rgba: pixels(&ctx, w, h).map_err(failed)?,
    })
}

/// Asks the browser where we are (it asks the user first).
pub fn locate(on_answer: impl FnOnce(Result<(f64, f64), String>) + 'static) {
    use js_sys::{Function, Reflect};
    let get = |o: &JsValue, key: &str| Reflect::get(o, &key.into()).unwrap_or_default();
    let geolocation = web_sys::window()
        .map(|w| get(&w.navigator(), "geolocation"))
        .unwrap_or_default();
    let Ok(ask) = get(&geolocation, "getCurrentPosition").dyn_into::<Function>() else {
        on_answer(Err("no geolocation".into()));
        return;
    };
    // Exactly one of the two is called.
    let answer = std::rc::Rc::new(std::cell::Cell::new(Some(on_answer)));
    let failed = answer.clone();
    let ok = Closure::once_into_js(move |p: JsValue| {
        let coords = get(&p, "coords");
        let n = |key: &str| get(&coords, key).as_f64();
        if let Some(answer) = answer.take() {
            answer(n("latitude").zip(n("longitude")).ok_or("no position".into()));
        }
    });
    let err = Closure::once_into_js(move |e: JsValue| {
        if let Some(answer) = failed.take() {
            answer(Err(get(&e, "message").as_string().unwrap_or_default()));
        }
    });
    let options = js_sys::Object::new();
    let _ = Reflect::set(&options, &"timeout".into(), &15_000.into());
    let _ = ask.call3(&geolocation, &ok, &err, &options);
}

/// Opens another site in a new tab.
pub fn open_elsewhere(url: &str) {
    if let Some(window) = web_sys::window() {
        let _ = window.open_with_url_and_target_and_features(url, "_blank", "noopener");
    }
}

/// The time now. (`Utc::now` has no clock to read in the browser.)
pub fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(js_sys::Date::now() as i64).unwrap_or_default()
}

/// A moment by the clock on the wall here.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LocalTime {
    pub year: u32,
    /// 1..=12.
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl LocalTime {
    pub fn of(at: chrono::DateTime<chrono::Utc>) -> Self {
        let d = js_sys::Date::new(&(at.timestamp_millis() as f64).into());
        Self {
            year: d.get_full_year(),
            month: d.get_month() + 1,
            day: d.get_date(),
            hour: d.get_hours(),
            minute: d.get_minutes(),
        }
    }

    /// `None` if there is no such day (31 February).
    pub fn to_utc(self) -> Option<chrono::DateTime<chrono::Utc>> {
        let d = js_sys::Date::new_with_year_month_day_hr_min(
            self.year,
            self.month as i32 - 1,
            self.day as i32,
            self.hour as i32,
            self.minute as i32,
        );
        let at = chrono::DateTime::from_timestamp_millis(d.get_time() as i64)?;
        (d.get_date() == self.day).then_some(at)
    }
}

/// Date and time by the clock here.
pub fn local_text(at: chrono::DateTime<chrono::Utc>) -> String {
    let l = LocalTime::of(at);
    match crate::lang::get() {
        crate::lang::Lang::Tr => format!(
            "{:02}.{:02}.{} {:02}:{:02}",
            l.day, l.month, l.year, l.hour, l.minute
        ),
        crate::lang::Lang::En => format!(
            "{}-{:02}-{:02} {:02}:{:02}",
            l.year, l.month, l.day, l.hour, l.minute
        ),
    }
}

/// Draws a sealed letter ([`NOTE_TEXTURE`] sized): an envelope with `title` written on it,
/// when it may be opened, and a wax seal.
pub fn render_envelope(title: &str, opens: &str) -> Result<Vec<u8>, String> {
    let (w, h) = NOTE_TEXTURE;
    let err = |e: JsValue| js_err("letter", e).message;
    let ctx = canvas_2d(w, h)?;
    let (wf, hf) = (w as f64, h as f64);
    ctx.set_fill_style_str("#ead9b8");
    ctx.fill_rect(0.0, 0.0, wf, hf);
    for i in 0..900u32 {
        let at = |k: u32| hash01(i * 4 + k + 9000);
        ctx.set_fill_style_str(if at(3) < 0.5 {
            "rgba(120,85,40,0.09)"
        } else {
            "rgba(255,250,235,0.22)"
        });
        ctx.fill_rect(at(0) * wf, at(1) * hf, 2.0 + at(2) * 9.0, 1.5);
    }
    // The flap, casting a little shade.
    let (mx, tip) = (wf / 2.0, hf * 0.56);
    for (dy, color) in [(7.0, "rgba(70,45,15,0.25)"), (0.0, "#e2cda4")] {
        ctx.set_fill_style_str(color);
        ctx.begin_path();
        ctx.move_to(0.0, 0.0);
        ctx.line_to(wf, 0.0);
        ctx.line_to(mx, tip + dy);
        ctx.fill();
    }
    ctx.set_stroke_style_str("rgba(110,75,30,0.4)");
    ctx.set_line_width(2.0);
    ctx.begin_path();
    ctx.move_to(0.0, hf);
    ctx.line_to(mx - 60.0, tip - 10.0);
    ctx.move_to(wf, hf);
    ctx.line_to(mx + 60.0, tip - 10.0);
    ctx.stroke();
    // Wax, not quite round.
    let r = 58.0;
    for (grow, color) in [(8.0, "rgba(50,10,5,0.35)"), (0.0, "#8f1d16"), (-16.0, "#a92a20")] {
        ctx.set_fill_style_str(color);
        ctx.begin_path();
        for i in 0..48 {
            let a = i as f64 / 48.0 * std::f64::consts::TAU;
            let wobble = r + grow + 5.0 * (a * 5.0).sin() + 3.0 * (a * 9.0 + 1.0).cos();
            ctx.line_to(mx + wobble * a.cos(), tip + wobble * a.sin());
        }
        ctx.fill();
    }
    ctx.set_text_align("center");
    ctx.set_fill_style_str("#6d120d");
    ctx.set_font("bold 54px Georgia, serif");
    ctx.fill_text("S", mx, tip + 18.0).map_err(err)?;
    ctx.set_fill_style_str("#3a2c25");
    ctx.set_font("bold 46px Georgia, 'Times New Roman', serif");
    if let Some(line) = wrap(&ctx, title.trim(), wf - 80.0, 1).first() {
        ctx.fill_text(line, mx, hf - 78.0).map_err(err)?;
    }
    ctx.set_font("30px Georgia, 'Times New Roman', serif");
    ctx.fill_text(opens, mx, hf - 32.0).map_err(err)?;
    pixels(&ctx, w, h)
}

/// Size of the texture a note is drawn on (4:3, like an index card).
pub const NOTE_TEXTURE: (u32, u32) = (768, 576);
/// Notes are laid out on a 512 × 384 card, drawn at this scale.
const NOTE_SCALE: f64 = 1.5;

/// Draws a note as a ruled index card and returns its RGBA pixels
/// ([`NOTE_TEXTURE`] sized). Uses the browser's 2D canvas so no fonts ship in the bundle.
pub fn render_note(title: &str, body: &str) -> Result<Vec<u8>, String> {
    let (w, h) = NOTE_TEXTURE;
    let (wf, hf) = (w as f64 / NOTE_SCALE, h as f64 / NOTE_SCALE);
    let err = |e: JsValue| js_err("note", e).message;
    let ctx = canvas_2d(w, h)?;

    const PAD: f64 = 30.0;
    const TITLE_LINE: f64 = 44.0;
    const LINE: f64 = 36.0;
    let has_title = !title.trim().is_empty();
    let first = if has_title { 52.0 + TITLE_LINE } else { 64.0 };

    ctx.scale(NOTE_SCALE, NOTE_SCALE).map_err(err)?;
    ctx.set_fill_style_str("#fbf6ea");
    ctx.fill_rect(0.0, 0.0, wf, hf);
    // Paper: fibres and specks, a little darker towards the edges.
    for i in 0..700u32 {
        let at = |k: u32| hash01(i * 5 + k);
        let (x, y) = (at(0) * wf, at(1) * hf);
        let (turn, long) = (at(2) * std::f64::consts::TAU, 1.0 + at(3) * 7.0);
        ctx.set_stroke_style_str(if at(4) < 0.5 {
            "rgba(150,120,80,0.10)"
        } else {
            "rgba(255,255,255,0.35)"
        });
        ctx.set_line_width(0.8);
        ctx.begin_path();
        ctx.move_to(x, y);
        ctx.line_to(x + long * turn.cos(), y + long * turn.sin());
        ctx.stroke();
    }
    let edge = ctx
        .create_radial_gradient(wf / 2.0, hf / 2.0, hf * 0.45, wf / 2.0, hf / 2.0, wf * 0.66)
        .map_err(err)?;
    edge.add_color_stop(0.0, "rgba(150,110,60,0)").map_err(err)?;
    edge.add_color_stop(1.0, "rgba(150,110,60,0.22)").map_err(err)?;
    ctx.set_fill_style_canvas_gradient(&edge);
    ctx.fill_rect(0.0, 0.0, wf, hf);
    // Ruling: a red header line and faint blue lines under each text line.
    ctx.set_line_width(2.0);
    ctx.set_stroke_style_str("#e2a3a0");
    ctx.begin_path();
    ctx.move_to(0.0, first - LINE + 8.0);
    ctx.line_to(wf, first - LINE + 8.0);
    ctx.stroke();
    ctx.set_stroke_style_str("#c4d6e6");
    let mut y = first + 8.0;
    while y < hf {
        ctx.begin_path();
        ctx.move_to(0.0, y);
        ctx.line_to(wf, y);
        ctx.stroke();
        y += LINE;
    }

    ctx.set_text_baseline("alphabetic");
    ctx.set_fill_style_str("#3a2c25");
    let max_width = wf - 2.0 * PAD;
    if has_title {
        ctx.set_font("bold 34px Georgia, 'Times New Roman', serif");
        let lines = wrap(&ctx, title.trim(), max_width, 1);
        for line in &lines {
            ctx.fill_text(line, PAD, 52.0).map_err(err)?;
        }
    }
    ctx.set_font("27px Georgia, 'Times New Roman', serif");
    let rows = ((hf - first) / LINE).floor().max(1.0) as usize + 1;
    for (i, line) in wrap(&ctx, body.trim(), max_width, rows).iter().enumerate() {
        ctx.fill_text(line, PAD, first + i as f64 * LINE)
            .map_err(err)?;
    }

    let data = ctx
        .get_image_data(0.0, 0.0, w as f64, h as f64)
        .map_err(err)?;
    Ok(data.data().0)
}

/// Word-wraps `text` to at most `max_lines` lines of `max_width` pixels in the current
/// font, ending with an ellipsis if it doesn't fit.
fn wrap(
    ctx: &CanvasRenderingContext2d,
    text: &str,
    max_width: f64,
    max_lines: usize,
) -> Vec<String> {
    let width = |s: &str| ctx.measure_text(s).map(|m| m.width()).unwrap_or(0.0);
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut paragraphs = text.split('\n').peekable();
    'paragraphs: while let Some(paragraph) = paragraphs.next() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if width(&candidate) <= max_width {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                if lines.len() == max_lines {
                    truncated = true;
                    break 'paragraphs;
                }
            }
            // Break words longer than a whole line.
            for ch in word.chars() {
                line.push(ch);
                if width(&line) > max_width {
                    let last = line.pop().unwrap_or(' ');
                    lines.push(std::mem::replace(&mut line, last.to_string()));
                    if lines.len() == max_lines {
                        truncated = true;
                        break 'paragraphs;
                    }
                }
            }
        }
        lines.push(line);
        if lines.len() == max_lines {
            truncated = paragraphs.peek().is_some();
            break;
        }
    }
    // Drop trailing blank lines; mark the cut if text remains.
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if truncated && let Some(last) = lines.last_mut() {
        while !last.is_empty() && width(&format!("{last}\u{2026}")) > max_width {
            last.pop();
        }
        last.push('\u{2026}');
    }
    lines
}

fn canvas_2d(w: u32, h: u32) -> Result<CanvasRenderingContext2d, String> {
    let err = |e: JsValue| js_err("canvas", e).message;
    // (Not an `OffscreenCanvas`: Safari has those only since 16.4.)
    let canvas: HtmlCanvasElement = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?
        .create_element("canvas")
        .map_err(err)?
        .unchecked_into();
    canvas.set_width(w);
    canvas.set_height(h);
    canvas
        .get_context("2d")
        .map_err(err)?
        .ok_or("canvas: no 2d context")?
        .dyn_into()
        .map_err(|e| err(e.into()))
}

fn pixels(ctx: &CanvasRenderingContext2d, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let data = ctx
        .get_image_data(0.0, 0.0, w as f64, h as f64)
        .map_err(|e| js_err("canvas", e).message)?;
    Ok(data.data().0)
}

/// Tiny deterministic noise for scattering pattern details.
fn hash01(i: u32) -> f64 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x % 10_000) as f64 / 10_000.0
}

/// A faded sepia snapshot (dunes under a pale sky) for decorative polaroids. RGBA, 256².
pub fn render_sepia_photo(seed: u32) -> Result<Vec<u8>, String> {
    let (w, h) = (256u32, 256u32);
    let (wf, hf) = (w as f64, h as f64);
    let ctx = canvas_2d(w, h)?;
    let sky = ctx.create_linear_gradient(0.0, 0.0, 0.0, hf);
    let _ = sky.add_color_stop(0.0, "#efe2c4");
    let _ = sky.add_color_stop(1.0, "#d9c29a");
    ctx.set_fill_style_canvas_gradient(&sky);
    ctx.fill_rect(0.0, 0.0, wf, hf);
    let horizon = hf * (0.45 + hash01(seed) * 0.15);
    for (i, color) in ["#c9a878", "#b8925f", "#a98250"].into_iter().enumerate() {
        ctx.set_fill_style_str(color);
        ctx.begin_path();
        let y0 = horizon + i as f64 * hf * 0.12;
        ctx.move_to(0.0, y0);
        let bump = hash01(seed + i as u32 * 13) * 40.0;
        ctx.bezier_curve_to(
            wf * 0.3,
            y0 - 30.0 - bump,
            wf * 0.6,
            y0 + 25.0,
            wf,
            y0 - bump * 0.5,
        );
        ctx.line_to(wf, hf);
        ctx.line_to(0.0, hf);
        ctx.fill();
    }
    // A post or a figure on the dunes.
    ctx.set_fill_style_str("rgba(90,64,40,0.85)");
    let x = wf * (0.55 + hash01(seed + 3) * 0.3);
    ctx.fill_rect(x, horizon - 4.0, 9.0, 34.0);
    ctx.begin_path();
    let _ = ctx.arc(x + 4.5, horizon - 8.0, 9.0, 0.0, std::f64::consts::TAU);
    ctx.fill();
    // Grain.
    for i in 0..900 {
        let (gx, gy) = (hash01(seed * 977 + i) * wf, hash01(seed * 331 + i * 7) * hf);
        ctx.set_fill_style_str(if i % 2 == 0 {
            "rgba(255,248,230,0.12)"
        } else {
            "rgba(60,40,20,0.10)"
        });
        ctx.fill_rect(gx, gy, 1.5, 1.5);
    }
    pixels(&ctx, w, h)
}

/// Longest edge of a photo as uploaded (pixels): more than the scene or a card shows.
const PHOTO_EDGE: u32 = 2048;
const PHOTO_QUALITY: f64 = 0.82;
/// Photos over this many bytes are longer than [`PHOTO_EDGE`] for sure.
const LARGE_FILE: f64 = 5.0 * 1024.0 * 1024.0;
/// Largest file worth reading at all; what matters is its size once made smaller.
const MAX_PICKED_BYTES: f64 = 60.0 * 1024.0 * 1024.0;

/// Checks a picked file and makes a photo smaller, then builds the multipart body for
/// `POST /api/images`. (The server re-checks by sniffing the bytes.)
pub async fn image_form(file: &File) -> Result<FormData, HttpFailure> {
    let ty = file.type_();
    if !ty.is_empty() && !ALLOWED_IMAGE_TYPES.contains(&ty.as_str()) {
        return Err(HttpFailure::network(tf("Unsupported image type {}", &[&ty])));
    }
    let too_large = |size: f64, max: f64| {
        HttpFailure::network(tf(
            "Image is too large ({} MiB, max {} MiB)",
            &[
                &format!("{:.1}", size / (1024.0 * 1024.0)),
                &(max / (1024.0 * 1024.0)),
            ],
        ))
    };
    if file.size() > MAX_PICKED_BYTES {
        return Err(too_large(file.size(), MAX_PICKED_BYTES));
    }
    // A GIF may move: left alone. If it can't be made smaller, the file goes as it is.
    let smaller = if ty == "image/gif" {
        None
    } else {
        shrink(file)
            .await
            .inspect_err(|e| bevy::log::warn!("could not shrink the photo: {e}"))
            .ok()
            .filter(|b| b.size() < file.size())
    };
    let blob: &Blob = smaller.as_ref().unwrap_or(file);
    if blob.size() > MAX_IMAGE_BYTES as f64 {
        return Err(too_large(blob.size(), MAX_IMAGE_BYTES as f64));
    }
    let form = FormData::new().map_err(|e| js_err("form", e))?;
    form.append_with_blob_and_filename("file", blob, &file.name())
        .map_err(|e| js_err("form", e))?;
    Ok(form)
}

/// The photo at most [`PHOTO_EDGE`] long, encoded again. That also leaves out what the
/// camera wrote into the file, such as where it was taken.
async fn shrink(file: &File) -> Result<Blob, HttpFailure> {
    let window = web_sys::window().ok_or_else(|| HttpFailure::network("no window"))?;
    // A picture of a new phone takes 200 MB opened at its full size: those are opened
    // smaller at once. (Only those: small ones would be blown up.)
    let promise = if file.size() > LARGE_FILE {
        let options = web_sys::ImageBitmapOptions::new();
        options.set_resize_width(PHOTO_EDGE);
        options.set_resize_quality(web_sys::ResizeQuality::High);
        window.create_image_bitmap_with_blob_and_image_bitmap_options(file, &options)
    } else {
        window.create_image_bitmap_with_blob(file)
    }
    .map_err(|e| js_err("decode image", e))?;
    let bitmap: ImageBitmap = JsFuture::from(promise)
        .await
        .map_err(|e| js_err("decode image", e))?
        .dyn_into()
        .map_err(|e| js_err("decode image", e))?;
    let (w, h) = (bitmap.width().max(1), bitmap.height().max(1));
    let scale = (PHOTO_EDGE as f64 / w.max(h) as f64).min(1.0);
    let size = |v: u32| ((v as f64 * scale).round() as u32).max(1);
    let (tw, th) = (size(w), size(h));
    let ctx = canvas_2d(tw, th).map_err(HttpFailure::network)?;
    let drawn =
        ctx.draw_image_with_image_bitmap_and_dw_and_dh(&bitmap, 0.0, 0.0, tw as f64, th as f64);
    bitmap.close();
    drawn.map_err(|e| js_err("draw image", e))?;
    // JPEG has no transparency; WebP does (a browser that can't write it gives a PNG).
    let kind = if file.type_() == "image/jpeg" {
        "image/jpeg"
    } else {
        "image/webp"
    };
    let canvas = ctx.canvas().ok_or_else(|| HttpFailure::network("no canvas"))?;
    let mut failed = None;
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let done: &js_sys::Function = &resolve;
        failed = canvas
            .to_blob_with_type_and_encoder_options(done, kind, &PHOTO_QUALITY.into())
            .err();
    });
    if let Some(e) = failed {
        return Err(js_err("encode image", e));
    }
    JsFuture::from(promise)
        .await
        .map_err(|e| js_err("encode image", e))?
        .dyn_into()
        .map_err(|e| js_err("encode image", e))
}

/// Opens the browser's file picker (via a hidden `<input type=file>`) and calls
/// `on_pick` with the chosen file. Nothing happens if the user cancels.
///
/// Must be called shortly after a user gesture (a click), which egui buttons provide.
pub fn pick_image_file(on_pick: impl FnOnce(File) + 'static) -> Result<(), String> {
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?;
    let input: HtmlInputElement = document
        .create_element("input")
        .map_err(|_| "cannot create file input")?
        .dyn_into()
        .map_err(|_| "cannot create file input")?;
    input.set_type("file");
    input.set_accept(&ALLOWED_IMAGE_TYPES.join(","));

    // In the page, unseen: phones may forget one that isn't in it before a file is chosen.
    if let Some(old) = element("photo-file") {
        old.remove();
    }
    input.set_id("photo-file");
    input.set_hidden(true);
    if let Some(body) = document.body() {
        let _ = body.append_child(&input);
    }

    let input_for_cb = input.clone();
    let on_change = Closure::once_into_js(move || {
        if let Some(file) = input_for_cb.files().and_then(|files| files.get(0)) {
            on_pick(file);
        }
    });
    input.set_onchange(Some(on_change.unchecked_ref()));
    input.click();
    Ok(())
}

/// Files dropped onto the page (from the desktop or a file manager), with where they
/// landed: CSS pixels from the canvas's top left (Bevy's logical viewport position).
pub struct DroppedFiles {
    pub files: Vec<File>,
    pub position: [f32; 2],
}

thread_local! {
    static DROPPED: std::cell::RefCell<Vec<DroppedFiles>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether a drag carries files (not text or a link dragged within the page).
fn carries_files(event: &web_sys::DragEvent) -> bool {
    event
        .data_transfer()
        .is_some_and(|dt| dt.types().includes(&JsValue::from_str("Files"), 0))
}

/// Starts collecting files dropped anywhere on the page (see [`take_dropped_files`]).
/// Without this the browser would leave the app to show a dropped picture.
pub fn listen_for_dropped_files() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let on_over = Closure::<dyn Fn(web_sys::DragEvent)>::new(|event: web_sys::DragEvent| {
        if carries_files(&event) {
            event.prevent_default();
            if let Some(dt) = event.data_transfer() {
                dt.set_drop_effect("copy");
            }
        }
    });
    let on_drop = Closure::<dyn Fn(web_sys::DragEvent)>::new(|event: web_sys::DragEvent| {
        if !carries_files(&event) {
            return;
        }
        event.prevent_default();
        let Some(list) = event.data_transfer().and_then(|dt| dt.files()) else {
            return;
        };
        let files: Vec<File> = (0..list.length()).filter_map(|i| list.get(i)).collect();
        if files.is_empty() {
            return;
        }
        let (mut x, mut y) = (event.client_x() as f32, event.client_y() as f32);
        if let Some(canvas) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("storykeep"))
        {
            let rect = canvas.get_bounding_client_rect();
            x -= rect.left() as f32;
            y -= rect.top() as f32;
        }
        DROPPED.with(|d| {
            d.borrow_mut().push(DroppedFiles {
                files,
                position: [x, y],
            })
        });
    });
    let _ = window.add_event_listener_with_callback("dragover", on_over.as_ref().unchecked_ref());
    let _ = window.add_event_listener_with_callback("drop", on_drop.as_ref().unchecked_ref());
    // Listening for the life of the page.
    on_over.forget();
    on_drop.forget();
}

/// Drops since the last call, oldest first.
pub fn take_dropped_files() -> Vec<DroppedFiles> {
    DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()))
}

/// Draws the image at `url` (anything the browser shows, SVG included) into a
/// `size`×`size` square. Returns RGBA (unpremultiplied, sRGB).
pub async fn rasterize_image(url: &str, size: u32) -> Result<Vec<u8>, String> {
    let err = |e: JsValue| js_err(url, e).message;
    let image = HtmlImageElement::new().map_err(err)?;
    image.set_src(url);
    JsFuture::from(image.decode()).await.map_err(err)?;
    let ctx = canvas_2d(size, size)?;
    let s = size as f64;
    ctx.draw_image_with_html_image_element_and_dw_and_dh(&image, 0.0, 0.0, s, s)
        .map_err(err)?;
    pixels(&ctx, size, size)
}

// ---------------------------------------------------------------------------------------
// The page around the canvas (`index.html`)
// ---------------------------------------------------------------------------------------

fn document() -> Option<web_sys::Document> {
    web_sys::window()?.document()
}

fn element(id: &str) -> Option<web_sys::HtmlElement> {
    document()?.get_element_by_id(id)?.dyn_into().ok()
}

fn input_element(id: &str) -> Option<HtmlInputElement> {
    element(id)?.dyn_into().ok()
}

pub fn set_text(id: &str, text: &str) {
    if let Some(e) = element(id) {
        e.set_text_content(Some(text));
    }
}

pub fn set_attribute(id: &str, name: &str, value: &str) {
    if let Some(e) = element(id) {
        let _ = e.set_attribute(name, value);
    }
}

pub fn show(id: &str, shown: bool) {
    if let Some(e) = element(id) {
        e.set_hidden(!shown);
    }
}

pub fn enable(id: &str, enabled: bool) {
    if let Some(e) = element(id) {
        let _ = e.toggle_attribute_with_force("disabled", !enabled);
    }
}

pub fn focus(id: &str) {
    if let Some(e) = element(id) {
        let _ = e.focus();
    }
}

pub fn input(id: &str) -> String {
    input_element(id).map(|i| i.value()).unwrap_or_default()
}

pub fn set_input(id: &str, value: &str) {
    if let Some(i) = input_element(id) {
        i.set_value(value);
    }
}

/// Where the text fields of the scene are, for the page to open real ones over them.
pub fn show_fields(json: &str) {
    page_with("fields", Some(json));
}

/// What is being written in a real field (`typing::Typing`).
pub fn typing() -> Option<String> {
    page_with("typing", None).as_string()
}

/// The last of it arrived.
pub fn typing_heard() {
    page("typingHeard");
}

/// Tells screen readers what happened in the scene.
pub fn say(text: &str) {
    set_text("said", text);
}

/// Calls one of the page's own functions (`window.storykeep`).
fn page(function: &str) {
    page_with(function, None);
}

fn page_with(function: &str, argument: Option<&str>) -> JsValue {
    let get = |o: &JsValue, k: &str| js_sys::Reflect::get(o, &k.into()).unwrap_or_default();
    let ours = web_sys::window()
        .map(|w| get(&w, "storykeep"))
        .unwrap_or_default();
    if let Ok(f) = get(&ours, function).dyn_into::<js_sys::Function>() {
        let answer = match argument {
            Some(a) => f.call1(&ours, &a.into()),
            None => f.call0(&ours),
        };
        return answer.unwrap_or_default();
    }
    JsValue::UNDEFINED
}

/// The scene is on screen: the loading picture goes.
pub fn started() {
    page("started");
}

pub fn reload() {
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
}

/// Whether the server has another build of the client than the one running here.
pub async fn is_outdated() -> bool {
    async fn latest() -> Result<String, HttpFailure> {
        response_text(&fetch("GET", "/", Body::Empty).await?).await
    }
    // The program's file is named after what is in it.
    let name = |page: &str| {
        let start = page.find("storykeep-client-")?;
        let rest = &page[start..];
        Some(rest[..rest.find(['.', '_'])?].to_owned())
    };
    let running = document()
        .and_then(|d| d.document_element())
        .and_then(|e| name(&e.outer_html()));
    match (running, latest().await) {
        (Some(running), Ok(page)) => name(&page).is_some_and(|n| n != running),
        _ => false,
    }
}

/// Calls `f` whenever the page can be expected to have a connection again: back online, or
/// looked at again.
pub fn on_return(f: impl Fn() + Clone + 'static) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let g = f.clone();
    let online = Closure::<dyn FnMut()>::new(move || g());
    let _ = window.add_event_listener_with_callback("online", online.as_ref().unchecked_ref());
    online.forget();
    let Some(document) = window.document() else {
        return;
    };
    let d = document.clone();
    let seen = Closure::<dyn FnMut()>::new(move || {
        if d.visibility_state() == web_sys::VisibilityState::Visible {
            f();
        }
    });
    let _ =
        document.add_event_listener_with_callback("visibilitychange", seen.as_ref().unchecked_ref());
    seen.forget();
}

/// What was done in a form of the page, for a system to pick up.
pub struct FormEvents<T> {
    tx: async_channel::Sender<T>,
    rx: async_channel::Receiver<T>,
}

impl<T> Default for FormEvents<T> {
    fn default() -> Self {
        let (tx, rx) = async_channel::unbounded();
        Self { tx, rx }
    }
}

impl<T: Copy + 'static> FormEvents<T> {
    /// Reports `what` whenever `event` happens to element `id` (which then doesn't do
    /// what it would by itself: submitting a form would leave the page).
    pub fn on(&self, id: &str, event: &str, what: T) {
        let tx = self.tx.clone();
        self.listen(id, event, move |e| {
            e.prevent_default();
            let _ = tx.try_send(what);
        });
    }

    pub fn on_key(&self, id: &str, key: &'static str, what: T) {
        let tx = self.tx.clone();
        self.listen(id, "keydown", move |e| {
            if e.dyn_ref::<web_sys::KeyboardEvent>()
                .is_some_and(|e| e.key() == key)
            {
                let _ = tx.try_send(what);
            }
        });
    }

    fn listen(&self, id: &str, event: &str, f: impl FnMut(web_sys::Event) + 'static) {
        let Some(e) = element(id) else {
            bevy::log::error!("the page has no #{id}");
            return;
        };
        let f = Closure::<dyn FnMut(web_sys::Event)>::new(f);
        let _ = e.add_event_listener_with_callback(event, f.as_ref().unchecked_ref());
        // As long as the page.
        f.forget();
    }

    pub fn next(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }
}
