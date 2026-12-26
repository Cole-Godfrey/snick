//! the picture of a video, while its sound is edited

#[cfg(not(target_arch = "wasm32"))]
pub use native::Screen;
#[cfg(target_arch = "wasm32")]
pub use web::Screen;

/// decodes the frames around the playhead, and those the next jump leads to, on a thread of its own
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use crate::movie::{Film, Moment, Reel};
    use egui::{Color32, ColorImage, TextureHandle, TextureOptions};
    use std::{
        io::SeekFrom,
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{Arc, Condvar, Mutex, MutexGuard},
        time::{Duration, Instant},
    };
    use symphonia::core::io::MediaSource;

    /// frames are given back in another order than they are shown, but never by more than this
    const SWAPPED: usize = 16;

    pub struct Screen {
        reel: Arc<Reel>,
        shared: Arc<Shared>,
        image: Option<TextureHandle>,
        /// which frame it shows
        shown: Option<usize>,
    }

    #[derive(Default)]
    struct Shared {
        state: Mutex<State>,
        wake: Condvar,
    }

    #[derive(Default)]
    struct State {
        /// the frames that are needed, the most urgent one first
        want: Vec<usize>,
        /// how many pixels of the video become one
        by: usize,
        done: Vec<(usize, Arc<ColorImage>)>,
        /// one on the way to the one that is needed, when that takes long
        rough: Option<(usize, Arc<ColorImage>)>,
        /// the window is gone, or nothing can be decoded
        over: bool,
    }

    impl State {
        fn keeps(&self, nth: usize) -> bool {
            self.want.iter().any(|&w| (w..=w + SWAPPED).contains(&nth))
        }

        fn has(&self, nth: usize) -> bool {
            self.done.iter().any(|d| d.0 == nth)
        }
    }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    impl Screen {
        pub fn new(ctx: &egui::Context, film: &Film) -> Option<Screen> {
            let reel = film.reel.clone()?;
            let mut file = film.input().data().ok()?;
            let shared = Arc::<Shared>::default();
            let (ctx, theirs, list) = (ctx.clone(), shared.clone(), reel.clone());
            std::thread::spawn(move || {
                work(&ctx, &theirs, &list, &mut *file);
                theirs.lock().over = true;
                ctx.request_repaint();
            });
            Some(Screen { reel, shared, image: None, shown: None })
        }

        /// width by height. nothing if there is no picture to show.
        pub fn shape(&self) -> Option<f32> {
            (!self.shared.lock().over).then_some(self.reel.width / self.reel.height)
        }

        /// `width` is in pixels of the window
        pub fn follow(&mut self, ctx: &egui::Context, m: Moment, playing: bool, width: f32) {
            let now = self.reel.nth(m.at);
            let mut want = vec![now];
            if playing && m.speed > 0.0 {
                let until = self.reel.nth(m.at + m.left.min(0.3) * m.speed);
                want.extend((now + 1..=until).take(20));
            }
            if let Some(then) = m.then.filter(|_| playing && m.left < 3.0) {
                let then = self.reel.nth(then);
                want.extend(then..=(then + 3).min(self.reel.frames.len() - 1));
            }
            let by = ((self.reel.width / width.max(1.0)) as usize).max(1);
            let mut s = self.shared.lock();
            if s.want != want || s.by != by {
                if s.by != by {
                    s.done.clear();
                }
                (s.want, s.by) = (want, by);
                self.shared.wake.notify_one();
            }
            if self.shown == Some(now) && s.rough.is_none() {
                return;
            }
            let exact = s.done.iter().find(|d| d.0 == now).cloned();
            let Some((nth, image)) = exact.or_else(|| s.rough.clone()) else { return };
            s.rough = None;
            drop(s);
            self.shown = Some(nth);
            match &mut self.image {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => self.image = Some(ctx.load_texture("picture", image, TextureOptions::LINEAR)),
            }
        }

        pub fn image(&self) -> Option<egui::TextureId> {
            self.image.as_ref().map(|t| t.id())
        }

        /// which frame is on it, counted in the order they are shown
        pub fn shown(&self) -> Option<usize> {
            self.shown
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            self.shared.lock().over = true;
            self.shared.wake.notify_one();
        }
    }

    fn work(ctx: &egui::Context, shared: &Shared, reel: &Reel, file: &mut dyn MediaSource) {
        let mut nth = vec![0; reel.order.len()];
        reel.order.iter().enumerate().for_each(|(n, &i)| nth[i] = n);
        // one goes on with what is playing while the other is already at the next jump
        let mut heads: [Head; 2] = Default::default();
        let (mut count, mut failed) = (0, 0);
        let (mut fine, mut last) = (Instant::now(), Instant::now());
        loop {
            let (target, urgent, by) = {
                let mut s = shared.lock();
                loop {
                    if s.over || failed > 60 {
                        return;
                    }
                    let mut done = std::mem::take(&mut s.done);
                    done.retain(|d| s.keeps(d.0));
                    s.done = done;
                    if s.want.first().is_none_or(|&w| s.has(w)) {
                        fine = Instant::now();
                    }
                    if let Some(&t) = s.want.iter().find(|&&w| !s.has(w)) {
                        break (t, s.want[0] == t, s.by);
                    }
                    s = shared.wake.wait(s).unwrap_or_else(|e| e.into_inner());
                }
            };
            let goal = reel.order[target];
            let key = (0..=goal).rev().find(|&i| reel.frames[i].key && reel.frames[i].shown <= reel.frames[goal].shown).unwrap_or(0);
            let near = |h: &Head| h.decoder.is_some() && (key..=goal).contains(&h.next);
            let which = match (near(&heads[0]), near(&heads[1])) {
                (true, true) => (heads[1].next > heads[0].next) as usize,
                (false, false) => (heads[1].used < heads[0].used) as usize,
                (_, second) => second as usize,
            };
            let head = &mut heads[which];
            if !near(head) {
                *head = Head { decoder: Decoder::new(reel), next: key, used: 0 };
            }
            count += 1;
            head.used = count;
            let i = head.next;
            head.next += 1;
            let bytes = reel.frames[i].data.bytes.clone();
            let mut data = vec![0; (bytes.end - bytes.start).min(1 << 28) as usize];
            let read = file.seek(SeekFrom::Start(bytes.start)).and_then(|_| file.read_exact(&mut data));
            // whatever is wrong with a file, it must not take the window down
            let frame = match (read, &mut head.decoder) {
                (Ok(()), Some(d)) => catch_unwind(AssertUnwindSafe(|| d.decode(&data))).unwrap_or(None),
                _ => None,
            };
            let late =
                urgent && nth[i] < target && fine.elapsed() > Duration::from_millis(120) && last.elapsed() > Duration::from_millis(60);
            let keeps = i == goal || shared.lock().keeps(nth[i]);
            let image = match &frame {
                Some(f) if keeps || late => Some(Arc::new(f.image(reel, by))),
                Some(_) => None,
                None => {
                    failed += 1;
                    None
                }
            };
            let mut s = shared.lock();
            match image {
                Some(image) if keeps && s.by == by => {
                    failed = 0;
                    if !s.has(nth[i]) {
                        s.done.push((nth[i], image));
                    }
                }
                Some(image) if late => (s.rough, last) = (Some((nth[i], image)), Instant::now()),
                // it will never come, so the one before it has to do
                None if i == goal => {
                    let old = s.done.iter().filter(|d| d.0 < target).max_by_key(|d| d.0).cloned();
                    let image = old.map_or_else(|| Arc::new(ColorImage::filled([1, 1], Color32::BLACK)), |d| d.1);
                    s.done.push((target, image));
                }
                _ => continue,
            }
            drop(s);
            if urgent {
                ctx.request_repaint();
            }
        }
    }

    #[derive(Default)]
    struct Head {
        decoder: Option<Decoder>,
        /// the frame it gets next
        next: usize,
        used: u64,
    }

    enum Decoder {
        H264(Box<rust_h264::decoder::Decoder>, usize),
        H265(Box<rust_h265::Decoder>, u8),
    }

    impl Decoder {
        fn new(reel: &Reel) -> Option<Decoder> {
            let b = &reel.setup[..];
            if !reel.newer {
                let setup = rust_h264::nal::parse_avcc_config(b).ok()?;
                let mut d = rust_h264::decoder::Decoder::new();
                setup.sps_nals.iter().chain(&setup.pps_nals).for_each(|n| {
                    let _ = d.decode_nal(n);
                });
                return Some(Decoder::H264(d.into(), setup.length_size));
            }
            let mut d = rust_h265::Decoder::new();
            let mut at = 23;
            let short = |at: usize| Some(u16::from_be_bytes(*b.get(at..)?.first_chunk()?) as usize);
            for _ in 0..*b.get(22)? {
                let n = short(at + 1)?;
                at += 3;
                for _ in 0..n {
                    let len = short(at)?;
                    if let Some(n) = rust_h265::parse_nal(b.get(at + 2..at + 2 + len)?) {
                        let _ = d.decode_nal(&n);
                    }
                    at += 2 + len;
                }
            }
            Some(Decoder::H265(d.into(), (b[21] & 3) + 1))
        }

        /// one frame in, and the same one out
        fn decode(&mut self, data: &[u8]) -> Option<Frame> {
            match self {
                Decoder::H264(d, size) => {
                    let mut out = None;
                    for n in rust_h264::nal::parse_avcc(data, *size) {
                        out = d.decode_nal(&n).ok().flatten().or(out);
                    }
                    d.flush().or(out).map(Frame::H264)
                }
                Decoder::H265(d, size) => {
                    let mut out = None;
                    for n in rust_h265::parse_hvcc(data, *size) {
                        out = d.decode_nal(&n).ok().flatten().or(out);
                    }
                    d.flush().or(out).map(Frame::H265)
                }
            }
        }
    }

    enum Frame {
        H264(rust_h264::decoder::Frame),
        H265(rust_h265::Frame),
    }

    impl Frame {
        fn image(&self, reel: &Reel, by: usize) -> ColorImage {
            use rust_h265::PixelData::{U8, U16};
            let colours = reel.colours;
            let wide = |b: &[u8]| b.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<u16>>();
            match self {
                Frame::H264(f) => {
                    let size = [f.width as usize, f.height as usize];
                    let half = [1, (f.chroma_format != rust_h264::decoder::ChromaFormat::Yuv422) as usize];
                    let look = Look { size, half, by, turns: reel.turns, colours: Colours::new(colours, size[1]) };
                    match f.bit_depth {
                        8 => look.image([&f.y, &f.u, &f.v], |v| v as i32),
                        n => look.image([&wide(&f.y), &wide(&f.u), &wide(&f.v)], |v| (v >> (n - 8)) as i32),
                    }
                }
                Frame::H265(f) => {
                    let size = [f.width as usize, f.height as usize];
                    let half = if f.chroma_format_idc == 3 { [0, 0] } else { [1, 1] };
                    let look = Look { size, half, by, turns: reel.turns, colours: Colours::new(colours, size[1]) };
                    match (&f.y, &f.u, &f.v) {
                        (U8(y), U8(u), U8(v)) => look.image([y, u, v], |v| v as i32),
                        (U16(y), U16(u), U16(v)) => look.image([y, u, v], |v| (v >> (f.bit_depth - 8)) as i32),
                        _ => ColorImage::filled([1, 1], Color32::BLACK),
                    }
                }
            }
        }
    }

    struct Look {
        size: [usize; 2],
        /// whether there is only half as much colour from left to right, and from top to bottom
        half: [usize; 2],
        by: usize,
        turns: u8,
        colours: Colours,
    }

    /// how to get from brightness and two colours to red, green and blue, in 256ths
    struct Colours {
        black: i32,
        light: i32,
        red: i32,
        green: [i32; 2],
        blue: i32,
    }

    impl Colours {
        fn new(kind: Option<(u16, bool)>, height: usize) -> Colours {
            // small videos without a word about it are usually made like old television
            let (matrix, full) = kind.unwrap_or((if height < 720 { 6 } else { 1 }, false));
            let [red, a, b, blue] = match matrix {
                5 | 6 => [1.402, 0.344, 0.714, 1.772],
                9 => [1.475, 0.165, 0.571, 1.881],
                _ => [1.575, 0.187, 0.468, 1.856],
            };
            let (stretch, black) = if full { (1.0, 0) } else { (255.0 / 219.0, 16) };
            let part = |v: f32| (v * if full { 256.0 } else { 256.0 * 255.0 / 224.0 }) as i32;
            Colours { black, light: (256.0 * stretch) as i32, red: part(red), green: [part(a), part(b)], blue: part(blue) }
        }
    }

    impl Look {
        fn image<T: Copy>(&self, [y, u, v]: [&[T]; 3], int: impl Fn(T) -> i32) -> ColorImage {
            let ([w, h], by, c) = (self.size, self.by, &self.colours);
            let (nw, nh) = (w / by, h / by);
            let colour = w >> self.half[0];
            if nw == 0 || nh == 0 || y.len() < w * h || u.len().min(v.len()) < colour * (h >> self.half[1]) {
                // some have no colours at all
                if nw > 0 && nh > 0 && y.len() >= w * h {
                    let gray = |i: usize| Color32::from_gray((((int(y[i]) - c.black) * c.light) >> 8).clamp(0, 255) as u8);
                    return self.turned(nw, nh, |x, at| gray(at * by * w + x * by));
                }
                return ColorImage::filled([1, 1], Color32::BLACK);
            }
            let more = by / 2;
            self.turned(nw, nh, |x, at| {
                let (x, at) = (x * by, at * by);
                let (a, b) = (at * w + x, (at + more) * w + x);
                let light = ((int(y[a]) + int(y[a + more]) + int(y[b]) + int(y[b + more]) - 4 * c.black) * c.light) >> 2;
                let i = (at >> self.half[1]).min((h >> self.half[1]) - 1) * colour + (x >> self.half[0]).min(colour - 1);
                let (u, v) = (int(u[i]) - 128, int(v[i]) - 128);
                let one = |n: i32| ((light + n) >> 8).clamp(0, 255) as u8;
                Color32::from_rgb(one(v * c.red), one(-u * c.green[0] - v * c.green[1]), one(u * c.blue))
            })
        }

        fn turned(&self, w: usize, h: usize, pixel: impl Fn(usize, usize) -> Color32) -> ColorImage {
            let (w2, h2) = if self.turns % 2 == 1 { (h, w) } else { (w, h) };
            let mut out = Vec::with_capacity(w * h);
            for y in 0..h2 {
                for x in 0..w2 {
                    out.push(match self.turns {
                        1 => pixel(y, h - 1 - x),
                        2 => pixel(w - 1 - x, h - 1 - y),
                        3 => pixel(w - 1 - y, x),
                        _ => pixel(x, y),
                    });
                }
            }
            ColorImage::new([w2, h2], out)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::{decode, job, platform::Input};

        fn open(name: &str) -> (Screen, egui::Context) {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/odd").join(name);
            let input = Input::Path(path);
            let (t, movie, _) = job::wait(decode::open(&job::Tick::quiet(), input.data().unwrap(), None, name)).unwrap();
            let ctx = egui::Context::default();
            let film = Film::new(input, movie.unwrap(), t.len()).unwrap();
            (Screen::new(&ctx, &film).unwrap(), ctx)
        }

        /// the frames of these videos carry their number: nine stripes, white for 1 and black for 0
        fn number(image: &ColorImage) -> usize {
            let [w, h] = image.resolution();
            (0..9).map(|k| ((image.pixels()[h / 2 * w + (2 * k + 1) * w / 18].g() > 128) as usize) << k).sum()
        }

        fn see(s: &mut Screen, ctx: &egui::Context, m: Moment, playing: bool, width: f32) -> usize {
            let since = Instant::now();
            loop {
                s.follow(ctx, m, playing, width);
                let now = s.reel.nth(m.at);
                if s.shown == Some(now) {
                    let done = s.shared.lock().done.iter().find(|d| d.0 == now).map(|d| d.1.clone());
                    return number(&done.unwrap());
                }
                assert!(since.elapsed() < Duration::from_secs(10), "{now} never came");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        #[test]
        fn the_right_frame_comes_up() {
            for name in ["numbers.mp4", "numbers.mov", "numbers.mkv", "parts.mp4"] {
                let (mut s, ctx) = open(name);
                assert!((s.shape().unwrap() - 1.8).abs() < 0.01);
                let still = |at: f64| Moment { at, speed: 1.0, left: 1.0, then: None };
                for n in [0, 119, 44, 45, 46, 30, 31, 29, 90, 3, 2, 1, 100] {
                    assert_eq!(see(&mut s, &ctx, still((n as f64 + 0.5) / 30.0), false, 300.0), n, "{name}");
                }
                // half the size
                assert_eq!(see(&mut s, &ctx, still(2.05), false, 72.0), 61);
                assert!(s.shared.lock().done.iter().all(|d| d.1.resolution() == [72, 40]));
                // plays up to 1.2 s, and goes on at 3.1 s and then at 0.5 s
                let mut t = 1.0;
                while t < 1.6 {
                    let (at, left, then) = match t {
                        t if t < 1.2 => (t, 1.2 - t, 3.1),
                        t if t < 1.4 => (t - 1.2 + 3.1, 1.4 - t, 0.5),
                        t => (t - 1.4 + 0.5, 9.0, 0.5),
                    };
                    let m = Moment { at, speed: 1.0, left, then: Some(then) };
                    assert_eq!(see(&mut s, &ctx, m, true, 300.0), (at * 30.0 + 1e-6) as usize, "{name} {t}");
                    t += 1.0 / 60.0;
                }
            }
        }

        #[test]
        fn broken_videos_do_no_harm() {
            for name in ["numbers.mp4", "numbers.mov"] {
                let whole = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/odd").join(name)).unwrap();
                let mut seed = 9u32;
                for _ in 0..40 {
                    let mut b = whole.clone();
                    for _ in 0..60 {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let at = 48 + (seed >> 8) as usize % 12_000;
                        b[at] = (seed >> 3) as u8;
                    }
                    let input = Input::Bytes(name.into(), b.into());
                    let mut data = input.data().unwrap();
                    let Some(movie) = job::wait(crate::movie::Movie::read(&job::Tick::quiet(), &mut *data)).unwrap() else { continue };
                    let Some(film) = Film::new(input, movie, 1) else { continue };
                    let ctx = egui::Context::default();
                    let Some(mut s) = Screen::new(&ctx, &film) else { continue };
                    let since = Instant::now();
                    while s.shape().is_some() && s.shown != Some(100) {
                        s.follow(&ctx, Moment { at: 100.5 / 30.0, speed: 1.0, left: 1.0, then: None }, false, 300.0);
                        assert!(since.elapsed() < Duration::from_secs(10));
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }
        }
    }
}

/// a browser can show videos by itself. two of its players take turns, so that one can wait where the next jump leads.
#[cfg(target_arch = "wasm32")]
mod web {
    use crate::{
        movie::{Film, Moment},
        platform,
    };
    use egui::{ColorImage, TextureHandle, TextureOptions};
    use std::{cell::Cell, rc::Rc};
    use wasm_bindgen::{JsCast, JsValue, closure::Closure};
    use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlVideoElement};

    pub struct Screen {
        players: [Player; 2],
        url: String,
        canvas: HtmlCanvasElement,
        brush: CanvasRenderingContext2d,
        image: Option<TextureHandle>,
        /// when it was drawn last
        drawn: f64,
        /// there may be something new to see
        fresh: Rc<Cell<bool>>,
        broken: Rc<Cell<bool>>,
        heard: [Closure<dyn FnMut()>; 2],
        safari: bool,
    }

    struct Player {
        video: HtmlVideoElement,
        /// where it was told to go
        asked: f64,
        /// whether something could be drawn of it yet, and how often that was tried
        awake: bool,
        tries: u32,
        /// called when there is something new to see
        call: js_sys::Function,
    }

    impl Player {
        fn go(&mut self, second: f64) {
            // it takes a while, and starts all over when it is asked again
            if self.asked != second && !self.video.seeking() && self.video.ready_state() > 0 {
                self.asked = second;
                self.video.set_current_time(second);
                // the new frame can come later than the news that it has arrived there
                let when = js_sys::Reflect::get(&self.video, &"requestVideoFrameCallback".into());
                if let Some(when) = when.ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok()) {
                    let _ = when.call1(&self.video, &self.call);
                }
            }
        }

        fn play(&self) {
            if self.video.paused()
                && let Ok(started) = self.video.play()
            {
                // it only fails when it is told to stop again right away
                wasm_bindgen_futures::spawn_local(async { drop(wasm_bindgen_futures::JsFuture::from(started).await) });
            }
        }

        fn pause(&self) {
            if !self.video.paused() {
                let _ = self.video.pause();
            }
        }

        fn off(&self, second: f64) -> f64 {
            (self.video.current_time() - second).abs()
        }

        fn ready(&self) -> bool {
            !self.video.seeking() && self.video.ready_state() >= 2
        }
    }

    impl Screen {
        pub fn new(ctx: &egui::Context, film: &Film) -> Option<Screen> {
            let page = web_sys::window()?.document()?;
            let url = platform::address(film.front(), film.input(), film.mime())?;
            let (fresh, broken) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(false)));
            let heard = |flag: &Rc<Cell<bool>>| {
                let (flag, ctx) = (flag.clone(), ctx.clone());
                Closure::<dyn FnMut()>::new(move || {
                    flag.set(true);
                    ctx.request_repaint();
                })
            };
            let heard = [heard(&fresh), heard(&broken)];
            let player = || {
                let video: HtmlVideoElement = page.create_element("video").ok()?.unchecked_into();
                video.set_muted(true);
                let _ = video.set_attribute("playsinline", "");
                video.set_preload("auto");
                for name in ["loadeddata", "seeked"] {
                    video.add_event_listener_with_callback(name, heard[0].as_ref().unchecked_ref()).ok()?;
                }
                video.set_onerror(Some(heard[1].as_ref().unchecked_ref()));
                // safari only plays videos that are on the page. this one is behind everything else
                let _ = video.set_attribute("style", "position: fixed; left: 0; top: 0; width: 2px; height: 2px; z-index: -1");
                page.body()?.append_child(&video).ok()?;
                video.set_src(&url);
                let call = heard[0].as_ref().unchecked_ref::<js_sys::Function>().clone();
                Some(Player { video, asked: 0.0, awake: false, tries: 0, call })
            };
            let players = [player()?, player()?];
            let canvas: HtmlCanvasElement = page.create_element("canvas").ok()?.unchecked_into();
            let how = js_sys::Object::new();
            js_sys::Reflect::set(&how, &"willReadFrequently".into(), &JsValue::TRUE).ok()?;
            let brush = canvas.get_context_with_context_options("2d", &how).ok()??.unchecked_into();
            let maker = js_sys::Reflect::get(&web_sys::window()?.navigator(), &"vendor".into()).ok()?;
            let safari = maker.as_string().is_some_and(|m| m.contains("Apple"));
            Some(Screen { players, url, canvas, brush, image: None, drawn: 0.0, fresh, broken, heard, safari })
        }

        /// nothing as long as there is no picture
        pub fn shape(&self) -> Option<f32> {
            let v = &self.players[0].video;
            let (w, h) = (v.video_width(), v.video_height());
            (!self.broken.get() && self.image.is_some() && w > 0 && h > 0).then_some(w as f32 / h as f32)
        }

        /// whether the video can be drawn already
        fn wake(&mut self, ctx: &egui::Context) -> bool {
            for p in self.players.iter_mut().filter(|p| !p.awake && p.ready()) {
                // safari has nothing to show of a video that never played, and stands still for a second when it is asked.
                // so there it plays for a moment first.
                if self.safari && p.video.current_time() == 0.0 {
                    p.play();
                } else {
                    self.brush.clear_rect(0.0, 0.0, 1.0, 1.0);
                    let _ = self.brush.draw_image_with_html_video_element_and_dw_and_dh(&p.video, 0.0, 0.0, 1.0, 1.0);
                    p.awake = self.brush.get_image_data(0.0, 0.0, 1.0, 1.0).is_ok_and(|d| d.data()[3] > 0);
                    if p.awake && self.safari {
                        p.pause();
                        p.asked = f64::NAN;
                    }
                }
                p.tries += 1;
                // it may not be allowed to play before somebody does something
                if p.tries < 100 {
                    ctx.request_repaint_after_secs(0.03);
                }
            }
            self.players[0].awake
        }

        pub fn follow(&mut self, ctx: &egui::Context, m: Moment, playing: bool, width: f32) {
            if self.broken.get() || !self.wake(ctx) {
                return;
            }
            let playing = playing && m.speed > 0.0;
            if playing {
                if self.players[0].video.paused() || self.players[0].off(m.at) > 0.15 {
                    if self.players[1].ready() && self.players[1].off(m.at) < 0.15 {
                        self.players.swap(0, 1);
                    } else {
                        self.players[0].go(m.at);
                    }
                }
                let v = &self.players[0].video;
                // sound and picture do not start at the same moment, so the picture hurries or waits a little
                let behind = m.at - v.current_time();
                let hurry = if behind.abs() > 0.015 { (behind * 3.0).clamp(-0.3, 0.3) } else { 0.0 };
                let rate = ((m.speed * (1.0 + hurry)).clamp(0.1, 10.0) * 20.0).round() / 20.0;
                if v.playback_rate() != rate {
                    v.set_playback_rate(rate);
                }
                self.players[0].play();
            } else {
                self.players[0].pause();
                // a little later, because the browser rounds
                self.players[0].go(m.at + 0.001);
            }
            let other = &mut self.players[1];
            if other.awake {
                other.pause();
                if let Some(then) = m.then.filter(|_| playing && m.left < 3.0) {
                    other.go(then + 0.001);
                }
            }
            // getting at the pixels is slow, so this takes no more than 30 or so a second
            let now = ctx.input(|i| i.time);
            let due = playing && !(0.0..0.025).contains(&(now - self.drawn));
            if !self.players[0].ready() || !(due || self.fresh.take()) {
                return;
            }
            self.drawn = now;
            let v = &self.players[0].video;
            let (w, h) = (v.video_width() as f32, v.video_height() as f32);
            let k = (width / w).min(1.0);
            let (w, h) = ((w * k).round().max(1.0), (h * k).round().max(1.0));
            if (self.canvas.width(), self.canvas.height()) != (w as u32, h as u32) {
                self.canvas.set_width(w as u32);
                self.canvas.set_height(h as u32);
            }
            let seen = self.brush.draw_image_with_html_video_element_and_dw_and_dh(v, 0.0, 0.0, w as f64, h as f64);
            let Some(data) = seen.ok().and_then(|()| self.brush.get_image_data(0.0, 0.0, w as f64, h as f64).ok()) else { return };
            let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data.data());
            match &mut self.image {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => self.image = Some(ctx.load_texture("picture", image, TextureOptions::LINEAR)),
            }
        }

        pub fn image(&self) -> Option<egui::TextureId> {
            self.image.as_ref().map(|t| t.id())
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            for p in &self.players {
                p.video.set_onerror(None);
                for name in ["loadeddata", "seeked"] {
                    let _ = p.video.remove_event_listener_with_callback(name, self.heard[0].as_ref().unchecked_ref());
                }
                p.pause();
                p.video.remove();
                let _ = p.video.remove_attribute("src");
                p.video.load();
            }
            let _ = web_sys::Url::revoke_object_url(&self.url);
        }
    }
}
