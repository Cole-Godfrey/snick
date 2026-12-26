//! long work. on the desktop it runs on its own thread. a browser tab only has one,
//! so there the same code hands control back every few milliseconds.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
};
use web_time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    Stopped,
    Because(String),
}

impl Fail {
    pub fn because(why: impl ToString) -> Self {
        Fail::Because(why.to_string())
    }
}

/// what `done` is when everything is
const ALL: f32 = (1 << 30) as f32;

#[derive(Default)]
struct Shared {
    done: AtomicU32,
    stop: AtomicBool,
}

/// handed to long work so it can say how far it is, and notice when it should stop
pub struct Tick {
    shared: Arc<Shared>,
    /// where the part of the whole that this covers begins, and how much it is
    part: (f32, f32),
    wake: Option<egui::Context>,
    last: std::cell::Cell<Instant>,
}

impl Tick {
    /// for tests and other places where nobody is watching
    pub fn quiet() -> Self {
        Tick { shared: Arc::default(), part: (0.0, 1.0), wake: None, last: Instant::now().into() }
    }

    /// the same work, but covering only `a..b` of the progress bar. with nothing in between it does not move the bar.
    pub fn part(&self, a: f32, b: f32) -> Tick {
        let (from, all) = self.part;
        Tick { shared: self.shared.clone(), part: (from + all * a, all * (b - a)), wake: self.wake.clone(), last: self.last.get().into() }
    }

    pub async fn at(&self, done: f32) -> Result<(), Fail> {
        if self.last.get().elapsed().as_millis() >= 12 {
            let (from, all) = self.part;
            if all > 0.0 {
                self.shared.done.store(((from + all * done.clamp(0.0, 1.0)) * ALL) as u32, Relaxed);
            }
            self.show();
        }
        self.rest().await
    }

    /// for several threads that work on the same thing: this much more of it is done
    pub fn add(&self, more: f32) {
        self.shared.done.fetch_add((more * self.part.1 * ALL) as u32, Relaxed);
        self.show();
    }

    fn show(&self) {
        match &self.wake {
            Some(ctx) => ctx.request_repaint(),
            #[cfg(target_arch = "wasm32")]
            None => crate::helpers::far(self.shared.done.load(Relaxed) as f32 / ALL),
            #[cfg(not(target_arch = "wasm32"))]
            None => {}
        }
    }

    /// for steps that do not know how far everything is
    pub async fn rest(&self) -> Result<(), Fail> {
        if self.shared.stop.load(Relaxed) {
            return Err(Fail::Stopped);
        }
        if self.last.get().elapsed().as_millis() < 12 {
            return Ok(());
        }
        #[cfg(target_arch = "wasm32")]
        if web_sys::window().is_some() {
            // a tab dies when it runs out of memory, so this stops in time
            let mut spare = Vec::<u8>::new();
            let full = spare.try_reserve_exact(64 << 20).is_err();
            if full || std::hint::black_box(&spare).capacity() == 0 {
                return Err(Fail::because(
                    "a browser tab does not have enough memory for this. try a shorter part, or the desktop version",
                ));
            }
            drop(spare);
            breathe().await;
        }
        self.last.set(Instant::now());
        Ok(())
    }
}

/// a message to itself comes back as soon as the browser did everything else. a timer would do too, but tabs in the
/// background only get one of those per second.
#[cfg(target_arch = "wasm32")]
async fn breathe() {
    thread_local!(static ECHO: web_sys::MessageChannel = {
        let c = web_sys::MessageChannel::new().unwrap();
        c.port1().start();
        c
    });
    let once = web_sys::AddEventListenerOptions::new();
    once.set_once(true);
    let wait = js_sys::Promise::new(&mut |done, _| {
        ECHO.with(|c| {
            let _ = c.port1().add_event_listener_with_callback_and_add_event_listener_options("message", &done, &once);
            let _ = c.port2().post_message(&wasm_bindgen::JsValue::NULL);
        });
    });
    let _ = wasm_bindgen_futures::JsFuture::from(wait).await;
}

/// a running piece of work. dropping it stops the work.
pub struct Job<T> {
    pub name: String,
    pub since: Instant,
    shared: Arc<Shared>,
    result: std::sync::mpsc::Receiver<Result<T, Fail>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start<F, Fut>(ctx: &egui::Context, name: impl Into<String>, work: F) -> Self
    where
        F: FnOnce(Tick) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, Fail>> + 'static,
    {
        let shared = Arc::<Shared>::default();
        let (send, result) = std::sync::mpsc::channel();
        let (ctx, theirs) = (ctx.clone(), shared.clone());
        let run = move || async move {
            let tick = Tick { shared: theirs, part: (0.0, 1.0), wake: Some(ctx.clone()), last: Instant::now().into() };
            let r = work(tick).await;
            let _ = send.send(r);
            ctx.request_repaint();
        };
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || wait(run()));
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(run());
        Job { name: name.into(), since: Instant::now(), shared, result }
    }

    pub fn done(&self) -> f32 {
        self.shared.done.load(Relaxed) as f32 / ALL
    }

    pub fn poll(&self) -> Option<Result<T, Fail>> {
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        match self.result.try_recv() {
            Ok(r) => Some(r),
            Err(Empty) => None,
            Err(Disconnected) => Some(Err(Fail::because("something broke while working on this, sorry. your track is still as it was"))),
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
    }
}

/// runs work on this thread until it is done
pub fn wait<F: Future>(f: F) -> F::Output {
    struct Wake(std::thread::Thread);
    impl std::task::Wake for Wake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Wake(std::thread::current())).into();
    let mut cx = std::task::Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_that_breaks_does_not_go_on_forever() {
        let job = Job::<()>::start(&egui::Context::default(), "", |_| async { panic!("on purpose") });
        let result = loop {
            if let Some(r) = job.poll() {
                break r;
            }
            std::thread::yield_now();
        };
        assert!(matches!(result, Err(Fail::Because(_))));
    }
}
