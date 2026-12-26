//! threads that listen to one part each. a browser calls them workers, and there they run this program again without a window.

#[cfg(not(target_arch = "wasm32"))]
pub use threads::Helpers;
#[cfg(target_arch = "wasm32")]
pub use workers::{Helpers, far, work};

use crate::{
    job::{Fail, Tick},
    listen::Choice,
    platform,
    speech::Word,
};

/// what one of them heard, and in which language
pub struct Heard {
    pub who: usize,
    pub words: Vec<Word>,
    pub language: Option<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
mod threads {
    use super::*;
    use crate::job::wait;
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{Arc, mpsc},
        thread,
    };

    type Work = (Tick, Vec<f32>, Option<usize>);

    pub struct Helpers {
        work: Vec<mpsc::Sender<Work>>,
        heard: mpsc::Receiver<Result<Heard, Fail>>,
    }

    impl Helpers {
        /// gets the model and up to `most` threads
        pub async fn new(tick: &Tick, c: Choice, most: usize) -> Result<Self, Fail> {
            let model = Arc::new(platform::model(tick, c).await?);
            let cores = thread::available_parallelism().map_or(1, |n| n.get());
            let (tell, heard) = mpsc::channel();
            let start = |who| {
                let (model, tell) = (model.clone(), tell.clone());
                let (give, work) = mpsc::channel::<Work>();
                thread::spawn(move || {
                    for (tick, sound, mut language) in work {
                        let words = catch_unwind(AssertUnwindSafe(|| wait(model.listen(&tick, &sound, &mut language))));
                        let words = words.unwrap_or_else(|_| Err(Fail::because("listening broke off, sorry")));
                        if tell.send(words.map(|words| Heard { who, words, language })).is_err() {
                            break;
                        }
                    }
                });
                give
            };
            Ok(Helpers { work: (0..cores.saturating_sub(1).clamp(1, most.max(1))).map(start).collect(), heard })
        }

        pub fn count(&self) -> usize {
            self.work.len()
        }

        pub fn give(&mut self, who: usize, tick: Tick, sound: Vec<f32>, language: Option<usize>) {
            let _ = self.work[who].send((tick, sound, language));
        }

        /// waits until one of them is done
        pub async fn next(&mut self) -> Result<Heard, Fail> {
            self.heard.recv().unwrap_or(Err(Fail::Stopped))
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod workers {
    use super::*;
    use crate::{job::wait, speech::Model};
    use js_sys::{Array, Float32Array, Uint8Array};
    use std::{
        cell::RefCell,
        collections::VecDeque,
        io::{BufReader, Error, Read},
        rc::Rc,
        task::{Poll, Waker},
    };
    use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};
    use web_sys::{
        Blob, BlobPropertyBag, DedicatedWorkerGlobalScope, FileReaderSync, MessageEvent, Url, Worker, WorkerOptions, WorkerType,
    };

    #[wasm_bindgen]
    extern "C" {
        type Meta;
        #[wasm_bindgen(method, getter)]
        fn url(this: &Meta) -> String;
        #[wasm_bindgen(thread_local_v2, js_namespace = import, js_name = meta)]
        static META: Meta;
    }

    /// what the workers say: null when one is up, a number for how far it is, a list with the language and the words when it is
    /// done, and a text when something broke
    #[derive(Default)]
    struct Letters {
        all: RefCell<VecDeque<(usize, JsValue)>>,
        reader: RefCell<Option<Waker>>,
    }

    impl Letters {
        fn put(&self, who: usize, what: JsValue) {
            self.all.borrow_mut().push_back((who, what));
            self.reader.borrow_mut().take().into_iter().for_each(Waker::wake);
        }

        async fn next(&self) -> (usize, JsValue) {
            std::future::poll_fn(|cx| match self.all.borrow_mut().pop_front() {
                Some(l) => Poll::Ready(l),
                None => {
                    *self.reader.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await
        }
    }

    struct Helper {
        worker: Worker,
        /// for the part it listens to, and how far it was
        tick: Option<(Tick, f32)>,
        _hears: Closure<dyn FnMut(MessageEvent)>,
        _breaks: Closure<dyn FnMut(JsValue)>,
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            self.worker.terminate();
        }
    }

    pub struct Helpers {
        all: Vec<Helper>,
        letters: Rc<Letters>,
    }

    impl Helpers {
        /// gets the model and up to `most` workers
        pub async fn new(tick: &Tick, c: Choice, most: usize) -> Result<Self, Fail> {
            let model = platform::model(tick, c).await?;
            let nav = web_sys::window().unwrap().navigator();
            // each of them has its own copy of the model, and phones have less room for that
            let room = match (c.careful, nav.max_touch_points() > 0) {
                (false, false) => 4,
                (true, true) => 1,
                _ => 2,
            };
            let count = (nav.hardware_concurrency() as usize / 2).min(room).clamp(1, most.max(1));
            let letters = Rc::new(Letters::default());
            let all = (0..count).map(|who| helper(who, &letters)).collect::<Result<Vec<_>, _>>();
            let all = all.map_err(|_| Fail::because("this browser is too old for that. the desktop version can do it"))?;
            for _ in 0..count {
                let (who, what) = letters.next().await;
                if let Some(why) = what.as_string() {
                    return Err(Fail::Because(why));
                }
                let _ = all[who].worker.post_message(&model);
            }
            Ok(Helpers { all, letters })
        }

        pub fn count(&self) -> usize {
            self.all.len()
        }

        pub fn give(&mut self, who: usize, tick: Tick, sound: Vec<f32>, language: Option<usize>) {
            let h = &mut self.all[who];
            h.tick = Some((tick, 0.0));
            let language = language.map_or(JsValue::NULL, |l| JsValue::from(l as u32));
            let _ = h.worker.post_message(&Array::of2(&Float32Array::from(&sound[..]), &language));
        }

        /// waits until one of them is done
        pub async fn next(&mut self) -> Result<Heard, Fail> {
            loop {
                let (who, what) = self.letters.next().await;
                if let Some(why) = what.as_string() {
                    return Err(Fail::Because(why));
                }
                let Some((tick, was)) = &mut self.all[who].tick else { continue };
                tick.rest().await?;
                if let Some(far) = what.as_f64() {
                    tick.add(far as f32 - std::mem::replace(was, far as f32));
                } else if let Ok(a) = what.dyn_into::<Array>() {
                    tick.add(1.0 - *was);
                    let secs = |v: &JsValue| v.as_f64().unwrap_or(0.0);
                    let rest: Vec<JsValue> = a.iter().skip(1).collect();
                    let word = |w: &[JsValue; 3]| Word { text: w[0].as_string().unwrap_or_default(), from: secs(&w[1]), to: secs(&w[2]) };
                    let words = rest.as_chunks().0.iter().map(word).collect();
                    return Ok(Heard { who, words, language: a.get(0).as_f64().map(|l| l as usize) });
                }
            }
        }
    }

    fn helper(who: usize, letters: &Rc<Letters>) -> Result<Helper, JsValue> {
        let code = format!("import start from {:?}; onmessage = e => start({{ module_or_path: e.data }})", META.with(Meta::url));
        let kind = BlobPropertyBag::new();
        kind.set_type("text/javascript");
        let url = Url::create_object_url_with_blob(&Blob::new_with_str_sequence_and_options(&Array::of1(&code.into()), &kind)?)?;
        let options = WorkerOptions::new();
        options.set_type(WorkerType::Module);
        let worker = Worker::new_with_options(&url, &options)?;
        let (ours, theirs) = (letters.clone(), letters.clone());
        let hears = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| ours.put(who, e.data()));
        let breaks = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            theirs.put(who, "listening broke off. maybe there was not enough memory, the desktop version needs less".into());
        });
        worker.set_onmessage(Some(hears.as_ref().unchecked_ref()));
        worker.set_onerror(Some(breaks.as_ref().unchecked_ref()));
        worker.post_message(&wasm_bindgen::module())?;
        Ok(Helper { worker, tick: None, _hears: hears, _breaks: breaks })
    }

    fn scope() -> Option<DedicatedWorkerGlobalScope> {
        js_sys::global().dyn_into().ok()
    }

    /// what a worker does instead of opening a window
    pub fn work() {
        let scope = scope().unwrap();
        let mut model = None;
        let hears = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let tell = |what: &JsValue| drop(self::scope().map(|s| s.post_message(what)));
            let what = e.data();
            if let Some(b) = what.dyn_ref::<Blob>() {
                let file = FileReaderSync::new().map(|by| File { all: b.clone(), at: 0.0, by });
                model = file.ok().and_then(|f| Model::read(&mut BufReader::with_capacity(1 << 20, f)));
                return;
            }
            let Some(model) = &model else { return tell(&"the speech model is broken".into()) };
            let what: Array = what.unchecked_into();
            let sound = what.get(0).unchecked_into::<Float32Array>().to_vec();
            let mut language = what.get(1).as_f64().map(|l| l as usize);
            let words = wait(model.listen(&Tick::quiet(), &sound, &mut language)).unwrap_or_default();
            let mut out = Array::of1(&language.map_or(JsValue::NULL, |l| JsValue::from(l as u32)));
            for w in words {
                out.extend::<[JsValue; 3]>([w.text.into(), w.from.into(), w.to.into()]);
            }
            tell(&out);
        });
        scope.set_onmessage(Some(hears.as_ref().unchecked_ref()));
        hears.forget();
        let _ = scope.post_message(&JsValue::NULL);
    }

    /// a worker tells the page how far it is
    pub fn far(done: f32) {
        if let Some(s) = scope() {
            let _ = s.post_message(&done.into());
        }
    }

    /// only workers can wait for a file like this
    struct File {
        all: Blob,
        at: f64,
        by: FileReaderSync,
    }

    impl Read for File {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let part = self.all.slice_with_f64_and_f64(self.at, self.at + buf.len() as f64);
            let part = part.and_then(|p| self.by.read_as_array_buffer(&p)).map_err(|_| Error::other("it is gone"))?;
            let part = Uint8Array::new(&part);
            let n = part.length() as usize;
            part.copy_to(&mut buf[..n]);
            self.at += n as f64;
            Ok(n)
        }
    }
}
