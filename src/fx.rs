//! Combo, particles, shockwaves, shake: everything that reacts.
use crate::gfx::{Sprite, kind};
use crate::text::Text;
use crate::{perf, words};

pub type Rgb = [f32; 3];
pub const CYAN: Rgb = [0.02, 0.75, 1.0];
pub const PINK: Rgb = [1.0, 0.04, 0.45];
pub const GOLD: Rgb = [1.0, 0.55, 0.05];
pub const VIOLET: Rgb = [0.45, 0.12, 1.0];
pub const RED: Rgb = [1.0, 0.05, 0.05];
pub const GREEN: Rgb = [0.05, 1.0, 0.35];

const COMBO_TIME: f32 = 3.0;
const MAX_PARTICLES: usize = 6000;
/// Typing words come at most this often.
const SHOUT_GAP: f32 = 0.16;
/// Sizes that large text is rasterized at. Anything between is scaled, so that a growing
/// counter does not fill the atlas.
const RASTER: [f32; 9] = [12.0, 16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0];

/// Height of the frame rate display, for a row of 20px.
pub const METER_HEIGHT: f32 = 38.0;

/// How a popup moves.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Style {
    Pop,
    Slam,
    Spin,
    Wave,
    Scatter,
}
const STYLES: [Style; 5] = [
    Style::Pop,
    Style::Slam,
    Style::Spin,
    Style::Wave,
    Style::Scatter,
];

struct Particle {
    pos: [f32; 2],
    vel: [f32; 2],
    color: Rgb,
    size: f32,
    age: f32,
    life: f32,
    gravity: f32,
}

struct Popup {
    text: String,
    pos: [f32; 2],
    color: Rgb,
    px: f32,
    age: f32,
    life: f32,
    style: Style,
    tilt: f32,
    rainbow: bool,
}

/// Fading highlight over a run of cells.
struct Streak {
    rect: [f32; 4],
    color: Rgb,
    age: f32,
}

struct Wave {
    pos: [f32; 2],
    age: f32,
    power: f32,
}

pub struct Fx {
    pub now: f32,
    pub intensity: f32,
    pub shake_on: bool,
    pub flash_on: bool,
    /// Size of one text row relative to 20px; keeps effects proportional to the font.
    pub scale: f32,
    pub combo: u32,
    combo_left: f32,
    pub energy: f32,
    particles: Vec<Particle>,
    popups: Vec<Popup>,
    streaks: Vec<Streak>,
    waves: Vec<Wave>,
    trauma: f32,
    pub aberration: f32,
    pub glitch: f32,
    pub flash: f32,
    last_flash: f32,
    punch: f32,
    pub words_on: bool,
    last_shout: f32,
    last_word: &'static str,
    seed: u32,
}

impl Fx {
    pub fn new(intensity: f32, shake_on: bool, flash_on: bool) -> Self {
        Self {
            now: 0.0,
            intensity,
            shake_on,
            flash_on,
            scale: 1.0,
            combo: 0,
            combo_left: 0.0,
            energy: 0.0,
            particles: vec![],
            popups: vec![],
            streaks: vec![],
            waves: vec![],
            trauma: 0.0,
            aberration: 0.0,
            glitch: 0.0,
            flash: 0.0,
            last_flash: -9.0,
            punch: 0.0,
            words_on: true,
            last_shout: -9.0,
            last_word: "",
            seed: 0x1234_5678,
        }
    }

    pub fn rnd(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed as f32 / u32::MAX as f32
    }

    pub fn busy(&self) -> bool {
        self.combo > 0
            || self.energy > 0.01
            || self.trauma > 0.0
            || !self.particles.is_empty()
            || !self.popups.is_empty()
            || !self.waves.is_empty()
            || !self.streaks.is_empty()
    }

    /// Energy the music and background should head for.
    pub fn target_energy(&self) -> f32 {
        1.0 - (-(self.combo as f32) / 70.0).exp()
    }

    /// Returns the rank reached, if this hit crossed a milestone.
    pub fn hit(&mut self) -> Option<u32> {
        self.combo += 1;
        self.combo_left = COMBO_TIME;
        self.punch = 1.0;
        let top = words::RANKS.len() as u32;
        let encore = self.combo > words::RANKS[top as usize - 1].0
            && self.combo.is_multiple_of(words::ENCORE);
        let rank = words::RANKS
            .iter()
            .position(|r| r.0 == self.combo)
            .map(|i| i as u32 + 1);
        rank.or(encore.then_some(top))
    }

    /// A random word, never the same one twice in a row.
    fn pick(&mut self, pool: &[&'static str]) -> &'static str {
        let fresh = pool.iter().filter(|w| **w != self.last_word).count().max(1);
        let n = ((self.rnd() * fresh as f32) as usize).min(fresh - 1);
        let word = pool
            .iter()
            .filter(|w| **w != self.last_word)
            .nth(n)
            .unwrap_or(&pool[0]);
        self.last_word = word;
        word
    }

    /// The cheer for a milestone.
    pub fn cheer(&mut self, rank: u32, pos: [f32; 2]) {
        let rank = (rank as usize).clamp(1, words::RANKS.len());
        let word = self.pick(words::RANKS[rank - 1].1);
        let style = STYLES[(self.rnd() * 4.99) as usize];
        let color = [GOLD, PINK, CYAN, GREEN][(self.rnd() * 3.99) as usize];
        let tilt = (self.rnd() - 0.5) * 0.16;
        self.push_popup(word, pos, color, 54.0, 1.3, style, tilt, rank >= 3);
    }

    /// A small word thrown from the key that was just typed. Not every key gets one.
    pub fn shout(&mut self, pool: &[&'static str], pos: [f32; 2], color: Rgb) {
        let chance = 0.30 + 0.35 * self.energy;
        if !self.words_on || self.now - self.last_shout < SHOUT_GAP || self.rnd() > chance {
            return;
        }
        self.last_shout = self.now;
        let word = self.pick(pool);
        let style = STYLES[(self.rnd() * 4.99) as usize];
        // Above the line, or below it where there is no room.
        let room = pos[1] > 75.0 * self.scale;
        let rise = (26.0 + 22.0 * self.rnd()) * self.scale;
        let at = [
            pos[0] + (self.rnd() - 0.3) * 70.0 * self.scale,
            if room {
                pos[1] - rise
            } else {
                pos[1] + rise + 20.0 * self.scale
            },
        ];
        let px = 15.0 + 6.0 * self.rnd() + 9.0 * self.energy;
        let color = if self.rnd() < 0.5 {
            color
        } else {
            [GOLD, PINK, CYAN, GREEN, VIOLET][(self.rnd() * 4.99) as usize]
        };
        let tilt = (self.rnd() - 0.5) * 0.5;
        let rainbow = self.energy > 0.7 && self.rnd() < 0.3;
        self.push_popup(word, at, color, px, 0.65, style, tilt, rainbow);
    }

    pub fn shake(&mut self, amount: f32) {
        self.trauma = (self.trauma + amount).min(1.0);
    }

    /// Full-screen flashes are limited to two a second, below photosensitivity thresholds.
    pub fn flash(&mut self, amount: f32) {
        if self.flash_on && self.now - self.last_flash > 0.5 {
            (self.flash, self.last_flash) = (amount, self.now);
        }
    }

    pub fn wave(&mut self, pos: [f32; 2], power: f32) {
        if self.intensity <= 0.0 {
            return;
        }
        if self.waves.len() >= 8 {
            self.waves.remove(0);
        }
        self.waves.push(Wave {
            pos,
            age: 0.0,
            power: power * self.intensity,
        });
    }

    pub fn popup(&mut self, text: &str, pos: [f32; 2], color: Rgb, px: f32) {
        self.push_popup(text, pos, color, px, 1.1, Style::Pop, 0.0, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_popup(
        &mut self,
        text: &str,
        pos: [f32; 2],
        color: Rgb,
        px: f32,
        life: f32,
        style: Style,
        tilt: f32,
        rainbow: bool,
    ) {
        if self.intensity > 0.0 {
            let px = (px * self.scale).min(180.0);
            self.popups.push(Popup {
                text: text.into(),
                pos,
                color,
                px,
                age: 0.0,
                life,
                style,
                tilt,
                rainbow,
            });
        }
    }

    pub fn streak(&mut self, rect: [f32; 4], color: Rgb) {
        if self.intensity > 0.0 {
            self.streaks.push(Streak {
                rect,
                color,
                age: 0.0,
            });
        }
    }

    /// `n` sparks in a cone around `angle`; `spread` of TAU covers every direction.
    pub fn burst(
        &mut self,
        pos: [f32; 2],
        n: usize,
        speed: f32,
        color: Rgb,
        angle: f32,
        spread: f32,
    ) {
        let n = (n as f32 * self.intensity) as usize;
        for _ in 0..n.min(MAX_PARTICLES - self.particles.len()) {
            let a = angle + (self.rnd() - 0.5) * spread;
            let v = speed * self.scale * (0.25 + self.rnd() * self.rnd() * 1.2);
            let hot = self.rnd() * 0.3;
            let (size, life) = (4.0 + 7.0 * self.rnd(), 0.25 + 0.65 * self.rnd());
            self.particles.push(Particle {
                pos,
                vel: [a.cos() * v, a.sin() * v],
                color: color.map(|c| c + (1.0 - c) * hot),
                size: size * self.scale,
                age: 0.0,
                life,
                gravity: 700.0 * self.scale,
            });
        }
    }

    /// Returns the length of a combo that just expired.
    pub fn update(&mut self, dt: f32) -> Option<u32> {
        self.now += dt;
        self.energy += (self.target_energy() - self.energy) * (1.0 - (-dt * 1.6).exp());
        for p in &mut self.particles {
            p.age += dt;
            let drag = (-2.2 * dt).exp();
            p.vel = [p.vel[0] * drag, p.vel[1] * drag + p.gravity * dt];
            p.pos = [p.pos[0] + p.vel[0] * dt, p.pos[1] + p.vel[1] * dt];
        }
        self.particles.retain(|p| p.age < p.life);
        self.popups.iter_mut().for_each(|p| p.age += dt);
        self.popups.retain(|p| p.age < p.life);
        self.streaks.iter_mut().for_each(|p| p.age += dt);
        self.streaks.retain(|p| p.age < 0.45);
        self.waves.iter_mut().for_each(|p| p.age += dt);
        self.waves.retain(|p| p.age < 1.6);
        self.trauma = (self.trauma - dt * 1.9).max(0.0);
        self.aberration *= (-dt * 6.0).exp();
        self.flash *= (-dt * 9.0).exp();
        self.punch *= (-dt * 11.0).exp();
        self.glitch = (self.glitch - dt * 2.5).max(0.0);
        if self.combo > 0 {
            self.combo_left -= dt;
            if self.combo_left <= 0.0 {
                return Some(std::mem::take(&mut self.combo));
            }
        }
        None
    }

    pub fn shake_offset(&self) -> [f32; 2] {
        if !self.shake_on {
            return [0.0; 2];
        }
        let a = self.trauma * self.trauma * 13.0 * self.scale * self.intensity;
        let t = self.now * 38.0;
        [
            a * (t.sin() + (t * 1.7 + 1.0).sin()) * 0.5,
            a * ((t * 1.3 + 2.0).sin() + (t * 2.1).sin()) * 0.5,
        ]
    }

    pub fn waves(&self) -> [[f32; 4]; 8] {
        let mut out = [[0.0; 4]; 8];
        for (o, w) in out.iter_mut().zip(&self.waves) {
            *o = [w.pos[0], w.pos[1], w.age, w.power];
        }
        out
    }

    /// Sparks and streaks. Drawn behind the text so that it stays readable.
    pub fn emit_back(&self, out: &mut Vec<Sprite>) {
        for s in &self.streaks {
            let k = 1.0 - s.age / 0.45;
            let [x, y, w, h] = s.rect;
            let lift = (1.0 - k) * 6.0 * self.scale;
            out.push(
                Sprite::new(
                    kind::BAR,
                    [x - 8.0, y - lift, w + 16.0, h],
                    rgba(s.color, k * k * 0.8),
                )
                .glow(0.6),
            );
        }
        for p in &self.particles {
            let k = 1.0 - p.age / p.life;
            let speed = p.vel[0].hypot(p.vel[1]);
            let len = p.size * (1.0 + speed / (260.0 * self.scale)).min(6.0);
            out.push(
                Sprite::centered(
                    kind::DOT,
                    p.pos,
                    [len, p.size * (0.4 + 0.6 * k)],
                    rgba(p.color, k),
                )
                .glow(2.2)
                .rot(p.vel[1].atan2(p.vel[0])),
            );
        }
    }

    /// Gets a word ready in the sizes it will appear in.
    pub fn warm(&self, text: &mut Text, word: &str) {
        let cheer = words::RANKS.iter().any(|r| r.1.contains(&word));
        for px in if cheer { [54.0; 2] } else { [15.5, 29.0] } {
            glyphs(text, word, (px * self.scale).min(180.0), |_, _, _| {});
        }
    }

    /// Popups and the combo counter, on top of everything.
    pub fn emit_front(
        &self,
        out: &mut Vec<Sprite>,
        text: &mut Text,
        width: f32,
        accent: Rgb,
        top: f32,
    ) {
        for p in &self.popups {
            p.emit(out, text, self.scale, width);
        }
        if self.combo >= 3 && self.intensity > 0.0 {
            let right = width - 24.0 * self.scale;
            let y = top + 44.0 * self.scale;
            let px = (26.0 + 16.0 * self.target_energy()) * self.scale;
            let color = rgba(accent, 0.85);
            label(
                out,
                text,
                &format!("{}", self.combo),
                px,
                1.0 + 0.25 * self.punch,
                [right, y],
                color,
                0.5 + self.punch,
            );
            let small = 10.0 * self.scale;
            label(
                out,
                text,
                "COMBO",
                small,
                1.0,
                [right, y + px * 0.75],
                color,
                0.2,
            );
            let w = 90.0 * self.scale * (self.combo_left / COMBO_TIME).clamp(0.0, 1.0);
            let bar = [right - w, y + px * 0.75 + small, w, 3.0 * self.scale];
            out.push(Sprite::new(kind::SOLID, bar, color).glow(1.0));
        }
    }
}

pub fn rgba(c: Rgb, a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], a]
}

fn hue(t: f32) -> Rgb {
    [0.0, 2.1, 4.2].map(|o| (0.5 + 0.5 * (t + o).cos()).powi(2))
}

/// Appends glyphs of `s` with their left edge at zero and vertical centre at zero.
/// Returns the width.
fn glyphs(text: &mut Text, s: &str, px: f32, mut each: impl FnMut(usize, [f32; 4], Sprite)) -> f32 {
    let raster = RASTER.into_iter().find(|r| *r >= px).unwrap_or(192.0);
    let k = px / raster;
    let line = text.line(s, raster);
    for (i, g) in line.glyphs.iter().enumerate() {
        let [x, y, w, h] = g.rect;
        let rect = [x * k, (y - raster * 0.625) * k, w * k, h * k];
        let mut s = Sprite::new(
            if g.color { kind::EMOJI } else { kind::GLYPH },
            rect,
            [1.0; 4],
        );
        s.b = g.uv;
        each(i, rect, s);
    }
    line.width * k
}

/// Right-aligned, vertically centred text.
#[allow(clippy::too_many_arguments)]
fn label(
    out: &mut Vec<Sprite>,
    text: &mut Text,
    s: &str,
    px: f32,
    scale: f32,
    [x, y]: [f32; 2],
    color: [f32; 4],
    glow: f32,
) {
    let start = out.len();
    let px = px * scale;
    let width = glyphs(text, s, px, |_, _, s| {
        out.push(Sprite { color, ..s }.glow(glow))
    });
    for s in &mut out[start..] {
        s.a[0] += x - width;
        s.a[1] += y;
    }
}

impl Popup {
    fn emit(&self, out: &mut Vec<Sprite>, text: &mut Text, unit: f32, screen: f32) {
        let (age, k) = (self.age, self.age / self.life);
        let settle = (-age * 9.0).exp();
        // Overshoot in, then drift up and fade.
        let zoom = match self.style {
            Style::Slam => 1.0 + 2.2 * (-age * 16.0).exp(),
            Style::Spin => 1.0 - 0.8 * (-age * 12.0).exp(),
            _ => 1.0 + 0.7 * (-age * 14.0).exp() - 0.25 * (-age * 7.0).exp(),
        };
        let turn = self.tilt
            + if self.style == Style::Spin {
                -2.4 * settle
            } else {
                0.0
            };
        let (sin, cos) = turn.sin_cos();
        let alpha = (1.0 - k * k).max(0.0);

        let start = out.len();
        let width = glyphs(text, &self.text, self.px, |_, _, s| out.push(s)) * zoom;
        let margin = 12.0 + width / 2.0;
        let mid = [
            self.pos[0].min(screen - margin).max(margin),
            (self.pos[1] - self.px * 0.85 * k).max(self.px),
        ];
        for (i, s) in out[start..].iter_mut().enumerate() {
            let [x, y, w, h] = s.a.map(|v| v * zoom);
            let mut at = [x + w / 2.0 - width / 2.0, y + h / 2.0];
            let mut rot = turn;
            match self.style {
                Style::Wave => at[1] += (age * 13.0 - i as f32 * 0.8).sin() * self.px * 0.16,
                Style::Scatter => {
                    let away = ((k - 0.5).max(0.0) * 2.0).powi(2);
                    let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                    at[0] *= 1.0 + 1.2 * away;
                    at[1] += side * away * 40.0 * unit;
                    rot += side * away * 2.5;
                }
                _ => {}
            }
            let centre = [
                mid[0] + at[0] * cos - at[1] * sin,
                mid[1] + at[0] * sin + at[1] * cos,
            ];
            s.a = [centre[0] - w / 2.0, centre[1] - h / 2.0, w, h];
            let color = if self.rainbow {
                hue(age * 9.0 - i as f32 * 0.7)
            } else {
                self.color
            };
            s.color = rgba(color, alpha);
            *s = s.glow(0.9).rot(rot);
        }
    }
}

/// The frame rate with a bar per recent frame, in the top right corner.
pub fn frame_rate(out: &mut Vec<Sprite>, text: &mut Text, m: &perf::Meter, width: f32, scale: f32) {
    let (w, pad) = (190.0 * scale, 4.0 * scale);
    let h = METER_HEIGHT * scale - pad;
    let x = width - w - pad;
    out.push(Sprite::new(
        kind::SOLID,
        [x, pad, w, h],
        [0.0, 0.0, 0.0, 0.85],
    ));
    let color = |ms: f32| match ms {
        ..18.5 => GREEN,
        ..34.5 => GOLD,
        _ => RED,
    };
    let step = (w - 2.0 * pad) / perf::HISTORY as f32;
    for (i, ms) in m.history.iter().enumerate() {
        let bar = (ms / 50.0).min(1.0) * 14.0 * scale;
        let at = [
            x + pad + i as f32 * step,
            pad + h - 2.0 * scale - bar,
            step * 0.8,
            bar,
        ];
        out.push(Sprite::new(kind::SOLID, at, rgba(color(*ms), 0.9)));
    }
    let slowest = m.history.iter().copied().fold(0.0, f32::max);
    label(
        out,
        text,
        &m.label,
        12.0 * scale,
        1.0,
        [x + w - pad, pad + 9.0 * scale],
        rgba(color(slowest), 1.0),
        0.0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combo_ranks_up_then_expires() {
        let mut fx = Fx::new(1.0, true, true);
        let ranks: Vec<u32> = (0..50).filter_map(|_| fx.hit()).collect();
        assert_eq!(ranks, [1, 2]);
        assert_eq!(fx.update(COMBO_TIME * 0.9), None);
        assert_eq!(fx.update(COMBO_TIME * 0.2), Some(50));
        assert_eq!(fx.combo, 0);
        fx.combo = 1499;
        assert_eq!(fx.hit(), Some(7));
    }

    #[test]
    fn words_vary_without_repeating() {
        let mut fx = Fx::new(1.0, true, true);
        let pool = words::for_text("a", 0.0);
        let picked: Vec<_> = (0..200).map(|_| fx.pick(pool)).collect();
        assert!(picked.windows(2).all(|w| w[0] != w[1]));
        assert!(pool.iter().all(|w| picked.contains(w)));
        assert_eq!(fx.pick(&["only"]), "only");
        assert_eq!(fx.pick(&["only"]), "only");
    }

    #[test]
    fn particles_are_bounded_and_flashes_limited() {
        let mut fx = Fx::new(2.0, true, true);
        (0..100).for_each(|_| fx.burst([0.0; 2], 500, 100.0, RED, 0.0, 6.0));
        assert_eq!(fx.particles.len(), MAX_PARTICLES);
        fx.flash(1.0);
        fx.update(0.2);
        let before = fx.flash;
        fx.flash(1.0);
        assert_eq!(fx.flash, before);
    }
}
