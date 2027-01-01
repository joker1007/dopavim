//! Glyph shaping and the texture atlas.
use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent,
    Weight, fontdb,
};
use std::{collections::HashMap, rc::Rc};

pub const ATLAS: u32 = 2048;

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    /// Offset and size in pixels, relative to the top left of the cell or line.
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: bool,
}

#[derive(Debug, Default)]
pub struct Line {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
}

pub struct Upload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[derive(PartialEq, Eq, Hash, Clone)]
struct Key {
    text: String,
    bold: bool,
    italic: bool,
    px: u32,
}

pub struct Text {
    fs: FontSystem,
    swash: SwashCache,
    family: String,
    pub px: f32,
    pub cell: [f32; 2],
    /// By text id; one slot per combination of bold and italic.
    cells: Vec<[Option<Rc<Line>>; 4]>,
    lines: HashMap<Key, Rc<Line>>,
    /// Everything in the atlas, placed relative to the pen. `None` has no pixels.
    glyphs: HashMap<CacheKey, Option<Glyph>>,
    pub uploads: Vec<Upload>,
    shelf: [u32; 3], // x, y, height
    /// Bumped whenever the atlas is wiped, which invalidates every UV handed out.
    pub generation: u32,
}

/// The desktop's preferred monospace family.
fn system_monospace() -> Option<String> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", "monospace"])
        .output()
        .ok()?;
    String::from_utf8(out.stdout).ok().filter(|s| !s.is_empty())
}

impl Text {
    pub fn new(family: &str, px: f32) -> Self {
        let mut t = Self {
            fs: FontSystem::new(),
            swash: SwashCache::new(),
            family: String::new(),
            px,
            cell: [0.0; 2],
            cells: vec![],
            lines: HashMap::new(),
            glyphs: HashMap::new(),
            uploads: vec![],
            shelf: [0; 3],
            generation: 0,
        };
        t.set_font(family, px);
        t
    }

    fn find(&self, family: &str) -> Option<fontdb::ID> {
        self.fs.db().query(&fontdb::Query {
            families: &[Family::Name(family)],
            ..Default::default()
        })
    }

    pub fn set_font(&mut self, family: &str, px: f32) {
        if family.is_empty() || self.find(family).is_none() {
            if !family.is_empty() {
                eprintln!("font `{family}` not found");
            }
            if self.family.is_empty() {
                self.family = system_monospace().unwrap_or_else(|| "DejaVu Sans Mono".into());
            }
        } else {
            self.family = family.to_string();
        }
        self.px = px.clamp(6.0, 200.0);
        self.wipe();
        // Use the font's own line height so box-drawing characters connect.
        let height = self
            .find(&self.family)
            .and_then(|id| self.fs.get_font(id, Weight::NORMAL))
            .map(|f| {
                let m = f.as_swash().metrics(&[]);
                (m.ascent + m.descent + m.leading) / m.units_per_em as f32
            })
            .unwrap_or(1.25);
        self.cell = [1.0, (height * self.px).ceil()];
        let w = self.shape("M", false, false, self.px, self.cell[1]).width;
        self.cell[0] = w.round().max(1.0);
        // Opening a font file takes 5 to 30ms, which would show as a stutter later.
        for (bold, italic) in [(true, false), (false, true), (true, true)] {
            self.shape("A", bold, italic, self.px, self.cell[1]);
        }
        self.warm("あ漢🎉", false);
        self.warm("あ漢🎉", true);
    }

    fn wipe(&mut self) {
        self.cells.clear();
        self.lines.clear();
        self.glyphs.clear();
        self.shelf = [0; 3];
        self.generation += 1;
    }

    /// Glyphs of one grid cell. `span` is its width in cells.
    pub fn cluster(&mut self, id: u32, s: &str, bold: bool, italic: bool, span: usize) -> Rc<Line> {
        let (id, style) = (id as usize, usize::from(bold) * 2 + usize::from(italic));
        if let Some(Some(l)) = self.cells.get(id).map(|c| &c[style]) {
            return l.clone();
        }
        let mut line = self.shape(s, bold, italic, self.px, self.cell[1]);
        // Fallback fonts rarely share our advance: centre them, shrinking the ones that overflow.
        let room = span as f32 * self.cell[0];
        let k = if line.width > room * 1.5 {
            room / line.width
        } else {
            1.0
        };
        let dx = ((room - line.width * k) / 2.0).round().max(0.0);
        let mid = self.cell[1] / 2.0;
        for g in &mut line.glyphs {
            let [x, y, w, h] = g.rect;
            g.rect = [x * k + dx, mid + (y - mid) * k, w * k, h * k];
        }
        let line = Rc::new(line);
        self.cells
            .resize(self.cells.len().max(id + 1), Default::default());
        self.cells[id][style] = Some(line.clone());
        line
    }

    /// A free-standing line of text, for the HUD and popups.
    pub fn line(&mut self, s: &str, px: f32) -> Rc<Line> {
        let key = Key {
            text: s.into(),
            bold: true,
            italic: false,
            px: px as u32,
        };
        if let Some(l) = self.lines.get(&key) {
            return l.clone();
        }
        let line = Rc::new(self.shape(s, true, false, px.floor(), px * 1.25));
        // Counters keep producing new strings. Their glyphs stay in the atlas.
        if self.lines.len() >= 1024 {
            self.lines.clear();
        }
        self.lines.insert(key, line.clone());
        line
    }

    /// Shapes and rasterizes ahead of time. First use of a font can take longer than a frame.
    pub fn warm(&mut self, s: &str, bold: bool) {
        self.shape(s, bold, false, self.px, self.cell[1]);
    }

    fn shape(&mut self, s: &str, bold: bool, italic: bool, px: f32, height: f32) -> Line {
        let generation = self.generation;
        let line = self.rasterize(s, bold, italic, px, height);
        if generation == self.generation {
            return line;
        }
        // The atlas was wiped halfway through; now there is room for the whole line.
        self.rasterize(s, bold, italic, px, height)
    }

    fn rasterize(&mut self, s: &str, bold: bool, italic: bool, px: f32, height: f32) -> Line {
        let family = self.family.clone();
        let attrs = Attrs::new()
            .family(Family::Name(&family))
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if italic { Style::Italic } else { Style::Normal });
        let mut buf = Buffer::new(&mut self.fs, Metrics::new(px, height));
        buf.set_text(s, &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.fs, false);
        let mut out = Line {
            glyphs: vec![],
            width: 0.0,
        };
        for run in buf.layout_runs() {
            out.width = out.width.max(run.line_w);
            for g in run.glyphs {
                let p = g.physical((0.0, 0.0), 1.0);
                let Some(mut glyph) = self.glyph(p.cache_key) else {
                    continue;
                };
                glyph.rect[0] += p.x as f32;
                glyph.rect[1] += run.line_y.round() + p.y as f32;
                out.glyphs.push(glyph);
            }
        }
        out
    }

    fn glyph(&mut self, key: CacheKey) -> Option<Glyph> {
        if let Some(g) = self.glyphs.get(&key) {
            return *g;
        }
        let glyph = self
            .swash
            .get_image_uncached(&mut self.fs, key)
            .and_then(|img| {
                let (w, h) = (img.placement.width, img.placement.height);
                if w == 0 || h == 0 {
                    return None;
                }
                let color = matches!(img.content, SwashContent::Color);
                let rgba = match img.content {
                    SwashContent::Mask => {
                        img.data.iter().flat_map(|&a| [255, 255, 255, a]).collect()
                    }
                    _ => img.data,
                };
                let (x, y) = self.pack(w, h, rgba)?;
                let s = ATLAS as f32;
                Some(Glyph {
                    rect: [
                        img.placement.left as f32,
                        -img.placement.top as f32,
                        w as f32,
                        h as f32,
                    ],
                    uv: [
                        x as f32 / s,
                        y as f32 / s,
                        (x + w) as f32 / s,
                        (y + h) as f32 / s,
                    ],
                    color,
                })
            });
        self.glyphs.insert(key, glyph);
        glyph
    }

    fn pack(&mut self, w: u32, h: u32, rgba: Vec<u8>) -> Option<(u32, u32)> {
        if w + 2 > ATLAS || h + 2 > ATLAS {
            return None;
        }
        let [mut x, mut y, mut sh] = self.shelf;
        if x + w + 1 > ATLAS {
            (x, y, sh) = (0, y + sh, 0);
        }
        if y + h + 1 > ATLAS {
            self.wipe();
            (x, y, sh) = (0, 0, 0);
        }
        self.shelf = [x + w + 1, y, sh.max(h + 1)];
        self.uploads.push(Upload { x, y, w, h, rgba });
        Some((x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_glyphs_are_rasterized_once() {
        let mut t = Text::new("", 16.0);
        t.line("0123456789", 48.0);
        let (uploads, generation) = (t.uploads.len(), t.generation);
        for n in 0..3000 {
            t.line(&n.to_string(), 48.0);
        }
        assert!(
            t.uploads.len() - uploads < 60,
            "{}",
            t.uploads.len() - uploads
        );
        assert_eq!(t.generation, generation);
        assert!(t.lines.len() <= 1024);
    }

    /// `cargo test --release -- --ignored --nocapture first_use`
    #[test]
    #[ignore = "prints timings"]
    fn first_use_cost() {
        let t0 = std::time::Instant::now();
        let mut t = Text::new("", 16.0);
        println!("new {:?}", t0.elapsed());
        for s in [
            "A",
            "あ",
            "漢",
            "字",
            "ｱ",
            "→",
            "█",
            "\u{e0b0}",
            "\u{f0e7}",
            "🎉",
            "🚀",
            "한",
            "ع",
            "ก",
            "𓀀",
            "\u{10fffd}",
        ] {
            for bold in [false, true] {
                let t0 = std::time::Instant::now();
                t.warm(s, bold);
                println!("{s:?} bold={bold} {:?}", t0.elapsed());
            }
        }
    }
}
