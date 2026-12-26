//! picking and saving files, which works differently on the desktop and in a browser

use crate::movie::Bit;
use std::sync::{Arc, mpsc::Sender};

#[derive(Clone)]
pub enum Input {
    #[cfg(not(target_arch = "wasm32"))]
    Path(std::path::PathBuf),
    Bytes(String, Arc<[u8]>),
    /// nothing when the browser could not read it
    #[cfg(target_arch = "wasm32")]
    File(String, Option<web::Buffer>),
}

impl Input {
    pub fn name(&self) -> String {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Input::Path(p) => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            Input::Bytes(n, _) => n.clone(),
            #[cfg(target_arch = "wasm32")]
            Input::File(n, _) => n.clone(),
        }
    }

    pub fn open(&self) -> std::io::Result<Box<dyn symphonia::core::io::MediaSource>> {
        Ok(match self {
            #[cfg(not(target_arch = "wasm32"))]
            Input::Path(p) => Box::new(std::fs::File::open(p)?),
            Input::Bytes(_, b) => Box::new(std::io::Cursor::new(b.clone())),
            #[cfg(target_arch = "wasm32")]
            Input::File(_, b) => {
                Box::new(b.clone().ok_or_else(|| std::io::Error::other("the browser cannot read it, maybe it is too big"))?)
            }
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn dropped(ctx: &egui::Context, file: egui::DroppedFileHandle, to: Sender<Input>) {
    let _ = to.send(Input::Path(file.path().to_path_buf()));
    ctx.request_repaint();
}

/// the window library cannot take files on wayland yet
#[cfg(not(target_arch = "wasm32"))]
pub fn can_drop() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    cfg!(any(windows, target_os = "macos")) || !(set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET"))
}

/// the path that was picked, once there is one. the window has to keep running until then,
/// because some desktops take a window that waits for a crashed one.
#[cfg(not(target_arch = "wasm32"))]
pub type Answer = std::pin::Pin<Box<dyn Future<Output = Option<rfd::FileHandle>> + Send>>;

#[cfg(not(target_arch = "wasm32"))]
pub fn pick(window: &eframe::Frame) -> Answer {
    Box::pin(rfd::AsyncFileDialog::new().set_parent(window).add_filter("sound and video", crate::decode::ENDINGS).pick_file())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn ask_where(window: &eframe::Frame, name: &str, ending: &str) -> Answer {
    let d = rfd::AsyncFileDialog::new().set_parent(window).add_filter(ending, &[ending]);
    Box::pin(d.set_file_name(format!("{name}.{ending}")).save_file())
}

/// puts a new file in place of an old one only once it is complete,
/// so that a full disk does not cost both. `from` is the file that old bits come from.
#[cfg(not(target_arch = "wasm32"))]
pub fn write(path: &std::path::Path, from: Option<&Input>, bits: &[Bit]) -> std::io::Result<()> {
    use std::{
        fs,
        io::{self, Read, Seek, SeekFrom, Write},
    };
    let fill = |f: &mut fs::File| {
        let mut old = from.map(Input::open).transpose()?;
        for b in bits {
            match (b, &mut old) {
                (Bit::New(b), _) => f.write_all(b)?,
                (Bit::Old(r), Some(old)) => {
                    old.seek(SeekFrom::Start(r.start))?;
                    if io::copy(&mut Read::take(old, b.size()), f)? < b.size() {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                _ => return Err(io::ErrorKind::NotFound.into()),
            }
        }
        f.sync_all()
    };
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let mut part = path.clone().into_os_string();
    part.push(format!(".{}.snick-part", std::process::id()));
    let mut f = match fs::File::create_new(&part) {
        Ok(f) => f,
        // the folder may only allow changing files that are there already,
        // but a file cannot be read and written at the same time
        Err(e) if from.is_some_and(|i| matches!(i, Input::Path(p) if fs::canonicalize(p).is_ok_and(|p| p == path))) => return Err(e),
        Err(_) => return fill(&mut fs::File::create(&path)?),
    };
    let done = fill(&mut f).and_then(|()| {
        if let Ok(old) = fs::metadata(&path) {
            let _ = fs::set_permissions(&part, old.permissions());
        }
        fs::rename(&part, &path)
    });
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

/// everywhere else the window is asked first
#[cfg(not(any(target_arch = "wasm32", target_os = "macos")))]
pub fn guard(_unsaved: bool) {}

#[cfg(target_os = "macos")]
pub use mac::guard;

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{
        MainThreadMarker, ffi,
        runtime::{AnyObject, Imp, Sel},
        sel,
    };
    use objc2_app_kit::NSApplication;
    use std::sync::{
        Once,
        atomic::{AtomicBool, Ordering::Relaxed},
    };

    static UNSAVED: AtomicBool = AtomicBool::new(false);

    /// quitting from the menu or the dock goes past the window, and with it past the question about unsaved changes.
    /// the window library has no way to stop that, so this adds one to its app delegate.
    pub fn guard(unsaved: bool) {
        static ONCE: Once = Once::new();
        UNSAVED.store(unsaved, Relaxed);
        let Some(main) = MainThreadMarker::new() else { return };
        ONCE.call_once(|| {
            let Some(delegate) = NSApplication::sharedApplication(main).delegate() else { return };
            let delegate: &AnyObject = (*delegate).as_ref();
            let class: *const _ = delegate.class();
            // SAFETY: the types are those of applicationShouldTerminate:
            unsafe {
                let f = std::mem::transmute::<unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> usize, Imp>(may_quit);
                ffi::class_addMethod(class.cast_mut(), sel!(applicationShouldTerminate:), f, c"Q@:@".as_ptr());
            }
        });
    }

    unsafe extern "C-unwind" fn may_quit(_: &AnyObject, _: Sel, app: &NSApplication) -> usize {
        const NO: usize = 0;
        const YES: usize = 1;
        if !UNSAVED.load(Relaxed) {
            return YES;
        }
        // its successor only exists since macos 14
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        for w in app.windows() {
            w.deminiaturize(None);
            w.performClose(None);
        }
        NO
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::{address, can_drop, download, dropped, fetch, guard, pick};

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use std::io;
    use wasm_bindgen::{JsCast, JsValue, prelude::*};
    use wasm_bindgen_futures::{JsFuture, spawn_local};

    /// a file in the browser's own memory. it is read from there bit by bit, because ours is small.
    #[derive(Clone)]
    pub struct Buffer {
        data: js_sys::Uint8Array,
        at: u64,
        file: web_sys::Blob,
    }

    // a tab has only one thread
    unsafe impl Send for Buffer {}
    unsafe impl Sync for Buffer {}

    impl io::Read for Buffer {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let len = self.data.length() as u64;
            let at = self.at.min(len);
            let n = (len - at).min(out.len() as u64);
            self.data.subarray(at as u32, (at + n) as u32).copy_to(&mut out[..n as usize]);
            self.at = at + n;
            Ok(n as usize)
        }
    }

    impl io::Seek for Buffer {
        fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
            let (from, by) = match to {
                io::SeekFrom::Start(n) => (n, 0),
                io::SeekFrom::End(n) => (self.data.length() as u64, n),
                io::SeekFrom::Current(n) => (self.at, n),
            };
            self.at = from.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?;
            Ok(self.at)
        }
    }

    impl symphonia::core::io::MediaSource for Buffer {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.data.length() as u64)
        }
    }

    async fn buffer(file: web_sys::Blob) -> Option<Buffer> {
        let data = JsFuture::from(file.array_buffer()).await.ok()?;
        Some(Buffer { data: js_sys::Uint8Array::new(&data), at: 0, file })
    }

    fn read(ctx: egui::Context, file: web_sys::File, to: Sender<Input>) {
        spawn_local(async move {
            let _ = to.send(Input::File(file.name(), buffer(file.into()).await));
            ctx.request_repaint();
        });
    }

    /// gets a file that lies next to the page
    pub fn fetch(ctx: &egui::Context, path: &'static str, name: &str, to: Sender<Input>) {
        let (ctx, name) = (ctx.clone(), name.to_string());
        spawn_local(async move {
            let get = async {
                let answer: web_sys::Response = JsFuture::from(web_sys::window()?.fetch_with_str(path)).await.ok()?.unchecked_into();
                let all = answer.ok().then(|| answer.blob().ok())??;
                buffer(JsFuture::from(all).await.ok()?.unchecked_into()).await
            };
            let _ = to.send(Input::File(name, get.await));
            ctx.request_repaint();
        });
    }

    pub fn can_drop() -> bool {
        true
    }

    pub fn dropped(ctx: &egui::Context, file: egui::DroppedFileHandle, to: Sender<Input>) {
        if let Some(f) = file.web_file() {
            read(ctx.clone(), f.clone(), to);
        }
    }

    fn document() -> web_sys::Document {
        web_sys::window().unwrap().document().unwrap()
    }

    pub fn pick(ctx: &egui::Context, to: Sender<Input>) {
        let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
        input.set_type("file");
        input.set_accept(&format!("audio/*,video/*,.{}", crate::decode::ENDINGS.join(",.")));
        let (i, ctx) = (input.clone(), ctx.clone());
        let picked = Closure::once_into_js(move || {
            if let Some(file) = i.files().and_then(|f| f.get(0)) {
                read(ctx, file, to);
            }
        });
        input.set_onchange(Some(picked.unchecked_ref()));
        input.click();
    }

    pub fn download(name: &str, mime: &str, from: Option<&Input>, bits: &[Bit]) -> Result<(), String> {
        let go = || -> Result<(), JsValue> {
            let parts = js_sys::Array::new();
            for b in bits {
                let part = match (b, from) {
                    (Bit::New(b), _) => js_sys::Uint8Array::from(&b[..]),
                    (Bit::Old(r), Some(Input::File(_, Some(f)))) => f.data.subarray(r.start as u32, r.end as u32),
                    _ => return Err(JsValue::NULL),
                };
                parts.push(&part);
            }
            let url = web_sys::Url::create_object_url_with_blob(&blob(&parts, mime)?)?;
            let a: web_sys::HtmlAnchorElement = document().create_element("a")?.unchecked_into();
            a.set_href(&url);
            a.set_download(name);
            a.click();
            web_sys::Url::revoke_object_url(&url)
        };
        go().map_err(|_| "the browser did not accept the file".into())
    }

    fn blob(parts: &js_sys::Array, mime: &str) -> Result<web_sys::Blob, JsValue> {
        let o = web_sys::BlobPropertyBag::new();
        o.set_type(mime);
        web_sys::Blob::new_with_u8_array_sequence_and_options(parts, &o)
    }

    /// a link to a file that works in this tab
    pub fn address(input: &Input, mime: &str) -> Option<String> {
        let made;
        let blob: &web_sys::Blob = match input {
            Input::File(_, f) => &f.as_ref()?.file,
            Input::Bytes(_, b) => {
                made = blob(&js_sys::Array::of1(&js_sys::Uint8Array::from(&b[..])), mime).ok()?;
                &made
            }
        };
        web_sys::Url::create_object_url_with_blob(blob).ok()
    }

    /// asks before the tab is closed while there are unsaved changes
    pub fn guard(unsaved: bool) {
        let w = web_sys::window().unwrap();
        if !unsaved {
            w.set_onbeforeunload(None);
        } else if w.onbeforeunload().is_none() {
            let f = Closure::<dyn FnMut(web_sys::Event)>::new(|e: web_sys::Event| e.prevent_default());
            w.set_onbeforeunload(Some(f.as_ref().unchecked_ref()));
            f.forget();
        }
    }
}
