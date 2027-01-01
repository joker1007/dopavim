//! Screen model fed by nvim's `ext_linegrid` redraw events.
use anyhow::{Result, ensure};
use rmp::decode::{read_array_len, read_int, read_str_len};
use rmpv::{Value, decode::read_value};
use std::{collections::HashMap, io::Read};

/// The same text `n` times.
#[derive(Debug)]
pub struct Run {
    text: u32,
    hl: u32,
    n: u32,
}

/// One step of a redraw, decoded on the reader thread.
#[derive(Debug)]
pub enum Op {
    /// Gives the next free text id a meaning.
    Text(String),
    Line {
        row: usize,
        col: usize,
        runs: Vec<Run>,
    },
    Event {
        name: String,
        args: Vec<Value>,
    },
}

/// Turns msgpack into `Op`s. A redraw of a large window is tens of thousands of cells, so lines
/// go straight from bytes to ids instead of through a `Value`, which allocates for every cell.
pub struct Decoder {
    ids: HashMap<String, u32>,
    ascii: [u32; 128],
    buf: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        let ids = [(String::new(), EMPTY), (" ".into(), SPACE)].into();
        let mut ascii = [u32::MAX; 128];
        ascii[b' ' as usize] = SPACE;
        Self {
            ids,
            ascii,
            buf: vec![],
        }
    }

    pub fn string(&mut self, r: &mut impl Read) -> Result<&str> {
        let n = read_str_len(r)? as usize;
        self.buf.resize(n, 0);
        r.read_exact(&mut self.buf)?;
        Ok(std::str::from_utf8(&self.buf).unwrap_or("?"))
    }

    fn text(&mut self, r: &mut impl Read, out: &mut Vec<Op>) -> Result<u32> {
        self.string(r)?;
        let ascii = match self.buf[..] {
            [b] if b < 128 => Some(b as usize),
            _ => None,
        };
        if let Some(b) = ascii
            && self.ascii[b] != u32::MAX
        {
            return Ok(self.ascii[b]);
        }
        let s = std::str::from_utf8(&self.buf).unwrap_or("?");
        if let Some(&id) = self.ids.get(s) {
            return Ok(id);
        }
        let id = self.ids.len() as u32;
        out.push(Op::Text(s.into()));
        self.ids.insert(s.into(), id);
        if let Some(b) = ascii {
            self.ascii[b] = id;
        }
        Ok(id)
    }

    /// Reads the parameters of a `redraw` notification.
    pub fn redraw(&mut self, r: &mut impl Read) -> Result<Vec<Op>> {
        let mut out = vec![];
        for _ in 0..read_array_len(r)? {
            let calls = read_array_len(r)?;
            let name = self.string(r)?.to_string();
            for _ in 1..calls {
                if name == "grid_line" {
                    self.line(r, &mut out)?;
                } else if let Value::Array(args) = read_value(r)? {
                    out.push(Op::Event {
                        name: name.clone(),
                        args,
                    });
                }
            }
        }
        Ok(out)
    }

    /// `[grid, row, col, [[text, hl?, repeat?], ...], ...]`; a missing `hl` repeats the last one.
    fn line(&mut self, r: &mut impl Read, out: &mut Vec<Op>) -> Result<()> {
        let n = read_array_len(r)?;
        ensure!(n >= 4, "short grid_line");
        let _grid: u64 = read_int(r)?;
        let (row, col) = (read_int(r)?, read_int(r)?);
        let cells = read_array_len(r)?;
        let (mut runs, mut hl) = (Vec::with_capacity(cells.min(4096) as usize), 0);
        for _ in 0..cells {
            let parts = read_array_len(r)?;
            ensure!(parts >= 1, "empty cell");
            let text = self.text(r, out)?;
            if parts > 1 {
                hl = read_int(r)?;
            }
            let n = if parts > 2 { read_int(r)? } else { 1 };
            runs.push(Run { text, hl, n });
            for _ in 3..parts {
                read_value(r)?;
            }
        }
        for _ in 4..n {
            read_value(r)?;
        }
        out.push(Op::Line { row, col, runs });
        Ok(())
    }
}

/// How many scrolled-out rows are kept for the smooth scrolling.
pub const LOST_ROWS: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cell {
    /// Interned text. `EMPTY` is the right half of a wide character.
    pub text: u32,
    pub hl: u32,
    /// When the cell was typed, for the pop-in animation.
    pub born: f32,
}
pub const EMPTY: u32 = 0;
pub const SPACE: u32 = 1;
const BLANK: Cell = Cell {
    text: SPACE,
    hl: 0,
    born: -100.0,
};

#[derive(Clone, Default)]
pub struct Grid {
    pub w: usize,
    pub h: usize,
    pub cells: Vec<Cell>,
    pub cursor: (usize, usize), // row, col
}

impl Grid {
    pub fn at(&self, row: usize, col: usize) -> Option<&Cell> {
        (row < self.h && col < self.w).then(|| &self.cells[row * self.w + col])
    }
    fn resize(&mut self, w: usize, h: usize) {
        let mut cells = vec![BLANK; w * h];
        for r in 0..h.min(self.h) {
            let n = w.min(self.w);
            cells[r * w..r * w + n].copy_from_slice(&self.cells[r * self.w..r * self.w + n]);
        }
        (self.w, self.h, self.cells) = (w, h, cells);
    }
    fn scroll(
        &mut self,
        top: usize,
        bot: usize,
        left: usize,
        right: usize,
        rows: i64,
    ) -> Vec<Cell> {
        let (bot, right) = (bot.min(self.h), right.min(self.w));
        let n = rows.unsigned_abs() as usize;
        if left >= right || top + n >= bot {
            return vec![];
        }
        let keep = n.min(LOST_ROWS);
        let first = if rows > 0 { top + n - keep } else { bot - n };
        let lost = (first..first + keep)
            .flat_map(|r| &self.cells[r * self.w + left..r * self.w + right])
            .copied()
            .collect();
        let mut copy = |dst: usize, src: usize| {
            let s = src * self.w;
            self.cells
                .copy_within(s + left..s + right, dst * self.w + left);
        };
        if rows > 0 {
            (top..bot - n).for_each(|r| copy(r, r + n));
        } else {
            (top + n..bot).rev().for_each(|r| copy(r, r - n));
        }
        lost
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Hl {
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    pub sp: Option<u32>,
    pub reverse: bool,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    pub undercurl: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CursorShape {
    Block,
    Vertical,
    Horizontal,
}

#[derive(Clone, Debug)]
pub struct ModeInfo {
    pub shape: CursorShape,
    pub percent: f32,
}

#[derive(Debug, PartialEq)]
pub enum UiEvent {
    Flush,
    Mode(String),
    /// `lost` holds the rows that were pushed out last, top to bottom.
    Scroll {
        top: usize,
        bot: usize,
        left: usize,
        right: usize,
        rows: i64,
        lost: Vec<Cell>,
    },
    Title(String),
    Font(String),
    Bell,
}

pub struct Ui {
    back: Grid,
    /// Last flushed state; the only one that is safe to draw.
    pub front: Grid,
    pub texts: Vec<String>,
    /// Indexed by id; nvim hands those out in sequence.
    hls: Vec<Hl>,
    pub fg: u32,
    pub bg: u32,
    pub sp: u32,
    modes: Vec<ModeInfo>,
    mode_idx: usize,
    pub busy: bool,
}

fn uint(v: &Value) -> usize {
    v.as_u64().unwrap_or(0) as usize
}

impl Ui {
    pub fn new() -> Self {
        Self {
            back: Grid::default(),
            front: Grid::default(),
            texts: vec![String::new(), " ".into()],
            hls: vec![],
            fg: 0xe0e0ff,
            bg: 0x0a0614,
            sp: 0xff3060,
            modes: vec![],
            mode_idx: 0,
            busy: false,
        }
    }

    pub fn mode(&self) -> ModeInfo {
        self.modes.get(self.mode_idx).cloned().unwrap_or(ModeInfo {
            shape: CursorShape::Block,
            percent: 1.0,
        })
    }

    pub fn hl(&self, id: u32) -> Hl {
        self.hls.get(id as usize).copied().unwrap_or_default()
    }

    /// Resolved (foreground, background) with `reverse` applied.
    pub fn colors(&self, hl: &Hl) -> (u32, u32) {
        let (fg, bg) = (hl.fg.unwrap_or(self.fg), hl.bg.unwrap_or(self.bg));
        if hl.reverse { (bg, fg) } else { (fg, bg) }
    }

    /// Marks a cell as freshly typed in both buffers.
    pub fn touch(&mut self, row: usize, col: usize, now: f32) {
        for g in [&mut self.front, &mut self.back] {
            if row < g.h && col < g.w {
                g.cells[row * g.w + col].born = now;
            }
        }
    }

    pub fn redraw(&mut self, ops: Vec<Op>) -> Vec<UiEvent> {
        let mut out = vec![];
        for op in ops {
            match op {
                Op::Text(s) => self.texts.push(s),
                Op::Line { row, col, runs } => self.line(row, col, &runs),
                Op::Event { name, args } => self.event(&name, &args, &mut out),
            }
        }
        out
    }

    fn event(&mut self, name: &str, a: &[Value], out: &mut Vec<UiEvent>) {
        match (name, a) {
            ("grid_resize", [_, w, h, ..]) => self.back.resize(uint(w), uint(h)),
            ("grid_clear", _) => self.back.cells.fill(BLANK),
            ("grid_cursor_goto", [_, r, c, ..]) => self.back.cursor = (uint(r), uint(c)),
            ("grid_scroll", [_, top, bot, left, right, rows, ..]) => {
                let (top, bot, left, right) = (uint(top), uint(bot), uint(left), uint(right));
                let rows = rows.as_i64().unwrap_or(0);
                let lost = self.back.scroll(top, bot, left, right, rows);
                out.push(UiEvent::Scroll {
                    top,
                    bot,
                    left,
                    right,
                    rows,
                    lost,
                });
            }
            ("default_colors_set", [fg, bg, sp, ..]) => {
                // -1 means "unset"; keep our own default then.
                let set = |slot: &mut u32, v: &Value| {
                    if let Some(c) = v.as_u64() {
                        *slot = c as u32;
                    }
                };
                set(&mut self.fg, fg);
                set(&mut self.bg, bg);
                set(&mut self.sp, sp);
            }
            ("hl_attr_define", [id, Value::Map(attrs), ..]) => {
                let mut hl = Hl::default();
                for (k, v) in attrs {
                    let (color, on) = (v.as_u64().map(|c| c as u32), v.as_bool() == Some(true));
                    match k.as_str().unwrap_or("") {
                        "foreground" => hl.fg = color,
                        "background" => hl.bg = color,
                        "special" => hl.sp = color,
                        "reverse" => hl.reverse = on,
                        "bold" => hl.bold = on,
                        "italic" => hl.italic = on,
                        "strikethrough" => hl.strike = on,
                        "undercurl" => hl.undercurl = on,
                        "underline" | "underdouble" | "underdotted" | "underdashed" => {
                            hl.underline |= on
                        }
                        _ => {}
                    }
                }
                let id = uint(id);
                if id < 1 << 20 {
                    self.hls.resize(self.hls.len().max(id + 1), Hl::default());
                    self.hls[id] = hl;
                }
            }
            ("mode_info_set", [_, Value::Array(modes), ..]) => {
                self.modes = modes
                    .iter()
                    .filter_map(Value::as_map)
                    .map(|m| {
                        let get = |key| {
                            m.iter()
                                .find(|(k, _)| k.as_str() == Some(key))
                                .map(|p| &p.1)
                        };
                        ModeInfo {
                            shape: match get("cursor_shape").and_then(Value::as_str) {
                                Some("vertical") => CursorShape::Vertical,
                                Some("horizontal") => CursorShape::Horizontal,
                                _ => CursorShape::Block,
                            },
                            percent: get("cell_percentage").map_or(100, uint).clamp(1, 100) as f32
                                / 100.0,
                        }
                    })
                    .collect()
            }
            ("mode_change", [mode, idx, ..]) => {
                self.mode_idx = uint(idx);
                out.push(UiEvent::Mode(mode.as_str().unwrap_or("").into()));
            }
            ("option_set", [k, v, ..]) if k.as_str() == Some("guifont") => {
                out.push(UiEvent::Font(v.as_str().unwrap_or("").into()))
            }
            ("set_title", [t, ..]) => out.push(UiEvent::Title(t.as_str().unwrap_or("").into())),
            ("busy_start", _) => self.busy = true,
            ("busy_stop", _) => self.busy = false,
            ("bell" | "visual_bell", _) => out.push(UiEvent::Bell),
            ("flush", _) => {
                self.front.clone_from(&self.back);
                out.push(UiEvent::Flush);
            }
            _ => {}
        }
    }

    fn line(&mut self, row: usize, col: usize, runs: &[Run]) {
        if row >= self.back.h || col >= self.back.w {
            return;
        }
        let w = self.back.w;
        let mut cells = self.back.cells[row * w + col..(row + 1) * w].iter_mut();
        for &Run { text, hl, n } in runs {
            for cell in cells.by_ref().take(n as usize) {
                let born = if cell.text == text {
                    cell.born
                } else {
                    BLANK.born
                };
                *cell = Cell { text, hl, born };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen fed with actual msgpack.
    struct Wire(Ui, Decoder);
    impl std::ops::Deref for Wire {
        type Target = Ui;
        fn deref(&self) -> &Ui {
            &self.0
        }
    }
    impl Wire {
        fn redraw(&mut self, events: &[Value]) -> Vec<UiEvent> {
            let mut bytes = vec![];
            rmpv::encode::write_value(&mut bytes, &arr(events.to_vec())).unwrap();
            let mut rest = &bytes[..];
            let ops = self.1.redraw(&mut rest).unwrap();
            assert!(rest.is_empty());
            self.0.redraw(ops)
        }
    }

    fn arr(v: Vec<Value>) -> Value {
        Value::Array(v)
    }
    fn ev(name: &str, args: Vec<Value>) -> Value {
        arr(vec![name.into(), arr(args)])
    }
    fn row(ui: &Ui, r: usize) -> String {
        let g = &ui.front;
        g.cells[r * g.w..(r + 1) * g.w]
            .iter()
            .map(|c| ui.texts[c.text as usize].as_str())
            .collect()
    }
    fn setup() -> Wire {
        let mut ui = Wire(Ui::new(), Decoder::new());
        let line = |r: i32, s: &str| {
            ev(
                "grid_line",
                vec![
                    1.into(),
                    r.into(),
                    0.into(),
                    arr(vec![arr(vec![s.into(), 7.into(), 4.into()])]),
                    false.into(),
                ],
            )
        };
        ui.redraw(&[
            ev("grid_resize", vec![1.into(), 4.into(), 3.into()]),
            line(0, "a"),
            line(1, "b"),
            line(2, "c"),
            ev("flush", vec![]),
        ]);
        ui
    }

    #[test]
    fn repeats_and_highlights() {
        let ui = setup();
        assert_eq!(row(&ui, 1), "bbbb");
        assert_eq!(ui.front.at(1, 3).unwrap().hl, 7);
    }

    #[test]
    fn texts_get_the_same_id_on_both_sides() {
        let mut ui = setup();
        for _ in 0..2 {
            let cells = ["x", "世", "", "🎉"].map(|t| arr(vec![t.into()])).to_vec();
            ui.redraw(&[
                ev(
                    "grid_line",
                    vec![1.into(), 0.into(), 0.into(), arr(cells), false.into()],
                ),
                ev("flush", vec![]),
            ]);
            assert_eq!(row(&ui, 0), "x世🎉");
            assert_eq!(row(&ui, 1), "bbbb");
        }
    }

    #[test]
    fn scroll_both_ways_respects_columns() {
        for (rows, want) in [
            (1, ["abba", "bccb", "cccc"]),
            (-1, ["aaaa", "baab", "cbbc"]),
        ] {
            let mut ui = setup();
            ui.redraw(&[
                ev(
                    "grid_scroll",
                    vec![
                        1.into(),
                        0.into(),
                        3.into(),
                        1.into(),
                        3.into(),
                        rows.into(),
                        0.into(),
                    ],
                ),
                ev("flush", vec![]),
            ]);
            assert_eq!([row(&ui, 0), row(&ui, 1), row(&ui, 2)], want);
        }
    }

    #[test]
    fn scrolling_hands_over_the_rows_pushed_out() {
        for (rows, want) in [(1, "aa"), (-1, "cc"), (2, "aabb"), (-2, "bbcc")] {
            let mut ui = setup();
            let out = ui.redraw(&[ev(
                "grid_scroll",
                vec![
                    1.into(),
                    0.into(),
                    3.into(),
                    1.into(),
                    3.into(),
                    rows.into(),
                    0.into(),
                ],
            )]);
            let [UiEvent::Scroll { lost, .. }] = &out[..] else {
                panic!("{out:?}")
            };
            let text: String = lost
                .iter()
                .map(|c| ui.texts[c.text as usize].as_str())
                .collect();
            assert_eq!(text, want);
        }
    }

    #[test]
    fn nothing_is_visible_before_flush() {
        let mut ui = setup();
        ui.redraw(&[ev("grid_clear", vec![1.into()])]);
        assert_eq!(row(&ui, 0), "aaaa");
    }

    #[test]
    fn out_of_range_events_do_not_panic() {
        let mut ui = setup();
        ui.redraw(&[
            ev(
                "grid_line",
                vec![
                    1.into(),
                    9.into(),
                    3.into(),
                    arr(vec![arr(vec!["x".into()])]),
                ],
            ),
            ev(
                "grid_scroll",
                vec![1.into(), 0.into(), 99.into(), 0.into(), 99.into(), 1.into()],
            ),
            ev("flush", vec![]),
        ]);
    }
}
