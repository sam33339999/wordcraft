//! The craft-fonts faces served beside the wasm (`fonts/…`, [`SERVED_FONTS`]), fetched when text needs
//! them instead of embedded, so the page starts without a 16 MB CJK font it may never draw (#1429, #5621).
//!
//! One fetch per file serves both users: the interface font stack asks through [`BrowserFetcher`]
//! (its UI language's faces at start, others when egui lacks a character), and documents through
//! [`fetch_for_document`], which reads the characters the document font database found no face for.
//! A fetched file goes into the document font database at once, so a document draws in it whichever
//! side asked first. The browser checks each file against its SHA-256 (Subresource Integrity). The
//! status bar says when a download starts and when one fails for good.

use std::cell::RefCell;
use std::collections::HashMap;

use craft::ui::fonts::{FetchDone, FetchWake, FontFetcher, ServedFace};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;
use wasm_bindgen_futures::JsFuture;
use wordcraft_fonts::FontDb;
use wordcraft_ui_egui::SERVED_FONTS;
use wordcraft_ui_egui::i18n::{fmt, t};

/// One attempt at one file; a CJK face is about 16 MB, so a slow connection gets a while.
const FETCH_TIMEOUT_MS: i32 = 180_000;
/// Attempts a document's fetch makes before it gives up and says so.
const MAX_ATTEMPTS: u32 = 4;
/// Seconds before the second attempt; each later one waits twice as long.
const FIRST_RETRY_SECS: f64 = 5.0;

/// Where a served file stands.
enum Entry {
    /// Being fetched; the interface stack's callbacks wait for the bytes.
    Loading(Vec<FetchDone>),
    /// In the document font database.
    Added,
}

thread_local! {
    static FILES: RefCell<HashMap<&'static str, Entry>> = RefCell::new(HashMap::new());
    /// Status bar messages not yet shown, each with whether it stays up long ([`take_news`]).
    static NEWS: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
}

/// The download news since the last call, for the status bar: (message, whether it should stay up long).
pub fn take_news() -> Vec<(String, bool)> {
    NEWS.with_borrow_mut(std::mem::take)
}

fn say(message: String, long: bool) {
    NEWS.with_borrow_mut(|news| news.push((message, long)));
}

/// Fetches the interface font stack's served faces with the browser's `fetch`, and keeps its time.
pub struct BrowserFetcher {
    ctx: egui::Context,
}

impl BrowserFetcher {
    pub fn new(ctx: egui::Context) -> Self {
        Self { ctx }
    }
}

impl FontFetcher for BrowserFetcher {
    /// `done` is always called later, never from inside this call: egui asks for a font while it holds
    /// its fonts, and the answer installs fonts.
    fn fetch(&self, url: &'static str, integrity: &'static str, done: FetchDone) {
        match SERVED_FONTS.iter().find(|f| f.url == url && f.integrity == integrity) {
            Some(face) => request(&self.ctx, face, Some(done), 1),
            None => later(done, Err(format!("{url} is not a served font"))),
        }
    }

    fn now(&self) -> f64 {
        static START: std::sync::OnceLock<web_time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(web_time::Instant::now).elapsed().as_secs_f64()
    }

    fn after(&self, seconds: f64, wake: FetchWake) {
        after(seconds, wake);
    }
}

/// Fetch the served faces that map a character the document font database found no face for. Call
/// it once a frame, after the frame's layout.
pub fn fetch_for_document(ctx: &egui::Context) {
    let wanted = FontDb::global().take_wanted_chars();
    if wanted.is_empty() {
        return;
    }
    for face in SERVED_FONTS.iter().filter(|f| wanted.iter().any(|c| f.covers(*c))) {
        request(ctx, face, None, 1);
    }
}

/// Fetch `face`'s file unless it is being fetched or was added; `done`, if any, gets its bytes.
fn request(ctx: &egui::Context, face: &'static ServedFace, done: Option<FetchDone>, attempt: u32) {
    enum Next {
        Fetch,
        Wait,
        Reply(FetchDone),
    }
    let next = FILES.with_borrow_mut(|files| match files.get_mut(face.url) {
        Some(Entry::Loading(waiting)) => {
            waiting.extend(done);
            Next::Wait
        }
        Some(Entry::Added) => done.map_or(Next::Wait, Next::Reply),
        None => {
            files.insert(face.url, Entry::Loading(done.into_iter().collect()));
            Next::Fetch
        }
    });
    match next {
        Next::Wait => {}
        // Fetched for a document before the interface asked: the database holds the bytes.
        Next::Reply(done) => later(done, added_bytes(face)),
        Next::Fetch => {
            if attempt == 1 {
                let size = format!("{:.1}", face.size as f64 / f64::from(1u32 << 20));
                say(fmt(t("Downloading the font {family} ({size} MB)…"), &[("family", face.family), ("size", &size)]), false);
            }
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let result = fetch(face.url, face.integrity).await;
                finish(&ctx, face, result, attempt);
            });
        }
    }
}

/// A fetch of `face` ended: hand the bytes to the waiting interface stack and the font database, or
/// try again later.
fn finish(ctx: &egui::Context, face: &'static ServedFace, result: Result<Vec<u8>, String>, attempt: u32) {
    let waiting = FILES.with_borrow_mut(|files| match files.remove(face.url) {
        Some(Entry::Loading(waiting)) => waiting,
        _ => Vec::new(),
    });
    match result {
        Ok(bytes) => {
            for done in waiting {
                done(Ok(bytes.clone()));
            }
            if FontDb::global().add_fetched_font(bytes) == 0 {
                log::warn!("served font {}: no new faces in {}", face.name(), face.url);
            }
            FILES.with_borrow_mut(|files| files.insert(face.url, Entry::Added));
            ctx.request_repaint();
        }
        Err(e) => {
            log::warn!("served font {} (attempt {attempt}): {e}", face.name());
            // The interface stack retries on its own schedule.
            for done in waiting {
                done(Err(e.clone()));
            }
            if attempt < MAX_ATTEMPTS {
                let ctx = ctx.clone();
                let wait = FIRST_RETRY_SECS * f64::from(1u32 << (attempt - 1));
                after(wait, Box::new(move || request(&ctx, face, None, attempt + 1)));
            } else {
                let message = fmt(
                    t("Couldn't download the font {family}: {error}. Its characters show as boxes until the page is reloaded."),
                    &[("family", face.family), ("error", &e)],
                );
                say(message, true);
                ctx.request_repaint();
            }
        }
    }
}

/// Call `done` with `result` from a task of its own, outside whatever called the fetcher.
fn later(done: FetchDone, result: Result<Vec<u8>, String>) {
    wasm_bindgen_futures::spawn_local(async move { done(result) });
}

/// The bytes of an added face, from the font database's copy.
fn added_bytes(face: &ServedFace) -> Result<Vec<u8>, String> {
    let found = FontDb::global().face(face.family, face.style);
    if found.family == face.family { Ok(found.data().to_vec()) } else { Err(format!("{} is not in the font database", face.name())) }
}

/// Call `wake` once, `seconds` from now.
fn after(seconds: f64, wake: FetchWake) {
    let Some(window) = web_sys::window() else { return };
    let ms = (seconds * 1000.0).ceil().clamp(0.0, f64::from(i32::MAX)) as i32;
    let callback = Closure::once_into_js(wake);
    if let Err(e) = window.set_timeout_with_callback_and_timeout_and_arguments_0(callback.unchecked_ref(), ms) {
        log::warn!("served fonts: no timer: {e:?}");
    }
}

/// GET `url` (relative to the page) checked against the Subresource Integrity value `integrity`,
/// aborted after [`FETCH_TIMEOUT_MS`].
async fn fetch(url: &str, integrity: &str) -> Result<Vec<u8>, String> {
    let window = web_sys::window().ok_or("no window")?;
    let abort = web_sys::AbortController::new().map_err(js)?;
    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    init.set_integrity(integrity);
    init.set_signal(Some(&abort.signal()));
    let on_timeout = {
        let abort = abort.clone();
        Closure::<dyn FnMut()>::new(move || abort.abort())
    };
    let timer = window.set_timeout_with_callback_and_timeout_and_arguments_0(on_timeout.as_ref().unchecked_ref(), FETCH_TIMEOUT_MS).map_err(js)?;
    let result = async {
        let response: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(url, &init)).await.map_err(js)?.dyn_into().map_err(js)?;
        if !response.ok() {
            return Err(format!("HTTP {} for {url}", response.status()));
        }
        let buffer = JsFuture::from(response.array_buffer().map_err(js)?).await.map_err(js)?;
        Ok(js_sys::Uint8Array::new(&buffer).to_vec())
    }
    .await;
    window.clear_timeout_with_handle(timer);
    // Dropped only once the timer can no longer call it.
    drop(on_timeout);
    result
}

/// A JavaScript error as the browser words it ("Failed to fetch").
fn js(e: wasm_bindgen::JsValue) -> String {
    match e.dyn_ref::<js_sys::Error>() {
        Some(error) => String::from(error.message()),
        None => e.as_string().unwrap_or_else(|| format!("{e:?}")),
    }
}
