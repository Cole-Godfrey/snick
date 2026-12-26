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

#[derive(Default)]
struct Shared {
    done: AtomicU32,
    stop: AtomicBool,
}

/// handed to long work so it can say how far it is, and notice when it should stop
pub struct Tick {
    shared: Arc<Shared>,
    /// which part of the whole this covers
    part: (f32, f32),
    wake: Option<egui::Context>,
    last: std::cell::Cell<Instant>,
}

impl Tick {
    /// for tests and other places where nobody is watching
    pub fn quiet() -> Self {
        Tick { shared: Arc::default(), part: (0.0, 1.0), wake: None, last: Instant::now().into() }
    }

    /// the same work, but covering only `a..b` of the progress bar
    pub fn part(&self, a: f32, b: f32) -> Tick {
        let (lo, hi) = self.part;
        Tick {
            shared: self.shared.clone(),
            part: (lo + (hi - lo) * a, lo + (hi - lo) * b),
            wake: self.wake.clone(),
            last: self.last.get().into(),
        }
    }

    pub async fn at(&self, done: f32) -> Result<(), Fail> {
        if self.shared.stop.load(Relaxed) {
            return Err(Fail::Stopped);
        }
        if self.last.get().elapsed().as_millis() < 12 {
            return Ok(());
        }
        let (lo, hi) = self.part;
        self.shared.done.store((lo + (hi - lo) * done.clamp(0.0, 1.0)).to_bits(), Relaxed);
        if let Some(ctx) = &self.wake {
            ctx.request_repaint();
        }
        #[cfg(target_arch = "wasm32")]
        {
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

#[cfg(target_arch = "wasm32")]
async fn breathe() {
    let wait = js_sys::Promise::new(&mut |done, _| {
        web_sys::window().unwrap().set_timeout_with_callback(&done).unwrap();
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
        f32::from_bits(self.shared.done.load(Relaxed))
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
