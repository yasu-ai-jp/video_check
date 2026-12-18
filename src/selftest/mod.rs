//! selftest: tests for video_check, run with `video_check --selftest` (and by `cargo test`). Uses only made-up video and audio (ffmpeg lavfi / generated frames)
//! in a temporary folder. No network, nothing outside the temporary folder is written. Items that need ffmpeg are reported as
//! "skipped" (not as failures) when the tool is missing; the counts are printed separately. Exit code 0 = no failure.
//!
//! Map: T (results, temporary folder, helpers) / run / groups: units (motion parsing, loudness units, damage lines) /
//!      flash_frames / loud (loudness + normalize on real files) / loud_edges / stall / motion_mp4 / flash_mp4 / check_all

pub mod flash_items;
pub mod loud_edges;
pub mod loud_items;
pub mod motion_items;
pub mod units;

use crate::cli::{main_with, Io};
use crate::loudness::Ctx;
use crate::proc::which;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Ok,
    Ng,
    Skip,
}

pub struct Item {
    pub status: Status,
    pub name: String,
    pub detail: String,
}

pub struct T {
    pub results: Vec<Item>,
    /// the temporary folder every file of the test goes to
    pub tmp: PathBuf,
    /// this program, to run it as a separate process (signals, two runs at once)
    pub exe: PathBuf,
    pub ctx: Ctx,
}

struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// a folder that is removed when it goes out of scope
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> TempDir {
        TempDir::try_new(prefix).unwrap_or_else(|e| panic!("temporary folder in {}: {e}", TempDir::base().display()))
    }

    /// Windows: directly under %LOCALAPPDATA%, the drive that normalize's work folder is on (a hard link cannot cross drives); else the system's temporary folder
    pub fn base() -> PathBuf {
        match std::env::var_os("LOCALAPPDATA").filter(|v| cfg!(windows) && !v.is_empty()) {
            Some(l) => PathBuf::from(l),
            None => std::env::temp_dir(),
        }
    }

    /// made and registered in one step (an interrupt removes it too)
    pub fn try_new(prefix: &str) -> std::io::Result<TempDir> {
        crate::proc::create_private_dir_registered(&TempDir::base(), prefix).map(TempDir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        crate::proc::remove_dir_registered(&self.0);
    }
}

/// ffmpeg and ffprobe are there, and ffmpeg has the libx264 encoder (the test videos are made with it)
pub fn have_ffmpeg() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        which("ffmpeg").is_some()
            && which("ffprobe").is_some()
            && ff_run(&["-hide_banner"], &["-encoders"]).map(|o| String::from_utf8_lossy(&o.stdout).contains("libx264")).unwrap_or(false)
    })
}

/// `ffmpeg -v error -y ARGS`; Err(stderr) when it fails (a missing encoder, for one)
pub fn ff(args: &[&str]) -> Result<(), String> {
    let r = ff_run(&["-v", "error", "-y"], args)?;
    if r.code == 0 {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&r.stderr).into_owned())
    }
}

/// run ffmpeg as a registered child (an interrupt stops it) and collect its output
pub fn ff_run(front: &[&str], args: &[&str]) -> Result<crate::proc::Captured, String> {
    let all: Vec<String> = front.iter().chain(args.iter()).map(|s| s.to_string()).collect();
    crate::proc::run_capture("ffmpeg", &all, None).map_err(|e| match e {
        crate::proc::RunFail::Spawn(e) => e.to_string(),
        _ => "ffmpeg did not finish".to_string(),
    })
}

pub fn ffs(args: &[String]) -> Result<(), String> {
    let v: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    ff(&v)
}

pub fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl T {
    pub fn new(tmp: PathBuf, exe: PathBuf) -> T {
        T { results: Vec::new(), tmp, exe, ctx: Ctx::default() }
    }

    pub fn record(&mut self, ok: bool, name: &str, detail: impl Into<String>) {
        let detail = if ok { String::new() } else { detail.into() };
        self.results.push(Item { status: if ok { Status::Ok } else { Status::Ng }, name: name.to_string(), detail });
    }

    pub fn skip(&mut self, name: &str, why: &str) {
        self.results.push(Item { status: Status::Skip, name: name.to_string(), detail: why.to_string() });
    }

    /// run the command line in this process; returns (exit code, stdout, stderr)
    pub fn cli(&self, argv: &[&str]) -> (i32, String, String) {
        self.cli_with(argv, &self.ctx)
    }

    pub fn cli_with(&self, argv: &[&str], ctx: &Ctx) -> (i32, String, String) {
        let (o, e) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let mut io = Io { out: Box::new(Buf(o.clone())), err: Box::new(Buf(e.clone())), write_failed: false };
        let v: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let rc = main_with(&v, &mut io, ctx);
        let text = |b: &Arc<Mutex<Vec<u8>>>| String::from_utf8_lossy(&b.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
        (rc, text(&o), text(&e))
    }

    /// run this program as a separate process
    pub fn spawn(&self, argv: &[&str], cwd: Option<&Path>) -> std::process::Child {
        let mut c = Command::new(&self.exe);
        c.args(argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        c.spawn().expect("start video_check")
    }

    /// run this program as a separate process and wait; returns (exit code, stdout, stderr)
    pub fn run_exe(&self, argv: &[&str], cwd: Option<&Path>) -> (i32, String, String) {
        let mut c = Command::new(&self.exe);
        c.args(argv).stdin(Stdio::null());
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        match c.output() {
            Ok(o) => (
                crate::proc::exit_code(&o.status),
                String::from_utf8_lossy(&o.stdout).into_owned(),
                String::from_utf8_lossy(&o.stderr).into_owned(),
            ),
            Err(e) => (-1, String::new(), e.to_string()),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.tmp.join(name)
    }

    pub fn s(&self, name: &str) -> String {
        p(&self.tmp.join(name))
    }
}

/// names of files in the temporary folder that start with the temporary-file prefix of normalize
pub fn temp_leftovers(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".video_check_")).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// run every group in order; print the lines; return the exit code (0 = no failure)
pub fn run(io: &mut Io) -> i32 {
    let exe = std::env::current_exe().unwrap_or_default();
    let have_ff = have_ffmpeg();
    let mut t = T::new(PathBuf::new(), exe);
    units::motion_parsing(&mut t);
    units::loudness_units(&mut t);
    units::damage_lines(&mut t);
    flash_items::flash_frames(&mut t);
    if have_ff {
        let dir = match TempDir::try_new("video_check_selftest_") {
            Ok(d) => d,
            Err(e) => {
                report(io, &t.results);
                io.eprintln(&format!("selftest: cannot make a temporary folder in {}: {e}", TempDir::base().display()));
                return 2;
            }
        };
        t.tmp = dir.0.clone();
        loud_items::loudness_ffmpeg(&mut t);
        loud_edges::loudness_edges(&mut t);
        loud_edges::publish_without_hard_links(&mut t);
        loud_edges::encoder_stall(&mut t);
        motion_items::motion_mp4(&mut t);
        flash_items::size_change(&mut t);
        flash_items::flash_mp4(&mut t);
        flash_items::check_all(&mut t);
    } else {
        t.skip("loudness / motion / flash / check on real mp4 files", "ffmpeg or ffprobe is not installed, or this ffmpeg has no libx264 encoder (the test videos are made with it)");
    }
    report(io, &t.results)
}

pub fn report(io: &mut Io, results: &[Item]) -> i32 {
    for r in results {
        let tag = match r.status {
            Status::Ok => "OK",
            Status::Ng => "NG",
            Status::Skip => "SKIP",
        };
        let mut line = format!("{tag:<4} {}", r.name);
        if !r.detail.is_empty() && r.status != Status::Ok {
            line.push_str(&format!("\n       {}", r.detail));
        }
        io.println(&line);
    }
    let n = |s: Status| results.iter().filter(|r| r.status == s).count();
    let ng = n(Status::Ng);
    io.println(&format!(
        "selftest: {} passed, {} failed, {} skipped (a skipped line stands for an item, or a group of items, that could not run here; its reason is on the line)",
        n(Status::Ok),
        ng,
        n(Status::Skip)
    ));
    if ng > 0 {
        1
    } else {
        0
    }
}
