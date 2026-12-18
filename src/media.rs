//! media: small ffmpeg / ffprobe helpers shared by the checks (read only; writes nothing).
//!
//! Map: ffpath / damage_in / log_text / log_from / parse_fraction / probe (ffprobe -> Probe) / cut_short (MP4 boxes) /
//!      data_seconds / run_ffmpeg (capture stderr)

use crate::proc::{need_tools, run_capture, CheckError, Res, RunFail};
use crate::pyfmt::py_float;
use regex::Regex;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

/// A path as ffmpeg / ffprobe should see it: the file: prefix makes a name that starts with '-' or looks like a URL (http://, udp://, a:b) a plain file.
pub fn ffpath(p: &str) -> String {
    format!("file:{p}")
}

/// Does the text look like an address (`scheme://...`)? Such a text is never shown back in a message or in JSON: a URL can carry a secret (a token, a signed query).
pub fn looks_like_url(s: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*://").unwrap()).is_match(s)
}

/// The sentence for a file argument that looks like a URL (the URL itself is left out). `what` is "input" or "output".
pub fn url_refusal(what: &str) -> String {
    format!(
        "the {what} looks like a URL (not shown here: a URL can carry a secret); give the path of a file on this computer (prefix a folder with that name with ./)"
    )
}

/// `ffpath` for a path that is not text (a folder name the file system holds as bytes): handed to the child as it is, never through a lossy conversion
pub fn ffpath_os(p: &Path) -> OsString {
    let mut s = OsString::from("file:");
    s.push(p.as_os_str());
    s
}

fn damage_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"partial file|Packet corrupt|corrupt input packet|[Tt]runcat|Invalid data found|ended prematurely|corrupt decoded frame").unwrap()
    })
}

/// ffmpeg's stderr as lines. Split on the newline character only (a metadata comment containing U+2028, U+0085 or a lone CR must not start a "log line" of its own).
pub fn lines(err: &str) -> Vec<&str> {
    err.split('\n').collect()
}

/// bytes from ffmpeg -> text, keeping every character as it is (no newline translation: a lone CR stays a CR)
pub fn decode(raw: &[u8]) -> String {
    strip_color(&String::from_utf8_lossy(raw))
}

/// remove ESC [ ... m colour codes (ffmpeg adds them when AV_LOG_FORCE_COLOR is set; the child is started without it, this is the second guard)
pub fn strip_color(s: &str) -> String {
    if !s.contains('\u{1b}') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if b[i] == 0x1b && i + 1 < b.len() && b[i + 1] == b'[' {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b';') {
                j += 1;
            }
            if j < b.len() && b[j] == b'm' {
                out.push_str(&s[start..i]);
                i = j + 1;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&s[start..]);
    out
}

/// The text of the first ffmpeg diagnostic that says the input is cut short or damaged, or None.
/// Only log lines are looked at (they start with '['), never the file's own metadata (a title like 'Truncated interview' is not damage).
pub fn damage_in(err: &str) -> Option<String> {
    for line in lines(err) {
        if line.starts_with('[') {
            if let Some(m) = damage_re().find(line) {
                return Some(m.as_str().to_string());
            }
        } else if line.starts_with("Truncating packet") {
            return Some("Truncating packet".into());
        }
    }
    None
}

/// Only ffmpeg's own log lines (they start with '[', e.g. '[Parsed_volumedetect_0 @ 0x...] max_volume: ...'), optionally only those with `tag`.
pub fn log_text(err: &str, tag: Option<&str>) -> String {
    lines(err)
        .into_iter()
        .filter(|ln| ln.starts_with('[') && tag.is_none_or(|t| ln.contains(t)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text from the first log line that carries `tag` to the end (for a multi-line block such as loudnorm's JSON), or "".
pub fn log_from(err: &str, tag: &str) -> String {
    let ls = lines(err);
    for (i, ln) in ls.iter().enumerate() {
        if ln.starts_with('[') && ln.contains(tag) {
            return ls[i..].join("\n");
        }
    }
    String::new()
}

/// '30000/1001' -> 29.97...; '0/0', empty or unreadable -> None.
pub fn parse_fraction(s: &str) -> Option<f64> {
    let t = s.trim();
    let v = if let Some((a, b)) = t.split_once('/') {
        let n: i64 = a.trim().parse().ok()?;
        let d: i64 = b.trim().parse().ok()?;
        if d == 0 {
            return None;
        }
        n as f64 / d as f64
    } else {
        let f = py_float(t)?;
        if !f.is_finite() {
            return None;
        }
        f
    };
    if v > 0.0 {
        Some(v)
    } else {
        None
    }
}

/// The parts of an ffprobe stream entry that the checks use.
#[derive(Clone, Debug, Default)]
pub struct Stream {
    pub index: i64,
    pub codec_name: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub avg_frame_rate: Option<String>,
    pub duration: Option<String>,
    pub bit_rate: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub duration: Option<f64>,
    pub video: Option<Stream>,
    pub audio: Option<Stream>,
}

fn as_text(v: Option<&serde_json::Value>) -> Option<String> {
    match v? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn truthy(v: Option<&serde_json::Value>) -> bool {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

fn stream_of(s: &serde_json::Value) -> Stream {
    Stream {
        index: s.get("index").and_then(|x| x.as_i64()).unwrap_or(0),
        codec_name: as_text(s.get("codec_name")),
        width: s.get("width").and_then(|x| x.as_i64()),
        height: s.get("height").and_then(|x| x.as_i64()),
        avg_frame_rate: as_text(s.get("avg_frame_rate")),
        duration: as_text(s.get("duration")),
        bit_rate: as_text(s.get("bit_rate")),
    }
}

/// Return the duration, the video stream (or None) and the audio stream (or None). Errors: CheckError.
pub fn probe<P: AsRef<Path>>(path: P) -> Res<Probe> {
    let path = path.as_ref();
    need_tools()?;
    if !path.is_file() {
        if looks_like_url(&path.to_string_lossy()) {
            return Err(CheckError::new(url_refusal("input")));
        }
        return Err(CheckError::new(format!("file not found: {}", path.display())));
    }
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-show_entries",
        "format=duration:stream=index,codec_type,codec_name,width,height,avg_frame_rate,duration,bit_rate,nb_frames:stream_disposition=attached_pic,default",
        "-of",
        "json",
        "-i",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(ffpath_os(path));
    let r = match run_capture("ffprobe", &args, Some(Duration::from_secs(120))) {
        Ok(r) => r,
        Err(RunFail::Spawn(e)) => return Err(CheckError::new(format!("ffprobe could not be started: {e}"))),
        Err(RunFail::Timeout) => return Err(CheckError::new(format!("ffprobe did not finish within 120 s: {}", path.display()))),
    };
    if r.code != 0 {
        let e = decode(&r.stderr);
        let e = e.trim();
        let tail: String = {
            let cs: Vec<char> = e.chars().collect();
            cs[cs.len().saturating_sub(300)..].iter().collect()
        };
        return Err(CheckError::new(format!("ffprobe could not read {}: {tail}", path.display())));
    }
    let text = decode(&r.stdout);
    let text = if text.trim().is_empty() { "{}".to_string() } else { text };
    let d: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| CheckError::new(format!("ffprobe output was not JSON for {}: {e}", path.display())))?;
    let streams: Vec<&serde_json::Value> = d.get("streams").and_then(|s| s.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
    let disp = |s: &serde_json::Value, k: &str| truthy(s.get("disposition").and_then(|d| d.get(k)));
    let ctype = |s: &serde_json::Value| s.get("codec_type").and_then(|c| c.as_str()).unwrap_or("").to_string();
    // cover art is not a video
    let videos: Vec<&&serde_json::Value> = streams.iter().filter(|s| ctype(s) == "video" && !disp(s, "attached_pic")).collect();
    // the video track a player shows: the one flagged default, else the first. flash and motion read exactly this stream (-map 0:<index>)
    let video = videos.iter().find(|s| disp(s, "default")).or(videos.first()).map(|s| stream_of(s));
    let audio = streams.iter().find(|s| ctype(s) == "audio").map(|s| stream_of(s));
    let dur = d.get("format").and_then(|f| f.get("duration")).and_then(|v| match v {
        serde_json::Value::String(s) => py_float(s),
        serde_json::Value::Number(n) => n.as_f64(),
        _ => None,
    });
    Ok(Probe { duration: dur, video, audio })
}

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be_u64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

fn be_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn read_up_to(f: &mut std::fs::File, n: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    f.by_ref().take(n as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// A sentence when an MP4 / MOV / M4A file was cut off, else None.
/// ffmpeg says nothing about a fragmented MP4 that was cut off (it decodes what is there and exits 0), so the boxes are read here (headers only):
///   1. a box whose declared size runs past the end of the file;
///   2. a segment index (sidx) that lists more bytes of fragments than the file holds (a cut at a fragment boundary).
/// A length that a container only ESTIMATES (a variable-bit-rate MP3 without a header, an AAC stream) is never compared with the data:
/// the estimate is wrong for good files. A fragmented file with no index that was cut at a fragment boundary cannot be told from a shorter video.
pub fn cut_short<P: AsRef<Path>>(path: P) -> Option<String> {
    let path = path.as_ref();
    let size = std::fs::metadata(path).ok()?.len();
    let mut f = std::fs::File::open(path).ok()?;
    let first = read_up_to(&mut f, 12)?;
    let kind0 = first.get(4..8).unwrap_or(&[]);
    let known: [&[u8]; 12] = [b"ftyp", b"wide", b"free", b"skip", b"mdat", b"moov", b"pnot", b"styp", b"uuid", b"prft", b"sidx", b"emsg"];
    if !known.contains(&kind0) {
        return None; // not an MP4 / MOV box structure
    }
    let mut pos: u64 = 0;
    while pos + 8 <= size {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let head = read_up_to(&mut f, 16)?;
        let mut n = u64::from(be_u32(&head, 0)?);
        let kind = head.get(4..8)?.to_vec();
        let mut hdr: u64 = 8;
        if n == 1 {
            if head.len() < 16 {
                return Some("the file ends inside a box header: it is cut short".into());
            }
            n = be_u64(&head, 8)?;
            hdr = 16;
        } else if n == 0 {
            return None; // the last box runs to the end of the file by definition
        }
        if n < hdr {
            return None; // not a box structure we understand: leave it to ffmpeg
        }
        if pos.saturating_add(n) > size {
            let k: String = kind.iter().map(|b| *b as char).collect();
            return Some(format!("a '{k}' box says it is {n} bytes but only {} are left: the file is cut short", size - pos));
        }
        if kind == b"sidx" {
            f.seek(SeekFrom::Start(pos + hdr)).ok()?;
            let body = read_up_to(&mut f, ((n - hdr).min(1 << 20)) as usize)?;
            let version = *body.first()?;
            let v64 = version != 0;
            let off: usize = 4 + 4 + 4 + if v64 { 8 } else { 4 } + if v64 { 8 } else { 4 };
            let first_offset: u64 = if v64 { be_u64(&body, off - 8)? } else { u64::from(be_u32(&body, off - 4)?) };
            let count = be_u16(&body, off + 2)? as usize;
            let mut total: u64 = 0;
            for i in 0..count {
                total += u64::from(be_u32(&body, off + 4 + 12 * i)? & 0x7FFF_FFFF);
            }
            let expect = u128::from(pos) + u128::from(n) + u128::from(first_offset) + u128::from(total);
            if expect > u128::from(size) {
                return Some(format!("the segment index (sidx) lists data up to byte {expect} but the file has {size} bytes: it is cut short"));
            }
        }
        pos += n;
    }
    if 0 < size.saturating_sub(pos) && size - pos < 8 {
        return Some("the file ends inside a box header: it is cut short".into());
    }
    None
}

/// (width, height) of the FIRST DECODED frame of this video stream, or None. A container's stream header can state another size than the frames
/// really have (a cut made with -c copy); the frames are what is read. The size is taken from the first frame that really comes out of ffmpeg
/// (showinfo, the same filter the check reads its frames through), so a file whose first packet shows nothing (an edit list) is read like any other.
pub fn first_frame_size(path: &str, st: &Stream) -> Option<(i64, i64)> {
    let args: Vec<String> = ["-hide_banner", "-nostats", "-nostdin", "-v", "info", "-noautorotate", "-i"]
        .iter()
        .map(|s| s.to_string())
        .chain(std::iter::once(ffpath(path)))
        .chain(["-map", &format!("0:{}", st.index), "-an", "-sn", "-dn", "-frames:v", "1", "-vf", "showinfo", "-f", "null", "-"].iter().map(|s| s.to_string()))
        .collect();
    let r = run_capture("ffmpeg", &args, Some(Duration::from_secs(300))).ok()?;
    if r.code != 0 {
        return None;
    }
    let text = log_text(&decode(&r.stderr), Some("Parsed_showinfo"));
    let re = Regex::new(r"\bs:(\d+)x(\d+)\b").ok()?;
    let c = re.captures(&text)?;
    Some((c[1].parse().ok()?, c[2].parse().ok()?))
}

/// How many seconds of this stream are really in the file: from the start of its first packet to the end of its last (packets are read, not decoded).
/// The length a container DECLARES can be a rough estimate (a variable-bit-rate stream without a header: 4,327 s declared for 180 s of data),
/// so a time limit is built from this. None when it cannot be read.
pub fn data_seconds(path: &str, st: &Stream) -> Option<f64> {
    let args: Vec<String> = ["-v", "error", "-select_streams", &st.index.to_string(), "-show_entries", "packet=pts_time,duration_time", "-of", "compact=p=0", "-i"]
        .iter()
        .map(|s| s.to_string())
        .chain(std::iter::once(ffpath(path)))
        .collect();
    let r = run_capture("ffprobe", &args, Some(Duration::from_secs(900))).ok()?;
    if r.code != 0 {
        return None;
    }
    let out = decode(&r.stdout);
    let mut start: Option<f64> = None;
    let mut end = 0.0f64;
    for line in out.split('\n') {
        let mut pts: Option<&str> = None;
        let mut dur: Option<&str> = None;
        for p in line.trim().split('|') {
            if let Some((k, v)) = p.split_once('=') {
                match k {
                    "pts_time" => pts = Some(v),
                    "duration_time" => dur = Some(v),
                    _ => {}
                }
            }
        }
        let Some(t) = pts.and_then(py_float) else { continue };
        let d = match dur {
            Some(s) if !s.is_empty() => match py_float(s) {
                Some(x) => x,
                None => continue,
            },
            _ => 0.0,
        };
        end = end.max(t + d);
        start = Some(start.map_or(t, |s| s.min(t)));
    }
    match start {
        Some(s) if end > s => Some(end - s), // the span of the data, not the clock time of its end (a stream may start late)
        _ => None,
    }
}

pub struct FfmpegRun {
    pub code: i32,
    pub stderr: String,
}

/// Run ffmpeg with the given arguments; return its exit code and stderr as text. stdin is closed (no 'q' or keystroke can stop it half way).
/// A signal that stops this process kills the child first (see proc.rs), so nothing keeps writing to a temporary file after we are gone.
pub fn run_ffmpeg<A: AsRef<std::ffi::OsStr>>(args: &[A], timeout: Option<f64>) -> Res<FfmpegRun> {
    let mut all: Vec<OsString> = ["-hide_banner", "-nostats", "-nostdin"].iter().map(OsString::from).collect();
    all.extend(args.iter().map(|a| a.as_ref().to_os_string()));
    match run_capture("ffmpeg", &all, timeout.map(Duration::from_secs_f64)) {
        Ok(r) => Ok(FfmpegRun { code: r.code, stderr: decode(&r.stderr) }),
        Err(RunFail::Spawn(e)) => Err(CheckError::new(format!("ffmpeg could not be started: {e}"))),
        Err(RunFail::Timeout) => Err(CheckError::stall(format!("ffmpeg did not finish within {} s and was stopped", crate::pyfmt::fmt_f(timeout.unwrap_or(0.0), 0)))),
    }
}
