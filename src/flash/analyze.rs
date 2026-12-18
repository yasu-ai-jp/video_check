//! The flash check itself: frames in, spans of flashing out.
//!
//! Map: make_windows / blob_size / analyze (per frame: shrink, track, count; then join hits into spans and give the verdict)

use super::color::{cell_size, color_lin, shrink};
use super::counter::{Counter, WinOut, Window};
use super::read::{read_video, Frame, Source};
use super::track::{ColorHistory, Tracker};
use super::{FlashResult, Span, AREA, CUSTOM, DIFF, KINDS, LIMIT, RED_CHROMA, YELLOW};
use crate::proc::{CheckError, Res};
use crate::pyfmt::{round_n, round_ties_even};

/// smallest square (in cells) that makes a 'blob': 1/60 of the short side (about 18 px at 1080p)
pub fn blob_size(h: usize, w: usize) -> usize {
    std::cmp::max(1, round_ties_even(h.min(w) as f64 / 60.0) as usize)
}

/// windows for the chosen standard: (name, custom?, mh, mw)
pub fn make_windows(shape: (usize, usize), standard: &str) -> Vec<(&'static str, bool, usize, usize)> {
    let (h, w) = shape;
    let s = h.min(w);
    let mut out = Vec::new();
    let rnd = |x: f64| std::cmp::max(1, round_ties_even(x) as usize);
    if standard == "both" || standard == "itu" {
        out.push(("ITU screen", false, h, w));
    }
    if standard == "both" || standard == "wcag" {
        out.push(("WCAG 1/3 window", false, rnd(h as f64 / 3.0), rnd(w as f64 / 3.0)));
        out.push(("small 1/4 (custom)", true, rnd(s as f64 / 4.0), rnd(s as f64 / 4.0)));
        out.push(("small 1/6 (custom)", true, rnd(s as f64 / 6.0), rnd(s as f64 / 6.0)));
    }
    out
}

struct Rec {
    t: f64,
    end: f64,
    start: f64,
    kind: usize,
    level: &'static str,
    rate: f64,
    area: f64,
    windows: Vec<(String, f64)>,
    window: (String, Option<[i64; 4]>),
}

/// The best window by (events, not the whole screen): on a tie prefer a window that has a position over the whole screen. The first one wins a full tie.
fn best_of<'a>(xs: &'a [&'a WinOut], by_name: bool) -> Option<&'a WinOut> {
    let mut best: Option<&WinOut> = None;
    for x in xs {
        let better = match best {
            None => true,
            Some(b) => {
                if by_name {
                    (x.n, x.name != "ITU screen") > (b.n, b.name != "ITU screen")
                } else {
                    x.n > b.n
                }
            }
        };
        if better {
            best = Some(x);
        }
    }
    best
}

/// Run the check. `source` = None reads the file; a test passes frames of its own.
pub fn analyze(path: &str, standard: &str, source: Option<Source>) -> Res<FlashResult> {
    analyze_with(path, standard, source, DIFF)
}

/// the same with another luminance-difference threshold (a test breaks it on purpose to show that the red it sees is a real result)
pub fn analyze_with(path: &str, standard: &str, source: Option<Source>, diff: f64) -> Res<FlashResult> {
    let src = match source {
        Some(s) => s,
        None => read_video(path)?,
    };
    let (fps, duration_meta, w_px, h_px) = (src.fps, src.duration, src.w, src.h);
    let (b, w, h) = cell_size(w_px, h_px)?;
    let n = w * h;
    let mut strict = Tracker::new(n, diff, RED_CHROMA);
    let mut loose = Tracker::new(n, diff * YELLOW, RED_CHROMA * YELLOW);
    let mut history = ColorHistory::new();
    let wins = make_windows((h, w), standard);
    let r = blob_size(h, w);
    // [kind][0 = red level, 1 = yellow level]
    // red level: reference windows plus custom small windows (the custom ones never make red). yellow level: reference windows only.
    let mut counters: Vec<[Counter; 2]> = KINDS
        .iter()
        .map(|_| {
            [
                Counter::new((h, w), AREA, wins.iter().map(|(nm, dj, mh, mw)| Window::new(nm, *dj, (h, w), *mh, *mw)).collect(), r),
                Counter::new(
                    (h, w),
                    AREA * YELLOW,
                    wins.iter().filter(|x| !x.1).map(|(nm, dj, mh, mw)| Window::new(nm, *dj, (h, w), *mh, *mw)).collect(),
                    r,
                ),
            ]
        })
        .collect();
    let red_n = (2.0 * LIMIT).floor() as i32 + 1; // 7 changes > 3 flashes (6 changes)
    let yellow_n = (2.0 * LIMIT * YELLOW).floor() as i32 + 1; // 5 changes > 2.4 flashes
    let mut log: Vec<Rec> = Vec::new();
    let mut peak = [0.0f64; 2];
    let mut peak_custom = [0.0f64; 2];
    let dt = 1.0 / fps;
    let mut count: i64 = 0;
    let mut t0: Option<i128> = None;
    let (mut ts, mut last_dur): (f64, Option<f64>) = (0.0, None);
    for item in src.frames {
        let Frame { ticks, dur_ticks, tb, data } = item?;
        let i = count;
        let t0v = *t0.get_or_insert(ticks);
        let rel = ticks - t0v;
        ts = tb.secs(rel);
        last_dur = dur_ticks.map(|d| tb.secs(d));
        let end_of_frame = ts + last_dur.filter(|d| *d != 0.0).unwrap_or(dt);
        let cells = shrink(&data, w_px, h_px, b);
        let col = color_lin(&cells.rgb);
        let ls: [&[f32]; 3] = [&col.l, &cells.lmax, &cells.lmin];
        history.drop_old(&tb, rel);
        let tg = strict.step(i, ls, &col.u, &col.v, &col.red, &history);
        let ty = loose.step(i, ls, &col.u, &col.v, &col.red, &history);
        history.add(rel, i, col.u.clone(), col.v.clone(), col.red.clone());
        for (ki, kind) in KINDS.iter().enumerate() {
            let [cr, cy] = &mut counters[ki];
            let (res, res_y) = if *kind == "general" {
                (cr.step(ts, rel, &tb, &tg.changed, Some(&tg.signed)), cy.step(ts, rel, &tb, &ty.changed, Some(&ty.signed)))
            } else {
                (cr.step(ts, rel, &tb, &tg.red_changed, None), cy.step(ts, rel, &tb, &ty.red_changed, None))
            };
            let refw: Vec<&WinOut> = res.iter().filter(|x| !x.custom).collect();
            let cus: Vec<&WinOut> = res.iter().filter(|x| x.custom).collect();
            let all_y: Vec<&WinOut> = res_y.iter().collect();
            let b_ref = best_of(&refw, true);
            let b_cus = best_of(&cus, false);
            let b_y = best_of(&all_y, true);
            let n_ref = b_ref.map_or(0, |x| x.n);
            let n_cus = b_cus.map_or(0, |x| x.n);
            peak[ki] = peak[ki].max(n_ref as f64 / 2.0);
            peak_custom[ki] = peak_custom[ki].max(n_cus as f64 / 2.0);
            let per_window: Vec<(String, f64)> = res.iter().map(|x| (x.name.clone(), x.n as f64 / 2.0)).collect();
            let mut note = |level: &'static str, bx: &WinOut| {
                let xywh = bx.pos.map(|(py, px, mh_, mw_)| {
                    let (x0, y0) = (px * b, py * b);
                    [x0 as i64, y0 as i64, (mw_ * b).min(w_px - x0) as i64, (mh_ * b).min(h_px - y0) as i64]
                });
                log.push(Rec {
                    t: ts,
                    end: end_of_frame,
                    start: bx.first_ts,
                    kind: ki,
                    level,
                    rate: bx.n as f64 / 2.0,
                    area: bx.max_area,
                    windows: per_window.clone(),
                    window: (bx.name.clone(), xywh),
                });
            };
            if n_ref >= red_n {
                if let Some(bx) = b_ref {
                    note("red", bx);
                }
            } else if let Some(by) = b_y.filter(|x| x.n >= yellow_n) {
                note("yellow", by);
            }
            if n_cus >= red_n && n_ref < red_n {
                if let Some(bc) = b_cus {
                    note(CUSTOM, bc);
                }
            }
        }
        count += 1;
    }
    if count == 0 {
        return Err(CheckError::new("no frame could be read"));
    }
    let duration = ts + last_dur.filter(|d| *d != 0.0).unwrap_or(dt); // the last frame's display length as ffmpeg reports it
    if let Some(dm) = duration_meta {
        if dm != 0.0 && duration < dm - f64::max(0.5, 2.0 * dt) {
            return Err(CheckError::new(format!(
                "could not check: only read part of the video ({} s of {} s)",
                crate::pyfmt::fmt_f(duration, 2),
                crate::pyfmt::fmt_f(dm, 2)
            )));
        }
    }
    // join consecutive hits of the same kind and level into spans (1 s windows that overlap = one span)
    let mut spans: Vec<Rec> = Vec::new();
    for ki in 0..KINDS.len() {
        for level in ["red", "yellow", CUSTOM] {
            let mut cur: Option<usize> = None;
            for rec in log.iter().filter(|x| x.kind == ki && x.level == level) {
                if let Some(ci) = cur.filter(|ci| rec.t - spans[*ci].t <= 1.0) {
                    let c = &mut spans[ci];
                    c.t = rec.t;
                    c.end = c.end.max(rec.end);
                    c.start = c.start.min(rec.start);
                    if rec.rate > c.rate {
                        c.rate = rec.rate;
                        c.window = rec.window.clone();
                    }
                    c.area = c.area.max(rec.area);
                    for (k, val) in &rec.windows {
                        match c.windows.iter_mut().find(|(n2, _)| n2 == k) {
                            Some(slot) => slot.1 = slot.1.max(*val),
                            None => c.windows.push((k.clone(), 0.0f64.max(*val))),
                        }
                    }
                } else {
                    spans.push(Rec {
                        t: rec.t,
                        end: rec.end,
                        start: rec.start,
                        kind: rec.kind,
                        level: rec.level,
                        rate: rec.rate,
                        area: rec.area,
                        windows: rec.windows.clone(),
                        window: rec.window.clone(),
                    });
                    cur = Some(spans.len() - 1);
                }
            }
        }
    }
    let mut spans: Vec<Span> = spans
        .into_iter()
        .map(|sp| Span {
            end: round_n(sp.end.min(duration), 3),
            start: round_n(0.0f64.max(sp.start.min(duration)), 3),
            kind: KINDS[sp.kind].to_string(),
            level: sp.level.to_string(),
            rate: sp.rate,
            area: round_n(sp.area, 3),
            windows: sp.windows,
            window_name: sp.window.0,
            xywh: sp.window.1,
        })
        .collect();
    let reds: Vec<Span> = spans.iter().filter(|s| s.level == "red").cloned().collect();
    spans.retain(|s| s.level == "red" || !reds.iter().any(|a| a.kind == s.kind && a.start <= s.start && s.end <= a.end));
    spans.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.level.cmp(&b.level)));
    let verdict_ref = if !reds.is_empty() {
        "red"
    } else if spans.iter().any(|s| s.level == "yellow") {
        "yellow"
    } else {
        "green"
    };
    let custom_note = log.iter().any(|x| x.level == CUSTOM);
    let verdict = if verdict_ref != "green" {
        verdict_ref
    } else if custom_note {
        "yellow"
    } else {
        "green"
    };
    Ok(FlashResult {
        file: path.to_string(),
        standard: standard.to_string(),
        fps,
        size: [w_px as i64, h_px as i64],
        grid: [w as i64, h as i64],
        frames: count,
        duration: round_n(duration, 3),
        verdict: verdict.to_string(),
        verdict_standard: verdict_ref.to_string(),
        custom_note,
        peak_per_sec: peak,
        peak_per_sec_custom: peak_custom,
        spans,
    })
}
