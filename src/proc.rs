//! Child processes and clean-up.
//!
//! Map: CheckError / which / need_tools / registry (children and temporary files that a signal must clean up) /
//!      run_capture (run a program, collect its output, optional time limit) / install_signal_handlers
//!
//! Every ffmpeg / ffprobe child is registered here while it runs. SIGINT / SIGTERM (Ctrl-C, `kill`) then kill the children,
//! remove the registered temporary files and exit (130 / 143), so nothing keeps writing to a half-made output after we are gone.
//! A temporary file is created and registered under one lock, and nothing new is registered once the clean-up has begun:
//! an interrupt cannot land in a gap in which a file or a child would leak.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The file could not be checked (missing, not a video, ffmpeg absent, ffmpeg failed half way). Exit code 2.
/// `stall` = ffmpeg did not finish within the time given (it stalls on some input / settings, the AAC encoder at some bit rates among them).
#[derive(Debug, Clone, PartialEq)]
pub struct CheckError {
    pub msg: String,
    pub stall: bool,
}

impl CheckError {
    pub fn new(msg: impl Into<String>) -> CheckError {
        CheckError { msg: msg.into(), stall: false }
    }
    pub fn stall(msg: impl Into<String>) -> CheckError {
        CheckError { msg: msg.into(), stall: true }
    }
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for CheckError {}

pub type Res<T> = Result<T, CheckError>;

/// `shutil.which`, with two differences made on purpose: a PATH entry that is empty or not an absolute folder is skipped (an empty entry means
/// "the current folder" and on Windows the start would then search the folder of this program), and the answer is always a full path.
/// Unix: a candidate counts when THIS user may execute it (`access(X_OK)`, as Python does), not when some user may.
pub fn which(name: &str) -> Option<PathBuf> {
    which_in(name, &std::env::var_os("PATH")?)
}

/// `which` over a given PATH text (the tests give their own)
pub fn which_in(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .map(|s| s.to_string())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            continue;
        }
        for ext in &exts {
            let cand = dir.join(format!("{name}{ext}"));
            if is_executable(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return false };
        // SAFETY: access reads the NUL-terminated path and nothing else
        std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false) && unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

pub fn need_tools() -> Res<()> {
    for t in ["ffmpeg", "ffprobe"] {
        if which(t).is_none() {
            return Err(CheckError::new(format!("{t} was not found. Install ffmpeg (it ships ffprobe).")));
        }
    }
    Ok(())
}

// ---- registry ---------------------------------------------------------------------------------
struct Registry {
    pids: Vec<u32>,
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    terminating: bool,
}

static REG: Mutex<Registry> = Mutex::new(Registry { pids: Vec::new(), files: Vec::new(), dirs: Vec::new(), terminating: false });

fn lock() -> std::sync::MutexGuard<'static, Registry> {
    REG.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait_forever() -> ! {
    loop {
        std::thread::park();
    }
}

/// start a child and register it in one step (nothing is started once the clean-up has begun)
pub fn spawn_registered(cmd: &mut Command) -> std::io::Result<Child> {
    let mut reg = lock();
    if reg.terminating {
        drop(reg);
        wait_forever();
    }
    // ffmpeg writes a log file when FFREPORT is set: the checks only read, so the child never sees it
    no_log_extras(cmd);
    let child = cmd.spawn()?;
    reg.pids.push(child.id());
    Ok(child)
}

pub fn unregister_pid(pid: u32) {
    lock().pids.retain(|p| *p != pid);
}

/// eight random letters and digits (not secret: a name that is unlikely to exist already)
pub fn random_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut x = (nanos as u64) ^ (u64::from(std::process::id()) << 32) ^ N.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    let alphabet: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let mut name = String::new();
    let mut y = x;
    for _ in 0..8 {
        name.push(alphabet[(y % alphabet.len() as u64) as usize] as char);
        y /= alphabet.len() as u64;
        if y == 0 {
            y = x.rotate_left(17) | 1;
        }
    }
    name
}

/// Create a new empty file named `<prefix><random><suffix>` in `dir` and register it for clean-up, under one lock.
pub fn create_temp_registered(dir: &Path, prefix: &str, suffix: &str) -> std::io::Result<PathBuf> {
    let mut last = None;
    for _ in 0..100 {
        let path = dir.join(format!("{prefix}{}{suffix}", random_name()));
        let mut reg = lock();
        if reg.terminating {
            drop(reg);
            wait_forever();
        }
        match private_create(&path) {
            Ok(_) => {
                reg.files.push(path.clone());
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free temporary name")))
}

/// Create a new folder `<parent>/<prefix><random>` that only its owner can enter (Unix: mode 0700) and register it for clean-up, under one lock.
/// Work files made inside it cannot be swapped by another user, whatever the rights of `parent` are.
pub fn create_private_dir_registered(parent: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    let mut last = None;
    for _ in 0..100 {
        let path = parent.join(format!("{prefix}{}", random_name()));
        let mut reg = lock();
        if reg.terminating {
            drop(reg);
            wait_forever();
        }
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        match b.create(&path) {
            Ok(()) => {
                reg.dirs.push(path.clone());
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free folder name")))
}

/// register a folder that was made elsewhere (the test folder) so that an interrupt removes it too
pub fn register_dir(path: &Path) {
    lock().dirs.push(path.to_path_buf());
}

/// remove a registered folder with everything in it, and forget it
pub fn remove_dir_registered(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
    lock().dirs.retain(|p| p != path);
}

/// `Command::new` for ffmpeg / ffprobe: FFREPORT is never passed on (ffmpeg writes a log file when it is set; the checks only read).
/// The program that runs is the one `which` found on PATH (its full path), never a bare name: on Windows a bare name is looked up in the
/// folder of this program and the current folder BEFORE the PATH, so another ffmpeg.exe next to video_check.exe would run instead of the checked one.
/// When no full path is found there is no start at all (an error, never a bare name).
pub fn ffmpeg_command(program: &str) -> std::io::Result<Command> {
    let Some(full) = which(program) else {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{program} was not found on your PATH (only absolute PATH entries are used)")));
    };
    let mut c = Command::new(full);
    no_log_extras(&mut c);
    Ok(c)
}

/// ffmpeg's environment switches that change the log text: FFREPORT (a log file) and AV_LOG_FORCE_COLOR (colour codes in front of the lines).
/// The checks read the log line by line, so colour is switched off for the child.
fn no_log_extras(c: &mut Command) {
    c.env_remove("FFREPORT");
    c.env_remove("AV_LOG_FORCE_COLOR");
    c.env("AV_LOG_FORCE_NOCOLOR", "1");
}

/// create a new file that only its owner can read and write (a half-made video must not be readable by other users)
fn private_create(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// Make a second name with `link(from, to)` and register `to` for clean-up, under one lock: an interrupt cannot land between the two.
/// Nothing is registered when the link fails.
pub fn link_registered(link: fn(&Path, &Path) -> std::io::Result<()>, from: &Path, to: &Path) -> std::io::Result<()> {
    let mut reg = lock();
    if reg.terminating {
        drop(reg);
        wait_forever();
    }
    link(from, to)?;
    reg.files.push(to.to_path_buf());
    Ok(())
}

/// Run `op` up to 5 times, 100 ms apart, while it fails (a refusal that may be short-lived: on Windows another program holding the file open without
/// sharing its deletion). A thing that is not there counts as removed. Returns the last error when all tries fail.
pub fn retrying(mut op: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut last = None;
    for n in 0..5 {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = Some(e),
        }
        if n < 4 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("not removed")))
}

/// remove a file, with the tries of `retrying`
pub fn remove_file_retrying(path: &Path) -> std::io::Result<()> {
    retrying(|| std::fs::remove_file(path))
}

/// remove a folder with everything in it, with the tries of `retrying`
pub fn remove_dir_all_retrying(path: &Path) -> std::io::Result<()> {
    retrying(|| std::fs::remove_dir_all(path))
}

/// The clean-up of an interrupted run: every file, then every folder, each with the tries of `retrying` (`rm_file` / `rm_dir` do the removal).
/// Returns one sentence for each path that could not be removed (naming it), so that the user can remove it by hand.
pub fn clean_up_with(
    files: &[PathBuf],
    dirs: &[PathBuf],
    rm_file: &dyn Fn(&Path) -> std::io::Result<()>,
    rm_dir: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Vec<String> {
    let mut left = Vec::new();
    for f in files {
        if let Err(e) = retrying(|| rm_file(f)) {
            left.push(format!("video_check: could not remove {} ({e}); remove it by hand", f.display()));
        }
    }
    for d in dirs {
        if let Err(e) = retrying(|| rm_dir(d)) {
            left.push(format!("video_check: could not remove {} ({e}); remove it by hand", d.display()));
        }
    }
    left
}

/// register a file that was made elsewhere so that an interrupt removes it too
pub fn register_file(path: &Path) {
    lock().files.push(path.to_path_buf());
}

pub fn unregister_file(path: &Path) {
    lock().files.retain(|p| p != path);
}

/// remove a registered file (ignoring errors) and forget it
pub fn remove_registered(path: &Path) {
    let _ = std::fs::remove_file(path);
    unregister_file(path);
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: plain system calls on a process id we started
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
            let mut st = 0;
            libc::waitpid(pid as libc::pid_t, &mut st, 0);
        }
    }
    #[cfg(windows)]
    {
        // the system's own taskkill by its full path (a bare name would be looked up in the folder of this program first)
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let tk = Path::new(&root).join("System32").join("taskkill.exe");
        let _ = Command::new(tk).args(["/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// kill the children, remove the registered files, exit. Called from the signal thread.
pub fn terminate(code: i32) -> ! {
    let mut reg = lock();
    reg.terminating = true;
    for pid in reg.pids.drain(..) {
        kill_pid(pid);
    }
    let files: Vec<PathBuf> = std::mem::take(&mut reg.files);
    let dirs: Vec<PathBuf> = std::mem::take(&mut reg.dirs);
    for line in clean_up_with(&files, &dirs, &|p| std::fs::remove_file(p), &|p| std::fs::remove_dir_all(p)) {
        eprintln!("{line}");
    }
    std::process::exit(code);
}

/// SIGINT stops with 130 and SIGTERM with 143 (Windows: Ctrl-C, 130), after the clean-up above
pub fn install_signal_handlers() {
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGINT, SIGTERM};
        if let Ok(mut sigs) = signal_hook::iterator::Signals::new([SIGINT, SIGTERM]) {
            std::thread::spawn(move || {
                if let Some(s) = sigs.forever().next() {
                    terminate(if s == SIGINT { 130 } else { 143 });
                }
            });
        }
    }
    #[cfg(windows)]
    {
        let _ = ctrlc::set_handler(|| terminate(130));
    }
}

// ---- running a program ----------------------------------------------------------------------------
pub struct Captured {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub enum RunFail {
    Spawn(std::io::Error),
    Timeout,
}

pub fn exit_code(st: &std::process::ExitStatus) -> i32 {
    if let Some(c) = st.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = st.signal() {
            return -s;
        }
    }
    -1
}

/// Run `program args...` with stdin closed, collect stdout and stderr. With `timeout`, the child is killed when it runs longer.
pub fn run_capture<A: AsRef<std::ffi::OsStr>>(program: &str, args: &[A], timeout: Option<Duration>) -> Result<Captured, RunFail> {
    let mut cmd = ffmpeg_command(program).map_err(RunFail::Spawn)?;
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn_registered(&mut cmd).map_err(RunFail::Spawn)?;
    let pid = child.id();
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let h1 = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(s) = so.as_mut() {
            let _ = s.read_to_end(&mut v);
        }
        v
    });
    let h2 = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(s) = se.as_mut() {
            let _ = s.read_to_end(&mut v);
        }
        v
    });
    let start = Instant::now();
    let mut nap = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(_) => break None,
        }
        if let Some(t) = timeout {
            if start.elapsed() >= t {
                let _ = child.kill();
                let _ = child.wait();
                unregister_pid(pid);
                let _ = h1.join();
                let _ = h2.join();
                return Err(RunFail::Timeout);
            }
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(20));
    };
    unregister_pid(pid);
    let stdout = h1.join().unwrap_or_default();
    let stderr = h2.join().unwrap_or_default();
    Ok(Captured { code: status.map(|s| exit_code(&s)).unwrap_or(-1), stdout, stderr })
}
