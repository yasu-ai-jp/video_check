//! motion: how much of a video is standing still. Needs ffmpeg and ffprobe.
//!
//! Map: parse_yavg (read ffmpeg's numbers) / summarize / judge (reasons the run cannot be trusted) / measure / format_report
//!
//! Method: ffmpeg -vf tblend=all_mode=difference,signalstats prints YAVG (the mean luma of the difference to the previous frame) for every frame.
//!   frozen   = YAVG is exactly 0 (not one pixel changed)
//!   nearly   = YAVG < 0.05 (this tool's own cut-off, not a standard)
//! Read "nearly". "frozen" stays low even for identical pictures: H.264 rounding gives +-1 pixel differences (about 40 % for a repeated still image).
//! ffmpeg prints tiny values in exponent form (5.73881e-05); a pattern like [0-9.]+ reads that as 5.73881 and made a static video look 49 % still.
//! So the value is taken whole up to the next space, and anything that is not a finite number, a non-zero ffmpeg exit code, ffmpeg's damage messages
//! or a missing closing summary line makes the result untrustworthy.

use crate::media::{cut_short, damage_in, decode, ffpath, log_text, probe};
use crate::proc::{need_tools, run_capture, CheckError, Res, RunFail};
use crate::pyfmt::{fmt_f, py_float, Json};
use regex::Regex;
use std::sync::OnceLock;

pub const THRESHOLD: f64 = 0.05;
/// showinfo comes first: it prints the size and pixel format of every frame as it arrives, which is how a change in the middle is seen
/// (ffmpeg versions word, or do not word, their own "filter graph reconfigured" message differently)
const VFILTER: &str = "showinfo,tblend=all_mode=difference,signalstats,metadata=print:key=lavfi.signalstats.YAVG";

fn yavg_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"lavfi\.signalstats\.YAVG=(\S*)").unwrap())
}

/// ffmpeg ran to the end (absent if it died half way)
fn done() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)muxing overhead|^frame=\s*\d+.*Lsize").unwrap())
}

/// The raw YAVG texts that ffmpeg's own log lines carry (a file's metadata text is never a measurement).
pub fn yavg_tokens(text: &str) -> Vec<String> {
    yavg_line().captures_iter(&log_text(text, None)).map(|c| c[1].to_string()).collect()
}

/// -> (values read as numbers, problems). Any problem makes the run untrustworthy.
pub fn parse_yavg(text: &str) -> (Vec<f64>, Vec<String>) {
    let (mut values, mut problems) = (Vec::new(), Vec::new());
    for (i, tok) in yavg_tokens(text).iter().enumerate() {
        let i = i + 1;
        if tok.is_empty() {
            problems.push(format!("value {i} is empty: 'YAVG='"));
            continue;
        }
        let Some(v) = py_float(tok) else {
            problems.push(format!("value {i} is not a number: {}", py_repr_str(tok)));
            continue;
        };
        if v.is_nan() || v.is_infinite() {
            problems.push(format!("value {i} is not finite: {}", py_repr_str(tok)));
            continue;
        }
        values.push(v);
    }
    (values, problems)
}

/// `repr(str)` for the plain texts that show up here
pub fn py_repr_str(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub frames: usize,
    pub frozen_pct: f64,
    pub nearly_still_pct: f64,
    pub mean_yavg: f64,
    pub max_yavg: f64,
}

pub fn summarize(values: &[f64]) -> Option<Stats> {
    if values.is_empty() {
        return None;
    }
    let n = values.len() as f64;
    let mut sum = 0.0f64;
    for v in values {
        sum += v;
    }
    Some(Stats {
        frames: values.len(),
        frozen_pct: 100.0 * values.iter().filter(|v| **v == 0.0).count() as f64 / n,
        nearly_still_pct: 100.0 * values.iter().filter(|v| **v < THRESHOLD).count() as f64 / n,
        mean_yavg: sum / n,
        max_yavg: values.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
    })
}

/// Reasons the run cannot be trusted (empty list = fine). expected_out = number of YAVG lines to expect, or None.
pub fn judge(returncode: i32, text: &str, values: &[f64], problems: &[String], expected_out: Option<usize>) -> Vec<String> {
    let mut reasons = Vec::new();
    if returncode != 0 {
        reasons.push(format!("ffmpeg exit code {returncode} (not 0)"));
    }
    if !problems.is_empty() {
        let first: Vec<&str> = problems.iter().take(3).map(|s| s.as_str()).collect();
        reasons.push(format!("{} value(s) could not be read as numbers: {}", problems.len(), first.join(" / ")));
    }
    if values.is_empty() {
        reasons.push("no YAVG value could be read".into());
        return reasons;
    }
    let n = yavg_tokens(text).len() as f64;
    match expected_out {
        Some(e) => {
            if n < 0.9 * e as f64 - 2.0 {
                // a rough guide: a run that stopped half way is far below it
                reasons.push(format!("too few frames (got {}, expected about {e})", n as usize));
            }
        }
        None => {
            if !done().is_match(text) {
                reasons.push("no sign that ffmpeg ran to the end (it probably died half way)".into());
            }
        }
    }
    reasons
}

#[derive(Clone, Debug)]
pub struct MotionResult {
    pub file: String,
    pub stats: Option<Stats>,
    pub reasons: Vec<String>,
}

impl MotionResult {
    pub fn to_json(&self) -> Json {
        let stats = match &self.stats {
            None => Json::Null,
            Some(s) => Json::obj(vec![
                ("frames", Json::Int(s.frames as i64)),
                ("frozen_pct", Json::Float(s.frozen_pct)),
                ("nearly_still_pct", Json::Float(s.nearly_still_pct)),
                ("mean_yavg", Json::Float(s.mean_yavg)),
                ("max_yavg", Json::Float(s.max_yavg)),
            ]),
        };
        Json::obj(vec![
            ("file", Json::s(&self.file)),
            ("stats", stats),
            ("reasons", Json::List(self.reasons.iter().map(Json::s).collect())),
        ])
    }
}

/// Measure one video. Errors: CheckError if it cannot run; `stats` is None when the run cannot be trusted.
pub fn measure(path: &str) -> Res<MotionResult> {
    need_tools()?;
    if !std::path::Path::new(path).is_file() {
        if crate::media::looks_like_url(path) {
            return Err(CheckError::new(crate::media::url_refusal("input")));
        }
        return Err(CheckError::new(format!("file not found: {path}")));
    }
    // the video track a player shows (the default-flagged one, else the first): the same one flash reads
    let st = probe(path)?.video;
    let idx = st.as_ref().map(|s| s.index);
    if st.is_some() {
        if let Some(short) = cut_short(path) {
            return Ok(MotionResult { file: path.to_string(), stats: None, reasons: vec![short] });
        }
    }
    // No frame count is predicted from the container (nb_frames, or duration x frame rate): an MP4 cut with -c copy, B-frames and mixed frame rates make
    // every such estimate wrong for some good file. A run that died half way is caught by the exit code (-xerror), ffmpeg's damage messages, and the
    // closing summary line that only a finished run prints.
    let mut args: Vec<String> = ["-v", "info", "-nostats", "-nostdin", "-xerror", "-an", "-i"].iter().map(|s| s.to_string()).collect();
    args.push(ffpath(path));
    if let Some(i) = idx {
        args.push("-map".into());
        args.push(format!("0:{i}"));
    }
    for s in ["-vf", VFILTER, "-f", "null", "-"] {
        args.push(s.to_string());
    }
    let p = match run_capture("ffmpeg", &args, None) {
        Ok(p) => p,
        Err(RunFail::Spawn(e)) => return Err(CheckError::new(format!("ffmpeg could not be started: {e}"))),
        Err(RunFail::Timeout) => return Err(CheckError::new("ffmpeg timed out")),
    };
    let err = decode(&p.stderr);
    let (values, problems) = parse_yavg(&err);
    let mut reasons = judge(p.code, &err, &values, &problems, None);
    // only ffmpeg's own log lines (they start with "["); a title in the metadata is printed indented
    if log_text(&err, None).contains("Reconfiguring filter graph because video parameters changed") || picture_changes(&err) {
        reasons.push("the picture size or format changes in the middle of the video; the differences across the change are lost".into());
    }
    if let Some(bad) = damage_in(&err) {
        reasons.push(format!("ffmpeg reported '{bad}': the video is damaged or cut short"));
    }
    let stats = if reasons.is_empty() { summarize(&values) } else { None };
    Ok(MotionResult { file: path.to_string(), stats, reasons })
}

pub fn format_report(r: &MotionResult) -> String {
    if !r.reasons.is_empty() {
        return format!("motion check: {}\n  cannot be trusted: {}", r.file, r.reasons.join("; "));
    }
    let s = r.stats.as_ref().expect("stats when no reasons");
    format!(
        "motion check: {}\n  {} frame pairs: nearly still {}% (YAVG < {}), exactly frozen {}% (a rough guide only), mean YAVG {}, max {}",
        r.file,
        s.frames,
        fmt_f(s.nearly_still_pct, 1),
        crate::pyfmt::float_repr(THRESHOLD),
        fmt_f(s.frozen_pct, 1),
        fmt_f(s.mean_yavg, 3),
        fmt_f(s.max_yavg, 3)
    )
}

/// true when the frames that reach the filters do not all have the same size and pixel format (read from showinfo's own log lines)
pub fn picture_changes(err: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"\bfmt:(\S+).*\bs:(\d+x\d+)\b").unwrap());
    let mut first: Option<(String, String)> = None;
    for ln in log_text(err, Some("Parsed_showinfo")).split('\n') {
        if let Some(c) = re.captures(ln) {
            let key = (c[1].to_string(), c[2].to_string());
            match &first {
                None => first = Some(key),
                Some(f) if *f != key => return true,
                _ => {}
            }
        }
    }
    false
}
