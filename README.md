# dopavim

A Neovim GUI that overdoses on dopamine. Rust + wgpu (WGSL) + real-time sound synthesis.

https://github.com/user-attachments/assets/d7bbe6c4-fc5d-471d-88cc-5bce8b8d1dbd

A one minute demo, best with sound on. **Contains flashing images.**

- **Typing**: sparks in the colour of the text, characters that land in six different ways, screen shake. Key sounds follow the A minor pentatonic scale, so typing plays a melody
- **Flying words**: about a hundred words, in English and Japanese, picked to suit what you type (brackets, digits, capitals, kanji, ...) and how fast you are going, with five kinds of motion
- **Combo**: grows while you type in insert mode and breaks after a 3 second pause. Fireworks at 25 / 50 / 100 / 200 / 400 / 700 / 1000, then every 500
- **Music**: synthwave that adds layers with the combo: bass → kick → hi-hat → pad and snare → lead. The background moves to the beat
- **Reactions**: saving, yanking, deleting, undo, search, jumps, mode changes, LSP errors appearing and all being fixed
- **Rendering**: HDR bloom, refracting shockwaves, chromatic aberration, glitches, CRT. Backgrounds: `synthwave` / `nebula` / `tunnel`

## Usage

```sh
cargo run --release -- file.rs     # arguments are passed on to nvim
cargo install --path .
dopavim --dopa-help
dopavim --dopa-wav tour.wav        # a WAV file with every sound
```

Building on Linux needs the ALSA development files (`media-libs/alsa-lib` on Gentoo).

F11 toggles fullscreen and `Ctrl` + `+` / `-` / `0` changes the text size. Inside nvim, use `:Dopa`:

```vim
:Dopa theme nebula
:Dopa intensity 0.5    " 0 turns effects off, 2 and up is too much
:Dopa volume 0.3
:Dopa fps on           " frame rate in the top right corner
:Dopa words off        " no words flying off the keys
:Dopa music off        " also: mute / crt / shake / flash
:Dopa boom
```

## Configuration

`~/.config/dopavim/config.toml`. Everything is optional; these are the defaults.

```toml
nvim = "nvim"
font = ""            # empty: the system's monospace font. nvim's guifont takes precedence
font_size = 12.0
intensity = 1.0
volume = 0.5
music = true
theme = "synthwave"
crt = false
shake = true
flash = true         # full-screen flashes, at most two a second even when on
words = true         # words flying off the keys
fps = false          # show the frame rate
idle_fps = 0.0       # frame rate while idle. 0 follows the display; 30 or so saves power
```

Your nvim config can check `vim.g.dopavim`.

## Why not gpui?

gpui (0.3.0, and main as of 2026-12-31) has no public API for an application's own shaders or render passes.
Bloom and distortion over the whole screen are the point here, so this uses winit and wgpu directly.

## Layout

| File | Role |
|---|---|
| `src/nvim.rs`, `src/hooks.lua` | RPC with `nvim --embed`, event notifications |
| `src/ui.rs` | `ext_linegrid` decoder and screen model |
| `src/core.rs` | maps events to effects, builds frames |
| `src/fx.rs` | combo, particles, shockwaves and so on |
| `src/words.rs` | the flying words |
| `src/perf.rs` | frame timing and the benchmark |
| `src/audio.rs` | synthesizer and sequencer |
| `src/gfx.rs`, `src/shaders/` | wgpu renderer |
| `src/text.rs` | text shaping and the glyph atlas |

`--dopa-shot out.png --dopa-keys 'ihello<Esc>'` renders to a file without opening a window.

`--dopa-bench 20` types, edits and scrolls by itself for 20 seconds in a real window, then prints frame timings and
how long scrolled text takes to appear. Add `--dopa-size 3840x2160` to set the window size, and `--clean` to leave
your nvim config out of it.

## Limitations

- No ligatures: text is drawn cell by cell
- Floating windows are composited by nvim, so they get no effects of their own

## License

[MIT](LICENSE)
