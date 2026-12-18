//! Reading frames for the flash check: ffmpeg decodes the video to raw RGB; showinfo gives the exact display time of every frame.
//!
//! Map: Frame / Source / read_video (opens ffmpeg) / FfmpegFrames (the iterator that reads the pipe and checks how ffmpeg ended)

use super::color::cell_size;
use super::track::Tb;
use crate::media::{cut_short, ffpath, first_frame_size, parse_fraction, probe};
use crate::proc::{need_tools, spawn_registered, unregister_pid, CheckError, Res};
use crate::pyfmt::py_float;
use regex::Regex;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// One decoded frame: its display time in ticks of `tb` (absolute, as the stream has it), its length in ticks (if known), and RGB bytes (H x W x 3).
pub struct Frame {
    pub ticks: i128,
    pub dur_ticks: Option<i128>,
    pub tb: Tb,
    pub data: Vec<u8>,
}

/// What the check reads: frame rate, the length the container states, the picture size, and the frames.
pub struct Source {
    pub fps: f64,
    pub duration: Option<f64>,
    pub w: usize,
    pub h: usize,
    pub frames: Box<dyn Iterator<Item = Res<Frame>>>,
}

pub struct FfmpegFrames {
    child: Option<Child>,
    stdout: Option<BufReader<ChildStdout>>,
    times: Receiver<(String, String)>,
    errors: Arc<Mutex<Vec<String>>>,
    tb: Arc<Mutex<Option<Tb>>>,
    sizes: Arc<Mutex<Vec<String>>>,
    th: Option<JoinHandle<()>>,
    n: usize,
    k: usize,
    done: bool,
}

pub fn showinfo_re() -> Regex {
    Regex::new(r"^\[Parsed_showinfo[^\]]*\].*\bn:\s*\d+\s+pts:\s*(-?\d+|NOPTS)\s+pts_time:\S*(?:\s+duration:\s*(-?\d+|NOPTS))?").unwrap()
}

fn spawn_stderr_reader(
    stderr: std::process::ChildStderr,
    tx: std::sync::mpsc::Sender<(String, String)>,
    errors: Arc<Mutex<Vec<String>>>,
    tb: Arc<Mutex<Option<Tb>>>,
    sizes: Arc<Mutex<Vec<String>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let pat = showinfo_re();
        let pat_tb = Regex::new(r"^\[Parsed_showinfo[^\]]*\].*config in time_base:\s*(\d+)/(\d+)").unwrap();
        let pat_size = Regex::new(r"\bs:(\d+x\d+)\b").unwrap();
        // at the start of the line: a tag text in the metadata is not an error
        let pat_err = Regex::new(r"^\[(?:[^\]]*@[^\]]*\]\s*\[)?(?:error|fatal|panic)\]").unwrap();
        let mut rd = BufReader::new(stderr);
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match rd.read_until(b'\n', &mut raw) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let ln = crate::media::decode(&raw);
            if let Some(m) = pat.captures(&ln) {
                // older ffmpeg versions print no duration: the frame length is then the frame rate's
                let _ = tx.send((m[1].to_string(), m.get(2).map_or("NOPTS".to_string(), |d| d.as_str().to_string())));
                // the size of this frame as it arrives at showinfo
                if let Some(ms) = pat_size.captures(&ln) {
                    let mut s = sizes.lock().unwrap_or_else(|e| e.into_inner());
                    if !s.iter().any(|x| x == &ms[1]) {
                        s.push(ms[1].to_string());
                    }
                }
                continue;
            }
            if let Some(m) = pat_tb.captures(&ln) {
                let mut t = tb.lock().unwrap_or_else(|e| e.into_inner());
                let (a, b): (i128, i128) = (m[1].parse().unwrap_or(0), m[2].parse().unwrap_or(0));
                if t.is_none() && b != 0 {
                    *t = Some(Tb { num: a, den: b });
                    continue;
                }
            }
            if pat_err.is_match(&ln) {
                errors.lock().unwrap_or_else(|e| e.into_inner()).push(ln.trim().to_string());
            }
        }
    })
}

/// Frames are read as ffmpeg passthrough (no frames added or dropped) with exact display times from showinfo.
pub fn read_video(path: &str) -> Res<Source> {
    need_tools()?;
    let info = probe(path)?;
    let Some(st) = info.video else {
        return Err(CheckError::new("no video stream"));
    };
    if let Some(short) = cut_short(path) {
        return Err(CheckError::new(format!("could not check: {short}")));
    }
    // the first decoded frame's own size wins over the stream header's
    let (w, h) = match first_frame_size(path, &st) {
        Some((rw, rh)) => (rw.max(0) as usize, rh.max(0) as usize),
        None => return Err(CheckError::new("could not check: the size of the first picture could not be read (no frame could be decoded)")),
    };
    cell_size(w, h)?;
    let fps = st.avg_frame_rate.as_deref().and_then(parse_fraction).unwrap_or(0.0);
    if fps <= 0.0 {
        return Err(CheckError::new("cannot read the frame rate"));
    }
    let duration = st.duration.as_deref().and_then(py_float);
    let mut cmd = crate::proc::ffmpeg_command("ffmpeg").map_err(|e| CheckError::new(format!("ffmpeg could not be started: {e}")))?;
    cmd.args(["-hide_banner", "-nostats", "-nostdin", "-loglevel", "+level+info", "-xerror", "-noautorotate", "-i"])
        .arg(ffpath(path))
        .args(["-map", &format!("0:{}", st.index), "-an", "-sn", "-dn", "-fps_mode", "passthrough", "-vf", "showinfo,format=rgb24", "-f", "rawvideo", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_registered(&mut cmd).map_err(|e| CheckError::new(format!("ffmpeg could not be started: {e}")))?;
    let stdout = child.stdout.take().map(|s| BufReader::with_capacity(1 << 20, s));
    let stderr = child.stderr.take().expect("piped");
    let (tx, rx) = channel();
    let (errors, tb, sizes) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
    let th = spawn_stderr_reader(stderr, tx, errors.clone(), tb.clone(), sizes.clone());
    let frames = FfmpegFrames { child: Some(child), stdout, times: rx, errors, tb, sizes, th: Some(th), n: w * h * 3, k: 0, done: false };
    Ok(Source { fps, duration, w, h, frames: Box::new(frames) })
}

impl FfmpegFrames {
    /// close the pipe, wait for ffmpeg, and report how it ended
    fn finish(&mut self) -> (i32, ()) {
        self.stdout = None;
        let mut rc = -1;
        if let Some(mut c) = self.child.take() {
            let pid = c.id();
            rc = c.wait().map(|s| crate::proc::exit_code(&s)).unwrap_or(-1);
            unregister_pid(pid);
        }
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
        (rc, ())
    }

    fn read_frame_bytes(&mut self) -> std::io::Result<Vec<u8>> {
        let mut buf = vec![0u8; self.n];
        let mut got = 0;
        let rd = self.stdout.as_mut().expect("open");
        while got < self.n {
            match rd.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(m) => got += m,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        buf.truncate(got);
        Ok(buf)
    }
}

impl Iterator for FfmpegFrames {
    type Item = Res<Frame>;

    fn next(&mut self) -> Option<Res<Frame>> {
        if self.done {
            return None;
        }
        let buf = self.read_frame_bytes().unwrap_or_default();
        if buf.len() < self.n {
            if !buf.is_empty() {
                self.errors.lock().unwrap_or_else(|e| e.into_inner()).push(format!("the last frame is cut short ({}/{} bytes)", buf.len(), self.n));
            }
            self.done = true;
            let (rc, _) = self.finish();
            let sizes = self.sizes.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if sizes.len() > 1 {
                // ffmpeg scales every frame to the first size, so positions would not be the picture's own
                let shown: Vec<&str> = sizes.iter().take(3).map(|s| s.as_str()).collect();
                return Some(Err(CheckError::new(format!(
                    "could not check: the picture size changes in the middle of the video ({}); flash positions would not be the video's own",
                    shown.join(" -> ")
                ))));
            }
            let errors = self.errors.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if rc != 0 || !errors.is_empty() {
                let mut msg = format!("could not check: ffmpeg failed part-way (exit code {rc}, {} frames read)", self.k);
                if !errors.is_empty() {
                    let first: Vec<&str> = errors.iter().take(3).map(|s| s.as_str()).collect();
                    let joined: String = first.join(" / ").chars().take(300).collect();
                    msg.push_str(&format!(": {joined}"));
                }
                return Some(Err(CheckError::new(msg)));
            }
            return None;
        }
        let k = self.k;
        let (pts, dur) = match self.times.recv_timeout(Duration::from_secs(60)) {
            Ok(x) => x,
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                self.done = true;
                return Some(Err(CheckError::new(format!("could not check: no display time for frame {k}"))));
            }
        };
        let tb = *self.tb.lock().unwrap_or_else(|e| e.into_inner());
        let Some(tb) = tb.filter(|_| pts != "NOPTS") else {
            self.done = true;
            return Some(Err(CheckError::new(format!("could not check: frame {k} has no display time"))));
        };
        let dur_ticks = if dur != "NOPTS" { dur.parse::<i128>().ok().filter(|d| *d > 0) } else { None };
        self.k += 1;
        Some(Ok(Frame { ticks: pts.parse::<i128>().unwrap_or(0), dur_ticks, tb, data: buf }))
    }
}

impl Drop for FfmpegFrames {
    fn drop(&mut self) {
        // stopped early (an error, or the caller is done): ffmpeg is killed, not left writing into a closed pipe
        self.stdout = None;
        if let Some(mut c) = self.child.take() {
            let pid = c.id();
            let _ = c.kill();
            let _ = c.wait();
            unregister_pid(pid);
        }
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}
