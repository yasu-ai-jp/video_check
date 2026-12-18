//! video_check: three finishing checks for a rendered video (mp4): loudness (-14 LUFS), flashing light, standing-still share.
//!
//! Map: Io (where the text goes) / run_loudness, run_flash, run_motion (one check on one file) / each (several files) /
//!      cmd_check / cmd_normalize / main_with (the command line) / main_std
//!
//! Usage:
//!   video_check check   VIDEO [--json]                    # all three; one verdict per check
//!   video_check loudness VIDEO... [--target -14] [--tp -1.0] [--json]
//!   video_check normalize VIDEO [-o OUT] [--target -14] [--tp -1.0] [--lra 7]   # writes a NEW .mp4/.m4v/.mov/.m4a file; never overwrites
//!   video_check flash   VIDEO... [--standard both|itu|wcag] [--json]
//!   video_check motion  VIDEO... [--max-still PERCENT] [--json]
//!   video_check --selftest
//! Exit codes: 0 = pass (green or yellow) / 1 = red (flash over the threshold, loudness off target, still share over --max-still) /
//!             2 = could not check (missing file, no audio, ffmpeg died part-way). A red wins over a 2.
//! Needs: ffmpeg and ffprobe on PATH. Writes nothing except `normalize`'s output file.

use crate::args::{self, Args, Parsed};
use crate::flash;
use crate::loudness::{self as lo, Ctx};
use crate::media::probe;
use crate::motion;
use crate::normalize;
use crate::proc::{CheckError, Res};
use crate::pyfmt::{clean, dumps, fmt_f, fmt_g, Json};
use std::io::Write;

pub const RED: i32 = 1;
pub const UNKNOWN: i32 = 2;

/// Where the text goes (a test collects it instead of printing it).
pub struct Io {
    pub out: Box<dyn Write + Send>,
    pub err: Box<dyn Write + Send>,
    /// set when the result could not be written (a closed pipe, a full disk): the exit code then says so
    pub write_failed: bool,
}

impl Io {
    pub fn std() -> Io {
        Io { out: Box::new(std::io::stdout()), err: Box::new(std::io::stderr()), write_failed: false }
    }
    pub fn println(&mut self, s: &str) {
        if writeln!(self.out, "{s}").is_err() || self.out.flush().is_err() {
            self.write_failed = true;
        }
    }
    pub fn eprintln(&mut self, s: &str) {
        let _ = writeln!(self.err, "{s}");
        let _ = self.err.flush();
    }
}

type Check<'a> = Box<dyn Fn() -> Res<Outcome> + 'a>;
type Summary<'a> = Vec<(&'a str, String)>;

/// the result of one check on one file
pub struct Outcome {
    pub level: String,
    pub data: Json,
    pub text: String,
}

pub fn run_loudness(ctx: &Ctx, path: &str, target: f64, tp: f64) -> Res<Outcome> {
    let target = lo::check_number("--target", target, lo::RANGE_TARGET)?;
    let tp = lo::check_number("--tp", tp, lo::RANGE_TP)?;
    let d = lo::measure(ctx, path)?;
    let (level, lines) = lo::verdict(d.integrated_lufs, d.true_peak_dbtp, target, tp);
    let text = lo::format_report(&d, &level, &lines);
    Ok(Outcome { level, data: d.to_json(), text })
}

pub fn run_flash(path: &str, standard: &str) -> Res<Outcome> {
    let r = flash::analyze(path, standard, None)?;
    Ok(Outcome { level: r.verdict.clone(), data: r.to_json(), text: flash::format_report(&r) })
}

pub fn run_motion(path: &str, max_still: Option<f64>) -> Res<Outcome> {
    let r = motion::measure(path)?;
    if !r.reasons.is_empty() {
        return Err(CheckError::new(format!("motion check cannot be trusted: {}", r.reasons.join("; "))));
    }
    let mut text = motion::format_report(&r);
    let mut level = "green";
    if let (Some(ms), Some(s)) = (max_still, &r.stats) {
        if s.nearly_still_pct > ms {
            level = "red";
            text.push_str(&format!("\n  red: nearly still {}% is over --max-still {}%", fmt_f(s.nearly_still_pct, 1), fmt_g(ms)));
        }
    }
    Ok(Outcome { level: level.into(), data: r.to_json(), text })
}

/// run `f` for every file; print results; exit code = 1 if any red, else 2 if any could not be checked, else 0
fn each(io: &mut Io, files: &[String], as_json: bool, mut f: impl FnMut(&str) -> Res<Outcome>) -> i32 {
    let (mut worst, mut outs) = (0, Vec::new());
    for file in files {
        match f(file) {
            Err(e) => {
                io.eprintln(&format!("error: {e}"));
                if worst == 0 {
                    worst = UNKNOWN;
                }
            }
            Ok(res) => {
                if !as_json {
                    io.println(&res.text);
                }
                if res.level == "red" {
                    worst = RED;
                }
                outs.push(res.data);
            }
        }
    }
    if as_json {
        let v = if files.len() == 1 && !outs.is_empty() { outs.remove(0) } else { Json::List(outs) };
        io.println(&dumps(&clean(v)));
    }
    worst
}

fn cmd_check(io: &mut Io, ctx: &Ctx, a: &Args) -> i32 {
    let path = &a.files[0];
    let parts: Vec<(&str, Check)> = vec![
        ("loudness", Box::new(|| run_loudness(ctx, path, a.target, a.tp))),
        ("flash", Box::new(|| run_flash(path, "both"))),
        ("motion", Box::new(|| run_motion(path, a.max_still))),
    ];
    let mut summary: Summary = Vec::new();
    let mut worst = 0;
    let mut results: Vec<(String, Json)> = Vec::new();
    for (name, f) in parts {
        match f() {
            Err(e) => {
                io.eprintln(&format!("error ({name}): {e}"));
                summary.push((name, "could not check".into()));
                results.push((name.to_string(), Json::obj(vec![("error", Json::s(e.msg))])));
                worst = if worst == RED { worst } else { UNKNOWN };
            }
            Ok(res) => {
                results.push((name.to_string(), res.data));
                if !a.json {
                    io.println(&format!("{}\n", res.text));
                }
                if res.level == "red" {
                    worst = RED;
                }
                summary.push((name, res.level));
            }
        }
    }
    if a.json {
        let mut items = vec![
            ("file".to_string(), Json::s(path)),
            ("verdicts".to_string(), Json::Obj(summary.iter().map(|(n, v)| (n.to_string(), Json::s(v))).collect())),
        ];
        items.extend(results);
        io.println(&dumps(&clean(Json::Obj(items))));
    } else {
        let parts: Vec<String> = summary.iter().map(|(n, v)| format!("{n}: {v}")).collect();
        io.println(&format!("summary for {path}: {}", parts.join(" | ")));
    }
    worst
}

fn cmd_normalize(io: &mut Io, ctx: &Ctx, a: &Args) -> i32 {
    let src = &a.files[0];
    let r = (|| -> Res<(String, normalize::Normalized)> {
        let dst = match a.output.as_deref() {
            Some(o) if !o.is_empty() => o.to_string(),
            _ => normalize::default_output(src, probe(src)?.video.is_some()),
        };
        let mut log_lines: Vec<String> = Vec::new();
        let res = normalize::normalize(ctx, src, &dst, a.target, a.tp, a.lra, &mut |s: &str| log_lines.push(s.to_string()));
        for l in &log_lines {
            io.println(l);
        }
        Ok((dst, res?))
    })();
    let (dst, r) = match r {
        Ok(x) => x,
        Err(e) => {
            io.eprintln(&format!("error: {e}"));
            return UNKNOWN;
        }
    };
    let (b, af) = (&r.before, &r.after);
    io.println(&format!(
        "input : {src}\noutput: {dst}\n  integrated {} -> {} LUFS | true peak {} -> {} dBTP | LRA {} -> {} LU",
        fmt_f(b.input_i(), 1),
        fmt_f(af.input_i(), 1),
        fmt_f(b.input_tp(), 1),
        fmt_f(af.input_tp(), 1),
        fmt_f(b.input_lra(), 1),
        fmt_f(af.input_lra(), 1)
    ));
    let (level, lines) = lo::verdict(af.input_i(), af.input_tp(), a.target, a.tp);
    io.println(&format!("  {}", lines.join("\n  ")));
    if level == "red" {
        RED
    } else {
        0
    }
}

/// the command line; returns the exit code
pub fn main_with(argv: &[String], io: &mut Io, ctx: &Ctx) -> i32 {
    let code = dispatch(argv, io, ctx);
    if io.write_failed {
        io.eprintln("error: the result could not be written to the output (is it closed or full?)");
        return UNKNOWN;
    }
    code
}

fn dispatch(argv: &[String], io: &mut Io, ctx: &Ctx) -> i32 {
    let a = match args::parse(argv) {
        Parsed::Help => {
            io.println(args::HELP);
            return 0;
        }
        Parsed::Error(m) => {
            io.eprintln(args::USAGE);
            io.eprintln(&format!("video_check: error: {m}"));
            return 2;
        }
        Parsed::Run(a) => a,
    };
    if a.selftest {
        return crate::selftest::run(io);
    }
    let Some(cmd) = a.command.clone().filter(|_| !a.files.is_empty()) else {
        io.eprintln(args::USAGE);
        io.eprintln("video_check: error: give a command and at least one video file");
        return 2;
    };
    if (cmd == "check" || cmd == "normalize") && a.files.len() != 1 {
        // a second file would be skipped without a word, and a green result for the first would look like one for all
        io.eprintln(&format!("error: `{cmd}` takes exactly one video file (got {}); run it once per file", a.files.len()));
        return UNKNOWN;
    }
    // an address is refused before anything else and never printed back (not in a message, not in the JSON of `check`): it can carry a secret.
    // (The other commands refuse such a file by itself, the others of the list still run; see `media::probe`.)
    if (cmd == "check" || cmd == "normalize") && crate::media::looks_like_url(&a.files[0]) {
        io.eprintln(&format!("error: {}", crate::media::url_refusal("input")));
        return UNKNOWN;
    }
    if cmd == "normalize" && a.output.as_deref().is_some_and(crate::media::looks_like_url) {
        io.eprintln(&format!("error: {}", crate::media::url_refusal("output")));
        return UNKNOWN;
    }
    match cmd.as_str() {
        "check" => cmd_check(io, ctx, &a),
        "normalize" => cmd_normalize(io, ctx, &a),
        "loudness" => each(io, &a.files, a.json, |f| run_loudness(ctx, f, a.target, a.tp)),
        "flash" => each(io, &a.files, a.json, |f| run_flash(f, &a.standard)),
        _ => each(io, &a.files, a.json, |f| run_motion(f, a.max_still)),
    }
}

pub fn main_std(argv: &[String]) -> i32 {
    let mut io = Io::std();
    main_with(argv, &mut io, &Ctx::default())
}
