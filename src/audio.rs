//! Everything you hear is synthesised here; there are no samples.
use anyhow::{Result, anyhow};
use cpal::{
    BufferSize, FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    f32::consts::{PI, TAU},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
        mpsc::{Receiver, Sender, channel},
    },
};

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    /// A typed character; pan is -1..1.
    Key(f32),
    Tick,
    Backspace,
    Enter,
    ModeUp,
    ModeDown,
    Visual,
    Save,
    Yank,
    Delete(u32),
    Undo,
    Error,
    Clean,
    Search,
    Jump(f32),
    Milestone(u32),
    Break,
    Startup,
    Energy(f32),
    Volume(f32),
    Music(bool),
}

#[derive(Clone, Copy, PartialEq)]
enum Wave {
    Sine,
    Saw,
    Square,
    Noise,
}

/// One oscillator pair through an envelope and a swept low-pass filter.
#[derive(Clone, Copy)]
struct Voice {
    wave: Wave,
    freq: [f32; 2], // start, end
    glide: f32,
    cut: [f32; 2],
    res: f32,
    attack: f32,
    decay: f32,
    delay: f32,
    amp: f32,
    pan: f32,
    detune: f32,
    send: f32,
    music: bool,
    // state
    t: f32,
    ph: [f32; 2],
    sweep: f32,
    env: f32,
    svf: [f32; 2],
}

fn v(wave: Wave, freq: f32, amp: f32, decay: f32) -> Voice {
    Voice {
        wave,
        freq: [freq; 2],
        glide: 0.1,
        cut: [18000.0; 2],
        res: 0.7,
        attack: 0.002,
        decay,
        delay: 0.0,
        amp,
        pan: 0.0,
        detune: 0.0,
        send: 0.2,
        music: false,
        t: 0.0,
        ph: [0.0, 0.37],
        sweep: 1.0,
        env: 1.0,
        svf: [0.0; 2],
    }
}

impl Voice {
    fn to(mut self, freq: f32, glide: f32) -> Self {
        (self.freq[1], self.glide) = (freq, glide);
        self
    }
    fn cut(mut self, a: f32, b: f32, res: f32) -> Self {
        (self.cut, self.res) = ([a, b], res);
        self
    }
    fn at(mut self, delay: f32) -> Self {
        self.delay = delay;
        self
    }
    fn attack(mut self, a: f32) -> Self {
        self.attack = a;
        self
    }
    fn pan(mut self, p: f32) -> Self {
        self.pan = p.clamp(-1.0, 1.0);
        self
    }
    fn wide(mut self, d: f32) -> Self {
        self.detune = d;
        self
    }
    fn send(mut self, s: f32) -> Self {
        self.send = s;
        self
    }

    fn tick(&mut self, dt: f32, noise: f32) -> f32 {
        if self.delay > 0.0 {
            self.delay -= dt;
            return 0.0;
        }
        self.t += dt;
        // First-order steps stand in for exp() to keep the callback cheap.
        self.sweep -= self.sweep * (dt / self.glide).min(1.0);
        let env = if self.t < self.attack {
            self.t / self.attack
        } else {
            self.env -= self.env * (dt / self.decay).min(1.0);
            self.env
        };
        let f = self.freq[1] + (self.freq[0] - self.freq[1]) * self.sweep;
        let mut osc = 0.0;
        for (i, ph) in self.ph.iter_mut().enumerate() {
            let step = f * (1.0 + self.detune * (i as f32 * 2.0 - 1.0)) * dt;
            *ph = (*ph + step).fract();
            osc += match self.wave {
                Wave::Sine => (*ph * TAU).sin(),
                Wave::Saw => *ph * 2.0 - 1.0 - blep(*ph, step),
                Wave::Square => {
                    (if *ph < 0.5 { 1.0 } else { -1.0 }) + blep(*ph, step)
                        - blep((*ph + 0.5).fract(), step)
                }
                Wave::Noise => noise,
            } * 0.5;
            if self.detune == 0.0 {
                osc *= 2.0;
                break;
            }
        }
        let c = self.cut[1] + (self.cut[0] - self.cut[1]) * self.sweep;
        let g = (PI * (c * dt).clamp(0.0005, 0.45)).tan();
        let k = 1.0 / self.res;
        let bp = (self.svf[0] + g * (osc - self.svf[1])) / (1.0 + g * (g + k));
        let lp = self.svf[1] + g * bp;
        self.svf = [2.0 * bp - self.svf[0], 2.0 * lp - self.svf[1]];
        lp * env * self.amp
    }

    fn dead(&self) -> bool {
        self.t > self.attack && self.env < 0.001
    }
}

/// Band-limits the discontinuity of saw and square waves.
fn blep(ph: f32, step: f32) -> f32 {
    if ph < step {
        let x = ph / step;
        2.0 * x - x * x - 1.0
    } else if ph > 1.0 - step {
        let x = (ph - 1.0) / step;
        x * x + 2.0 * x + 1.0
    } else {
        0.0
    }
}

struct Line {
    buf: Vec<f32>,
    i: usize,
    damp: f32,
}
impl Line {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            i: 0,
            damp: 0.0,
        }
    }
    fn read(&self) -> f32 {
        self.buf[self.i]
    }
    fn write(&mut self, x: f32) {
        self.buf[self.i] = x;
        self.i = (self.i + 1) % self.buf.len();
    }
    fn comb(&mut self, x: f32) -> f32 {
        let y = self.read();
        self.damp += (y - self.damp) * 0.6;
        self.write(x + self.damp * 0.84);
        y
    }
    fn allpass(&mut self, x: f32) -> f32 {
        let y = self.read();
        self.write(x + y * 0.5);
        y - x
    }
}

const BPM: f32 = 128.0;
const VOICES: usize = 72;
/// Am F C G as MIDI roots, one bar each.
const ROOTS: [f32; 4] = [45.0, 41.0, 48.0, 43.0];
const THIRDS: [f32; 4] = [3.0, 4.0, 4.0, 4.0];
/// A minor pentatonic: consonant over every chord above.
const PENTA: [f32; 5] = [0.0, 3.0, 5.0, 7.0, 10.0];

fn hz(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

pub struct Synth {
    dt: f32,
    voices: Vec<Voice>,
    echo: [Line; 2],
    combs: [Vec<Line>; 2],
    alls: [Vec<Line>; 2],
    seed: u32,
    note: i32,
    energy: f32,
    target: f32,
    volume: f32,
    music: bool,
    duck: f32,
    /// Position in 16th notes, wrapping every four bars.
    pos: f32,
    step: usize,
}

impl Synth {
    pub fn new(sr: f32, volume: f32, music: bool) -> Self {
        let n = |s: f32| (s * sr) as usize;
        let combs = |o: f32| {
            [0.0297, 0.0371, 0.0411, 0.0437]
                .map(|t| Line::new(n(t + o)))
                .into()
        };
        let alls = |o: f32| [0.005, 0.0017].map(|t| Line::new(n(t + o))).into();
        let eighth = 30.0 / BPM;
        Self {
            dt: 1.0 / sr,
            voices: Vec::with_capacity(VOICES),
            echo: [Line::new(n(eighth * 1.5)), Line::new(n(eighth * 2.0))],
            combs: [combs(0.0), combs(0.0007)],
            alls: [alls(0.0), alls(0.0003)],
            seed: 0x9e3779b9,
            note: 5,
            energy: 0.0,
            target: 0.0,
            volume,
            music,
            duck: 1.0,
            pos: 0.0,
            step: usize::MAX,
        }
    }

    fn rnd(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed as f32 / u32::MAX as f32
    }

    /// Never allocates: when full, the quietest voice is replaced.
    fn add(&mut self, voice: Voice) {
        if self.voices.len() < VOICES {
            self.voices.push(voice);
        } else if let Some(q) = self
            .voices
            .iter_mut()
            .min_by(|a, b| a.env.total_cmp(&b.env))
        {
            *q = voice;
        }
    }

    pub fn handle(&mut self, cmd: Cmd) {
        use Wave::*;
        let bar = (self.pos / 16.0) as usize % 4;
        let root = ROOTS[bar];
        match cmd {
            Cmd::Energy(e) => self.target = e,
            Cmd::Volume(x) => self.volume = x.clamp(0.0, 1.5),
            Cmd::Music(on) => self.music = on,
            Cmd::Key(pan) => {
                // A random walk over the scale turns typing into a melody.
                self.note = (self.note + (self.rnd() * 5.0) as i32 - 2).clamp(0, 12);
                let n = self.note as usize;
                let f = hz(57.0 + PENTA[n % 5] + 12.0 * (n / 5) as f32);
                let bright = 1800.0 + 5000.0 * self.energy;
                self.add(
                    v(Saw, f, 0.16, 0.09)
                        .cut(bright, 500.0, 2.0)
                        .wide(0.004)
                        .pan(pan)
                        .send(0.5),
                );
                self.add(v(Sine, f * 2.0, 0.10, 0.13).pan(-pan).send(0.6));
                self.add(v(Sine, 190.0, 0.32, 0.03).to(70.0, 0.012).send(0.0));
                self.add(
                    v(Noise, 0.0, 0.16, 0.008)
                        .cut(9000.0, 3000.0, 1.0)
                        .pan(pan)
                        .send(0.1),
                );
            }
            Cmd::Tick => {
                let f = 1500.0 + 500.0 * self.rnd();
                self.add(v(Sine, f, 0.05, 0.015).to(f * 0.6, 0.01).send(0.2));
            }
            Cmd::Backspace => {
                self.add(
                    v(Square, 330.0, 0.11, 0.05)
                        .to(90.0, 0.03)
                        .cut(2500.0, 400.0, 1.5),
                );
                self.add(v(Noise, 0.0, 0.12, 0.03).cut(5000.0, 300.0, 1.0));
            }
            Cmd::Enter => {
                self.add(v(Sine, 160.0, 0.55, 0.12).to(42.0, 0.03).send(0.1));
                self.add(v(Noise, 0.0, 0.14, 0.09).cut(7000.0, 500.0, 1.2).send(0.5));
                self.add(
                    v(Saw, hz(root + 24.0), 0.12, 0.16)
                        .cut(4000.0, 400.0, 2.0)
                        .wide(0.006)
                        .send(0.5),
                );
            }
            Cmd::ModeUp => {
                self.add(
                    v(Saw, 220.0, 0.12, 0.10)
                        .to(880.0, 0.05)
                        .cut(800.0, 6000.0, 3.0)
                        .wide(0.008)
                        .send(0.6),
                );
            }
            Cmd::ModeDown => {
                self.add(
                    v(Saw, 660.0, 0.10, 0.10)
                        .to(165.0, 0.05)
                        .cut(5000.0, 300.0, 3.0)
                        .wide(0.008)
                        .send(0.6),
                );
            }
            Cmd::Visual => {
                for i in 0..3 {
                    let f = hz(69.0 + PENTA[i + 1]);
                    self.add(
                        v(Sine, f, 0.10, 0.12)
                            .at(i as f32 * 0.03)
                            .pan(i as f32 - 1.0)
                            .send(0.7),
                    );
                }
            }
            Cmd::Save => {
                for (i, n) in [0.0, 3.0, 7.0, 12.0, 15.0, 19.0, 24.0].iter().enumerate() {
                    let t = i as f32 * 0.055;
                    let pan = if i % 2 == 0 { -0.5 } else { 0.5 };
                    self.add(
                        v(Saw, hz(57.0 + n), 0.15, 0.22)
                            .cut(6000.0, 900.0, 1.8)
                            .wide(0.006)
                            .at(t)
                            .pan(pan)
                            .send(0.8),
                    );
                    self.add(v(Sine, hz(69.0 + n), 0.10, 0.30).at(t).pan(-pan).send(0.8));
                }
                self.boom(0.8, 0.0);
            }
            Cmd::Yank => {
                self.add(
                    v(Square, 1800.0, 0.10, 0.09)
                        .to(300.0, 0.04)
                        .cut(7000.0, 1500.0, 2.0)
                        .send(0.7),
                );
                self.add(
                    v(Sine, 440.0, 0.14, 0.16)
                        .to(1320.0, 0.05)
                        .at(0.05)
                        .send(0.7),
                );
            }
            Cmd::Delete(lines) => {
                let p = (lines as f32 / 12.0).min(1.0);
                self.boom(0.35 + 0.6 * p, 0.0);
                self.add(
                    v(Saw, 700.0, 0.10, 0.12)
                        .to(60.0, 0.06)
                        .cut(6000.0, 200.0, 3.0)
                        .send(0.4),
                );
            }
            Cmd::Undo => {
                // A slow attack gives the "tape rewinding" feel.
                self.add(
                    v(Saw, 200.0, 0.13, 0.03)
                        .to(1100.0, 0.12)
                        .cut(400.0, 5000.0, 4.0)
                        .attack(0.18)
                        .wide(0.01)
                        .send(0.6),
                );
                self.add(
                    v(Noise, 0.0, 0.10, 0.02)
                        .cut(300.0, 8000.0, 2.0)
                        .attack(0.18),
                );
            }
            Cmd::Error => {
                for f in [110.0, 116.5] {
                    self.add(v(Square, f, 0.14, 0.18).cut(1800.0, 500.0, 2.0).send(0.3));
                }
            }
            Cmd::Clean => {
                for (i, n) in [0.0, 4.0, 7.0, 11.0, 14.0, 19.0].iter().enumerate() {
                    self.add(
                        v(Sine, hz(72.0 + n), 0.14, 0.6)
                            .at(i as f32 * 0.07)
                            .pan(i as f32 / 3.0 - 0.8)
                            .send(0.9),
                    );
                }
            }
            Cmd::Search => {
                self.add(v(Sine, 1250.0, 0.18, 0.35).to(1180.0, 0.2).send(1.0));
            }
            Cmd::Jump(d) => {
                self.add(
                    v(Noise, 0.0, 0.08 + 0.14 * d, 0.10)
                        .cut(500.0, 6000.0, 3.0)
                        .attack(0.05)
                        .send(0.6),
                );
            }
            Cmd::Milestone(level) => {
                let up = (level as f32 * 2.0).min(12.0);
                for (i, n) in [0.0, THIRDS[bar], 7.0, 12.0, 19.0].iter().enumerate() {
                    let pan = i as f32 / 2.0 - 1.0;
                    self.add(
                        v(Saw, hz(root + 12.0 + n), 0.15, 0.45)
                            .cut(9000.0, 700.0, 1.5)
                            .wide(0.009)
                            .pan(pan)
                            .send(0.8),
                    );
                    self.add(
                        v(Sine, hz(81.0 + PENTA[i] + up), 0.08, 0.2)
                            .at(0.06 * i as f32)
                            .pan(-pan)
                            .send(0.9),
                    );
                }
                self.boom(1.0, 0.0);
            }
            Cmd::Break => {
                self.add(
                    v(Saw, 440.0, 0.15, 0.35)
                        .to(55.0, 0.25)
                        .cut(3000.0, 120.0, 2.0)
                        .wide(0.012)
                        .send(0.7),
                );
            }
            Cmd::Startup => {
                self.add(
                    v(Noise, 0.0, 0.16, 0.05)
                        .cut(200.0, 9000.0, 2.0)
                        .attack(0.45)
                        .send(0.6),
                );
                for n in [0.0, 7.0, 12.0, 15.0, 19.0, 24.0] {
                    self.add(
                        v(Saw, hz(33.0 + n), 0.13, 1.1)
                            .cut(7000.0, 200.0, 1.5)
                            .wide(0.008)
                            .at(0.45)
                            .pan(n / 12.0 - 1.0)
                            .send(0.9),
                    );
                }
                self.boom(1.0, 0.45);
            }
        }
    }

    fn boom(&mut self, p: f32, at: f32) {
        self.add(
            v(Wave::Sine, 170.0, 0.75 * p, 0.28 * p + 0.08)
                .to(34.0, 0.05)
                .at(at)
                .send(0.15),
        );
        self.add(
            v(Wave::Noise, 0.0, 0.35 * p, 0.22 * p + 0.05)
                .cut(7000.0, 180.0, 0.9)
                .at(at)
                .send(0.7),
        );
    }

    fn sequence(&mut self, step: usize) {
        use Wave::*;
        let (e, s) = (self.energy, step % 16);
        if !self.music || e < 0.05 {
            return;
        }
        let bar = step / 16 % 4;
        let root = ROOTS[bar];
        let layer = |from: f32| ((e - from) / 0.12).clamp(0.0, 1.0);
        let gain = layer(0.03);
        let mut m = |mut x: Voice, g: f32| {
            if g > 0.01 {
                x.amp *= g;
                x.music = true;
                self.add(x);
            }
        };
        // Rolling octave bass.
        let oct = if s % 4 == 2 { 12.0 } else { 0.0 };
        m(
            v(Saw, hz(root - 12.0 + oct), 0.26, 0.10)
                .cut(500.0 + 2200.0 * e, 160.0, 2.5)
                .wide(0.003)
                .send(0.0),
            gain,
        );
        if s % 4 == 2 {
            m(
                v(Noise, 0.0, 0.10, 0.045)
                    .cut(14000.0, 9000.0, 1.0)
                    .send(0.1),
                layer(0.35),
            );
        }
        m(
            v(Noise, 0.0, 0.03, 0.015)
                .cut(15000.0, 11000.0, 1.0)
                .pan(0.4)
                .send(0.0),
            layer(0.45),
        );
        if s % 8 == 4 {
            m(
                v(Noise, 0.0, 0.26, 0.09).cut(8000.0, 1500.0, 0.9).send(0.6),
                layer(0.5),
            );
            m(v(Sine, 230.0, 0.20, 0.07).to(150.0, 0.02), layer(0.5));
        }
        let chord = [0.0, THIRDS[bar], 7.0, 12.0];
        if s == 0 {
            for (i, n) in chord.iter().enumerate() {
                let pan = i as f32 * 0.6 - 0.9;
                m(
                    v(Saw, hz(root + 12.0 + n), 0.05, 0.9)
                        .cut(1200.0, 2600.0, 0.8)
                        .attack(0.12)
                        .wide(0.010)
                        .pan(pan)
                        .send(0.6),
                    layer(0.4),
                );
            }
        }
        // Lead arpeggio, only when you are on fire.
        let n = chord[[0, 2, 3, 1, 2, 3, 1, 2][s % 8]] + if s >= 8 { 12.0 } else { 0.0 };
        let pan = if s % 2 == 0 { -0.6 } else { 0.6 };
        m(
            v(Square, hz(root + 24.0 + n), 0.055, 0.09)
                .cut(5000.0, 1200.0, 2.0)
                .wide(0.004)
                .pan(pan)
                .send(0.8),
            layer(0.65),
        );
        if s % 4 == 0 {
            m(
                v(Sine, 165.0, 0.60, 0.14).to(44.0, 0.028).send(0.0),
                layer(0.2),
            );
            self.duck = 1.0 - 0.65 * layer(0.2);
        }
    }

    pub fn next(&mut self) -> (f32, f32) {
        self.pos = (self.pos + self.dt * BPM / 15.0) % 64.0;
        self.energy += (self.target - self.energy) * self.dt * 2.0;
        let step = self.pos as usize;
        if step != self.step {
            self.step = step;
            self.sequence(step);
        }
        self.duck += (1.0 - self.duck) * self.dt * 9.0;

        let (mut out, mut send) = ([0.0f32; 2], [0.0f32; 2]);
        let noise = self.rnd() * 2.0 - 1.0;
        for x in &mut self.voices {
            let mut s = x.tick(self.dt, noise);
            if x.music && x.freq[1] != 44.0 {
                s *= self.duck; // everything but the kick pumps
            }
            for (c, p) in [1.0 - x.pan, 1.0 + x.pan].iter().enumerate() {
                let y = s * (p * 0.5).sqrt();
                out[c] += y;
                send[c] += y * x.send;
            }
        }
        self.voices.retain(|x| !x.dead());

        let echo = [self.echo[0].read(), self.echo[1].read()];
        self.echo[0].write(send[0] * 0.5 + echo[1] * 0.42);
        self.echo[1].write(send[1] * 0.5 + echo[0] * 0.42);
        for c in 0..2 {
            let x = send[c] + echo[c] * 0.4;
            let mut wet: f32 = self.combs[c].iter_mut().map(|l| l.comb(x)).sum::<f32>() * 0.10;
            for a in &mut self.alls[c] {
                wet = a.allpass(wet);
            }
            out[c] = ((out[c] + echo[c] * 0.5 + wet) * self.volume).tanh();
        }
        (out[0], out[1])
    }

    fn beat(&self) -> f32 {
        (self.pos / 4.0).fract()
    }
}

pub struct Audio {
    tx: Sender<Cmd>,
    beat: Arc<AtomicU32>,
    _stream: cpal::Stream,
}

impl Audio {
    pub fn start(volume: f32, music: bool) -> Result<Self> {
        let dev = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| anyhow!("no audio output device"))?;
        let supported = dev.default_output_config()?;
        let open = |size: BufferSize| -> Result<Self> {
            let mut cfg: cpal::StreamConfig = supported.into();
            cfg.buffer_size = size;
            let (tx, rx) = channel();
            let beat = Arc::new(AtomicU32::new(0));
            let synth = Synth::new(cfg.sample_rate as f32, volume, music);
            let stream = match supported.sample_format() {
                SampleFormat::F32 => stream::<f32>(&dev, cfg, synth, rx, beat.clone()),
                SampleFormat::I16 => stream::<i16>(&dev, cfg, synth, rx, beat.clone()),
                SampleFormat::I32 => stream::<i32>(&dev, cfg, synth, rx, beat.clone()),
                f => Err(anyhow!("unsupported sample format {f}")),
            }?;
            stream.play()?;
            Ok(Self {
                tx,
                beat,
                _stream: stream,
            })
        };
        // Small buffers keep key sounds tight; not every device accepts them.
        open(BufferSize::Fixed(512)).or_else(|_| open(BufferSize::Default))
    }
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    /// Phase within the current beat, 0..1.
    pub fn beat(&self) -> f32 {
        f32::from_bits(self.beat.load(Relaxed))
    }
}

fn stream<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    mut synth: Synth,
    rx: Receiver<Cmd>,
    beat: Arc<AtomicU32>,
) -> Result<cpal::Stream> {
    let ch = cfg.channels as usize;
    Ok(dev.build_output_stream(
        cfg,
        move |data: &mut [T], _: &_| {
            rx.try_iter().for_each(|c| synth.handle(c));
            for frame in data.chunks_mut(ch) {
                let (l, r) = synth.next();
                if ch == 1 {
                    frame[0] = T::from_sample((l + r) * 0.5);
                    continue;
                }
                for (i, s) in frame.iter_mut().enumerate() {
                    *s = T::from_sample([l, r].get(i).copied().unwrap_or(0.0));
                }
            }
            beat.store(synth.beat().to_bits(), Relaxed);
        },
        |e| eprintln!("audio: {e}"),
        None,
    )?)
}

/// Offline tour of every sound, for previewing without a window.
pub fn render_demo(path: &str) -> Result<()> {
    const SR: u32 = 48000;
    let mut s = Synth::new(SR as f32, 0.6, true);
    let mut script = vec![(0.0, Cmd::Startup)];
    for i in 0..170 {
        let t = 2.0 + i as f32 * 0.1;
        script.push((t, Cmd::Energy(1.0 - (-(i as f32) / 60.0).exp())));
        script.push((
            t,
            if i % 24 == 23 {
                Cmd::Enter
            } else {
                Cmd::Key((i as f32 * 0.4).sin())
            },
        ));
        if i == 50 || i == 100 {
            script.push((t, Cmd::Milestone(i / 50)));
        }
    }
    let one_shots = [
        Cmd::Save,
        Cmd::Yank,
        Cmd::Delete(8),
        Cmd::Undo,
        Cmd::Error,
        Cmd::Clean,
        Cmd::Search,
        Cmd::Jump(1.0),
        Cmd::ModeUp,
        Cmd::ModeDown,
        Cmd::Visual,
        Cmd::Backspace,
        Cmd::Tick,
        Cmd::Break,
    ];
    script.push((19.0, Cmd::Energy(0.0)));
    script.extend(
        one_shots
            .iter()
            .enumerate()
            .map(|(i, c)| (21.0 + i as f32, *c)),
    );
    let mut script = script.into_iter().peekable();
    let mut data = vec![];
    for i in 0..SR * 36 {
        while let Some((_, c)) = script.next_if(|(t, _)| *t <= i as f32 / SR as f32) {
            s.handle(c);
        }
        let (l, r) = s.next();
        for x in [l, r] {
            data.extend(((x * 32767.0) as i16).to_le_bytes());
        }
    }
    let n = data.len() as u32;
    let mut out = vec![];
    out.extend(b"RIFF");
    out.extend((36 + n).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u8, 0, 2, 0]);
    out.extend(SR.to_le_bytes());
    out.extend((SR * 4).to_le_bytes());
    out.extend([4u8, 0, 16, 0]);
    out.extend(b"data");
    out.extend(n.to_le_bytes());
    out.extend(data);
    Ok(std::fs::write(path, out)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_mashing_and_falls_silent() {
        let mut s = Synth::new(48000.0, 1.0, true);
        s.handle(Cmd::Energy(1.0));
        let mut peak = 0.0f32;
        for i in 0..48000 * 4 {
            if i % 480 == 0 {
                s.handle(
                    [Cmd::Key(1.0), Cmd::Save, Cmd::Milestone(9), Cmd::Delete(99)][i / 480 % 4],
                );
            }
            let (l, r) = s.next();
            assert!(l.is_finite() && r.is_finite());
            peak = peak.max(l.abs()).max(r.abs());
        }
        assert!(peak > 0.3 && peak <= 1.0, "{peak}");
        assert!(s.voices.capacity() == VOICES, "voice pool reallocated");
        s.handle(Cmd::Energy(0.0));
        (0..48000 * 10).for_each(|_| _ = s.next());
        let tail = (0..4800).map(|_| s.next().0.abs()).fold(0.0, f32::max);
        assert!(tail < 0.001, "{tail}");
    }
}
