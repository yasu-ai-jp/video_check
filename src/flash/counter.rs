//! Flash events: from the area that changed at the same moment, count events per window and keep the count of the last 1 s.
//!
//! Map: Window (one window size) / Counter (decide "flash events" for one kind and level)

use super::blobs::keep_blobs;
use super::npemu::mean_f64;
use super::track::Tb;
use std::collections::VecDeque;

pub const GROUP_SEC: f64 = 0.045; // changes this close in display time count as the same moment
pub const EPS_T: f64 = 1e-6;

struct Event {
    ticks: i128,
    new: Vec<bool>,
    max_area: f64,
    ts: f64,
}

/// One window size (mh x mw cells): per position, the time of the last flash event, and the events of the last 1 s
pub struct Window {
    pub name: String,
    pub custom: bool,
    pub mh: usize,
    pub mw: usize,
    ph: usize, // positions: (h - mh + 1) x (w - mw + 1)
    pw: usize,
    e: Vec<f64>,  // time of the last event per position
    ep: Vec<f64>, // mean "previous change time" of the cells in that event
    q: VecDeque<Event>,
    wsum: Vec<i32>,
}

impl Window {
    pub fn new(name: &str, custom: bool, shape: (usize, usize), mh: usize, mw: usize) -> Window {
        let (ph, pw) = (shape.0 - mh + 1, shape.1 - mw + 1);
        Window {
            name: name.to_string(),
            custom,
            mh,
            mw,
            ph,
            pw,
            e: vec![f64::NEG_INFINITY; ph * pw],
            ep: vec![0.0; ph * pw],
            q: VecDeque::new(),
            wsum: vec![0; ph * pw],
        }
    }

    /// share of the window that the mask covers, at every position
    fn area(&self, mask: &[bool], gh: usize, gw: usize) -> Vec<f64> {
        let (mh, mw) = (self.mh, self.mw);
        if (gh, gw) == (mh, mw) {
            return vec![mask.iter().filter(|b| **b).count() as f64 / (mh * mw) as f64];
        }
        let iw = gw + 1;
        let mut ii = vec![0i32; (gh + 1) * iw];
        for y in 0..gh {
            for x in 0..gw {
                ii[(y + 1) * iw + x + 1] = mask[y * gw + x] as i32;
            }
        }
        for y in 1..=gh {
            for x in 0..=gw {
                ii[y * iw + x] += ii[(y - 1) * iw + x];
            }
        }
        for y in 0..=gh {
            for x in 1..=gw {
                ii[y * iw + x] += ii[y * iw + x - 1];
            }
        }
        let mut out = vec![0f64; self.ph * self.pw];
        for py in 0..self.ph {
            for px in 0..self.pw {
                let s = ii[(py + mh) * iw + px + mw] - ii[py * iw + px + mw] - ii[(py + mh) * iw + px] + ii[py * iw + px];
                out[py * self.pw + px] = s as f64 / (mh * mw) as f64;
            }
        }
        out
    }

    /// mean of a float grid over the window at every position (an integral image, summed in numpy's order)
    fn area_f(&self, x: &[f64], gh: usize, gw: usize) -> Vec<f64> {
        let (mh, mw) = (self.mh, self.mw);
        if (gh, gw) == (mh, mw) {
            return vec![mean_f64(x)];
        }
        let iw = gw + 1;
        let mut ii = vec![0f64; (gh + 1) * iw];
        // cumsum along axis 0, then along axis 1
        let mut c0 = x.to_vec();
        for y in 1..gh {
            for xx in 0..gw {
                c0[y * gw + xx] += c0[(y - 1) * gw + xx];
            }
        }
        for y in 0..gh {
            for xx in 1..gw {
                c0[y * gw + xx] += c0[y * gw + xx - 1];
            }
        }
        for y in 0..gh {
            for xx in 0..gw {
                ii[(y + 1) * iw + xx + 1] = c0[y * gw + xx];
            }
        }
        let mut out = vec![0f64; self.ph * self.pw];
        let denom = (mh * mw) as f64;
        for py in 0..self.ph {
            for px in 0..self.pw {
                let s = ((ii[(py + mh) * iw + px + mw] - ii[py * iw + px + mw]) - ii[(py + mh) * iw + px]) + ii[py * iw + px];
                out[py * self.pw + px] = s / denom;
            }
        }
        out
    }
}

/// what one window reports for one frame
pub struct WinOut {
    pub name: String,
    pub custom: bool,
    /// events in the last 1 s (changes; flashes are half of it)
    pub n: i32,
    pub max_area: f64,
    pub first_ts: f64,
    /// position of the worst window: (row, column, height, width) in cells
    pub pos: Option<(usize, usize, usize, usize)>,
}

/// For one (kind, level): decide "flash events" from the area that changed at the same moment, and keep the count of the last 1 s.
///
/// Per cell: p1 = time of the last change, p2 = time of the one before. Per window position: e = time of the last event,
/// ep = mean of p2 over the cells in it. A cell's last change belongs to event e when e - tau < p1 <= e + tau and either
/// it had already changed when the event was counted, or it is its first change in the event and its previous change is
/// within tau of ep (same phase, a change that straddled two frames). Different phase = a new event (when unsure, count more).
/// At time ts, the cells that changed within tau and are not in the last event: if their area exceeds the threshold at a
/// position, that position starts a new event (e = ts).
pub struct Counter {
    area: f64,
    r: usize,
    gh: usize,
    gw: usize,
    p1: Vec<f64>,
    p2: Vec<f64>,
    s1: Vec<i8>, // direction of the last change (+1 up / -1 down / 0 mean hardly moved)
    has_sign: bool,
    pub windows: Vec<Window>,
}

impl Counter {
    pub fn new(shape: (usize, usize), area: f64, windows: Vec<Window>, r: usize) -> Counter {
        let n = shape.0 * shape.1;
        Counter {
            area,
            r,
            gh: shape.0,
            gw: shape.1,
            p1: vec![f64::NEG_INFINITY; n],
            p2: vec![f64::NEG_INFINITY; n],
            s1: vec![0; n],
            has_sign: true,
            windows,
        }
    }

    fn blobs(&self, m: &[bool]) -> Vec<bool> {
        keep_blobs(m, if self.has_sign { Some(&self.s1) } else { None }, self.gh, self.gw, self.r)
    }

    /// `ts` = display time (float); `ticks` = the same time as an exact whole number of ticks (for the 1 s window edge).
    pub fn step(&mut self, ts: f64, ticks: i128, tb: &Tb, t: &[bool], sign: Option<&[i8]>) -> Vec<WinOut> {
        let tau = GROUP_SEC;
        let n = t.len();
        self.has_sign = sign.is_some();
        if t.iter().any(|b| *b) {
            for c in 0..n {
                if t[c] {
                    self.p2[c] = self.p1[c];
                    self.p1[c] = ts;
                    if let Some(s) = sign {
                        self.s1[c] = s[c];
                    }
                }
            }
        }
        let near: Vec<bool> = self.p1.iter().map(|p| *p > ts - tau - EPS_T).collect();
        let p2c_now: Vec<f64> = self.p2.iter().map(|p| p.max(ts - 1.0)).collect();
        let near_any = near.iter().any(|b| *b);
        let m0 = if near_any { Some(self.blobs(&near)) } else { None };
        let (gh, gw) = (self.gh, self.gw);
        let mut windows = std::mem::take(&mut self.windows);
        for md in windows.iter_mut() {
            if let Some(m0) = &m0 {
                let mut c_area = md.area(m0, gh, gw);
                let wm0: Vec<f64> = (0..n).map(|i| if m0[i] { p2c_now[i] } else { 0.0 }).collect();
                let mut p_area = md.area_f(&wm0, gh, gw);
                // positions whose last event can still take cells
                let alive: Vec<bool> = md.e.iter().map(|e| *e > ts - 2.0 * tau - EPS_T).collect();
                if alive.iter().any(|b| *b) {
                    let epk: Vec<f64> = md.ep.iter().map(|x| (x / (tau / 4.0)).round_ties_even()).collect();
                    let mut pairs: Vec<(f64, f64)> = (0..alive.len()).filter(|i| alive[*i]).map(|i| (md.e[i], epk[i])).collect();
                    pairs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    pairs.dedup();
                    for (e, k) in pairs {
                        let ep = k * (tau / 4.0);
                        let inside: Vec<bool> = (0..n)
                            .map(|c| {
                                let p2c = self.p2[c].max(e - 1.0);
                                let same_phase = (p2c - ep).abs() <= tau + tau / 8.0;
                                (self.p1[c] > e - tau - EPS_T)
                                    && (self.p1[c] <= e + tau + EPS_T)
                                    && ((self.p1[c] <= e + EPS_T) || ((self.p2[c] <= e - tau + EPS_T) && same_phase))
                            })
                            .collect();
                        let m = self.blobs(&(0..n).map(|c| near[c] && !inside[c]).collect::<Vec<_>>());
                        let a = md.area(&m, gh, gw);
                        let wm: Vec<f64> = (0..n).map(|i| if m[i] { p2c_now[i] } else { 0.0 }).collect();
                        let pa = md.area_f(&wm, gh, gw);
                        for pos in 0..alive.len() {
                            if alive[pos] && md.e[pos] == e && epk[pos] == k {
                                c_area[pos] = a[pos];
                                p_area[pos] = pa[pos];
                            }
                        }
                    }
                }
                let new: Vec<bool> = c_area.iter().map(|c| *c > self.area).collect();
                if new.iter().any(|b| *b) {
                    let mut max_area = f64::NEG_INFINITY;
                    for (i, nw) in new.iter().enumerate() {
                        if *nw {
                            md.e[i] = ts;
                            md.ep[i] = p_area[i] / c_area[i];
                            max_area = max_area.max(c_area[i]);
                            md.wsum[i] += 1;
                        }
                    }
                    md.q.push_back(Event { ticks, new, max_area, ts });
                }
            }
            // half-open (ts-1 s, ts] on exact times
            while md.q.front().is_some_and(|ev| tb.le_before_1s(ev.ticks, ticks)) {
                if let Some(ev) = md.q.pop_front() {
                    for (i, nw) in ev.new.iter().enumerate() {
                        if *nw {
                            md.wsum[i] -= 1;
                        }
                    }
                }
            }
        }
        // per window: (name, custom, events in the last 1 s, max area, time of the first counted event, position)
        let mut out = Vec::new();
        for md in windows.iter() {
            let nmax = if md.q.is_empty() { 0 } else { md.wsum.iter().cloned().max().unwrap_or(0) };
            let pos = if nmax != 0 {
                let i = md.wsum.iter().position(|v| *v == nmax).unwrap_or(0);
                Some((i / md.pw, i % md.pw, md.mh, md.mw))
            } else {
                None
            };
            out.push(WinOut {
                name: md.name.clone(),
                custom: md.custom,
                n: nmax,
                max_area: md.q.iter().map(|x| x.max_area).fold(0.0, f64::max),
                first_ts: md.q.front().map_or(ts, |x| x.ts),
                pos,
            });
        }
        self.windows = windows;
        out
    }
}
