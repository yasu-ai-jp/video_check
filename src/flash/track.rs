//! Per-cell change tracking of the flash check.
//!
//! Map: Tb (exact display times) / ColorHistory (colours of the last 1 s) / Tracker (opposite changes per cell: luminance and red)

use std::collections::VecDeque;

pub const DARK_MAX: f64 = 0.80; // only count when the darker side is below this

/// A frame's display time is a whole number of `num/den` seconds. Times are compared as whole numbers, never as floats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tb {
    pub num: i128,
    pub den: i128,
}

impl Tb {
    /// a <= b - 1 s
    pub fn le_before_1s(&self, a: i128, b: i128) -> bool {
        a * self.num <= b * self.num - self.den
    }
    /// seconds as a float, correctly rounded
    pub fn secs(&self, ticks: i128) -> f64 {
        (ticks * self.num) as f64 / self.den as f64
    }
}

pub struct HistEntry {
    pub ticks: i128,
    pub idx: i64,
    pub u: Vec<f32>,
    pub v: Vec<f32>,
    pub red: Vec<bool>,
    pub any_red: bool,
}

/// per cell, the colours (u', v', red) of the last 1 s: (ts-1 s, ts]
#[derive(Default)]
pub struct ColorHistory {
    pub q: VecDeque<HistEntry>,
    n_red: i64,
}

impl ColorHistory {
    pub fn new() -> ColorHistory {
        ColorHistory::default()
    }
    pub fn drop_old(&mut self, tb: &Tb, ticks: i128) {
        while self.q.front().is_some_and(|e| tb.le_before_1s(e.ticks, ticks)) {
            if let Some(e) = self.q.pop_front() {
                self.n_red -= e.any_red as i64;
            }
        }
    }
    pub fn has_red(&self, red_now: &[bool]) -> bool {
        self.n_red > 0 || red_now.iter().any(|b| *b)
    }
    pub fn add(&mut self, ticks: i128, idx: i64, u: Vec<f32>, v: Vec<f32>, red: Vec<bool>) {
        let any_red = red.iter().any(|b| *b);
        self.n_red += any_red as i64;
        self.q.push_back(HistEntry { ticks, idx, u, v, red, any_red });
    }
}

/// what a tracker found in one frame
pub struct Step {
    pub changed: Vec<bool>,
    /// which way the cell mean moved (+1 / -1; 0 = hardly moved = a pattern swapped inside the cell)
    pub signed: Vec<i8>,
    pub red_changed: Vec<bool>,
}

/// Find opposite changes per cell (luminance and red). step() returns the cells that changed in this frame.
pub struct Tracker {
    diff: f32,
    quarter: f32,
    dark: f32,
    chroma2: f32,
    hi: Option<[Vec<f32>; 3]>,
    lo: Option<[Vec<f32>; 3]>,
    dir: Vec<i8>,
    last_red: Vec<i64>, // frame index of the last red change
    refm: Vec<f32>,     // cell mean at the last change
}

impl Tracker {
    pub fn new(n: usize, diff: f64, red_chroma: f64) -> Tracker {
        Tracker {
            diff: diff as f32,
            quarter: (diff / 4.0) as f32,
            dark: DARK_MAX as f32,
            chroma2: (red_chroma * red_chroma) as f32,
            hi: None,
            lo: None,
            dir: vec![0; n],
            last_red: vec![-1; n],
            refm: Vec::new(),
        }
    }

    /// `ls` = (mean, brightest, darkest) luminance per cell. Any of the three moving the other way counts as one change.
    pub fn step(&mut self, idx: i64, ls: [&[f32]; 3], u: &[f32], v: &[f32], red: &[bool], history: &ColorHistory) -> Step {
        let n = self.dir.len();
        if self.hi.is_none() {
            self.hi = Some([ls[0].to_vec(), ls[1].to_vec(), ls[2].to_vec()]);
            self.lo = self.hi.clone();
            self.refm = ls[0].to_vec();
            return Step { changed: vec![false; n], signed: vec![0; n], red_changed: vec![false; n] };
        }
        let (hi, lo) = (self.hi.as_mut().unwrap(), self.lo.as_mut().unwrap());
        let mut changed = vec![false; n];
        let mut signed = vec![0i8; n];
        for c in 0..n {
            let (mut up_any, mut down_any) = (false, false);
            for k in 0..3 {
                up_any |= ls[k][c] - lo[k][c] >= self.diff && lo[k][c] < self.dark;
                down_any |= hi[k][c] - ls[k][c] >= self.diff && ls[k][c] < self.dark;
            }
            let up = up_any && self.dir[c] != 1;
            let down = down_any && self.dir[c] != -1 && !up;
            let ch = up || down;
            for k in 0..3 {
                if ch {
                    hi[k][c] = ls[k][c];
                    lo[k][c] = ls[k][c];
                } else {
                    hi[k][c] = hi[k][c].max(ls[k][c]);
                    lo[k][c] = lo[k][c].min(ls[k][c]);
                }
            }
            if up {
                self.dir[c] = 1;
            } else if down {
                self.dir[c] = -1;
            }
            // which way the cell MEAN moved
            let dm = ls[0][c] - self.refm[c];
            let sign: i8 = if dm >= self.quarter {
                1
            } else if dm <= -self.quarter {
                -1
            } else {
                0
            };
            if ch {
                signed[c] = sign;
                self.refm[c] = ls[0][c];
            }
            changed[c] = ch;
        }
        // red: against any colour of the last 1 s (after this cell's last red change), far in u'v' and one side saturated red
        let mut red_changed = vec![false; n];
        if history.q.is_empty() || !history.has_red(red) {
            return Step { changed, signed, red_changed };
        }
        for c in 0..n {
            let last = self.last_red[c];
            for e in history.q.iter() {
                if e.idx < last {
                    continue;
                }
                let (du, dv) = (e.u[c] - u[c], e.v[c] - v[c]);
                let d2 = du * du + dv * dv;
                if d2 > self.chroma2 && (e.red[c] || red[c]) {
                    red_changed[c] = true;
                    break;
                }
            }
            if red_changed[c] {
                self.last_red[c] = idx;
            }
        }
        Step { changed, signed, red_changed }
    }
}
