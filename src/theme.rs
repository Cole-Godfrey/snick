//! colours and fonts

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, epaint::Shadow};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub soft: Color32,
    pub faint: Color32,
    pub accent: Color32,
    /// on top of the accent colour
    pub on_accent: Color32,
    /// from low sounds to high ones
    pub wave: [Color32; 5],
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// rust and the green it leaves on copper
pub const DARK: Theme = Theme {
    dark: true,
    bg: hex(0x14110e),
    panel: hex(0x1b1713),
    raised: hex(0x29231d),
    hover: hex(0x362e26),
    line: hex(0x2f2821),
    text: hex(0xf1e8dc),
    soft: hex(0xb5a696),
    faint: hex(0x7d6f61),
    accent: hex(0xff7d47),
    on_accent: hex(0x1d0f07),
    wave: [hex(0xff4a2b), hex(0xff8038), hex(0xffb859), hex(0xffe6b3), hex(0x7be0d1)],
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: hex(0xfaf6ef),
    panel: hex(0xf1ebe0),
    raised: hex(0xe6ddce),
    hover: hex(0xdacfbd),
    line: hex(0xddd3c3),
    text: hex(0x2a221b),
    soft: hex(0x6b5d4f),
    faint: hex(0x9a8b7a),
    accent: hex(0xc9481c),
    on_accent: hex(0xfff6ef),
    wave: [hex(0xb5310f), hex(0xd55a1c), hex(0xdd8f26), hex(0x97984f), hex(0x1c8f83)],
};

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn filled(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("filled".into()))
}

pub fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::default();
    for (name, data) in [
        ("geist", &include_bytes!("../assets/geist.ttf")[..]),
        ("geist-bold", &include_bytes!("../assets/geist-bold.ttf")[..]),
        ("geist-mono", &include_bytes!("../assets/geist-mono.ttf")[..]),
        ("icons", &include_bytes!("../assets/icons.ttf")[..]),
        ("icons-fill", &include_bytes!("../assets/icons-fill.ttf")[..]),
    ] {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
    }
    // the built in fonts stay behind ours, for letters that geist does not have
    let plain = f.families[&FontFamily::Proportional].clone();
    let with = |first: &[&str]| first.iter().map(|s| s.to_string()).chain(plain.iter().cloned()).collect::<Vec<_>>();
    f.families.insert(FontFamily::Proportional, with(&["geist", "icons"]));
    f.families.insert(FontFamily::Monospace, with(&["geist-mono", "icons"]));
    f.families.insert(bold(), with(&["geist-bold", "icons"]));
    f.families.insert(FontFamily::Name("filled".into()), with(&["icons-fill", "geist-bold"]));
    f
}

impl Theme {
    pub fn apply(&self, ctx: &egui::Context) {
        let mut v = if self.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.override_text_color = Some(self.text);
        v.panel_fill = self.bg;
        v.window_fill = self.panel;
        v.window_stroke = Stroke::new(1.0, self.line);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(12);
        let dark = if self.dark { 110 } else { 40 };
        v.popup_shadow = Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(dark) };
        v.window_shadow = v.popup_shadow;
        v.extreme_bg_color = self.bg;
        v.selection.bg_fill = self.accent.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, self.text);
        v.hyperlink_color = self.accent;
        for (w, fill) in [
            (&mut v.widgets.noninteractive, self.panel),
            (&mut v.widgets.inactive, self.raised),
            (&mut v.widgets.hovered, self.hover),
            (&mut v.widgets.active, self.hover),
            (&mut v.widgets.open, self.hover),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, self.line);
            w.fg_stroke = Stroke::new(1.0, self.text);
            w.corner_radius = CornerRadius::same(7);
            w.expansion = 0.0;
        }
        let side = if self.dark { egui::Theme::Dark } else { egui::Theme::Light };
        ctx.set_theme(side);
        ctx.set_visuals_of(side, v);
        let bar = if self.dark { egui::SystemTheme::Dark } else { egui::SystemTheme::Light };
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(bar));
    }

    /// what a sound looks like: glowing when it is low, icy when it is high
    pub fn tint(&self, pow: &[f32; 3]) -> Color32 {
        // high sounds carry far less power than low ones for the same effect on the ear
        let [low, mid, high] = [pow[0], pow[1] * 1.6, pow[2] * 5.0];
        self.along((0.5 * mid + high) / (low + mid + high + 1e-12))
    }

    /// `x` goes from 0 to 1 through the colours of the waveform
    pub fn along(&self, x: f32) -> Color32 {
        ramp(&self.wave, x)
    }

    /// colours for the spectrum, from silent to loud
    pub fn heat(&self, v: f32) -> Color32 {
        let w = &self.wave;
        if self.dark {
            ramp(&[self.bg, self.bg.lerp_to_gamma(w[0], 0.3), w[0], w[2], hex(0xfff6e4)], v)
        } else {
            ramp(&[self.bg, self.bg.lerp_to_gamma(w[2], 0.35), w[2], w[0], hex(0x3d1006)], v)
        }
    }

    /// the colours of an omarchy desktop, when this is one
    #[cfg(not(target_arch = "wasm32"))]
    pub fn omarchy() -> Option<Theme> {
        let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
        // older versions keep it in the second place
        let read = |dir: &str| std::fs::read_to_string(home.join(dir).join("omarchy/current/theme/colors.toml")).ok();
        Self::from_toml(&read(".local/state").or_else(|| read(".config"))?)
    }

    #[cfg(target_arch = "wasm32")]
    pub fn omarchy() -> Option<Theme> {
        None
    }

    /// sends the new colours whenever the desktop changes its theme
    #[cfg(not(target_arch = "wasm32"))]
    pub fn follow(self, ctx: egui::Context) -> std::sync::mpsc::Receiver<Theme> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut last = self;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if let Some(t) = Theme::omarchy().filter(|t| *t != last) {
                    last = t;
                    if tx.send(t).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            }
        });
        rx
    }

    #[cfg(target_arch = "wasm32")]
    pub fn follow(self, _: egui::Context) -> std::sync::mpsc::Receiver<Theme> {
        std::sync::mpsc::channel().1
    }

    pub fn from_toml(text: &str) -> Option<Theme> {
        let get = |key: &str| {
            text.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_string())
            })
        };
        let color = |keys: &[&str]| keys.iter().find_map(|k| Color32::from_hex(&get(k)?).ok());
        let bg = color(&["background"])?;
        let text_color = color(&["bright_foreground", "foreground"])?;
        let dark = get("mode").map_or(luma(bg) < 0.5, |m| m != "light");
        let mix = |a: f32| bg.lerp_to_gamma(text_color, a);
        let accent = color(&["accent", "color4", "blue"]).unwrap_or(text_color);
        let red = color(&["red", "color1"]).unwrap_or(accent);
        let yellow = color(&["yellow", "color3"]).unwrap_or(accent);
        Some(Theme {
            dark,
            bg,
            panel: mix(0.03),
            raised: mix(0.09),
            hover: mix(0.15),
            line: mix(0.12),
            text: text_color,
            soft: mix(0.7),
            faint: mix(0.45),
            accent,
            on_accent: if luma(accent) > 0.5 { hex(0x101010) } else { hex(0xffffff) },
            wave: [
                red,
                red.lerp_to_gamma(yellow, 0.5),
                yellow,
                yellow.lerp_to_gamma(text_color, 0.6),
                color(&["cyan", "color6"]).unwrap_or(accent),
            ],
        })
    }
}

fn ramp(stops: &[Color32], x: f32) -> Color32 {
    let x = x.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (x as usize).min(stops.len() - 2);
    stops[i].lerp_to_gamma(stops[i + 1], x - i as f32)
}

fn luma(c: Color32) -> f32 {
    (0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32) / 255.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_omarchy_themes() {
        let t = Theme::from_toml(
            "mode = \"light\"\naccent = \"#1e66f5\"\nbackground = \"#eff1f5\"\nforeground = \"#4c4f69\"\nred = \"#d20f39\"\nyellow = \"#df8e1d\"\n",
        )
        .unwrap();
        assert!(!t.dark);
        assert_eq!(t.bg, hex(0xeff1f5));
        assert_eq!(t.wave[4], t.accent);
        // older themes only have numbered colours
        let t = Theme::from_toml("background = '#1a1b26'\nforeground = '#a9b1d6'\ncolor1 = '#f7768e'\n").unwrap();
        assert!(t.dark);
        assert_eq!(t.wave[0], hex(0xf7768e));
        assert_eq!(Theme::from_toml("nothing here"), None);
    }
}
