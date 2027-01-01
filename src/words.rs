//! What the screen shouts while you type.

/// Milestones and their cheers.
pub const RANKS: [(u32, &[&str]); 7] = [
    (
        25,
        &[
            "NICE!",
            "GOOD!",
            "いいね!",
            "COOL!",
            "その調子!",
            "WARMED UP!",
        ],
    ),
    (
        50,
        &[
            "GREAT!!",
            "SWEET!!",
            "ノッてきた!!",
            "ON FIRE!!",
            "絶好調!!",
            "GROOVY!!",
        ],
    ),
    (
        100,
        &[
            "AWESOME!!",
            "百連撃!!",
            "AMAZING!!",
            "最高潮!!",
            "FEVER TIME!!",
            "覚醒!!",
        ],
    ),
    (
        200,
        &[
            "INSANE!!!",
            "爆速!!!",
            "UNREAL!!!",
            "鬼神!!!",
            "OVERDRIVE!!!",
            "限界突破!!!",
        ],
    ),
    (
        400,
        &[
            "UNSTOPPABLE!!!",
            "無双!!!",
            "RAMPAGE!!!",
            "止まらない!!!",
            "HYPERSONIC!!!",
        ],
    ),
    (
        700,
        &[
            "GODLIKE!!!!",
            "神の指!!!!",
            "LEGENDARY!!!!",
            "天衣無縫!!!!",
            "BEYOND HUMAN!!!!",
        ],
    ),
    (
        1000,
        &[
            "ASCENDED",
            "解脱",
            "ONE WITH VIM",
            "宇宙と一体化",
            "TRANSCENDENCE",
        ],
    ),
];
/// Past the last milestone, one more cheer every this many hits.
pub const ENCORE: u32 = 500;

const CALM: &[&str] = &[
    "ポンッ",
    "カチッ",
    "タッ",
    "トンッ",
    "ピコッ",
    "pop!",
    "tap!",
    "click!",
    "blip!",
    "ping!",
];
const WARM: &[&str] = &[
    "ドン!",
    "バシッ!",
    "ズバッ!",
    "カッ!",
    "シュッ!",
    "ビシッ!",
    "BAM!",
    "POW!",
    "ZAP!",
    "WHAM!",
    "SNAP!",
    "BOOM!",
];
const HOT: &[&str] = &[
    "ドゴォ!!",
    "ズドドド!!",
    "バリバリ!!",
    "ギュイーン!!",
    "神速!!",
    "超絶!!",
    "オラオラ!!",
    "KABOOM!!",
    "KA-POW!!",
    "TURBO!!",
    "BLAZING!!",
    "CRITICAL!!",
];
const ENTER: &[&str] = &[
    "ズドン!",
    "ターンッ!",
    "ッターン!!",
    "NEXT!",
    "改行!",
    "SLAM!",
    "DROP!",
];
const ERASE: &[&str] = &[
    "ポイッ",
    "サクッ",
    "消滅!",
    "oops!",
    "poof!",
    "ナシ!",
    "無に帰す",
];
const OPEN: &[&str] = &["OPEN!", "開!", "カパッ", "いざ!"];
const CLOSE: &[&str] = &["CLOSE!", "閉!", "パタン", "FIN!"];
const QUOTE: &[&str] = &["QUOTE!", "曰く!", "ヒソヒソ", "\"!\""];
const END: &[&str] = &["DONE!", "完!", "ビシッ!", "PERIOD!"];
const DIGIT: &[&str] = &["+1 UP!", "JACKPOT!", "カウント!", "LUCKY!", "777!"];
const LOUD: &[&str] = &["BIG!", "デカッ!", "CAPS!", "どーん!"];
const KANJI: &[&str] = &["達筆!", "和!", "雅!", "お見事!", "日本語!"];

/// Words that suit the typed text. `energy` is 0..1.
pub fn for_text(text: &str, energy: f32) -> &'static [&'static str] {
    match text.chars().next() {
        Some('(' | '[' | '{' | '<' | '「') => OPEN,
        Some(')' | ']' | '}' | '>' | '」') => CLOSE,
        Some('"' | '\'' | '`') => QUOTE,
        Some(';' | '.' | '。') => END,
        Some('0'..='9') => DIGIT,
        Some('A'..='Z') => LOUD,
        Some('\u{4e00}'..='\u{9fff}') => KANJI,
        _ if energy < 0.25 => CALM,
        _ if energy < 0.65 => WARM,
        _ => HOT,
    }
}
pub fn enter() -> &'static [&'static str] {
    ENTER
}
pub fn erase() -> &'static [&'static str] {
    ERASE
}

/// Every word, to get the glyphs ready before they are needed.
pub fn all() -> impl Iterator<Item = &'static str> {
    [
        CALM, WARM, HOT, ENTER, ERASE, OPEN, CLOSE, QUOTE, END, DIGIT, LOUD, KANJI,
    ]
    .into_iter()
    .chain(RANKS.iter().map(|r| r.1))
    .flatten()
    .copied()
}
