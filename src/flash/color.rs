//! Colour maths of the flash check: sRGB -> linear light, shrinking a frame to cells, luminance and u'v' chromaticity.
//!
//! Map: lin8 / cell_size / shrink (frame -> cells: mean RGB, brightest and darkest pixel) / color_lin (cells -> L, u', v', red mask)
//!
//! Everything is float32 in the order the first (Python / numpy) version used, so the numbers agree to the last digit.

use super::npemu::reduceat_add_f32;
use crate::proc::{CheckError, Res};
use std::sync::OnceLock;

pub const LONG_SIDE_CELLS: usize = 320; // about this many cells along the long side
pub const RED_RATIO: f64 = 0.8; // saturated red: R/(R+G+B) in linear values
pub const D65_UV: (f64, f64) = (0.1978, 0.4683);

const fn f(x: f64) -> f32 {
    x as f32
}

/// linear light of every 8-bit sRGB value
pub fn lin8() -> &'static [f32; 256] {
    static T: OnceLock<[f32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0f32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let c = i as f64 / 255.0;
            let v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
            *slot = v as f32;
        }
        t
    })
}

/// frame size -> (cell side in px, cells across, cells down)
pub fn cell_size(w: usize, h: usize) -> Res<(usize, usize, usize)> {
    if w == 0 || h == 0 {
        return Err(CheckError::new(format!("cannot read the frame size ({w}x{h})")));
    }
    let b = std::cmp::max(1, w.max(h).div_ceil(LONG_SIDE_CELLS));
    Ok((b, w.div_ceil(b), h.div_ceil(b)))
}

/// A frame shrunk to `h` x `w` cells.
pub struct Cells {
    pub h: usize,
    pub w: usize,
    /// mean linear RGB of each cell
    pub rgb: Vec<[f32; 3]>,
    /// luminance of the brightest / darkest pixel of each cell (a mean alone dilutes a change that covers part of a cell)
    pub lmax: Vec<f32>,
    pub lmin: Vec<f32>,
}

/// RGB frame (H x W x 3 bytes) -> per b x b cell: (mean linear RGB, brightest pixel L, darkest pixel L).
pub fn shrink(frame: &[u8], w: usize, h: usize, b: usize) -> Cells {
    let t = lin8();
    let n = w * h;
    let mut li = vec![[0f32; 3]; n];
    let mut lp = vec![0f32; n];
    for i in 0..n {
        let (r, g, bl) = (t[frame[3 * i] as usize], t[frame[3 * i + 1] as usize], t[frame[3 * i + 2] as usize]);
        li[i] = [r, g, bl];
        lp[i] = r * f(0.2126) + g * f(0.7152) + bl * f(0.0722);
    }
    if b == 1 {
        return Cells { h, w, rgb: li, lmax: lp.clone(), lmin: lp };
    }
    let ch = h.div_ceil(b);
    let cw = w.div_ceil(b);
    // rows first (axis 0), then columns (axis 1)
    let mut s1 = vec![[0f32; 3]; ch * w];
    let mut mx1 = vec![0f32; ch * w];
    let mut mn1 = vec![0f32; ch * w];
    let mut buf: Vec<f32> = Vec::with_capacity(b);
    for yb in 0..ch {
        let (y0, y1) = (yb * b, ((yb + 1) * b).min(h));
        for x in 0..w {
            for c in 0..3 {
                buf.clear();
                for y in y0..y1 {
                    buf.push(li[y * w + x][c]);
                }
                s1[yb * w + x][c] = reduceat_add_f32(&buf);
            }
            let mut mx = f32::NEG_INFINITY;
            let mut mn = f32::INFINITY;
            for y in y0..y1 {
                mx = mx.max(lp[y * w + x]);
                mn = mn.min(lp[y * w + x]);
            }
            mx1[yb * w + x] = mx;
            mn1[yb * w + x] = mn;
        }
    }
    let mut rgb = vec![[0f32; 3]; ch * cw];
    let mut lmax = vec![0f32; ch * cw];
    let mut lmin = vec![0f32; ch * cw];
    for yb in 0..ch {
        let ny = ((yb + 1) * b).min(h) - yb * b;
        for xb in 0..cw {
            let (x0, x1) = (xb * b, ((xb + 1) * b).min(w));
            let nx = x1 - x0;
            let den = (ny as f32) * (nx as f32);
            for c in 0..3 {
                buf.clear();
                for x in x0..x1 {
                    buf.push(s1[yb * w + x][c]);
                }
                rgb[yb * cw + xb][c] = reduceat_add_f32(&buf) / den;
            }
            let mut mx = f32::NEG_INFINITY;
            let mut mn = f32::INFINITY;
            for x in x0..x1 {
                mx = mx.max(mx1[yb * w + x]);
                mn = mn.min(mn1[yb * w + x]);
            }
            lmax[yb * cw + xb] = mx;
            lmin[yb * cw + xb] = mn;
        }
    }
    Cells { h: ch, w: cw, rgb, lmax, lmin }
}

/// Relative luminance, u', v' and the saturated-red mask of every cell.
pub struct Colors {
    pub l: Vec<f32>,
    pub u: Vec<f32>,
    pub v: Vec<f32>,
    pub red: Vec<bool>,
}

/// linear RGB cells -> relative luminance L, u', v', saturated-red mask
pub fn color_lin(rgb: &[[f32; 3]]) -> Colors {
    let n = rgb.len();
    let (mut l_, mut u_, mut v_, mut red_) = (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![false; n]);
    for (i, p) in rgb.iter().enumerate() {
        let (r, g, b) = (p[0], p[1], p[2]);
        let l = f(0.2126) * r + f(0.7152) * g + f(0.0722) * b;
        let x = f(0.4124) * r + f(0.3576) * g + f(0.1805) * b;
        let z = f(0.0193) * r + f(0.1192) * g + f(0.9505) * b;
        let den = x + 15.0f32 * l + 3.0f32 * z;
        let black = den < f(1e-4); // pure black has no chromaticity: treat as the white point (D65)
        let den = if black { 1.0f32 } else { den };
        u_[i] = if black { f(D65_UV.0) } else { 4.0f32 * x / den };
        v_[i] = if black { f(D65_UV.1) } else { 9.0f32 * l / den };
        let ssum = (r + g) + b;
        red_[i] = ssum > f(1e-4) && r / ssum.max(f(1e-9)) >= f(RED_RATIO);
        l_[i] = l;
    }
    Colors { l: l_, u: u_, v: v_, red: red_ }
}
