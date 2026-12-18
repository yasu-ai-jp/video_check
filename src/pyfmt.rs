//! Number and JSON text the way the first (Python) version of this tool printed it:
//! `repr(float)`, `{x:g}`, `{x:.2f}`, `round(x, n)`, `float("...")`, and `json.dumps(indent=1)`.
//!
//! Map: float_repr / fmt_g / fmt_f / round_n / round_ties_even / py_float / Json (+ clean, dumps)

/// `repr(float)`: the shortest text that reads back as the same number ("1.0", "5e-05", "1e+16", "inf").
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{:e}", x.abs());
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let ds: String = mant.chars().filter(|c| *c != '.').collect();
    let n = ds.len() as i32;
    let decpt = exp + 1;
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    if decpt <= -4 || decpt > 16 {
        out.push_str(&ds[..1]);
        if n > 1 {
            out.push('.');
            out.push_str(&ds[1..]);
        }
        let ee = decpt - 1;
        out.push('e');
        out.push(if ee < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", ee.abs()));
    } else if decpt <= 0 {
        out.push_str("0.");
        for _ in 0..(-decpt) {
            out.push('0');
        }
        out.push_str(&ds);
    } else if decpt >= n {
        out.push_str(&ds);
        for _ in 0..(decpt - n) {
            out.push('0');
        }
        out.push_str(".0");
    } else {
        out.push_str(&ds[..decpt as usize]);
        out.push('.');
        out.push_str(&ds[decpt as usize..]);
    }
    out
}

/// `{x:g}` (six significant digits, no trailing zeros)
pub fn fmt_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let p = 6usize;
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{:.*e}", p - 1, x);
    let (m, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let xexp: i32 = exp.parse().unwrap_or(0);
    if xexp < -4 || xexp >= p as i32 {
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        format!("{}e{}{:02}", m, if xexp < 0 { '-' } else { '+' }, xexp.abs())
    } else {
        let s = format!("{:.*}", (p as i32 - 1 - xexp) as usize, x);
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    }
}

/// `{x:.Nf}`
pub fn fmt_f(x: f64, nd: usize) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    format!("{:.*}", nd, x)
}

/// `round(x, nd)`: the correctly rounded decimal, read back as a float.
pub fn round_n(x: f64, nd: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", nd, x).parse::<f64>().unwrap_or(x)
}

/// `round(x)` on a float: half to even
pub fn round_ties_even(x: f64) -> f64 {
    x.round_ties_even()
}

fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// start of every block of ten decimal digits in Unicode (Python's float() reads them all, e.g. full-width 1 2 3)
const DIGIT_BLOCKS: &[u32] = &[0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10, 0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650, 0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x16A60, 0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E950, 0x1FBF0];

pub fn ascii_digit(c: char) -> Option<char> {
    if c.is_ascii() {
        return Some(c);
    }
    let cp = c as u32;
    DIGIT_BLOCKS.iter().find(|s| cp >= **s && cp < **s + 10).and_then(|s| char::from_digit(cp - *s, 10))
}

/// `float(text)`: surrounding spaces, `_` between digits, inf / nan are accepted. None = ValueError.
pub fn py_float(text: &str) -> Option<f64> {
    let t = text.trim_matches(py_space);
    if t.is_empty() {
        return None;
    }
    // digits of other scripts (full-width, Arabic-Indic ...) read as the same digits
    let t: String = t.chars().map(|c| ascii_digit(c).unwrap_or(c)).collect();
    let t = t.as_str();
    let mut s = String::with_capacity(t.len());
    let chars: Vec<char> = t.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' {
            let before = i > 0 && chars[i - 1].is_ascii_digit();
            let after = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
            if !(before && after) {
                return None;
            }
            continue;
        }
        s.push(c);
    }
    let body = s.trim_start_matches(['+', '-']);
    if s.len() - body.len() > 1 {
        return None;
    }
    let low = body.to_ascii_lowercase();
    if low == "inf" || low == "infinity" || low == "nan" {
        let neg = s.starts_with('-');
        return Some(match low.as_str() {
            "nan" => f64::NAN,
            _ => {
                if neg {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                }
            }
        });
    }
    if !body.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if body.chars().any(|c| !(c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))) {
        return None;
    }
    s.parse::<f64>().ok()
}

/// A JSON value that keeps the order of its keys and tells integers from floats (like Python's dict / int / float).
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn obj(items: Vec<(&str, Json)>) -> Json {
        Json::Obj(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
    pub fn s(x: impl Into<String>) -> Json {
        Json::Str(x.into())
    }
    pub fn opt_f(x: Option<f64>) -> Json {
        x.map_or(Json::Null, Json::Float)
    }
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Float(f) => Some(*f),
            Json::Int(i) => Some(*i as f64),
            _ => None,
        }
    }
}

/// a float that is not finite (-inf LUFS of a silent file, nan) becomes null, so every JSON reader can read the output
pub fn clean(x: Json) -> Json {
    match x {
        Json::Float(f) if !f.is_finite() => Json::Null,
        Json::List(v) => Json::List(v.into_iter().map(clean).collect()),
        Json::Obj(v) => Json::Obj(v.into_iter().map(|(k, v)| (k, clean(v))).collect()),
        other => other,
    }
}

fn esc(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn dump(x: &Json, depth: usize, out: &mut String) {
    let pad = |n: usize| " ".repeat(n);
    match x {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(i) => out.push_str(&i.to_string()),
        Json::Float(f) => out.push_str(&float_repr(*f)),
        Json::Str(s) => esc(s, out),
        Json::List(v) if v.is_empty() => out.push_str("[]"),
        Json::List(v) => {
            out.push_str("[\n");
            for (i, e) in v.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                dump(e, depth + 1, out);
                out.push_str(if i + 1 < v.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push(']');
        }
        Json::Obj(v) if v.is_empty() => out.push_str("{}"),
        Json::Obj(v) => {
            out.push_str("{\n");
            for (i, (k, e)) in v.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                esc(k, out);
                out.push_str(": ");
                dump(e, depth + 1, out);
                out.push_str(if i + 1 < v.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push('}');
        }
    }
}

/// `json.dumps(x, ensure_ascii=False, indent=1)`
pub fn dumps(x: &Json) -> String {
    let mut out = String::new();
    dump(x, 0, &mut out);
    out
}
