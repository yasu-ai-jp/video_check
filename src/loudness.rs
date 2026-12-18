//! loudness: measure the loudness of a video's audio, and bring it to a target (default -14 LUFS). Needs ffmpeg and ffprobe.
//!
//! Map: measure (one ffmpeg pass: loudnorm analysis + silences + max/mean volume) / verdict / format_report /
//!      normalize (2-pass linear loudnorm, video copied, then re-checks the true peak and re-renders if it went over) -> see normalize.rs
//!
//! Why -14 LUFS: it is this tool's default target, a level often used as a reference for online video (-14 LUFS integrated). How a platform
//! plays a file depends on the platform and the viewer's settings; a mix at -18 LUFS may sound quieter than its neighbours. Keep the source mix quiet (headroom), and bring the finished file to -14 at the end.
//! What is measured (same as ffmpeg's loudnorm analysis, input_*): integrated loudness I (LUFS), true peak TP (dBTP), loudness range LRA (LU), gate threshold.
//!   max / mean volume (dB) come from volumedetect. It works in 16-bit integers, so max_volume is capped at 0.0 dB; look at TP for overs.
//! The audio is split with asplit: branch 1 = loudnorm on the original float audio; branch 2 = silencedetect + volumedetect (integer audio).
//!   Putting volumedetect in front of loudnorm in one chain clips the audio at 0 dBFS first and the TP comes out too low (+5.94 dBTP read as 0.16).
//! Verdict: I within +-1.0 LU of the target; TP at or below the limit = green, up to 0.5 dB over = yellow (AAC raises a little), more = red.

use crate::media::{cut_short, damage_in, ffpath_os, log_from, log_text, probe, run_ffmpeg};
use crate::proc::{CheckError, Res};
use crate::pyfmt::{float_repr, fmt_f, fmt_g, py_float, round_n, Json};
use regex::Regex;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

pub const TARGET_LUFS: f64 = -14.0;
pub const TARGET_TP: f64 = -1.0;
pub const TARGET_LRA: f64 = 7.0;
pub const RANGE_TARGET: (f64, f64) = (-70.0, -5.0);
pub const RANGE_TP: (f64, f64) = (-9.0, 0.0);
pub const RANGE_LRA: (f64, f64) = (1.0, 50.0);
pub const I_TOLERANCE: f64 = 1.0; // verdict: |I - target| above this = red
pub const TP_ALLOWANCE: f64 = 0.5; // verdict: TP up to this much over the limit = yellow
pub const SILENCE_DB: f64 = -50.0;
pub const SILENCE_SEC: f64 = 0.5;

/// Settings that a test may change, and a record of the ffmpeg arguments that were really used.
#[derive(Clone)]
pub struct Ctx {
    /// ffmpeg is stopped after `stall_per_sec` x (length of the input) + `stall_base` seconds; a normal render takes a small fraction of that
    pub stall_per_sec: f64,
    pub stall_base: f64,
    pub ffmpeg_log: Option<Arc<Mutex<Vec<Vec<String>>>>>,
    /// a test sets this to give the FIRST render a time limit so short that it always stalls (the same on every ffmpeg version)
    pub first_try_limit: Option<f64>,
}

impl Default for Ctx {
    fn default() -> Ctx {
        Ctx { stall_per_sec: 2.0, stall_base: 20.0, ffmpeg_log: None, first_try_limit: None }
    }
}

impl Ctx {
    pub fn run_ffmpeg<A: AsRef<std::ffi::OsStr>>(&self, args: &[A], timeout: Option<f64>) -> Res<crate::media::FfmpegRun> {
        if let Some(l) = &self.ffmpeg_log {
            l.lock().unwrap_or_else(|e| e.into_inner()).push(args.iter().map(|a| a.as_ref().to_string_lossy().into_owned()).collect());
        }
        run_ffmpeg(args, timeout)
    }
}

/// a finite number inside lo_hi (checked before it goes into an ffmpeg filter string)
pub fn check_number(name: &str, v: f64, lo_hi: (f64, f64)) -> Res<f64> {
    if !v.is_finite() || !(lo_hi.0 <= v && v <= lo_hi.1) {
        return Err(CheckError::new(format!(
            "{name} must be a finite number from {} to {} (got {})",
            float_repr(lo_hi.0),
            float_repr(lo_hi.1),
            float_repr(v)
        )));
    }
    Ok(v)
}

/// A value of loudnorm's JSON: a number when it reads as one (ffmpeg prints "-inf" for silence), else the text.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Num(f64),
    Str(String),
}

/// loudnorm's analysis (input_i, input_tp, input_lra, input_thresh, target_offset, ...)
#[derive(Clone, Debug, Default)]
pub struct Ln(pub BTreeMap<String, Val>);

impl Ln {
    pub fn num(&self, k: &str) -> Option<f64> {
        match self.0.get(k) {
            Some(Val::Num(x)) => Some(*x),
            _ => None,
        }
    }
    /// the value as it is written into an ffmpeg filter string (a float prints like Python's repr)
    pub fn text(&self, k: &str) -> Option<String> {
        self.0.get(k).map(|v| match v {
            Val::Num(x) => float_repr(*x),
            Val::Str(s) => s.clone(),
        })
    }
    pub fn input_i(&self) -> f64 {
        self.num("input_i").unwrap_or(f64::NAN)
    }
    pub fn input_tp(&self) -> f64 {
        self.num("input_tp").unwrap_or(f64::NAN)
    }
    pub fn input_lra(&self) -> f64 {
        self.num("input_lra").unwrap_or(f64::NAN)
    }
}

fn cached(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

const NUM: &str = r"(-?(?:\d+(?:\.\d+)?|inf))";

/// loudnorm's JSON block in ffmpeg's stderr -> numbers, or None
pub fn parse_loudnorm(err: &str) -> Option<Ln> {
    static R: OnceLock<Regex> = OnceLock::new();
    // from loudnorm's own log line on: the file's metadata comes earlier
    let text = log_from(err, "Parsed_loudnorm");
    let m = cached(&R, r#"\{[^{}]*"input_i"[^{}]*\}"#).find(&text)?;
    let v: serde_json::Value = serde_json::from_str(m.as_str()).ok()?;
    let mut out = BTreeMap::new();
    for (k, x) in v.as_object()? {
        let val = match x {
            serde_json::Value::String(s) => match py_float(s) {
                Some(f) => Val::Num(f),
                None => Val::Str(s.clone()),
            },
            serde_json::Value::Number(n) => Val::Num(n.as_f64()?),
            other => Val::Str(other.to_string()),
        };
        out.insert(k.clone(), val);
    }
    Some(Ln(out))
}

/// (max_db, mean_db) from volumedetect's lines
pub fn parse_volumedetect(err: &str) -> (Option<f64>, Option<f64>) {
    let text = log_text(err, Some("Parsed_volumedetect"));
    let find = |key: &str| -> Option<f64> {
        let re = Regex::new(&format!(r"{key}:\s*{NUM} dB")).unwrap();
        re.captures(&text).and_then(|c| py_float(&c[1]))
    };
    (find("max_volume"), find("mean_volume"))
}

/// silencedetect output -> [[start, end], ...] in seconds. A last silence with no end is closed at `length`.
pub fn parse_silence(err: &str, length: Option<f64>) -> Vec<[f64; 2]> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = cached(&R, &format!(r"silence_(start|end):\s*{NUM}"));
    let text = log_text(err, Some("silencedetect"));
    let mut spans: Vec<[f64; 2]> = Vec::new();
    let mut start: Option<f64> = None;
    for m in re.captures_iter(&text) {
        let Some(t) = py_float(&m[2]) else { continue };
        if &m[1] == "start" {
            start = Some(t.max(0.0));
        } else if let Some(s) = start {
            spans.push([s, t]);
            start = None;
        }
    }
    if let (Some(s), Some(l)) = (start, length) {
        spans.push([s, s.max(l)]);
    }
    spans.into_iter().map(|[a, b]| [round_n(a, 3), round_n(b, 3)]).collect()
}

pub fn tail_chars(s: &str, n: usize) -> String {
    let cs: Vec<char> = s.chars().collect();
    cs[cs.len().saturating_sub(n)..].iter().collect()
}

pub fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Run `af` on the FIRST audio stream (the one normalize rewrites) and return ffmpeg's stderr.
/// -xerror makes a decode error a failure, and warnings that say the input is cut short or damaged are refused too: such a file still
/// decodes with exit code 0 otherwise, and a partial read must not turn into a green result.
fn run_audio(ctx: &Ctx, path: &Path, af: &str) -> Res<String> {
    let mut args: Vec<OsString> = vec![OsString::from("-xerror"), OsString::from("-i"), ffpath_os(path)];
    args.extend(["-map", "0:a:0", "-af", af, "-f", "null", "-"].iter().map(OsString::from));
    let p = ctx.run_ffmpeg(&args, None)?;
    if p.code != 0 {
        return Err(CheckError::new(format!(
            "could not check: ffmpeg stopped (exit code {}); the audio may be damaged or cut short: {}\n{}",
            p.code,
            path.display(),
            tail_chars(p.stderr.trim(), 300)
        )));
    }
    if let Some(bad) = damage_in(&p.stderr) {
        // the demuxer / decoder said the input is cut short or damaged (exit code 0 anyway)
        return Err(CheckError::new(format!("could not check: ffmpeg reported '{bad}'; the audio is damaged or cut short: {}", path.display())));
    }
    Ok(p.stderr)
}

fn audio_present(path: &Path) -> Res<crate::media::Probe> {
    let info = probe(path)?;
    if info.audio.is_none() {
        return Err(CheckError::new(format!("no audio stream: {}", path.display())));
    }
    if let Some(short) = cut_short(path) {
        return Err(CheckError::new(format!("could not check: {short}: {}", path.display())));
    }
    Ok(info)
}

fn loudnorm_probe_filter() -> String {
    format!("loudnorm=I={}:TP={}:LRA={}:print_format=json", fmt_g(TARGET_LUFS), float_repr(TARGET_TP), fmt_g(TARGET_LRA))
}

/// loudnorm analysis only -> numbers (input_i, input_tp, input_lra, input_thresh, target_offset). Errors: CheckError.
pub fn measure_simple<P: AsRef<Path>>(ctx: &Ctx, path: P) -> Res<Ln> {
    let path = path.as_ref();
    audio_present(path)?;
    let err = run_audio(ctx, path, &loudnorm_probe_filter())?;
    match parse_loudnorm(&err) {
        Some(ln) if ln.num("input_i").is_some() => Ok(ln),
        _ => Err(CheckError::new(format!("could not measure loudness: {}\n{}", path.display(), tail_chars(&err, 600)))),
    }
}

#[derive(Clone, Debug)]
pub struct Measure {
    pub file: String,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
    pub lra_lu: f64,
    pub gate_threshold: Option<f64>,
    pub max_db: Option<f64>,
    pub mean_db: Option<f64>,
    pub silences: Vec<[f64; 2]>,
    pub silence_total: f64,
    pub silence_db: f64,
    pub silence_sec: f64,
    pub duration: Option<f64>,
}

impl Measure {
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            ("file", Json::s(&self.file)),
            ("integrated_lufs", Json::Float(self.integrated_lufs)),
            ("true_peak_dbtp", Json::Float(self.true_peak_dbtp)),
            ("lra_lu", Json::Float(self.lra_lu)),
            ("gate_threshold", Json::opt_f(self.gate_threshold)),
            ("max_db", Json::opt_f(self.max_db)),
            ("mean_db", Json::opt_f(self.mean_db)),
            ("silences", Json::List(self.silences.iter().map(|[a, b]| Json::List(vec![Json::Float(*a), Json::Float(*b)])).collect())),
            // the first (Python) version printed an empty sum as the whole number 0
            ("silence_total", if self.silences.is_empty() { Json::Int(0) } else { Json::Float(self.silence_total) }),
            ("silence_rule", Json::obj(vec![("db", Json::Float(self.silence_db)), ("sec", Json::Float(self.silence_sec))])),
            ("duration", Json::opt_f(self.duration)),
        ])
    }
}

/// Measure one file in one ffmpeg pass. Errors: CheckError when it cannot be measured (no audio, unreadable, no ffmpeg).
pub fn measure(ctx: &Ctx, path: &str) -> Res<Measure> {
    measure_with(ctx, path, SILENCE_DB, SILENCE_SEC)
}

pub fn measure_with(ctx: &Ctx, path: &str, silence_db: f64, silence_sec: f64) -> Res<Measure> {
    check_number("silence_db", silence_db, (-120.0, 0.0))?;
    check_number("silence_sec", silence_sec, (0.01, 3600.0))?;
    let info = audio_present(Path::new(path))?;
    let af = format!(
        "asplit=2[ln][vd];[ln]{};[vd]silencedetect=n={}dB:d={},volumedetect,anullsink",
        loudnorm_probe_filter(),
        float_repr(silence_db),
        float_repr(silence_sec)
    );
    let err = run_audio(ctx, Path::new(path), &af)?;
    let ln = match parse_loudnorm(&err) {
        Some(ln) if ln.num("input_i").is_some() => ln,
        _ => return Err(CheckError::new(format!("could not read the loudness: {path}\n{}", tail_chars(&err, 600)))),
    };
    let sil = parse_silence(&err, info.duration);
    let (max_db, mean_db) = parse_volumedetect(&err);
    let mut total = 0.0f64;
    for [a, b] in &sil {
        total += b - a;
    }
    Ok(Measure {
        file: path.to_string(),
        integrated_lufs: ln.input_i(),
        true_peak_dbtp: ln.input_tp(),
        lra_lu: ln.input_lra(),
        gate_threshold: ln.num("input_thresh"),
        max_db,
        mean_db,
        silence_total: round_n(total, 3),
        silences: sil,
        silence_db,
        silence_sec,
        duration: info.duration,
    })
}

/// -> (level, lines). level = "green" / "yellow" / "red".
pub fn verdict(i: f64, tp: f64, target: f64, tp_limit: f64) -> (String, Vec<String>) {
    let mut lines = Vec::new();
    let mut level = "green";
    let over = tp - tp_limit;
    if over <= 0.0 {
        lines.push(format!("green: true peak {} dBTP (limit {} or lower)", fmt_f(tp, 1), fmt_g(tp_limit)));
    } else if over <= TP_ALLOWANCE + 1e-9 {
        lines.push(format!(
            "yellow: true peak {} dBTP is {} over the limit {} (up to {} is let through: AAC raises it a little)",
            fmt_f(tp, 2),
            fmt_f(over, 2),
            fmt_g(tp_limit),
            float_repr(TP_ALLOWANCE)
        ));
        level = "yellow";
    } else {
        lines.push(format!(
            "red: true peak {} dBTP is {} over the limit {} (more than {})",
            fmt_f(tp, 2),
            fmt_f(over, 2),
            fmt_g(tp_limit),
            float_repr(TP_ALLOWANCE)
        ));
        level = "red";
    }
    if (i - target).abs() > I_TOLERANCE {
        lines.push(format!(
            "red: integrated loudness {} LUFS is {} LU away from the target {} (allowed +-{}); video_check normalize writes a copy at the target",
            fmt_f(i, 1),
            fmt_f((i - target).abs(), 1),
            fmt_g(target),
            float_repr(I_TOLERANCE)
        ));
        level = "red";
    } else {
        lines.push(format!("green: integrated loudness {} LUFS (target {})", fmt_f(i, 1), fmt_g(target)));
    }
    (level.to_string(), lines)
}

fn opt_repr(x: Option<f64>) -> String {
    x.map_or("None".to_string(), float_repr)
}

pub fn format_report(d: &Measure, level: &str, lines: &[String]) -> String {
    let sil = &d.silences;
    let mut shown: Vec<String> = sil.iter().take(6).map(|[a, b]| format!("{}-{}", fmt_f(*a, 2), fmt_f(*b, 2))).collect();
    let mut shown_s = shown.join(" ");
    if sil.len() > 6 {
        shown_s.push_str(&format!(" ...{} more", sil.len() - 6));
    }
    shown.clear();
    let mut head = format!(
        "loudness check: {}\n  I {} LUFS  TP {} dBTP  LRA {} LU  max {} dB  mean {} dB\n  silence ({} dB or lower for {} s or more): {} span(s), {} s",
        d.file,
        fmt_f(d.integrated_lufs, 2),
        fmt_f(d.true_peak_dbtp, 2),
        fmt_f(d.lra_lu, 2),
        opt_repr(d.max_db),
        opt_repr(d.mean_db),
        fmt_g(d.silence_db),
        fmt_g(d.silence_sec),
        sil.len(),
        fmt_f(d.silence_total, 2)
    );
    if !sil.is_empty() {
        head.push_str(&format!(": {shown_s}"));
    }
    format!("{head}\n  {}\n  overall: {level}", lines.join("\n  "))
}
