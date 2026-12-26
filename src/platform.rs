//! picking and saving files, which works differently on the desktop and in a browser

use crate::{
    job::{Fail, Tick},
    movie::{Bit, Movie},
};
use std::sync::{Arc, mpsc::Sender};
use symphonia::core::io::MediaSource;

/// what is in a file, what is known already when it is a video, and what is left of the progress bar
pub type Opened = (Box<dyn MediaSource>, Option<Movie>, Tick);

#[derive(Clone)]
pub enum Input {
    #[cfg(not(target_arch = "wasm32"))]
    Path(std::path::PathBuf),
    Bytes(String, Arc<[u8]>),
    #[cfg(target_arch = "wasm32")]
    File(String, web::File),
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

    #[cfg(not(target_arch = "wasm32"))]
    pub fn data(&self) -> std::io::Result<Box<dyn MediaSource>> {
        Ok(match self {
            Input::Path(p) => Box::new(std::fs::File::open(p)?),
            Input::Bytes(_, b) => Box::new(std::io::Cursor::new(b.clone())),
        })
    }

    /// a browser only reads files in the background, so that takes a while there
    pub async fn open(&mut self, tick: Tick) -> Result<Opened, Fail> {
        #[cfg(not(target_arch = "wasm32"))]
        return match self.data() {
            Ok(data) => Ok((data, None, tick)),
            Err(e) => Err(Fail::because(format!("could not open {}: {e}", self.name()))),
        };
        #[cfg(target_arch = "wasm32")]
        match self {
            Input::Bytes(_, b) => Ok((Box::new(std::io::Cursor::new(b.clone())), None, tick)),
            Input::File(name, f) => {
                let (data, movie) = f.read(name, &tick.part(0.0, 0.4)).await?;
                Ok((Box::new(data), movie, tick.part(0.4, 1.0)))
            }
        }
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
        let mut old = from.map(Input::data).transpose()?;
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
pub use web::{File, address, can_drop, download, dropped, guard, pick};

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use crate::parts::{Parts, Store};
    use std::ops::Range;
    use wasm_bindgen::{JsCast, JsValue, prelude::*};
    use wasm_bindgen_futures::JsFuture;

    /// the browser's own memory, because ours is small
    pub struct Memory(js_sys::Uint8Array);

    // a tab has only one thread
    unsafe impl Send for Memory {}
    unsafe impl Sync for Memory {}

    impl Store for Memory {
        fn copy(&self, from: usize, to: &mut [u8]) {
            self.0.subarray(from as u32, (from + to.len()) as u32).copy_to(to);
        }

        fn pick(self, parts: &[Range<usize>]) -> Self {
            let new = js_sys::Uint8Array::new_with_length(parts.iter().map(|p| p.len() as u32).sum());
            let mut at = 0;
            for p in parts {
                new.set(&self.0.subarray(p.start as u32, p.end as u32), at);
                at += p.len() as u32;
            }
            Memory(new)
        }
    }

    #[derive(Clone)]
    pub enum File {
        Here(web_sys::Blob),
        /// next to the page
        There(&'static str),
    }

    unsafe impl Send for File {}
    unsafe impl Sync for File {}

    impl File {
        fn blob(&self) -> Option<&web_sys::Blob> {
            if let File::Here(b) = self { Some(b) } else { None }
        }

        pub async fn read(&mut self, name: &str, tick: &Tick) -> Result<(Parts<Memory>, Option<Movie>), Fail> {
            let gone = || Fail::because(format!("could not open {name}. it may be too big for a browser, the desktop version can do it"));
            if let File::There(path) = *self {
                let get = async {
                    let answer: web_sys::Response = JsFuture::from(web_sys::window()?.fetch_with_str(path)).await.ok()?.unchecked_into();
                    let all = answer.ok().then(|| answer.blob().ok())??;
                    Some(JsFuture::from(all).await.ok()?.unchecked_into())
                };
                *self = File::Here(get.await.ok_or_else(|| Fail::because("could not get the file. are you offline?"))?);
            }
            let blob = self.blob().ok_or_else(gone)?;
            let size = blob.size() as u64;
            let get = async |r: Range<u64>| {
                let part = blob.slice_with_f64_and_f64(r.start as f64, r.end as f64).ok()?;
                let data = JsFuture::from(part.array_buffer()).await.ok()?;
                Some(Memory(js_sys::Uint8Array::new(&data)))
            };
            if size > 32 << 20
                && let Some((parts, movie)) = Parts::of_video(tick, size, get).await?
            {
                return Ok((parts, Some(movie)));
            }
            Ok((Parts::whole(size, get(0..size).await.ok_or_else(gone)?), None))
        }
    }

    fn input(file: web_sys::File) -> Input {
        Input::File(file.name(), File::Here(file.into()))
    }

    pub fn can_drop() -> bool {
        true
    }

    pub fn dropped(ctx: &egui::Context, file: egui::DroppedFileHandle, to: Sender<Input>) {
        if let Some(f) = file.web_file() {
            let _ = to.send(input(f.clone()));
            ctx.request_repaint();
        }
    }

    fn document() -> web_sys::Document {
        web_sys::window().unwrap().document().unwrap()
    }

    pub fn pick(ctx: &egui::Context, to: Sender<Input>) {
        let field: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
        field.set_type("file");
        field.set_accept(&format!("audio/*,video/*,.{}", crate::decode::ENDINGS.join(",.")));
        let (f, ctx) = (field.clone(), ctx.clone());
        let picked = Closure::once_into_js(move || {
            if let Some(file) = f.files().and_then(|f| f.get(0)) {
                let _ = to.send(input(file));
                ctx.request_repaint();
            }
        });
        field.set_onchange(Some(picked.unchecked_ref()));
        field.click();
    }

    /// puts the new file together and hands it over
    pub async fn download(tick: &Tick, name: &str, mime: &str, from: Option<&Input>, bits: Vec<Bit>) -> Result<(), Fail> {
        let old = if let Some(Input::File(_, f)) = from { f.blob() } else { None };
        let gone = |_: JsValue| Fail::because("i could not read the old video again. was it moved or changed?");
        let refused = |_: JsValue| Fail::because("the browser did not accept the file");
        let all = js_sys::Array::new();
        let (total, mut done) = (bits.iter().map(Bit::size).sum::<u64>().max(1) as f32, 0);
        let mut bits = bits.into_iter().peekable();
        while bits.peek().is_some() {
            // everything that comes from the same 32 mb of the old file
            let (mut span, mut block) = (0..0, vec![]);
            while let Some(b) = bits.next_if(|b| match b {
                Bit::New(_) => true,
                Bit::Old(r) => span.is_empty() || (span.start <= r.start && r.end <= span.start + (32 << 20)),
            }) {
                if let Bit::Old(r) = &b {
                    span = if span.is_empty() { r.clone() } else { span.start..span.end.max(r.end) };
                }
                done += b.size();
                block.push(b);
            }
            all.push(&together(old, span, &block, mime).await.map_err(gone)?);
            tick.at(done as f32 / total).await?;
        }
        let go = || {
            let url = web_sys::Url::create_object_url_with_blob(&blob(&all, mime)?)?;
            let a: web_sys::HtmlAnchorElement = document().create_element("a")?.unchecked_into();
            a.set_href(&url);
            a.set_download(name);
            a.click();
            web_sys::Url::revoke_object_url(&url)
        };
        go().map_err(refused)
    }

    async fn together(old: Option<&web_sys::Blob>, span: Range<u64>, bits: &[Bit], mime: &str) -> Result<JsValue, JsValue> {
        let cut = |r: &Range<u64>| old.ok_or(JsValue::NULL)?.slice_with_f64_and_f64(r.start as f64, r.end as f64);
        // a long video has thousands of small pieces, and the browser takes a minute to pick them from the disk
        let near = if bits.len() > 16 { Some(JsFuture::from(cut(&span)?.array_buffer()).await?) } else { None };
        let near = near.map(|b| js_sys::Uint8Array::new(&b));
        let parts = js_sys::Array::new();
        for b in bits {
            parts.push(&match (b, &near) {
                (Bit::New(b), _) => js_sys::Uint8Array::from(&b[..]).into(),
                (Bit::Old(r), Some(near)) => near.subarray((r.start - span.start) as u32, (r.end - span.start) as u32).into(),
                (Bit::Old(r), None) => JsValue::from(cut(r)?),
            });
        }
        Ok(blob(&parts, mime)?.into())
    }

    fn blob(parts: &js_sys::Array, mime: &str) -> Result<web_sys::Blob, JsValue> {
        let o = web_sys::BlobPropertyBag::new();
        o.set_type(mime);
        web_sys::Blob::new_with_u8_array_sequence_and_options(parts, &o)
    }

    /// a link to a file that works in this tab, with something in front of it
    pub fn address(front: Option<Vec<u8>>, input: &Input, mime: &str) -> Option<String> {
        let bytes = |b: &[u8]| JsValue::from(js_sys::Uint8Array::from(b));
        let file = match input {
            Input::File(_, f) => f.blob()?.into(),
            Input::Bytes(_, b) => bytes(b),
        };
        let parts = js_sys::Array::new();
        if let Some(b) = front {
            parts.push(&bytes(&b));
        }
        parts.push(&file);
        web_sys::Url::create_object_url_with_blob(&blob(&parts, mime).ok()?).ok()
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
