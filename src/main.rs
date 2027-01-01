mod audio;
mod config;
mod core;
mod fx;
mod gfx;
mod keys;
mod nvim;
mod perf;
mod text;
mod ui;
mod words;

use crate::core::Core;
use anyhow::{Context, Result, bail};
use audio::Audio;
use config::Config;
use gfx::Gfx;
use nvim::{Nvim, NvimEvent};
use perf::Bench;
use std::{
    sync::{
        Arc,
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Fullscreen, Window, WindowId},
};

const HELP: &str = "\
dopavim - a Neovim GUI that overdoes it

USAGE: dopavim [OPTIONS] [NVIM ARGS]...

OPTIONS (everything else goes to nvim):
  --dopa-help             show this help
  --dopa-mute             start without audio
  --dopa-wav FILE         render a tour of every sound to a WAV file and exit
  --dopa-bench SECONDS    type, edit and scroll by itself, then print frame timings
  --dopa-shot FILE        run off-screen, save a PNG and exit
    --dopa-keys KEYS        keys to feed, in nvim notation (one every 60ms)
    --dopa-after SECONDS    delay between the last key and the picture [0.3]
  --dopa-size WxH         size of the window or picture in pixels

INSIDE NVIM:
  :Dopa theme synthwave|nebula|tunnel     :Dopa intensity 0..3     :Dopa volume 0..1
  :Dopa music|mute|crt|shake|flash|words|fps on|off
  :Dopa boom

F11 toggles fullscreen; Ctrl +/-/0 zooms.";

struct Shot {
    path: String,
    keys: String,
    after: f32,
    size: [u32; 2],
}

struct App {
    cfg: Config,
    args: Vec<String>,
    mute: bool,
    bench: Option<f32>,
    size: Option<[u32; 2]>,
    /// Wakes the loop when nvim has sent something.
    proxy: EventLoopProxy<()>,
    run: Option<Run>,
    exit: Result<i32>,
}

/// Exists once the window does.
struct Run {
    window: Arc<Window>,
    gfx: Gfx,
    core: Core,
    /// Not sent through the event loop: that handles all waiting events before it draws, and
    /// during fast scrolling nvim sends them faster than they run out.
    inbox: Receiver<NvimEvent>,
    exited: bool,
    mods: ModifiersState,
    mouse: (usize, usize),
    button: Option<&'static str>,
    wheel: [f32; 2],
    last: Instant,
    bench: Option<Bench>,
}

fn start_audio(cfg: &Config, mute: bool) -> Option<Audio> {
    if mute {
        return None;
    }
    Audio::start(cfg.volume, cfg.music)
        .map_err(|e| eprintln!("running without sound: {e:#}"))
        .ok()
}

impl App {
    fn start(&mut self, el: &ActiveEventLoop) -> Result<Run> {
        let mut attrs = Window::default_attributes()
            .with_title("dopavim")
            .with_inner_size(LogicalSize::new(1280, 800));
        if let Some([w, h]) = self.size {
            attrs = attrs.with_inner_size(PhysicalSize::new(w, h));
        }
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attrs = attrs.with_name("dopavim", "dopavim");
        }
        let window = Arc::new(el.create_window(attrs)?);
        window.set_ime_allowed(true);
        let size = window.inner_size().into();
        let gfx = Gfx::new(Some(window.clone()), size)?;
        let proxy = self.proxy.clone();
        let (tx, inbox) = channel();
        let nvim = Nvim::spawn(&self.cfg.nvim, &self.args, move |e| {
            // Redraws come in pieces; only the last one makes a difference on screen.
            let wake = !matches!(&e, NvimEvent::Redraw(batch) if !nvim::has_flush(batch));
            if tx.send(e).is_ok() && wake {
                let _ = proxy.send_event(());
            }
        })?;
        let audio = start_audio(&self.cfg, self.mute);
        let core = Core::new(
            self.cfg.clone(),
            nvim,
            audio,
            size,
            window.scale_factor() as f32,
        );
        window.request_redraw();
        Ok(Run {
            window,
            gfx,
            core,
            inbox,
            exited: false,
            mods: ModifiersState::empty(),
            mouse: (0, 0),
            button: None,
            wheel: [0.0; 2],
            last: Instant::now(),
            bench: self.bench.map(Bench::new),
        })
    }
}

impl Run {
    fn mouse(&mut self, button: &str, action: &str) {
        let mods = keys::modifiers(self.mods);
        let (r, c) = self.mouse;
        self.core.nvim.call(
            "nvim_input_mouse",
            vec![
                button.into(),
                action.into(),
                mods.into(),
                0.into(),
                r.into(),
                c.into(),
            ],
        );
    }

    fn draw(&mut self) {
        let start = Instant::now();
        let Some(target) = self.gfx.acquire() else {
            return;
        };
        let waited = start.elapsed().as_secs_f32();
        self.receive();
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32();
        self.last = now;
        if let Some(b) = &mut self.bench
            && b.drive(&mut self.core, dt)
        {
            println!("{}", b.report());
            self.bench = None;
            self.core.nvim.call("nvim_command", vec!["qall!".into()]);
        }
        let globals = self.core.frame(dt);
        if let Some(b) = &mut self.bench {
            b.built(&self.core);
        }
        let uploads = std::mem::take(&mut self.core.text.uploads);
        let built = now.elapsed().as_secs_f32();
        self.gfx
            .draw(target, globals, &self.core.sprites, uploads, || {
                self.window.pre_present_notify()
            });
        if let Some(b) = &mut self.bench {
            b.record(dt, built, waited + now.elapsed().as_secs_f32() - built);
        }
    }

    /// Applies everything nvim has sent so far.
    fn receive(&mut self) {
        let before = self.core.cursor_px();
        for ev in self.inbox.try_iter() {
            match ev {
                NvimEvent::Redraw(batch) => self.core.redraw(batch),
                NvimEvent::Dopa(args) => self.core.hook(&args),
                NvimEvent::Exited => self.exited = true,
            }
        }
        if let Some(t) = self.core.title.take() {
            self.window
                .set_title(if t.is_empty() { "dopavim" } else { &t });
        }
        let [x, y] = self.core.cursor_px();
        if before != [x, y] {
            let [w, h] = self.core.cell_px();
            self.window
                .set_ime_cursor_area(PhysicalPosition::new(x, y), PhysicalSize::new(w, h));
        }
    }

    fn key(&mut self, key: &Key) {
        if *key == Key::Named(NamedKey::F11) && self.mods.is_empty() {
            let full = self.window.fullscreen().is_none();
            return self
                .window
                .set_fullscreen(full.then_some(Fullscreen::Borderless(None)));
        }
        if self.mods - ModifiersState::SHIFT == ModifiersState::CONTROL {
            match key.to_text() {
                Some("+" | "=") => return self.core.zoom(1.0),
                Some("-") => return self.core.zoom(-1.0),
                Some("0") => return self.core.zoom(0.0),
                _ => {}
            }
        }
        if let Some(k) = keys::to_nvim(key, self.mods) {
            self.core.key(&k);
        }
    }

    fn event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Resized(s) => {
                self.gfx.resize(s.into());
                if s.width > 0 && s.height > 0 {
                    self.core.resize(s.into());
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.core.set_dpi(scale_factor as f32)
            }
            WindowEvent::CloseRequested => self
                .core
                .nvim
                .call("nvim_command", vec!["confirm qall".into()]),
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::Focused(on) => {
                self.core.nvim.call("nvim_ui_set_focus", vec![on.into()]);
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && self.core.preedit.is_empty() =>
            {
                self.key(&event.logical_key)
            }
            WindowEvent::Ime(Ime::Preedit(s, _)) => self.core.preedit = s,
            WindowEvent::Ime(Ime::Commit(s)) => {
                self.core.preedit.clear();
                self.core.key(&keys::escape(&s));
            }
            WindowEvent::CursorMoved { position: p, .. } => {
                let at = self.core.cell_at(p.x as f32, p.y as f32);
                if at != self.mouse {
                    self.mouse = at;
                    if let Some(b) = self.button {
                        self.mouse(b, "drag");
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => "left",
                    MouseButton::Right => "right",
                    MouseButton::Middle => "middle",
                    _ => return,
                };
                let down = state == ElementState::Pressed;
                self.button = down.then_some(b);
                self.mouse(b, if down { "press" } else { "release" });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let [cw, ch] = self.core.cell_px();
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y),
                    // nvim scrolls three lines per step.
                    MouseScrollDelta::PixelDelta(p) => {
                        (p.x as f32 / (cw * 6.0), p.y as f32 / (ch * 3.0))
                    }
                };
                self.wheel = [self.wheel[0] + x, self.wheel[1] + y];
                for (i, [pos, neg]) in [["left", "right"], ["up", "down"]].into_iter().enumerate() {
                    while self.wheel[i].abs() >= 1.0 {
                        let s = self.wheel[i].signum();
                        self.wheel[i] -= s;
                        self.mouse("wheel", if s > 0.0 { pos } else { neg });
                    }
                }
            }
            _ => {}
        }
    }
}

impl ApplicationHandler<()> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.run.is_some() {
            return;
        }
        match self.start(el) {
            Ok(r) => self.run = Some(r),
            Err(e) => {
                self.exit = Err(e);
                el.exit();
            }
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if let (StartCause::ResumeTimeReached { .. }, Some(r)) = (cause, &self.run) {
            r.window.request_redraw();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, _: ()) {
        let Some(r) = &mut self.run else { return };
        // Not only when drawing: a hidden window draws nothing, but must still close.
        r.receive();
        if r.exited {
            self.exit = Ok(r.core.nvim.exit_code());
            return el.exit();
        }
        r.window.request_redraw();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let Some(r) = &mut self.run {
            r.event(event);
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(r) = &self.run else { return };
        if r.core.idle() {
            let next = r.last + Duration::from_secs_f32(1.0 / r.core.idle_fps());
            el.set_control_flow(ControlFlow::WaitUntil(next));
        } else {
            // Vsync paces this: winit holds redraws back until the compositor wants a frame.
            r.window.request_redraw();
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// Splits `ab<CR>` into `a`, `b`, `<CR>`.
fn split_keys(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let n = if c == '<' {
            rest.find('>').map_or(1, |i| i + 1)
        } else {
            c.len_utf8()
        };
        out.push(rest[..n].to_string());
        rest = &rest[n..];
    }
    out
}

fn screenshot(cfg: Config, args: &[String], mute: bool, shot: Shot) -> Result<()> {
    let (tx, rx) = channel();
    let nvim = Nvim::spawn(&cfg.nvim, args, move |e| drop(tx.send(e)))?;
    let audio = start_audio(&cfg, mute);
    let mut gfx = Gfx::new(None, shot.size)?;
    let mut core = Core::new(cfg, nvim, audio, shot.size, 1.0);
    let keys = split_keys(&shot.keys);
    const WARMUP: f32 = 1.5;
    let end = WARMUP + keys.len() as f32 * 0.06 + shot.after;
    let mut keys = keys.into_iter().enumerate().peekable();
    let start = Instant::now();
    let mut last = 0.0;
    let mut frames = 0;
    while last < end {
        let now = start.elapsed().as_secs_f32();
        while let Some((_, k)) = keys.next_if(|(i, _)| WARMUP + *i as f32 * 0.06 <= now) {
            core.key(&k);
        }
        for ev in rx.try_iter() {
            match ev {
                NvimEvent::Redraw(b) => core.redraw(b),
                NvimEvent::Dopa(a) => core.hook(&a),
                NvimEvent::Exited => bail!("nvim exited before the picture was taken"),
            }
        }
        let globals = core.frame(now - last);
        let uploads = std::mem::take(&mut core.text.uploads);
        let Some(target) = gfx.acquire() else {
            continue;
        };
        gfx.draw(target, globals, &core.sprites, uploads, || {});
        last = now;
        frames += 1;
        std::thread::sleep(Duration::from_millis(12));
    }
    gfx.save_png(&shot.path)?;
    core.nvim.call("nvim_command", vec!["qall!".into()]);
    core.nvim.exit_code();
    println!("{}: {frames} frames in {last:.1}s", shot.path);
    Ok(())
}

fn main() -> Result<()> {
    let mut shot = Shot {
        path: String::new(),
        keys: String::new(),
        after: 0.3,
        size: [1600, 900],
    };
    let mut size = None;
    let (mut args, mut mute, mut bench) = (vec![], false, None);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--dopa-help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--dopa-mute" => mute = true,
            "--dopa-bench" => bench = Some(value()?.parse()?),
            "--dopa-wav" => return audio::render_demo(&value()?),
            "--dopa-shot" => shot.path = value()?,
            "--dopa-keys" => shot.keys = value()?,
            "--dopa-after" => shot.after = value()?.parse()?,
            "--dopa-size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').context("size must look like 1600x900")?;
                size = Some([w.parse()?, h.parse()?]);
            }
            _ if a.starts_with("--dopa-") => bail!("unknown option {a}\n\n{HELP}"),
            _ => args.push(a),
        }
    }
    let cfg = Config::load()?;
    if !shot.path.is_empty() {
        shot.size = size.unwrap_or(shot.size);
        return screenshot(cfg, &args, mute, shot);
    }
    let el = EventLoop::with_user_event().build()?;
    let mut app = App {
        cfg,
        args,
        mute,
        bench,
        size,
        proxy: el.create_proxy(),
        run: None,
        exit: Ok(0),
    };
    el.run_app(&mut app)?;
    let code = app.exit?;
    drop(app.run);
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits_keys() {
        assert_eq!(super::split_keys("aあ<CR><"), ["a", "あ", "<CR>", "<"]);
    }
}
