//! Glue between nvim, the effects, the audio and the renderer. Knows nothing about windows.
use crate::{
    audio::{Audio, Cmd},
    config::Config,
    fx::{self, Fx, Rgb, rgba},
    gfx::{Globals, NO_CLIP, Sprite, kind},
    nvim::Nvim,
    perf::Meter,
    text::Text,
    ui::{Cell, CursorShape, EMPTY, Grid, LOST_ROWS, Op, SPACE, Ui, UiEvent},
    words,
};
use rmpv::Value;
use std::{
    f32::consts::{FRAC_PI_2, PI, TAU},
    sync::LazyLock,
};

const THEMES: [&str; 3] = ["synthwave", "nebula", "tunnel"];
const BOOT: f32 = 0.7;
/// Scrolling glides only after this many seconds without any.
const GLIDE_PAUSE: f32 = 0.15;

static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = i as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
});

/// What the last key press was, until nvim's reply shows where it landed.
#[derive(Clone, Copy, PartialEq)]
enum Typed {
    None,
    Char,
    Erase,
    Enter,
}

/// A region easing into place after it scrolled.
struct Glide {
    top: usize,
    bot: usize,
    left: usize,
    right: usize,
    offset: f32,
    /// Rows that just left the region, to fill the gap the offset opens.
    lost: Vec<Cell>,
}

/// A horizontal run of cells to draw.
struct Strip<'a> {
    cells: &'a [Cell],
    /// Grid position of the first cell. Rows that have left the grid have none.
    at: Option<(usize, usize)>,
    pos: [f32; 2],
    clip: [f32; 4],
}

fn strips<'a>(grid: &'a Grid, glides: &'a [Glide], pad: f32, [cw, ch]: [f32; 2]) -> Vec<Strip<'a>> {
    let mut out = Vec::with_capacity(grid.h + 8);
    let pos = |r: f32, c: usize| [pad + c as f32 * cw, pad + r * ch];
    let clip = |g: &Glide| {
        let ([x0, y0], [x1, y1]) = (pos(g.top as f32, g.left), pos(g.bot as f32, g.right));
        [x0, y0, x1, y1]
    };
    for g in glides {
        let w = g.right.min(grid.w).saturating_sub(g.left).max(1);
        let n = g.lost.len() / w;
        let first = if g.offset > 0.0 {
            g.top as f32 - n as f32
        } else {
            g.bot as f32
        };
        for (i, cells) in g.lost.chunks_exact(w).enumerate() {
            let [x, y] = pos(first + i as f32, g.left);
            out.push(Strip {
                cells,
                at: None,
                pos: [x, y + g.offset],
                clip: clip(g),
            });
        }
    }
    for r in 0..grid.h {
        let row = &grid.cells[r * grid.w..(r + 1) * grid.w];
        let find = |c: usize| {
            glides
                .iter()
                .position(|g| (g.top..g.bot).contains(&r) && (g.left..g.right).contains(&c))
        };
        let mut c = 0;
        while c < grid.w {
            let (start, glide) = (c, find(c));
            c = if glides.is_empty() {
                grid.w
            } else {
                (c + 1..grid.w)
                    .find(|c| find(*c) != glide)
                    .unwrap_or(grid.w)
            };
            let [x, y] = pos(r as f32, start);
            let glide = glide.map(|i| &glides[i]);
            out.push(Strip {
                cells: &row[start..c],
                at: Some((r, start)),
                pos: [x, y + glide.map_or(0.0, |g| g.offset)],
                clip: glide.map_or(NO_CLIP, clip),
            });
        }
    }
    out
}

pub struct Core {
    pub nvim: Nvim,
    pub ui: Ui,
    pub text: Text,
    fx: Fx,
    audio: Option<Audio>,
    cfg: Config,
    theme: usize,
    dpi: f32,
    mode: String,
    typed: Typed,
    last_cursor: (usize, usize),
    /// Last cursor position in the text, ignoring trips to the command line.
    anchor: (usize, usize),
    /// nvim announces its built-in `guifont` at startup; that is not the user's choice.
    default_font: Option<String>,
    last_mode: String,
    last_input: f32,
    last_key_sound: f32,
    corners: [[f32; 2]; 4],
    glides: Vec<Glide>,
    /// When something last scrolled, and whether that started a glide.
    last_scroll: (f32, bool),
    accent: Rgb,
    pub preedit: String,
    pub title: Option<String>,
    pub size: [f32; 2],
    pub grid: (usize, usize),
    /// The frame built last.
    pub sprites: Vec<Sprite>,
    meter: Meter,
    /// Words whose glyphs are still to be rasterized, one per frame.
    unseen: Vec<&'static str>,
}

fn linear(c: u32) -> Rgb {
    [16, 8, 0].map(|s| LINEAR[(c >> s & 255) as usize])
}

/// Pulls dull syntax colours towards neon so sparks read as light.
fn neon(c: Rgb) -> Rgb {
    let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    if hi - lo < 0.08 * hi + 0.001 {
        [0.5, 0.75, 1.0]
    } else {
        c.map(|v| (v - lo * 0.8) / (hi - lo * 0.8))
    }
}

/// Parses `guifont`, e.g. `JetBrains Mono:h14,Other:h12`.
fn guifont(s: &str) -> (String, Option<f32>) {
    let mut parts = s.split(',').next().unwrap_or("").split(':');
    let name = parts.next().unwrap_or("").replace('_', " ");
    (
        name,
        parts
            .filter_map(|p| p.strip_prefix('h')?.parse().ok())
            .next(),
    )
}

/// How a fresh character moves into place: stretch, offset in rows, rotation. The time it was
/// typed picks one of the motions; `heat` falls from 1 to 0, where every motion is at rest.
fn landing(born: f32, heat: f32) -> ([f32; 2], [f32; 2], f32) {
    if heat <= 0.0 {
        return ([1.0; 2], [0.0; 2], 0.0);
    }
    let h = heat;
    let pick = born.to_bits().wrapping_mul(0x9e37_79b9) >> 16;
    let side = if pick & 8 == 0 { 1.0 } else { -1.0 };
    match pick % 7 {
        0 | 1 => ([1.0 + 0.9 * h; 2], [0.0; 2], 0.0), // swell
        2 => ([1.0 + 0.3 * h; 2], [0.0, -1.3 * h], 0.25 * side * h), // drop in
        3 => ([1.0 + 0.2 * h; 2], [0.0, 1.1 * h], 0.0), // rise
        4 => ([1.0 + 0.6 * h; 2], [0.0; 2], 2.6 * side * h), // spin
        5 => ([1.0 + 1.6 * h, 1.0 - 0.45 * h.min(1.0)], [0.0; 2], 0.0), // splat
        _ => (
            [1.0 + 0.4 * h, 1.0 + 1.3 * h],
            [0.5 * side * h, -0.3 * h],
            0.3 * side * h,
        ), // whip
    }
}

impl Core {
    pub fn new(cfg: Config, nvim: Nvim, audio: Option<Audio>, size: [u32; 2], dpi: f32) -> Self {
        let mut c = Self {
            nvim,
            ui: Ui::new(),
            text: Text::new(&cfg.font, cfg.font_size * dpi * 4.0 / 3.0),
            fx: Fx::new(cfg.intensity, cfg.shake, cfg.flash),
            audio,
            theme: THEMES.iter().position(|t| *t == cfg.theme).unwrap_or(0),
            cfg,
            dpi,
            mode: "normal".into(),
            typed: Typed::None,
            last_cursor: (0, 0),
            anchor: (0, 0),
            default_font: None,
            last_mode: String::new(),
            last_input: 0.0,
            last_key_sound: 0.0,
            corners: [[0.0; 2]; 4],
            glides: vec![],
            last_scroll: (-1.0, false),
            accent: fx::CYAN,
            preedit: String::new(),
            title: None,
            size: size.map(|v| v as f32),
            grid: (0, 0),
            sprites: vec![],
            meter: Meter::default(),
            unseen: words::all().collect(),
        };
        c.fx.words_on = c.cfg.words;
        c.fx.scale = c.text.cell[1] / 20.0;
        c.grid = c.grid_size();
        c.nvim.attach(c.grid.0, c.grid.1);
        c.sound(Cmd::Startup);
        c.fx.glitch = 0.8;
        c.fx.wave(c.size.map(|v| v / 2.0), 1.4);
        c
    }

    fn pad(&self) -> f32 {
        (8.0 * self.dpi).round()
    }
    fn grid_size(&self) -> (usize, usize) {
        let f = |s: f32, c: f32| (((s - 2.0 * self.pad()) / c) as usize).max(1);
        (
            f(self.size[0], self.text.cell[0]).max(12),
            f(self.size[1], self.text.cell[1]).max(2),
        )
    }
    fn relayout(&mut self) {
        self.fx.scale = self.text.cell[1] / 20.0;
        let g = self.grid_size();
        if g != self.grid {
            self.grid = g;
            self.nvim
                .call("nvim_ui_try_resize", vec![g.0.into(), g.1.into()]);
        }
    }
    pub fn resize(&mut self, size: [u32; 2]) {
        self.size = size.map(|v| v as f32);
        self.relayout();
    }
    pub fn set_dpi(&mut self, dpi: f32) {
        self.dpi = dpi;
        self.set_font("", None);
    }
    pub fn zoom(&mut self, delta: f32) {
        let size = if delta == 0.0 {
            Config::default().font_size
        } else {
            self.cfg.font_size + delta
        };
        self.set_font("", Some(size));
    }
    fn set_font(&mut self, family: &str, size: Option<f32>) {
        self.cfg.font_size = size.unwrap_or(self.cfg.font_size).clamp(4.0, 72.0);
        self.text
            .set_font(family, self.cfg.font_size * self.dpi * 4.0 / 3.0);
        self.relayout();
    }

    fn sound(&self, c: Cmd) {
        if let Some(a) = &self.audio {
            a.send(c);
        }
    }
    fn cell_pos(&self, row: usize, col: usize) -> [f32; 2] {
        let p = self.pad();
        [
            p + col as f32 * self.text.cell[0],
            p + row as f32 * self.text.cell[1],
        ]
    }
    fn cell_mid(&self, row: usize, col: usize) -> [f32; 2] {
        let [x, y] = self.cell_pos(row, col);
        [x + self.text.cell[0] / 2.0, y + self.text.cell[1] / 2.0]
    }
    pub fn cell_at(&self, x: f32, y: f32) -> (usize, usize) {
        let f = |v: f32, c: f32, n: usize| (((v - self.pad()) / c).max(0.0) as usize).min(n - 1);
        (
            f(y, self.text.cell[1], self.grid.1),
            f(x, self.text.cell[0], self.grid.0),
        )
    }
    pub fn cursor_px(&self) -> [f32; 2] {
        let (r, c) = self.ui.front.cursor;
        self.cell_pos(r, c)
    }
    pub fn cell_px(&self) -> [f32; 2] {
        self.text.cell
    }

    /// Whether to fall back to `idle_fps`, if the user asked for that.
    pub fn idle(&self) -> bool {
        self.cfg.idle_fps > 0.0
            && !self.fx.busy()
            && self.fx.now - self.last_input > 2.0
            && self.fx.now > BOOT + 1.0
    }
    pub fn idle_fps(&self) -> f32 {
        self.cfg.idle_fps.clamp(1.0, 240.0)
    }

    pub fn wheel(&mut self, dir: &str, (row, col): (usize, usize)) {
        self.nvim.call(
            "nvim_input_mouse",
            vec![
                "wheel".into(),
                dir.into(),
                "".into(),
                0.into(),
                row.into(),
                col.into(),
            ],
        );
    }
    /// For the benchmark: the number of the top line, from text like `L00042`.
    pub fn numbered_top(&self) -> Option<i64> {
        let g = &self.ui.front;
        (0..g.h.min(4)).find_map(|r| {
            let row: String = (0..g.w)
                .map(|c| self.ui.texts[g.at(r, c).unwrap().text as usize].as_str())
                .collect();
            let at = row.find("-- L")? + 4;
            Some(row.get(at..at + 5)?.parse::<i64>().ok()? - r as i64)
        })
    }
    pub fn held_rows(&self) -> f32 {
        self.glides
            .iter()
            .map(|g| g.offset.abs())
            .fold(0.0, f32::max)
            / self.text.cell[1]
    }

    fn inserting(&self) -> bool {
        self.mode.starts_with("insert") || self.mode.starts_with("replace")
    }

    /// `keys` is in nvim's `<C-x>` notation.
    pub fn key(&mut self, keys: &str) {
        self.nvim.input(keys);
        self.last_input = self.fx.now;
        let typing = self.inserting() || self.mode.starts_with("cmdline");
        let typed = match keys {
            "<BS>" | "<Del>" | "<C-w>" | "<C-h>" => Typed::Erase,
            "<CR>" => Typed::Enter,
            "<lt>" | "<Space>" | "<S-Space>" => Typed::Char,
            k if !k.starts_with('<') => Typed::Char,
            _ => Typed::None,
        };
        // Sound does not wait for nvim; latency would ruin it. Held keys must not machine-gun.
        let ready = self.fx.now - self.last_key_sound > 0.028;
        if ready {
            self.last_key_sound = self.fx.now;
            let pan = self.cursor_px()[0] / self.size[0] * 1.4 - 0.7;
            self.sound(match (typing, typed) {
                (true, Typed::Char) => Cmd::Key(pan),
                (true, Typed::Erase) => Cmd::Backspace,
                (true, Typed::Enter) => Cmd::Enter,
                _ => Cmd::Tick,
            });
        }
        if self.inserting() && typed != Typed::None {
            self.typed = typed;
            if typed != Typed::Erase {
                self.hit();
            }
        }
    }

    fn hit(&mut self) {
        let Some(rank) = self.fx.hit() else { return };
        self.sound(Cmd::Milestone(rank));
        let mid = [self.size[0] / 2.0, self.size[1] * 0.4];
        self.fx.cheer(rank, mid);
        self.fx.wave(self.cursor_px(), 1.6);
        self.fx.flash(1.0);
        self.fx.shake(0.6);
        self.fx.aberration += 5.0;
        for i in 0..6 {
            let x = self.size[0] * (i as f32 + 0.5) / 6.0;
            let color = [fx::PINK, fx::CYAN, fx::GOLD][i % 3];
            self.fx
                .burst([x, self.size[1]], 90, 1500.0, color, -FRAC_PI_2, 0.7);
        }
    }

    pub fn redraw(&mut self, batch: Vec<Op>) {
        for ev in self.ui.redraw(batch) {
            match ev {
                UiEvent::Flush => self.flushed(),
                UiEvent::Mode(m) => self.mode_changed(m),
                UiEvent::Title(t) => self.title = Some(t),
                UiEvent::Bell => {
                    self.sound(Cmd::Error);
                    self.fx.shake(0.25);
                }
                UiEvent::Font(f) if self.default_font.is_none() => self.default_font = Some(f),
                UiEvent::Font(f) if !f.is_empty() && self.default_font.as_ref() != Some(&f) => {
                    let (name, size) = guifont(&f);
                    self.set_font(&name, size);
                }
                UiEvent::Font(_) => {}
                UiEvent::Scroll {
                    top,
                    bot,
                    left,
                    right,
                    rows,
                    lost,
                } => {
                    let h = self.text.cell[1];
                    let max = LOST_ROWS as f32 * h;
                    let px = (rows as f32 * h).clamp(-max, max);
                    // During continuous scrolling a glide would only ever hold the text back.
                    let now = self.fx.now;
                    if now != self.last_scroll.0 {
                        self.last_scroll = (now, now - self.last_scroll.0 > GLIDE_PAUSE);
                    }
                    self.glides
                        .retain(|g| (g.top, g.bot, g.left, g.right) != (top, bot, left, right));
                    if self.last_scroll.1 && !lost.is_empty() {
                        self.glides.push(Glide {
                            top,
                            bot,
                            left,
                            right,
                            offset: px,
                            lost,
                        });
                    }
                }
            }
        }
    }

    fn mode_changed(&mut self, m: String) {
        let family = |m: &str| m.split('_').next().unwrap_or("").to_string();
        let (old, new) = (family(&self.mode), family(&m));
        self.mode = m;
        if old == new || self.fx.now < BOOT {
            return;
        }
        match new.as_str() {
            "insert" | "replace" => self.sound(Cmd::ModeUp),
            "visual" => self.sound(Cmd::Visual),
            "normal" if old != "operator" => self.sound(Cmd::ModeDown),
            _ => return,
        }
        let (r, c) = self.ui.front.cursor;
        let at = self.cell_mid(r, c);
        let color = self.mode_color();
        self.fx.burst(at, 14, 420.0, color, 0.0, TAU);
        self.fx.aberration += 1.2;
    }

    fn mode_color(&self) -> Rgb {
        match self.mode.split('_').next().unwrap_or("") {
            "insert" => fx::PINK,
            "replace" => fx::RED,
            "visual" => fx::VIOLET,
            "cmdline" => fx::GOLD,
            _ => fx::CYAN,
        }
    }

    fn flushed(&mut self) {
        let cur = self.ui.front.cursor;
        let old = std::mem::replace(&mut self.last_cursor, cur);
        if !self.mode.starts_with("cmdline") && cur.0 + 1 < self.ui.front.h {
            self.anchor = cur;
        }
        let same_mode = self.last_mode == self.mode;
        self.last_mode.clone_from(&self.mode);
        if old == cur {
            return;
        }
        let (row, col) = cur;
        let at = self.cell_mid(row, col);
        match std::mem::replace(&mut self.typed, Typed::None) {
            Typed::Char if self.inserting() && col > 0 => {
                let g = &self.ui.front;
                let wide = g.at(row, col - 1).is_some_and(|c| c.text == EMPTY);
                let typed = col - 1 - usize::from(wide && col > 1);
                let hl = self.ui.hl(g.at(row, typed).map_or(0, |c| c.hl));
                let color = neon(linear(self.ui.colors(&hl).0));
                let text = g
                    .at(row, typed)
                    .map_or("", |c| &self.ui.texts[c.text as usize]);
                let pool = words::for_text(text, self.fx.energy);
                self.ui.touch(row, typed, self.fx.now);
                let n = 10 + (26.0 * self.fx.energy) as usize;
                let at = self.cell_mid(row, typed);
                self.fx.shout(pool, at, color);
                self.fx.burst(
                    at,
                    n,
                    520.0 + 500.0 * self.fx.energy,
                    color,
                    -FRAC_PI_2,
                    PI * 1.3,
                );
                self.fx.shake(0.05 + 0.13 * self.fx.energy);
                self.fx.aberration += 0.25 + 0.7 * self.fx.energy;
            }
            Typed::Erase => {
                self.fx.shout(words::erase(), at, fx::RED);
                self.fx.burst(at, 12, 380.0, fx::RED, 0.0, 1.6);
                self.fx.shake(0.06);
            }
            Typed::Enter => {
                self.fx.shout(words::enter(), at, self.accent);
                self.fx.burst(at, 26, 900.0, self.accent, 0.0, 0.5);
                self.fx.wave(at, 0.35);
                self.fx.shake(0.16);
            }
            _ if same_mode && !self.mode.starts_with("cmdline") => {
                let (dr, dc) = (row.abs_diff(old.0), col.abs_diff(old.1));
                if dr >= 5 || dc >= 25 {
                    let power = ((dr * 2 + dc) as f32 / 80.0).min(1.0);
                    let from = self.cell_mid(old.0, old.1);
                    for i in 0..14 {
                        let t = i as f32 / 13.0;
                        let p = [
                            from[0] + (at[0] - from[0]) * t,
                            from[1] + (at[1] - from[1]) * t,
                        ];
                        self.fx.burst(p, 3, 160.0, self.accent, 0.0, TAU);
                    }
                    self.fx.wave(at, 0.3 + 0.4 * power);
                    self.fx.aberration += 1.5 * power;
                    self.sound(Cmd::Jump(power));
                }
            }
            _ => {}
        }
    }

    /// Events from `hooks.lua`.
    pub fn hook(&mut self, args: &[Value]) {
        let arg = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("");
        let num = |i: usize| args.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
        let (row, col) = self.anchor;
        let at = self.cell_mid(row, col);
        match arg(0) {
            "save" => {
                self.sound(Cmd::Save);
                self.fx.popup(
                    "SAVED",
                    [self.size[0] / 2.0, self.size[1] * 0.42],
                    fx::GREEN,
                    50.0,
                );
                self.fx.wave(at, 1.8);
                self.fx.flash(0.8);
                self.fx.shake(0.55);
                self.fx.aberration += 5.0;
                self.fx.burst(at, 260, 1500.0, fx::GOLD, 0.0, TAU);
                self.fx.burst(at, 120, 900.0, fx::GREEN, 0.0, TAU);
            }
            op @ ("yank" | "delete") => {
                let (lines, chars) = (num(1), num(2));
                let linewise = args.get(3).and_then(Value::as_bool) == Some(true);
                let yank = op == "yank";
                // One-based; zero when the start is scrolled out of view.
                let (row, col) = match (num(4), num(5)) {
                    (0, _) | (_, 0) => (row, col),
                    (r, c) => (r - 1, c - 1),
                };
                let at = self.cell_mid(row, col);
                let above = [at[0], at[1] - 30.0 * self.fx.scale];
                if yank {
                    self.sound(Cmd::Yank);
                    self.fx.aberration += 0.8;
                } else if lines == 1 && chars <= 2 && !linewise {
                    self.sound(Cmd::Backspace);
                } else {
                    self.sound(Cmd::Delete(lines as u32));
                    self.fx.shake(0.12 + 0.04 * lines.min(12) as f32);
                    self.fx.wave(at, 0.3 + 0.1 * lines.min(10) as f32);
                }
                self.shatter(
                    row,
                    if linewise { 0 } else { col },
                    lines,
                    chars,
                    linewise,
                    yank,
                );
                if lines > 1 {
                    let (text, color) = if yank {
                        (format!("YANK x{lines}"), fx::GOLD)
                    } else {
                        (format!("-{lines} LINES"), fx::RED)
                    };
                    self.fx.popup(&text, above, color, 22.0);
                }
            }
            "undo" => {
                self.sound(Cmd::Undo);
                self.fx.glitch = 0.55;
                self.fx.aberration += 3.0;
            }
            "search" => {
                self.sound(Cmd::Search);
                self.fx.wave(at, 0.8);
            }
            "error" => {
                self.sound(Cmd::Error);
                self.fx.glitch = self.fx.glitch.max(0.3);
            }
            "clean" => {
                self.sound(Cmd::Clean);
                self.fx.popup(
                    "ALL CLEAR",
                    [self.size[0] / 2.0, self.size[1] * 0.35],
                    fx::CYAN,
                    46.0,
                );
                self.fx.wave(at, 1.0);
                self.fx.burst(at, 200, 1300.0, fx::CYAN, -FRAC_PI_2, PI);
            }
            "set" => self.set(arg(1), arg(2)),
            _ => {}
        }
    }

    /// Throws off light from the text that is being deleted or yanked. nvim reports the
    /// operation before redrawing, so the old text is still on the grid.
    fn shatter(
        &mut self,
        row: usize,
        col: usize,
        lines: usize,
        chars: usize,
        linewise: bool,
        yank: bool,
    ) {
        let mut hits = vec![];
        for r in row..(row + lines).min(self.ui.front.h.saturating_sub(1)) {
            let start = if r == row { col } else { 0 };
            let end = if lines == 1 && !linewise {
                col + chars
            } else {
                self.ui.front.w
            };
            let mut span = None;
            for c in start..end.min(self.ui.front.w) {
                let Some(cell) = self.ui.front.at(r, c).filter(|c| c.text > SPACE) else {
                    continue;
                };
                let fg = self.ui.colors(&self.ui.hl(cell.hl)).0;
                hits.push((r, c, neon(linear(fg))));
                span = Some((span.map_or(c, |s: (usize, usize)| s.0), c + 1));
            }
            if let Some((a, b)) = span {
                let ([x, y], [cw, ch]) = (self.cell_pos(r, a), self.text.cell);
                let color = if yank { fx::GOLD } else { fx::RED };
                self.fx.streak([x, y, (b - a) as f32 * cw, ch], color);
            }
        }
        let each = (900 / hits.len().max(1)).clamp(1, 6);
        for (r, c, color) in hits.into_iter().take(900) {
            let at = self.cell_mid(r, c);
            if yank {
                self.fx.burst(at, 1, 260.0, fx::GOLD, -FRAC_PI_2, 0.8);
            } else {
                self.fx.burst(at, each, 620.0, color, 0.0, TAU);
            }
        }
    }

    fn set(&mut self, key: &str, val: &str) {
        let on = val != "off";
        let num = val.parse::<f32>();
        match key {
            "theme" => match THEMES.iter().position(|t| *t == val) {
                Some(i) => {
                    self.theme = i;
                    self.fx.glitch = 0.7;
                    self.sound(Cmd::ModeUp);
                }
                None => eprintln!("unknown theme `{val}`"),
            },
            "music" => self.sound(Cmd::Music(on)),
            "mute" => self.sound(Cmd::Volume(if on { 0.0 } else { self.cfg.volume })),
            "volume" => {
                if let Ok(v) = num {
                    self.cfg.volume = v;
                    self.sound(Cmd::Volume(v));
                }
            }
            "intensity" => self.fx.intensity = num.unwrap_or(1.0).clamp(0.0, 3.0),
            "crt" => self.cfg.crt = on,
            "shake" => self.fx.shake_on = on,
            "flash" => self.fx.flash_on = on,
            "words" => self.fx.words_on = on,
            "fps" => self.cfg.fps = on,
            "boom" => {
                self.fx.combo = self.fx.combo.max(99);
                self.hit();
            }
            _ => {}
        }
    }

    /// Advances time and builds the frame.
    pub fn frame(&mut self, dt: f32) -> Globals {
        self.meter.tick(dt);
        if let Some(w) = self.unseen.pop() {
            self.fx.warm(&mut self.text, w);
        }
        let dt = dt.min(0.1);
        if let Some(n) = self.fx.update(dt)
            && n >= 20
        {
            self.sound(Cmd::Break);
            let at = [self.size[0] / 2.0, self.size[1] * 0.4];
            self.fx.popup(&format!("{n} HITS"), at, fx::VIOLET, 36.0);
        }
        self.sound(Cmd::Energy(self.fx.target_energy()));
        let k = 1.0 - (-dt * 7.0).exp();
        let want = self.mode_color();
        for (a, w) in self.accent.iter_mut().zip(want) {
            *a += (w - *a) * k;
        }
        for g in &mut self.glides {
            g.offset *= (-dt * 22.0).exp();
        }
        self.glides.retain(|g| g.offset.abs() > 0.5);
        self.move_cursor(dt);

        // If the atlas overflowed midway, earlier UVs are stale: build once more.
        for _ in 0..2 {
            let generation = self.text.generation;
            self.build();
            if generation == self.text.generation {
                break;
            }
        }

        let bg = linear(self.ui.bg);
        let light = bg[0] * 0.21 + bg[1] * 0.72 + bg[2] * 0.07 > 0.3;
        let f = &self.fx;
        let beat = self
            .audio
            .as_ref()
            .map_or((f.now * 128.0 / 60.0).fract(), Audio::beat);
        let [sx, sy] = f.shake_offset();
        let ab = (f.aberration.min(9.0) + 0.5 * f.energy) * f.intensity.min(1.5);
        Globals {
            res: [self.size[0], self.size[1], f.now, f.scale],
            fx: [f.energy, beat, f.flash * f.intensity.min(1.0), f.intensity],
            post: [sx, sy, ab, f.glitch * f.intensity.min(1.0)],
            bg: rgba(bg, 0.0),
            accent: rgba(self.accent, 1.0),
            opts: [
                self.theme as f32,
                f32::from(self.cfg.crt),
                f32::from(light),
                if f.intensity > 0.0 {
                    (f.now / BOOT).min(1.0)
                } else {
                    1.0
                },
            ],
            waves: f.waves(),
        }
    }

    /// Each corner springs separately; the leading ones are faster, which stretches the cursor.
    fn move_cursor(&mut self, dt: f32) {
        let (row, col) = self.ui.front.cursor;
        let ([x, y], [cw, ch], m) = (self.cell_pos(row, col), self.text.cell, self.ui.mode());
        let wide = self
            .ui
            .front
            .at(row, col + 1)
            .is_some_and(|c| c.text == EMPTY);
        let cw = if wide { cw * 2.0 } else { cw };
        let (x0, y0, x1, y1) = match m.shape {
            CursorShape::Block => (x, y, x + cw, y + ch),
            CursorShape::Vertical => (x, y, x + (cw * m.percent).max(2.0), y + ch),
            CursorShape::Horizontal => (x, y + ch - (ch * m.percent).max(2.0), x + cw, y + ch),
        };
        let goal = [[x0, y0], [x1, y0], [x0, y1], [x1, y1]];
        let mean = |c: &[[f32; 2]; 4], i: usize| c.iter().map(|p| p[i]).sum::<f32>() / 4.0;
        let mid = [mean(&goal, 0), mean(&goal, 1)];
        let dir = [
            mid[0] - mean(&self.corners, 0),
            mid[1] - mean(&self.corners, 1),
        ];
        let len = dir[0].hypot(dir[1]).max(1e-3);
        for (c, g) in self.corners.iter_mut().zip(goal) {
            let rel = [g[0] - mid[0], g[1] - mid[1]];
            let align =
                (rel[0] * dir[0] + rel[1] * dir[1]) / (len * rel[0].hypot(rel[1]).max(1e-3));
            let k = 1.0 - (-dt * (34.0 + 20.0 * align)).exp();
            for i in 0..2 {
                c[i] += (g[i] - c[i]) * k;
            }
        }
    }

    fn build(&mut self) {
        let mut out = std::mem::take(&mut self.sprites);
        out.clear();
        let (now, [cw, ch]) = (self.fx.now, self.text.cell);
        let grid = &self.ui.front;
        let (crow, ccol) = grid.cursor;
        let pad = self.pad();
        let strips = strips(grid, &self.glides, pad, self.text.cell);

        for s in &strips {
            let mut c = 0;
            for run in s.cells.chunk_by(|a, b| a.hl == b.hl) {
                let bg = self.ui.colors(&self.ui.hl(run[0].hl)).1;
                if bg != self.ui.bg {
                    let rect = [
                        s.pos[0] + c as f32 * cw,
                        s.pos[1],
                        run.len() as f32 * cw,
                        ch,
                    ];
                    let mut bar = Sprite::new(kind::SOLID, rect, rgba(linear(bg), 0.88));
                    bar.clip = s.clip;
                    out.push(bar);
                }
                c += run.len();
            }
        }

        let mode = self.ui.mode();
        if !self.ui.busy {
            let [a, b, c, d] = self.corners;
            let mid = [(a[0] + d[0]) / 2.0, (a[1] + d[1]) / 2.0];
            let breath = 0.8 + 0.2 * (now * 3.0).sin();
            let halo = ch * (4.0 + 2.5 * self.fx.energy);
            if self.fx.intensity > 0.0 {
                let alpha = 0.16 * breath * self.fx.intensity.min(1.5);
                out.push(Sprite::centered(
                    kind::DOT,
                    mid,
                    [halo; 2],
                    rgba(self.accent, alpha),
                ));
            }
            let mut s = Sprite::new(kind::QUAD, [a[0], a[1], b[0], b[1]], rgba(self.accent, 1.0))
                .glow(0.7 * self.fx.intensity.min(1.5));
            s.b = [c[0], c[1], d[0], d[1]];
            out.push(s);
        }

        self.fx.emit_back(&mut out);

        let thick = (ch / 16.0).round().max(1.0);
        for strip in &strips {
            for (i, cell) in strip.cells.iter().enumerate() {
                if cell.text <= SPACE && cell.hl == 0 {
                    continue;
                }
                let hl = self.ui.hl(cell.hl);
                let lined = hl.underline || hl.undercurl || hl.strike;
                if cell.text <= SPACE && !lined {
                    continue;
                }
                let (x, y, clip) = (strip.pos[0] + i as f32 * cw, strip.pos[1], strip.clip);
                let under_cursor = strip.at.is_some_and(|(r, c)| (r, c + i) == (crow, ccol));
                let mut fg = linear(self.ui.colors(&hl).0);
                if under_cursor && mode.shape == CursorShape::Block && !self.ui.busy {
                    fg = linear(self.ui.bg).map(|v| v * 0.5);
                }
                if lined {
                    let sp = rgba(linear(hl.sp.unwrap_or(self.ui.colors(&hl).0)), 1.0);
                    let mut bar = |s: Sprite| out.push(Sprite { clip, ..s });
                    if hl.undercurl {
                        let h = (ch * 0.2).max(4.0);
                        bar(Sprite::new(kind::CURL, [x, y + ch - h, cw, h], sp)
                            .param(thick * 0.6)
                            .glow(0.8));
                    }
                    if hl.underline {
                        bar(Sprite::new(
                            kind::SOLID,
                            [x, y + ch - thick * 1.5, cw, thick],
                            sp,
                        ));
                    }
                    if hl.strike {
                        bar(Sprite::new(kind::SOLID, [x, y + ch * 0.55, cw, thick], sp));
                    }
                }
                if cell.text <= SPACE {
                    continue;
                }
                let wide = strip.cells.get(i + 1).is_some_and(|n| n.text == EMPTY);
                let span = 1 + usize::from(wide);
                let line = self.text.cluster(
                    cell.text,
                    &self.ui.texts[cell.text as usize],
                    hl.bold,
                    hl.italic,
                    span,
                );
                // Fresh characters land oversized and white-hot.
                let heat = ((-(now - cell.born) * 9.0).exp() * self.fx.intensity).min(1.5);
                let heat = if heat < 0.01 { 0.0 } else { heat };
                let (stretch, shift, turn) = landing(cell.born, heat);
                let mid = [x + span as f32 * cw / 2.0, y + ch / 2.0];
                let color = rgba(fg.map(|v| v + (1.0 - v) * heat.min(1.0) * 0.7), 1.0);
                for g in &line.glyphs {
                    let [gx, gy, gw, gh] = g.rect;
                    let rect = [
                        mid[0] + (x + gx - mid[0]) * stretch[0] + shift[0] * ch,
                        mid[1] + (y + gy - mid[1]) * stretch[1] + shift[1] * ch,
                        gw * stretch[0],
                        gh * stretch[1],
                    ];
                    let k = if g.color { kind::EMOJI } else { kind::GLYPH };
                    let mut s = Sprite::new(k, rect, color).glow(heat * 3.0).rot(turn);
                    (s.b, s.clip) = (g.uv, clip);
                    out.push(s);
                }
            }
        }

        if !self.preedit.is_empty() {
            let line = self.text.line(&self.preedit, self.text.px);
            let [x, y] = self.cell_pos(crow, ccol);
            let x = x.min(self.size[0] - line.width - pad).max(pad);
            out.push(Sprite::new(
                kind::SOLID,
                [x, y, line.width, ch],
                rgba(linear(self.ui.bg), 0.95),
            ));
            out.push(
                Sprite::new(
                    kind::SOLID,
                    [x, y + ch - thick, line.width, thick],
                    rgba(self.accent, 1.0),
                )
                .glow(1.0),
            );
            for g in &line.glyphs {
                let [gx, gy, gw, gh] = g.rect;
                let k = if g.color { kind::EMOJI } else { kind::GLYPH };
                let mut s = Sprite::new(k, [x + gx, y + gy, gw, gh], rgba(linear(self.ui.fg), 1.0));
                s.b = g.uv;
                out.push(s);
            }
        }
        let top = if self.cfg.fps {
            fx::METER_HEIGHT * self.fx.scale
        } else {
            0.0
        };
        self.fx
            .emit_front(&mut out, &mut self.text, self.size[0], self.accent, top);
        if self.cfg.fps {
            fx::frame_rate(
                &mut out,
                &mut self.text,
                &self.meter,
                self.size[0],
                self.fx.scale,
            );
        }
        self.sprites = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_cover_the_grid_once_and_fill_the_gap() {
        let cell = |text| Cell {
            text,
            hl: 0,
            born: 0.0,
        };
        let grid = Grid {
            w: 4,
            h: 3,
            cells: (10..22).map(cell).collect(),
            cursor: (0, 0),
        };
        assert_eq!(strips(&grid, &[], 0.0, [1.0, 1.0]).len(), 3);
        for (offset, y) in [(0.5, -0.5), (-0.5, 1.5)] {
            let glide = Glide {
                top: 0,
                bot: 2,
                left: 1,
                right: 3,
                offset,
                lost: vec![cell(5), cell(6)],
            };
            let glides = [glide];
            let all = strips(&grid, &glides, 0.0, [1.0, 1.0]);
            assert_eq!(
                (all[0].cells.len(), all[0].pos, all[0].clip),
                (2, [1.0, y], [1.0, 0.0, 3.0, 2.0])
            );
            let drawn: Vec<u32> = all[1..]
                .iter()
                .flat_map(|s| s.cells)
                .map(|c| c.text)
                .collect();
            assert_eq!(drawn, (10..22).collect::<Vec<_>>());
        }
    }

    #[test]
    fn parses_guifont() {
        assert_eq!(
            guifont("JetBrains Mono:h14:b,X:h9"),
            ("JetBrains Mono".into(), Some(14.0))
        );
        assert_eq!(guifont("Fira_Code"), ("Fira Code".into(), None));
    }
}
