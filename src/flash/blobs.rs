//! Blob filter of the flash check: keep changed cells that form a real flash, drop a pattern that merely swaps in place.
//!
//! Map: box_sum (sum of every r x r box) / open_mask (morphological opening) / keep_blobs

pub const SAME_SIDE: f64 = 0.8; // share of one direction among changed cells nearby that counts as "moved together"
pub const DENSITY: f64 = 0.25; // share of changed cells nearby needed for that rule

/// sum of every r x r box of a (h x w) grid of 0 / 1 values (top-left based; size (h-r+1) x (w-r+1))
fn box_sum(x: &[i32], h: usize, w: usize, r: usize) -> Vec<i32> {
    let iw = w + 1;
    let mut ii = vec![0i32; (h + 1) * iw];
    for y in 0..h {
        for xx in 0..w {
            ii[(y + 1) * iw + xx + 1] = x[y * w + xx];
        }
    }
    for y in 1..=h {
        for xx in 0..=w {
            ii[y * iw + xx] += ii[(y - 1) * iw + xx];
        }
    }
    for y in 0..=h {
        for xx in 1..=w {
            ii[y * iw + xx] += ii[y * iw + xx - 1];
        }
    }
    let (oh, ow) = (h - r + 1, w - r + 1);
    let mut out = vec![0i32; oh * ow];
    for y in 0..oh {
        for xx in 0..ow {
            out[y * ow + xx] = ii[(y + r) * iw + xx + r] - ii[y * iw + xx + r] - ii[(y + r) * iw + xx] + ii[y * iw + xx];
        }
    }
    out
}

fn to_i32(m: &[bool]) -> Vec<i32> {
    m.iter().map(|b| *b as i32).collect()
}

/// morphological opening with an r x r square: drops blobs too thin or small to hold the square, keeps big ones as they are
pub fn open_mask(mask: &[bool], h: usize, w: usize, r: usize) -> Vec<bool> {
    if r <= 1 || !mask.iter().any(|b| *b) {
        return mask.to_vec();
    }
    if h < r || w < r {
        return vec![false; h * w];
    }
    let fits = box_sum(&to_i32(mask), h, w, r);
    let (fh, fw) = (h - r + 1, w - r + 1);
    let (ph, pw) = (h + r - 1, w + r - 1);
    let mut pad = vec![0i32; ph * pw];
    for y in 0..fh {
        for x in 0..fw {
            pad[(r - 1 + y) * pw + r - 1 + x] = (fits[y * fw + x] == (r * r) as i32) as i32;
        }
    }
    box_sum(&pad, ph, pw, r).into_iter().map(|v| v > 0).collect()
}

/// sum of the k x k box centred on each cell (outside = 0)
fn box_c(x: &[bool], h: usize, w: usize, k: usize) -> Vec<i32> {
    let half = k / 2;
    let (ph, pw) = (h + 2 * half, w + 2 * half);
    let mut pad = vec![0i32; ph * pw];
    for y in 0..h {
        for xx in 0..w {
            pad[(y + half) * pw + xx + half] = x[y * w + xx] as i32;
        }
    }
    box_sum(&pad, ph, pw, k)
}

/// Keep only changed cells that are not a pattern swap. A cell stays if either
///   (1) it is in a same-direction blob that holds an r x r square, or
///   (2) in the (2r+1)^2 box around it, >= DENSITY of the cells changed and >= SAME_SIDE of those went the same way.
/// Bright and dark cells mixed finer than r, and cells whose mean hardly moved (sign 0), are dropped.
/// sign None (red flashes have no direction): rule (1) only.
pub fn keep_blobs(t: &[bool], sign: Option<&[i8]>, h: usize, w: usize, r: usize) -> Vec<bool> {
    let Some(sign) = sign else {
        return open_mask(t, h, w, r);
    };
    let n = h * w;
    let u: Vec<bool> = (0..n).map(|i| t[i] && sign[i] > 0).collect();
    let d: Vec<bool> = (0..n).map(|i| t[i] && sign[i] < 0).collect();
    let (ou, od) = (open_mask(&u, h, w, r), open_mask(&d, h, w, r));
    let mut keep: Vec<bool> = (0..n).map(|i| ou[i] || od[i]).collect();
    if r > 1 {
        let k = 2 * r + 1;
        let (bu, bd) = (box_c(&u, h, w, k), box_c(&d, h, w, k));
        let dens = DENSITY * k as f64 * k as f64;
        for i in 0..n {
            let tot = (bu[i] + bd[i]) as f64;
            let dense = tot >= dens;
            keep[i] = keep[i] || (u[i] && dense && bu[i] as f64 >= SAME_SIDE * tot) || (d[i] && dense && bd[i] as f64 >= SAME_SIDE * tot);
        }
    }
    keep
}
