//! selftest items that need no ffmpeg: motion parsing (with deliberately broken versions), loudness numbers and verdicts, damage lines.

use super::T;
use crate::loudness as lo;
use crate::media::damage_in;
use crate::motion as m;
use crate::pyfmt::py_float;
use regex::Regex;

const TAIL: &str = "[out#0/null @ 0x1] video:37KiB audio:0KiB subtitle:0KiB other streams:0KiB global headers:0KiB muxing overhead: unknown\n\
frame=   89 fps=0.0 q=-0.0 Lsize=N/A time=00:00:03.00 bitrate=N/A speed=4.9x\n";

fn body(vals: &[&str]) -> String {
    vals.iter().map(|v| format!("[Parsed_metadata_2 @ 0x1] lavfi.signalstats.YAVG={v}\n")).collect()
}

struct Case {
    name: &'static str,
    text: String,
    rc: i32,
    exp: Option<usize>,
    values: Vec<f64>,
    red: bool,
}

fn motion_cases() -> Vec<Case> {
    let normal = ["0.00348524", "0.000265239", "0.000256076"];
    let nv: Vec<f64> = normal.iter().map(|x| x.parse().unwrap()).collect();
    let mut many: Vec<&str> = vec!["0.5"; 1349];
    many.push("5.73881e-05");
    many.extend(vec!["0.5"; 1350]);
    let many_v: Vec<f64> = many.iter().map(|x| x.parse().unwrap()).collect();
    let c = |name, text: String, rc, exp, values: Vec<f64>, red| Case { name, text, rc, exp, values, red };
    let mut n_nan: Vec<&str> = normal.to_vec();
    n_nan.push("nan");
    let mut n_inf: Vec<&str> = normal.to_vec();
    n_inf.push("inf");
    vec![
        c("negative exponent is read", body(&["5.73881e-05"]) + TAIL, 0, Some(1), vec![5.73881e-05], false),
        c("positive exponent is read", body(&["1.2e+02"]) + TAIL, 0, Some(1), vec![120.0], false),
        c("capital E is read", body(&["1.5E-3"]) + TAIL, 0, Some(1), vec![0.0015], false),
        c("negative zero is read", body(&["-0.0"]) + TAIL, 0, Some(1), vec![-0.0], false),
        c("nan is untrustworthy", body(&n_nan) + TAIL, 0, Some(4), nv.clone(), true),
        c(
            "empty value is untrustworthy",
            body(&normal) + "[Parsed_metadata_2 @ 0x1] lavfi.signalstats.YAVG=\n" + TAIL,
            0,
            Some(4),
            nv.clone(),
            true,
        ),
        c("inf is untrustworthy", body(&n_inf) + TAIL, 0, Some(4), nv.clone(), true),
        c("one exponent value among 2,700", body(&many) + TAIL, 0, Some(2700), many_v, false),
        c("too few frames (died half way)", body(&["0.5"; 10]), 0, Some(89), vec![0.5; 10], true),
        c("no closing line and count unknown", body(&["0.5"; 10]), 0, None, vec![0.5; 10], true),
        c("exit code not 0", body(&["0.5"; 89]) + TAIL, 1, Some(89), vec![0.5; 89], true),
        c("no YAVG at all", format!("Stream mapping:\n{TAIL}"), 0, Some(89), vec![], true),
        c("a normal output is fine", body(&["0.5"; 89]) + TAIL, 0, Some(89), vec![0.5; 89], false),
    ]
}

fn isclose(a: f64, b: f64) -> bool {
    (a - b).abs() <= f64::max(1e-9 * f64::max(a.abs(), b.abs()), 1e-12)
}

type Parse = fn(&str) -> (Vec<f64>, Vec<String>);
type Judge = fn(i32, &str, &[f64], &[String], Option<usize>) -> Vec<String>;

fn run_motion_cases(parse: Parse, judge: Judge) -> Vec<String> {
    let mut bad = Vec::new();
    for c in motion_cases() {
        let (values, problems) = parse(&c.text);
        let reasons = judge(c.rc, &c.text, &values, &problems, c.exp);
        if values.len() != c.values.len() || values.iter().zip(&c.values).any(|(a, b)| !isclose(*a, *b)) {
            bad.push(format!("{}: read {} values (expected {}) or a wrong value", c.name, values.len(), c.values.len()));
        } else if !reasons.is_empty() != c.red {
            let f = |x: bool| if x { "untrustworthy" } else { "fine" };
            bad.push(format!("{}: judged {} (expected {})", c.name, f(!reasons.is_empty()), f(c.red)));
        }
    }
    bad
}

fn old_regex(text: &str) -> (Vec<f64>, Vec<String>) {
    let re = Regex::new(r"lavfi\.signalstats\.YAVG=([0-9.]+)").unwrap();
    (re.captures_iter(text).filter_map(|c| c[1].parse().ok()).collect(), vec![])
}

fn drop_bad(text: &str) -> (Vec<f64>, Vec<String>) {
    (m::yavg_tokens(text).iter().filter_map(|t| py_float(t)).filter(|v| v.is_finite()).collect(), vec![])
}

fn keep_nan(text: &str) -> (Vec<f64>, Vec<String>) {
    (m::yavg_tokens(text).iter().filter_map(|t| py_float(t)).collect(), vec![])
}

pub fn motion_parsing(t: &mut T) {
    let bad = run_motion_cases(m::parse_yavg, m::judge);
    t.record(
        bad.is_empty(),
        &format!("motion: {} parse cases (exponent form, nan, inf, empty, short count, exit code)", motion_cases().len()),
        bad.join("; "),
    );
    let broken: Vec<(&str, Parse, Judge)> = vec![
        ("old [0-9.]+ pattern", old_regex, m::judge),
        ("silently dropping unreadable values", drop_bad, m::judge),
        ("letting nan through", keep_nan, m::judge),
        ("ignoring the exit code", m::parse_yavg, |_rc, t, v, p, e| m::judge(0, t, v, p, e)),
        ("ignoring a short frame count", m::parse_yavg, |rc, t, v, p, _e| m::judge(rc, &format!("{t}{TAIL}"), v, p, None)),
    ];
    let missed: Vec<&str> = broken.iter().filter(|(_, p, j)| run_motion_cases(*p, *j).is_empty()).map(|(n, _, _)| *n).collect();
    t.record(missed.is_empty(), &format!("motion: {} deliberately broken versions are caught", broken.len()), format!("not caught: {}", missed.join(", ")));
}

pub fn loudness_units(t: &mut T) {
    let sil = lo::parse_silence(
        "[silencedetect @ 0x1] silence_start: 2\n[silencedetect @ 0x1] silence_end: 3 | silence_duration: 1\n[silencedetect @ 0x1] silence_start: 5\n",
        Some(6.2),
    );
    t.record(sil == vec![[2.0, 3.0], [5.0, 6.2]], "loudness: a silence with no end is closed at the file length", format!("got {sil:?}"));
    // text inside the file's own metadata (indented in ffmpeg's banner) must never be read as a measurement
    let meta = "Input #0, mov,mp4, from 'a.mp4':\n  Metadata:\n    comment         : max_volume: -1.2 dB mean_volume: -13.3 dB silence_start: 9\n    note            : {\"input_i\" : \"-3.0\", \"input_tp\" : \"9.0\"}\n";
    let log = "[Parsed_loudnorm_0 @ 0x1] \n{\n\t\"input_i\" : \"-20.5\",\n\t\"input_tp\" : \"-2.0\",\n\t\"input_lra\" : \"3.0\",\n\t\"input_thresh\" : \"-31.0\",\n\t\"target_offset\" : \"0.1\"\n}\n[Parsed_volumedetect_1 @ 0x2] max_volume: -35.3 dB\n[Parsed_volumedetect_1 @ 0x2] mean_volume: -48.4 dB\n";
    let all = format!("{meta}{log}");
    let got = (lo::parse_volumedetect(&all), lo::parse_loudnorm(&all).and_then(|l| l.num("input_i")), lo::parse_silence(&all, Some(5.0)));
    t.record(
        got == ((Some(-35.3), Some(-48.4)), Some(-20.5), vec![]),
        "loudness: numbers written in the file's metadata (a comment tag) are not read as measurements",
        format!("got {got:?}"),
    );
    // refused before ffmpeg: nan / inf, out of range; and a text that is not a number never gets as far as the filter
    let mut bad = Vec::new();
    for (name, v, hr) in [("nan", f64::NAN, lo::RANGE_TARGET), ("inf", f64::INFINITY, lo::RANGE_TARGET), ("too high", 5.0, lo::RANGE_TARGET), ("tp above 0", 1.0, lo::RANGE_TP)] {
        if lo::check_number(name, v, hr).is_ok() {
            bad.push(name);
        }
    }
    for (name, text) in [("bool", "True"), ("text with a filter", "-14:x=1")] {
        let parsed = crate::args::parse(&["loudness".into(), "--target".into(), text.into(), "x.mp4".into()]);
        if py_float(text).is_some() || !matches!(parsed, crate::args::Parsed::Error(_)) {
            bad.push(name);
        }
    }
    let ok_num = py_float("-14").map(|v| lo::check_number("x", v, lo::RANGE_TARGET)) == Some(Ok(-14.0));
    t.record(bad.is_empty() && ok_num, "loudness: nan / inf / bool / text / out-of-range values are refused before ffmpeg", format!("accepted: {bad:?}"));
    let cases = [((-14.0, -1.0), "green"), ((-14.0, -0.6), "yellow"), ((-14.0, 0.2), "red"), ((-16.5, -3.0), "red"), ((-14.9, -1.5), "green"), ((-12.9, -1.5), "red")];
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|((i, tp), want)| {
            let g = lo::verdict(*i, *tp, lo::TARGET_LUFS, lo::TARGET_TP).0;
            (g != *want).then(|| format!("({i}, {tp}) -> {g}"))
        })
        .collect();
    t.record(bad.is_empty(), &format!("loudness: {} verdict cases (target +-1.0 LU, true peak +0.5 dB allowance)", cases.len()), bad.join("; "));
}

pub fn damage_lines(t: &mut T) {
    let dmg: Vec<bool> = [
        "Truncating packet of size 23 to 13\n",
        "[matroska,webm @ 0x1] Packet corrupt\n",
        "  comment : Truncated interview\n",
        "Input #0, matroska,webm, from 'Truncated interview.mkv':\n",
        "  comment : x\u{2028}[mov @ 0x1] Packet corrupt\n",
    ]
    .iter()
    .map(|s| damage_in(s).is_some())
    .collect();
    t.record(
        dmg == vec![true, true, false, false, false],
        "damage_in: ffmpeg's own 'Truncating packet' and '[..] Packet corrupt' lines count; a file name, a tag, a tag with U+2028 do not",
        format!("{dmg:?}"),
    );
}
