//! Frame timing: feeds the on-screen counter and `--dopa-bench`.
use crate::{core::Core, split_keys};
use std::{collections::VecDeque, time::Instant};

pub const HISTORY: usize = 90;
const REFRESH: f32 = 0.25;

/// What the on-screen counter shows.
#[derive(Default)]
pub struct Meter {
    /// Milliseconds between recent frames, oldest first.
    pub history: VecDeque<f32>,
    pub label: String,
    since: f32,
    frames: u32,
    worst: f32,
}

impl Meter {
    pub fn tick(&mut self, dt: f32) {
        let ms = dt * 1000.0;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(ms);
        self.since += dt;
        self.frames += 1;
        self.worst = self.worst.max(ms);
        // Changing digits every frame would be unreadable.
        if self.since >= REFRESH {
            self.label = format!(
                "{:.0} FPS {:.1}ms",
                self.frames as f32 / self.since,
                self.worst
            );
            (self.since, self.frames, self.worst) = (0.0, 0, 0.0);
        }
    }
}

const WARMUP: f32 = 2.5;
const KEYS_PER_SECOND: f32 = 22.0;
/// Wheel steps per second, for the first and second half of the scrolling.
const WHEEL: [f32; 2] = [60.0, 180.0];
const TYPING: &str = "fn main() {<CR>let msg = \"hello, 世界\";<CR>for i in 0..100 { println!(\"{msg} {i}\"); }<CR>}<CR>// 速度を測るための文章をここに打ち込む<CR>";
const EDITING: &str = "<Esc>gg<C-d><C-d><C-d><C-d><C-u><C-u><C-u>10yy5ddu3jVjjdGo";

/// Rests for a while, then types, scrolls and edits by itself, then reports how evenly the frames came.
pub struct Bench {
    seconds: f32,
    now: f32,
    keys: Vec<String>,
    sent: usize,
    /// Wheel steps owed, and the ones not on screen yet: when sent, the top line they lead
    /// to, and which half of the run they belong to.
    steps: f32,
    ready: bool,
    top: i64,
    size: [f32; 2],
    grid: (usize, usize),
    base: Option<i64>,
    waiting: VecDeque<(Instant, i64, usize)>,
    /// Milliseconds from turning the wheel to drawing the text, for each half.
    delay: [Vec<f32>; 2],
    /// Rows that smooth scrolling held the text back, per frame.
    held: Vec<f32>,
    /// Interval, building the frame, drawing it; all in milliseconds.
    frames: Vec<[f32; 3]>,
}

impl Bench {
    pub fn new(seconds: f32) -> Self {
        let keys = split_keys(&format!("{}{EDITING}", TYPING.repeat(2)));
        Self {
            seconds,
            now: 0.0,
            keys,
            sent: 0,
            steps: 0.0,
            ready: false,
            top: 1,
            size: [0.0; 2],
            grid: (0, 0),
            base: None,
            waiting: VecDeque::new(),
            delay: [vec![], vec![]],
            held: vec![],
            frames: vec![],
        }
    }

    /// Time since the typing began; negative before that.
    fn typing(&self, now: f32) -> f32 {
        now - WARMUP - self.seconds * 0.2
    }

    /// Spins the wheel over numbered lines, turning round every second.
    fn scroll(&mut self, core: &mut Core, t: f32, dt: f32) {
        if !self.ready {
            let fill = "vim.cmd('stopinsert | enew | setlocal buftype=nofile nowrap scrolloff=0 | set mousescroll=ver:3')
                local t = {}
                for i = 1, 9999 do t[i] = ('local v = compute(\"alpha\", {%d, beta}) -- L%05d '):format(i, i) .. ('lorem ipsum '):rep(i % 9) end
                vim.api.nvim_buf_set_lines(0, 0, -1, false, t)
                vim.treesitter.start(0, 'lua')
                vim.cmd('normal! gg')
                vim.cmd('nohlsearch')";
            core.nvim.call("nvim_input", vec!["<Esc>".into()]);
            core.nvim.call(
                "nvim_exec_lua",
                vec![fill.into(), rmpv::Value::Array(vec![])],
            );
            self.ready = true;
        }
        // The buffer needs a moment to appear.
        let t = t - 0.7;
        if t < 0.0 {
            return;
        }
        let half = usize::from(t > (self.seconds * 0.4 - 0.7) / 2.0);
        self.steps += dt * WHEEL[half];
        while self.steps >= 1.0 {
            self.steps -= 1.0;
            let down = (t as u32).is_multiple_of(2);
            self.top = (self.top + if down { 3 } else { -3 }).max(1);
            self.waiting.push_back((Instant::now(), self.top, half));
            core.wheel(if down { "down" } else { "up" }, (5, 20));
        }
    }

    /// Call when a frame is ready to be handed over.
    pub fn built(&mut self, core: &Core) {
        if !self.ready {
            return;
        }
        if let Some(top) = core.numbered_top()
            // A tab line pushes the text down.
            && let base = *self.base.get_or_insert(top)
            && let Some(i) = self.waiting.iter().rposition(|w| w.1 - 1 + base == top)
        {
            for (sent, _, half) in self.waiting.drain(..=i) {
                self.delay[half].push(sent.elapsed().as_secs_f32() * 1000.0);
            }
        }
        self.held.push(core.held_rows());
    }

    /// Returns true once the run is over.
    pub fn drive(&mut self, core: &mut Core, dt: f32) -> bool {
        let before = self.now;
        (self.size, self.grid) = (core.size, core.grid);
        self.now += dt;
        if before == 0.0 {
            let fill = "for _ = 1, 400 do vim.fn.append(0, 'let value = compute(alpha, beta); // ' .. ('lorem ipsum '):rep(12)) end";
            core.nvim.call(
                "nvim_command",
                vec!["set shadafile=NONE | enew | setlocal buftype=nofile".into()],
            );
            core.nvim.call(
                "nvim_exec_lua",
                vec![fill.into(), rmpv::Value::Array(vec![])],
            );
            core.nvim.call("nvim_command", vec!["startinsert".into()]);
        }
        let t = self.typing(self.now);
        let t_scroll = self.now - WARMUP - self.seconds * 0.6;
        if t_scroll > 0.0 {
            self.scroll(core, t_scroll, dt);
            return self.now > WARMUP + self.seconds;
        }
        while t > self.sent as f32 / KEYS_PER_SECOND {
            core.key(&self.keys[self.sent % self.keys.len()].clone());
            self.sent += 1;
        }
        // Saving has the heaviest effects, but must not touch a file.
        if t > 0.0 && (t / 4.0) as u32 != (self.typing(before).max(0.0) / 4.0) as u32 {
            core.hook(&["save".into()]);
        }
        false
    }

    pub fn record(&mut self, interval: f32, build: f32, draw: f32) {
        if self.now > WARMUP {
            self.frames
                .push([interval, build, draw].map(|s| s * 1000.0));
        }
    }

    pub fn report(&self) -> String {
        if self.frames.is_empty() {
            return "no frames were shown".into();
        }
        let total: f32 = self.frames.iter().map(|f| f[0]).sum();
        let n = self.frames.len();
        let mut out = format!(
            "{n} frames in {:.1}s: {:.1} fps\n",
            total / 1000.0,
            n as f32 * 1000.0 / total
        );

        out += &format!(
            "window {}x{}, grid {}x{}\n",
            self.size[0], self.size[1], self.grid.0, self.grid.1
        );
        let mut row = |name: &str, mut v: Vec<f32>| {
            v.sort_by(f32::total_cmp);
            let at = |q: f32| {
                v.get((v.len().max(1) - 1).min((v.len() as f32 * q) as usize))
                    .unwrap_or(&0.0)
            };
            out += &format!(
                "{name:<12}{:>7.2} {:>7.2} {:>7.2}\n",
                at(0.5),
                at(0.99),
                at(1.0)
            );
        };
        // Milliseconds, except for the last row.
        for (i, name) in ["interval", "build", "draw"].iter().enumerate() {
            row(name, self.frames.iter().map(|f| f[i]).collect());
        }
        row("scroll", self.delay[0].clone());
        row("fast scroll", self.delay[1].clone());
        row("rows held", self.held.clone());
        let late = self
            .frames
            .iter()
            .filter(|f| f[0] > 1000.0 / 60.0 * 1.5)
            .count();
        out + &format!("frames over 25ms: {late}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_reports_rate_and_worst_frame() {
        let mut m = Meter::default();
        (0..14).for_each(|_| m.tick(0.016));
        m.tick(0.040);
        assert_eq!(m.label, "57 FPS 40.0ms");
        (0..200).for_each(|_| m.tick(0.01));
        assert_eq!(m.history.len(), HISTORY);
    }
}
