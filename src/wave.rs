//! drawing sound

use crate::{theme::Theme, track::Track, widgets::font};
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, TextureHandle, pos2, vec2};
use std::{collections::HashMap, hash::Hash, ops::Range, sync::Arc};

/// empty space kept at both ends, so the first and last moments are easy to grab
const PAD: f64 = 14.0;

/// which part of the track is on screen
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    /// the sample at the left edge
    pub start: f64,
    /// samples per point of width
    pub scale: f64,
}

impl View {
    pub fn fit(range: Range<usize>, width: f32) -> View {
        let scale = (range.len().max(1) as f64 / (width as f64 - 2.0 * PAD).max(1.0)).max(1e-3);
        View { start: range.start as f64 - PAD * scale, scale }
    }

    pub fn x(&self, r: Rect, sample: f64) -> f32 {
        r.left() + ((sample - self.start) / self.scale) as f32
    }

    pub fn sample(&self, r: Rect, x: f32) -> f64 {
        self.start + (x - r.left()) as f64 * self.scale
    }

    /// how many samples fit on screen
    pub fn span(&self, width: f32) -> f64 {
        width as f64 * self.scale
    }

    pub fn zoom(&mut self, by: f64, around: f32) {
        let keep = self.start + around as f64 * self.scale;
        self.scale *= by;
        self.start = keep - around as f64 * self.scale;
    }

    pub fn keep_inside(&mut self, len: usize, width: f32) {
        let whole = View::fit(0..len, width).scale;
        if self.scale > whole || !self.scale.is_finite() {
            *self = View::fit(0..len, width);
        }
        self.scale = self.scale.max(0.02_f64.min(whole));
        let pad = PAD * self.scale;
        self.start = self.start.clamp(-pad, (len as f64 + pad - self.span(width)).max(-pad));
    }

    pub fn mix(a: &View, b: &View, t: f64) -> View {
        let scale = (a.scale.ln() + (b.scale.ln() - a.scale.ln()) * t).exp();
        // moving in step with the zoom keeps the target still while it grows
        let k = if (a.scale - b.scale).abs() < 1e-9 { t } else { (a.scale - scale) / (a.scale - b.scale) };
        View { start: a.start + (b.start - a.start) * k, scale }
    }
}

/// shapes from the last frame, used again while nothing changes
#[derive(Default)]
pub struct Cache {
    key: u64,
    shapes: Vec<Shape>,
}

pub struct Look<'a> {
    pub theme: &'a Theme,
    /// changes whenever the track does
    pub version: u64,
    pub sel: Option<Range<usize>>,
    pub tall: f32,
}

/// one lane per channel
pub fn lanes(rect: Rect, channels: usize) -> Vec<Rect> {
    let h = rect.height() / channels as f32;
    (0..channels).map(|c| Rect::from_min_size(rect.min + vec2(0.0, h * c as f32), vec2(rect.width(), h))).collect()
}

pub fn paint(p: &Painter, rect: Rect, t: &Track, v: &View, look: &Look, cache: &mut Cache) {
    let key = egui::util::hash((
        look.version,
        (v.start.to_bits(), v.scale.to_bits(), look.tall.to_bits(), p.pixels_per_point().to_bits()),
        [rect.left(), rect.top(), rect.right(), rect.bottom()].map(f32::to_bits),
        look.sel.clone(),
        (look.theme.bg, look.theme.wave),
    ));
    if cache.key != key {
        cache.key = key;
        cache.shapes.clear();
        for (c, lane) in lanes(rect, t.channels).into_iter().enumerate() {
            channel(p, lane, t, c, v, look, &mut cache.shapes);
        }
    }
    p.extend(cache.shapes.iter().cloned());
}

fn channel(p: &Painter, r: Rect, t: &Track, ch: usize, v: &View, look: &Look, out: &mut Vec<Shape>) {
    let half = r.height() * 0.46 * look.tall;
    let mid = r.center().y;
    let clip = |y: f32| y.clamp(r.top() + 1.0, r.bottom() - 1.0);
    let fade = |at: f64, c: Color32| match &look.sel {
        Some(s) if at < s.start as f64 || at >= s.end as f64 => look.theme.bg.lerp_to_gamma(c, 0.4),
        _ => c,
    };
    // columns sit at fixed places in the sound, so scrolling does not make them flicker
    let step = v.scale / p.pixels_per_point() as f64;
    let first = (v.start.max(0.0) / step).floor() as i64;
    let last = ((v.start + v.span(r.width())).min(t.len() as f64) / step).ceil() as i64;

    if step < 1.5 {
        // close enough to see single samples
        let (a, b) = ((v.start.max(0.0) as usize).saturating_sub(1), ((v.start + v.span(r.width())) as usize + 2).min(t.len()));
        if a >= b {
            return;
        }
        let mut x = vec![0.0; b - a];
        t.read(ch, a, &mut x);
        let points: Vec<Pos2> = x.iter().enumerate().map(|(i, s)| pos2(v.x(r, (a + i) as f64), clip(mid - s * half))).collect();
        let color = look.theme.tint(&t.overview(ch, a..b).pow);
        for (i, part) in points.windows(65.min(points.len())).step_by(64.min(points.len())).enumerate() {
            out.push(Shape::line(part.to_vec(), Stroke::new(1.6, fade((a + i * 64 + 32) as f64, color))));
        }
        let rest = points.len().saturating_sub(1) / 64 * 64;
        out.push(Shape::line(points[rest..].to_vec(), Stroke::new(1.6, fade((a + rest) as f64, color))));
        if v.scale < 0.18 {
            for (i, p) in points.iter().enumerate() {
                out.push(Shape::circle_filled(*p, 2.6, fade((a + i) as f64, color)));
            }
        }
        return;
    }

    // the body is averaged over a moment, so that single swings of a low sound do not show up as stripes
    let moment = (t.rate as f64 * 0.024).max(step);
    // from close by there is no body, only the line itself
    let far = ((step - 24.0) / 100.0).clamp(0.0, 1.0) as f32;
    let mut m = Mesh::default();
    let thin = 0.5 / p.pixels_per_point();
    for k in first..last {
        let (from, to) = ((k as f64 * step).round() as usize, ((k + 1) as f64 * step).round() as usize);
        let at = (k as f64 + 0.5) * step;
        let b = t.overview(ch, from..to.max(from + 1));
        let near = t.overview(ch, (at - moment / 2.0).max(0.0) as usize..((at + moment / 2.0) as usize).min(t.len()));
        let x = v.x(r, at);
        let full = fade(at, look.theme.tint(&near.pow));
        let pale = look.theme.bg.lerp_to_gamma(full, 1.0 - 0.52 * far);
        let body = (near.rms() * far * half).min((b.hi.max(-b.lo) * half).max(0.0)).max(thin);
        let i = m.vertices.len() as u32;
        for (y, c) in
            [(mid - (b.hi * half).max(thin), pale), (mid - (b.lo * half).min(-thin), pale), (mid - body, full), (mid + body, full)]
        {
            m.colored_vertex(pos2(x, clip(y)), c);
        }
        if k > first {
            for (a, b) in [(0, 1), (2, 3)] {
                m.add_triangle(i - 4 + a, i - 4 + b, i + a);
                m.add_triangle(i - 4 + b, i + a, i + b);
            }
        }
    }
    out.push(Shape::Mesh(Arc::new(m)));
}

const STEPS: [f64; 22] = [
    0.0001, 0.0002, 0.0005, 0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 300.0, 900.0,
    3600.0,
];

pub fn ruler(p: &Painter, rect: Rect, below: Rect, t: &Track, v: &View, theme: &Theme) {
    let rate = t.rate as f64;
    let step = STEPS.into_iter().find(|s| s * rate / v.scale > 76.0).unwrap_or(3600.0);
    let digits = if step >= 1.0 { 0 } else { (-step.log10()).ceil() as usize };
    let mut k = (v.start.max(0.0) / rate / step).floor() as i64;
    loop {
        let s = k as f64 * step;
        let x = v.x(rect, s * rate);
        if x > rect.right() || s * rate > t.len() as f64 {
            break;
        }
        if x >= rect.left() - 60.0 {
            p.line_segment([pos2(x, below.top()), pos2(x, below.bottom())], Stroke::new(1.0, theme.line.gamma_multiply(0.7)));
            p.line_segment([pos2(x, rect.bottom() - 6.0), pos2(x, rect.bottom())], Stroke::new(1.0, theme.faint));
            let text = p.layout_no_wrap(crate::widgets::clock(s, digits), font(11.0), theme.faint);
            if x + 5.0 + text.size().x < rect.right() {
                p.galley(pos2(x + 5.0, rect.center().y - text.size().y / 2.0), text, theme.faint);
            }
        }
        k += 1;
    }
}

const ROWS: usize = 256;
const FFT: usize = 2048;

/// the spectrum over time. slices are worked out a few at a time and kept.
#[derive(Default)]
pub struct Spectrum {
    key: u64,
    slices: HashMap<i64, Vec<Color32>>,
    fft: Option<Arc<dyn rustfft::Fft<f32>>>,
    tex: Option<TextureHandle>,
    shown: u64,
}

impl Spectrum {
    pub fn paint(&mut self, p: &Painter, rect: Rect, t: &Track, v: &View, look: &Look) {
        // each slice is two points wide
        let step = v.scale * 2.0;
        let key = egui::util::hash((look.version, step.to_bits(), look.theme.bg, look.theme.wave));
        if key != self.key {
            self.key = key;
            self.slices.clear();
        }
        let first = (v.start.max(0.0) / step).floor() as i64;
        let last = ((v.start + v.span(rect.width())).min(t.len() as f64) / step).ceil() as i64;
        if last <= first {
            return;
        }
        let since = web_time::Instant::now();
        let mut missing = false;
        let mut added = false;
        // every eighth first, so that there is a rough picture right away
        'all: for gap in [8, 4, 2, 1] {
            for k in (first..last).filter(|k| k.rem_euclid(gap) == 0) {
                if self.slices.contains_key(&k) {
                    continue;
                }
                if since.elapsed().as_millis() > 9 {
                    missing = true;
                    break 'all;
                }
                let s = self.slice(t, ((k as f64 + 0.5) * step) as isize, look.theme);
                self.slices.insert(k, s);
                added = true;
            }
        }
        let shown = egui::util::hash((key, first, last));
        if added || self.shown != shown {
            self.shown = shown;
            let w = (last - first) as usize;
            let mut img = egui::ColorImage::filled([w, ROWS], look.theme.bg);
            for x in 0..w {
                let k = first + x as i64;
                let s = [0, 1, 2, 4].iter().find_map(|g| self.slices.get(&if *g == 0 { k } else { k.div_euclid(g * 2) * g * 2 }));
                if let Some(s) = s {
                    for (y, c) in s.iter().enumerate() {
                        img[(x, y)] = *c;
                    }
                }
            }
            let o = egui::TextureOptions::LINEAR;
            match &mut self.tex {
                Some(t) => t.set(img, o),
                None => self.tex = Some(p.ctx().load_texture("spectrum", img, o)),
            }
        }
        if let Some(tex) = &self.tex {
            let area =
                Rect::from_min_max(pos2(v.x(rect, first as f64 * step), rect.top()), pos2(v.x(rect, last as f64 * step), rect.bottom()));
            p.image(tex.id(), area, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        if let Some(s) = &look.sel {
            let dim = look.theme.bg.gamma_multiply(0.55);
            let (a, b) = (v.x(rect, s.start as f64), v.x(rect, s.end as f64));
            p.rect_filled(Rect::from_min_max(rect.min, pos2(a.max(rect.left()), rect.bottom())), 0.0, dim);
            p.rect_filled(Rect::from_min_max(pos2(b.min(rect.right()), rect.top()), rect.max), 0.0, dim);
        }
        for hz in [200.0, 1000.0, 3000.0, 8000.0, 15000.0] {
            if hz < top_hz(t) * 0.95 {
                let y = rect.bottom() - rect.height() * (mel(hz) / mel(top_hz(t)));
                let label = if hz < 1000.0 { format!("{hz}") } else { format!("{}k", hz / 1000.0) };
                let g = p.layout_no_wrap(label, font(10.5), look.theme.text);
                let at = Rect::from_center_size(pos2(rect.right() - 24.0, y), g.size() + vec2(10.0, 4.0));
                p.rect_filled(at, 6.0, look.theme.bg.gamma_multiply(0.75));
                p.galley(at.min + vec2(5.0, 2.0), g, look.theme.text);
            }
        }
        if missing {
            p.ctx().request_repaint();
        }
    }

    fn slice(&mut self, t: &Track, at: isize, theme: &Theme) -> Vec<Color32> {
        let fft = self.fft.get_or_insert_with(|| rustfft::FftPlanner::new().plan_fft_forward(FFT)).clone();
        let from = at - FFT as isize / 2;
        let skip = (-from).max(0) as usize;
        let mut x = vec![0.0; FFT];
        let mut sum = vec![rustfft::num_complex::Complex32::default(); FFT];
        for c in 0..t.channels {
            x.fill(0.0);
            if skip < FFT {
                t.read(c, (from + skip as isize) as usize, &mut x[skip..]);
            }
            for (s, x) in sum.iter_mut().zip(&x) {
                s.re += x / t.channels as f32;
            }
        }
        for (i, s) in sum.iter_mut().enumerate() {
            s.re *= 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT as f32).cos();
        }
        fft.process(&mut sum);
        let bin = |hz: f32| (hz / t.rate as f32 * FFT as f32).min(FFT as f32 / 2.0 - 1.0);
        let top = mel(top_hz(t));
        (0..ROWS)
            .map(|y| {
                let (a, b) = (unmel(top * (ROWS - y - 1) as f32 / ROWS as f32), unmel(top * (ROWS - y) as f32 / ROWS as f32));
                let (a, b) = (bin(a), bin(b));
                let e = sum[a as usize..=(b as usize).max(a as usize)].iter().map(|s| s.norm_sqr()).fold(0.0, f32::max);
                // high sounds are weaker, so they are lifted a little to be seen
                let db = 10.0 * (e / (FFT * FFT / 16) as f32).max(1e-12).log10() + 6.0 * (a + b) / FFT as f32;
                theme.heat((db + 86.0) / 78.0)
            })
            .collect()
    }
}

fn top_hz(t: &Track) -> f32 {
    (t.rate as f32 / 2.0).min(20_000.0)
}

fn mel(hz: f32) -> f32 {
    (1.0 + hz / 700.0).ln()
}

fn unmel(m: f32) -> f32 {
    (m.exp() - 1.0) * 700.0
}

/// hash key for a range, which has no order of its own
pub fn key(r: &Option<Range<usize>>) -> impl Hash {
    r.as_ref().map(|r| (r.start, r.end))
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = Rect { min: pos2(10.0, 0.0), max: pos2(1010.0, 100.0) };

    #[test]
    fn zooming_keeps_the_spot_under_the_pointer() {
        let mut v = View::fit(0..1_000_000, R.width());
        let at = v.sample(R, 410.0);
        for by in [0.5, 0.1, 3.0] {
            v.zoom(by, 400.0);
            assert!((v.sample(R, 410.0) - at).abs() < 0.01);
        }
    }

    #[test]
    fn the_view_never_leaves_the_sound() {
        let len = 100_000;
        let mut v = View { start: -5e6, scale: 10.0 };
        v.keep_inside(len, R.width());
        assert!(v.start > -200.0 && v.start <= 0.0);
        v.start = 9e9;
        v.keep_inside(len, R.width());
        assert!(v.sample(R, R.right()) < len as f64 + 200.0);
        v.scale = 1e9;
        v.keep_inside(len, R.width());
        assert_eq!(v, View::fit(0..len, R.width()));
    }

    #[test]
    fn flights_end_where_they_should() {
        let (a, b) = (View { start: 0.0, scale: 500.0 }, View { start: 90_000.0, scale: 5.0 });
        assert!((View::mix(&a, &b, 1.0).start - b.start).abs() < 1e-6);
        assert!((View::mix(&a, &b, 0.0).start - a.start).abs() < 1e-6);
        assert!((View::mix(&a, &b, 1.0).scale - 5.0).abs() < 1e-9);
    }
}
