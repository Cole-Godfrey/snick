//! picking and saving files, which works differently on the desktop and in a browser

use std::sync::mpsc::Sender;

pub enum Input {
    #[cfg(not(target_arch = "wasm32"))]
    Path(std::path::PathBuf),
    Bytes(String, Vec<u8>),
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

    pub fn open(self) -> std::io::Result<Box<dyn symphonia::core::io::MediaSource>> {
        Ok(match self {
            #[cfg(not(target_arch = "wasm32"))]
            Input::Path(p) => Box::new(std::fs::File::open(p)?),
            Input::Bytes(_, b) => Box::new(std::io::Cursor::new(b)),
            #[cfg(target_arch = "wasm32")]
            Input::File(_, b) => Box::new(b.ok_or_else(|| std::io::Error::other("the browser cannot read it, maybe it is too big"))?),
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

#[cfg(target_arch = "wasm32")]
pub use web::{can_drop, download, dropped, guard_tab, pick};

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use std::io;
    use wasm_bindgen::{JsCast, JsValue, prelude::*};

    /// a file in the browser's own memory. it is read from there bit by bit, because ours is small.
    pub struct Buffer {
        data: js_sys::Uint8Array,
        at: u64,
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

    fn read(ctx: egui::Context, file: web_sys::File, to: Sender<Input>) {
        wasm_bindgen_futures::spawn_local(async move {
            let data = wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await;
            let data = data.ok().map(|b| Buffer { data: js_sys::Uint8Array::new(&b), at: 0 });
            let _ = to.send(Input::File(file.name(), data));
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

    pub fn download(name: &str, mime: &str, bytes: &[u8]) -> Result<(), String> {
        let go = || -> Result<(), JsValue> {
            let part = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
            let o = web_sys::BlobPropertyBag::new();
            o.set_type(mime);
            let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&part, &o)?;
            let url = web_sys::Url::create_object_url_with_blob(&blob)?;
            let a: web_sys::HtmlAnchorElement = document().create_element("a")?.unchecked_into();
            a.set_href(&url);
            a.set_download(name);
            a.click();
            web_sys::Url::revoke_object_url(&url)
        };
        go().map_err(|_| "the browser did not accept the file".into())
    }

    /// asks before the tab is closed while there are unsaved changes
    pub fn guard_tab(unsaved: bool) {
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
