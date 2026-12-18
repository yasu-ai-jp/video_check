//! flash: flashing-light check for a rendered video (photosensitive-seizure guidelines). Needs ffmpeg and ffprobe.
//!
//! Map: constants / color (colour maths, shrinking) / track (per-cell changes) / blobs (pattern-swap filter) /
//!      counter (flash events per 1 s, per window) / read (frames + exact display times) / analyze / format_report
//!
//! Verdict: red = a threshold of the guidelines below was exceeded in the guideline's own window (exit code 1);
//!          yellow = this tool's own precaution (80 % of every threshold; not a violation); yellow-custom = small custom windows only.
//!
//! Numbers and where they come from (checked 2026-09-28):
//! [ITU] ITU-R BT.1702-3 (11/2023) Annex 1 Guideline 1  https://www.itu.int/rec/R-REC-BT.1702-3-202311-I/en
//!   - a flash = a pair of opposite changes in luminance (up then down, or down then up)
//!   - harmful when the darker state is below 160 cd/m2 and the difference is 20 cd/m2 or more; SDR white peak is taken as 200 cd/m2 (Note 3)
//!     -> in relative luminance: difference >= 0.1 and darker side < 0.8 (20/200, 160/200)
//!   - a change to or from a saturated red can be harmful regardless of brightness
//!   - not allowed when both hold: the area flashing together is more than 25 % of the screen, and there are more than 3 flashes
//!     (= more than 6 changes) in any 1 second
//!   - the 160 cd/m2 Michelson 1/17 rule applies to HDR programmes only (this tool assumes SDR)
//! [WCAG] WCAG 2.2 SC 2.3.1 Three Flashes or Below Threshold  https://www.w3.org/TR/WCAG22/#three-flashes-or-below-threshold
//!   - general flash = opposite changes of 10 % or more of relative luminance (max 1.0), darker state below 0.80
//!   - allowed: no more than 3 general flashes and no more than 3 red flashes in 1 second, or the flashing area is 25 % or less
//!     of any 10-degree field of view (341x256 px of a 1024x768 screen: one third of width and of height)
//!   - red flash: one state has R/(R+G+B) >= 0.8 and the CIE 1976 u'v' distance between the two states is above 0.2
//!   - relative luminance = 0.2126 R + 0.7152 G + 0.0722 B (R, G, B = sRGB converted back to linear)
//!
//! How it counts (an approximation of the wording above; it can err on either side):
//!   - every frame is read in linear light, shrunk to cells of about 1/320 of the long side (the mean, the brightest and the darkest pixel of each cell are tracked)
//!   - per cell, a change is counted when the signal moved by >= 0.1 against the last turning point in the opposite direction
//!   - the area of cells that changed within GROUP_SEC of each other is measured per window position; above 25 % it is one "flash event"
//!   - windows: ITU = whole screen, WCAG = 1/3 x 1/3 of the screen; custom small windows (1/4 and 1/6 of the short side) only produce yellow-custom
//!   - a pattern that swaps (bright and dark cells mixed finer than 1/60 of the short side, cell mean hardly moving) is not counted; it does not look like a flash
//!   - flashes per second = events / 2, counted over the half-open interval (t - 1 s, t] on exact display times
//! Not checked: stripe patterns (BT.1702 Guideline 2), HDR / wide gamut, the length (duration) of the flashing as an extra risk, display size and viewing distance.
//! Known misses: pattern swaps finer than 1/60 of the short side that really flicker in place are dropped; a short flash on top of moving texture may not be counted.

pub mod analyze;
pub mod blobs;
pub mod color;
pub mod counter;
pub mod npemu;
pub mod read;
pub mod track;

use crate::pyfmt::{fmt_f, float_repr, Json};

// ---- thresholds (sources above) ----
pub const DIFF: f64 = 0.10; // relative luminance difference (ITU 20/200 cd/m2, WCAG 10 %)
pub const AREA: f64 = 0.25; // flashing area share
pub const LIMIT: f64 = 3.0; // flashes per second allowed (more than this = red)
pub const RED_CHROMA: f64 = 0.2; // u'v' distance
pub const YELLOW: f64 = 0.8; // yellow = 80 % of every threshold (this tool's own precaution)
pub const CUSTOM: &str = "yellow-custom";
pub const KINDS: [&str; 2] = ["general", "red"];

pub use analyze::analyze;
pub use read::{read_video, Frame, Source};

#[derive(Clone, Debug)]
pub struct Span {
    pub end: f64,
    pub start: f64,
    pub kind: String,
    pub level: String,
    pub rate: f64,
    pub area: f64,
    pub windows: Vec<(String, f64)>,
    pub window_name: String,
    pub xywh: Option<[i64; 4]>,
}

#[derive(Clone, Debug)]
pub struct FlashResult {
    pub file: String,
    pub standard: String,
    pub fps: f64,
    pub size: [i64; 2],
    pub grid: [i64; 2],
    pub frames: i64,
    pub duration: f64,
    pub verdict: String,
    pub verdict_standard: String,
    pub custom_note: bool,
    pub peak_per_sec: [f64; 2],
    pub peak_per_sec_custom: [f64; 2],
    pub spans: Vec<Span>,
}

impl FlashResult {
    pub fn to_json(&self) -> Json {
        let pk = |p: &[f64; 2]| Json::obj(vec![("general", Json::Float(p[0])), ("red", Json::Float(p[1]))]);
        let spans = self
            .spans
            .iter()
            .map(|s| {
                Json::obj(vec![
                    ("end", Json::Float(s.end)),
                    ("start", Json::Float(s.start)),
                    ("kind", Json::s(&s.kind)),
                    ("level", Json::s(&s.level)),
                    ("rate", Json::Float(s.rate)),
                    ("area", Json::Float(s.area)),
                    ("windows", Json::Obj(s.windows.iter().map(|(k, v)| (k.clone(), Json::Float(*v))).collect())),
                    (
                        "window",
                        Json::obj(vec![
                            ("name", Json::s(&s.window_name)),
                            ("xywh", s.xywh.map_or(Json::Null, |a| Json::List(a.iter().map(|x| Json::Int(*x)).collect()))),
                        ]),
                    ),
                ])
            })
            .collect();
        Json::obj(vec![
            ("file", Json::s(&self.file)),
            ("standard", Json::s(&self.standard)),
            ("fps", Json::Float(self.fps)),
            ("size", Json::List(self.size.iter().map(|x| Json::Int(*x)).collect())),
            ("grid", Json::List(self.grid.iter().map(|x| Json::Int(*x)).collect())),
            ("frames", Json::Int(self.frames)),
            ("duration", Json::Float(self.duration)),
            ("verdict", Json::s(&self.verdict)),
            ("verdict_standard", Json::s(&self.verdict_standard)),
            ("custom_note", Json::Bool(self.custom_note)),
            ("peak_per_sec", pk(&self.peak_per_sec)),
            ("peak_per_sec_custom", pk(&self.peak_per_sec_custom)),
            ("spans", Json::List(spans)),
        ])
    }
}

pub fn format_report(r: &FlashResult) -> String {
    let mut out = vec![
        format!("flash check: {}", r.file),
        format!(
            "  {}x{} {} fps {} s ({} frames) / standard {} / measured in linear light on a {}x{} cell grid",
            r.size[0],
            r.size[1],
            fmt_f(r.fps, 2),
            float_repr(r.duration),
            r.frames,
            r.standard,
            r.grid[0],
            r.grid[1]
        ),
    ];
    for s in &r.spans {
        let win: Vec<String> = s.windows.iter().map(|(n, v)| format!("{n} {}", fmt_f(*v, 1))).collect();
        out.push(format!(
            "  {} {}-{} s  {} flashes: max {}/s, area {}%  (per window, flashes/s at the threshold: {})",
            s.level,
            fmt_f(s.start, 2),
            fmt_f(s.end, 2),
            s.kind,
            fmt_f(s.rate, 1),
            fmt_f(s.area * 100.0, 0),
            win.join(", ")
        ));
        if let Some([x, y, ww, hh]) = s.xywh {
            out.push(format!("      worst window: {} top-left x={x} y={y} width {ww} height {hh} (source pixels)", s.window_name));
        }
    }
    let (pk, pc) = (&r.peak_per_sec, &r.peak_per_sec_custom);
    // the heading names only the windows that were judged (the Python version always prints both)
    let heading = match r.standard.as_str() {
        "itu" => "reference window (ITU whole screen)",
        "wcag" => "reference window (WCAG 1/3)",
        _ => "reference windows (ITU whole screen, WCAG 1/3)",
    };
    out.push(format!(
        "  {}: {} (max per second: general {}, red {})",
        heading,
        r.verdict_standard,
        fmt_f(pk[0], 1),
        fmt_f(pk[1], 1)
    ));
    out.push(
        "    red = over the ITU-R BT.1702 / WCAG 2.3.1 threshold of 3 flashes (exit code 1). yellow = this tool's own precaution (difference, area and count at 80 %; over 2.4 flashes); not a violation"
            .to_string(),
    );
    if r.standard != "itu" {
        out.push(format!(
            "  custom small windows (1/4 and 1/6 of the short side): {} (max per second: general {}, red {}); not a violation, never red, not in the exit code",
            if r.custom_note { "note" } else { "none" },
            fmt_f(pc[0], 1),
            fmt_f(pc[1], 1)
        ));
    }
    out.push(format!("  overall: {} (counts are this tool's approximation: opposite changes / 2)", r.verdict));
    out.push("  not checked: stripe patterns (BT.1702 Guideline 2), HDR, the length (duration) of the flashing as an extra risk, display size and viewing distance".to_string());
    out.join("\n")
}
