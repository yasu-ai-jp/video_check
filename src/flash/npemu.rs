//! Sums in the order that numpy adds them (so a frame is shrunk to the same numbers as in the first, Python, version of this tool).
//! A float sum depends on the order of the additions; the flash check compares sums with thresholds, so the order is kept the same on purpose.
//!
//! Map: pairwise_f32 / pairwise_f64 (numpy's blocked sum) / reduceat_add_f32 (first element + blocked sum of the rest) / mean_f64

/// numpy's pairwise sum for float32 (blocks of up to 128 values, eight running totals)
pub fn pairwise_f32(a: &[f32]) -> f32 {
    let n = a.len();
    if n < 8 {
        let mut r = -0.0f32;
        for x in a {
            r += *x;
        }
        r
    } else if n <= 128 {
        let mut r = [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]];
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_f32(&a[..n2]) + pairwise_f32(&a[n2..])
    }
}

pub fn pairwise_f64(a: &[f64]) -> f64 {
    let n = a.len();
    if n < 8 {
        let mut r = -0.0f64;
        for x in a {
            r += *x;
        }
        r
    } else if n <= 128 {
        let mut r = [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]];
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_f64(&a[..n2]) + pairwise_f64(&a[n2..])
    }
}

/// `np.add.reduceat` over one segment: the first value, plus the blocked sum of the rest
pub fn reduceat_add_f32(a: &[f32]) -> f32 {
    if a.len() == 1 {
        a[0]
    } else {
        a[0] + pairwise_f32(&a[1..])
    }
}

/// `x.mean()` of a float64 array
pub fn mean_f64(a: &[f64]) -> f64 {
    (0.0 + pairwise_f64(a)) / a.len() as f64
}
