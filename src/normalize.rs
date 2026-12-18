//! normalize: bring a file's audio to a target loudness. Writes a NEW file; never overwrites.
//!
//! Map: default_output / normalize (checks, temporary files, publish) / render (AAC write with a stall limit) /
//!      fix_true_peak (re-measure the written file; re-render when the peak went over) / publish (new name only)
//!
//! normalize: loudnorm measured pass, then a linear gain pass (linear=true: one fixed gain, no dynamic compression; when the gain alone would exceed
//! the TP limit loudnorm falls back to dynamic mode). Audio is AAC, video is copied (not re-encoded), first audio stream only.
//!   AAC encoding can push the true peak over the limit (the encoder's noise substitution sometimes invents a burst of +2 dB; compression adds 0.2-0.4 dB).
//!   So the written file is measured again. If TP is over the limit: re-render with noise substitution off (-aac_pns 0); if still over,
//!   lower loudnorm's TP by the overshoot + 0.1 dB, up to 3 re-renders. Only a result whose I is within +-0.5 LU of the target and whose TP is at most
//!   0.5 dB over the limit is kept (the one with the lowest TP); otherwise nothing is written.

use crate::loudness::{check_number, head_chars, measure_simple, Ctx, Ln, RANGE_LRA, RANGE_TARGET, RANGE_TP, TP_ALLOWANCE};
use crate::media::{data_seconds, ffpath, ffpath_os, probe};
use crate::proc::{create_private_dir_registered, create_temp_registered, need_tools, remove_dir_registered, remove_registered, CheckError, Res};
use crate::pyfmt::{float_repr, fmt_f, fmt_g, round_n};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

pub const BITRATE_RANGE: (i64, i64) = (8_000, 512_000);
pub const MIN_BITRATE: i64 = 192_000;
const FIX_TRIES: usize = 3;
const FIX_MARGIN: f64 = 0.1; // dB added to the overshoot when lowering the limit
const FIX_I_WIDTH: f64 = 0.5; // a re-render is kept only when I is within this of the target
/// containers that take AAC and write one file (a playlist / segment format would write several)
pub const OUT_EXT: [&str; 4] = [".mp4", ".m4v", ".mov", ".m4a"];

/// `os.path.abspath`: absolute, with `.` and `..` folded away by text (links are not followed)
pub fn abspath(p: &str) -> PathBuf {
    let base = if Path::new(p).is_absolute() { PathBuf::from(p) } else { std::env::current_dir().unwrap_or_default().join(p) };
    let mut out = PathBuf::new();
    for c in base.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `os.path.splitext(p)[1]`; the separators are the system's own ('/' on Unix, where a backslash is an ordinary character of a name; '/' and '\\' on Windows)
fn splitext(p: &str) -> String {
    let base_start = if cfg!(windows) { p.rfind(['/', '\\']) } else { p.rfind('/') }.map_or(0, |i| i + 1);
    let base = &p[base_start..];
    match base.rfind('.') {
        Some(i) if base[..i].chars().any(|c| c != '.') => base[i..].to_string(),
        _ => String::new(),
    }
}

/// `dst` is the output path with its folder already resolved by the file system (links followed, `..` resolved by the system, not folded by text)
fn same_file(src: &str, dst: &Path) -> bool {
    let out = if std::fs::symlink_metadata(dst).is_ok() { std::fs::canonicalize(dst).ok() } else { Some(dst.to_path_buf()) };
    matches!((out, std::fs::canonicalize(src)), (Some(a), Ok(b)) if a == b)
}

/// <name>_normalized next to the input; the extension stays when it is a container we write, else .mp4 (with video) or .m4a (audio only)
pub fn default_output(src: &str, has_video: bool) -> String {
    let p = Path::new(src);
    let ext_raw = splitext(src).to_lowercase();
    let ext = if OUT_EXT.contains(&ext_raw.as_str()) { ext_raw } else if has_video { ".mp4".to_string() } else { ".m4a".to_string() };
    let stem = {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let e = splitext(&name);
        name[..name.len() - e.len()].to_string()
    };
    let name = format!("{stem}_normalized{ext}");
    match p.parent() {
        Some(par) if !par.as_os_str().is_empty() => par.join(name).to_string_lossy().into_owned(),
        _ => name,
    }
}

fn filter(target: f64, tp: f64, lra: f64, st: &Ln) -> String {
    format!(
        "loudnorm=I={}:TP={}:LRA={}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true:print_format=summary",
        float_repr(target),
        float_repr(tp),
        float_repr(lra),
        st.text("input_i").unwrap_or_default(),
        st.text("input_tp").unwrap_or_default(),
        st.text("input_lra").unwrap_or_default(),
        st.text("input_thresh").unwrap_or_default(),
        st.text("target_offset").unwrap_or_else(|| "0.0".to_string()),
    )
}

/// the OS's own words for an error ("No such file or directory"), without Rust's " (os error 2)"
pub fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

type Log<'a> = &'a mut dyn FnMut(&str);

/// Write dst. ffmpeg's default AAC encoder can stall for good on some input (audio that starts with digital silence, at some bit rates): the render gets
/// a time limit, and a stalled one is tried once more with the simpler `-aac_coder fast`; a second stall is an error (exit code 2), never a hang.
fn render(ctx: &Ctx, src: &str, dst: &Path, filt: &str, bitrate: i64, aac_opt: &[&str], log: Log) -> Res<()> {
    let info = probe(src)?;
    let declared = info.duration.unwrap_or(0.0);
    let real = info.audio.as_ref().and_then(|a| data_seconds(src, a));
    // a length the file does not state (0) is not a length; a declared one can be a big overestimate: take the shorter
    let known: Vec<f64> = [Some(declared), real].into_iter().flatten().filter(|x| *x != 0.0).collect();
    let dur = known.iter().cloned().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |y| y.min(x)))).unwrap_or(0.0);
    let limit = ctx.stall_per_sec * dur + ctx.stall_base;
    let coders: [&[&str]; 2] = [&[], &["-aac_coder", "fast"]];
    for (try_no, coder) in coders.into_iter().enumerate() {
        let limit = if try_no == 0 { ctx.first_try_limit.unwrap_or(limit) } else { limit };
        // OsString, not String: the work folder is the file system's real folder, whose name need not be UTF-8 text; it goes to ffmpeg as it is
        let mut cmd: Vec<OsString> = ["-y", "-xerror", "-i"].iter().map(OsString::from).collect();
        cmd.push(OsString::from(ffpath(src)));
        for s in ["-map", "0:v?", "-map", "0:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a"] {
            cmd.push(OsString::from(s));
        }
        cmd.push(OsString::from(bitrate.to_string()));
        for s in ["-ar", "48000"].iter().chain(coder.iter()).chain(aac_opt.iter()) {
            cmd.push(OsString::from(s));
        }
        for s in ["-af", filt, "-movflags", "+faststart"] {
            cmd.push(OsString::from(s));
        }
        cmd.push(ffpath_os(dst));
        match ctx.run_ffmpeg(&cmd, Some(limit)) {
            Err(e) if e.stall => {
                if !coder.is_empty() {
                    return Err(CheckError::new(format!("ffmpeg stalled again with the simpler AAC coder: {e}")));
                }
                log("  note: ffmpeg's AAC encoder stalled; trying again with -aac_coder fast");
                continue;
            }
            Err(e) => return Err(e),
            Ok(p) => {
                if p.code != 0 {
                    let tail = crate::loudness::tail_chars(&p.stderr, 1500);
                    return Err(CheckError::new(format!("ffmpeg failed while writing {}\n{tail}", dst.display())));
                }
                return Ok(());
            }
        }
    }
    Ok(())
}

/// a temporary file next to the output; registered (the only files that are ever deleted) before an interrupt can arrive
fn new_temp(made: &mut Vec<PathBuf>, d: &Path, ext: &str) -> Res<PathBuf> {
    match create_temp_registered(d, ".video_check_", ext) {
        Ok(p) => {
            made.push(p.clone());
            Ok(p)
        }
        Err(e) => Err(CheckError::new(format!("cannot create a temporary file in the output folder {}: {}", d.display(), strerror(&e)))),
    }
}

/// The file-system call `publish` makes; a test swaps it to simulate a file system with no hard links.
pub struct PublishOps {
    pub link: fn(&Path, &Path) -> std::io::Result<()>,
}

pub const REAL_OPS: PublishOps = PublishOps { link: |a, b| std::fs::hard_link(a, b) };

/// put tmp at dst without ever replacing something that is already there: a hard link fails when dst exists (also when two runs race), so nothing
/// that another process made under that name can be overwritten, and nothing at dst is ever deleted here. A destination with no hard links
/// (some network / FAT / exFAT file systems) cannot give that guarantee (a reserve-then-rename would replace whatever appears in between), so it is refused: exit 2.
pub fn publish(tmp: &Path, dst: &Path, ops: &PublishOps) -> Res<()> {
    match (ops.link)(tmp, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(CheckError::new(format!("output already exists (not overwritten): {}", dst.display()))),
        Err(e) => Err(no_hard_links(dst, &e)),
    }
}

fn no_hard_links(dst: &Path, e: &std::io::Error) -> CheckError {
    CheckError::new(format!(
        "cannot put the result at {} without a risk of replacing a file: the output folder did not accept a hard link ({}). \
         No output was written. The output is put in place with a hard link, which some file systems lack (exFAT/FAT, some network shares); a missing permission gives the same error, \
         and on Windows the output folder must be on the same drive as your %LOCALAPPDATA% folder. \
         Use an output folder on a local disk with a file system that has hard links, then move the file.",
        dst.display(),
        strerror(e)
    ))
}

/// Before any encoding: does the output folder take a hard link from the work folder? A second name for the first temporary file is made in the
/// output folder (the very place and the very kind of link the finished file will get) and removed at once; the name is registered, so an
/// interrupt removes it too. A destination that fails here is refused now, so no video is rendered for nothing.
pub fn check_hard_links(tmp: &Path, out_dir: &Path, dst: &Path, ops: &PublishOps) -> Res<()> {
    // `tmp` is still empty here (nothing is rendered yet). Only a link that THIS call made is ever removed: when the link fails (a name that
    // already exists included) nothing is deleted, and a link that cannot be removed again stops the run before anything is encoded.
    let mut last = None;
    for _ in 0..5 {
        let probe = out_dir.join(format!(".video_check_probe_{}", crate::proc::random_name()));
        match crate::proc::link_registered(ops.link, tmp, &probe) {
            Ok(()) => {
                if let Err(e) = crate::proc::remove_file_retrying(&probe) {
                    return Err(CheckError::new(format!("cannot remove the test link {} again ({}); remove it by hand. No output was written.", probe.display(), strerror(&e))));
                }
                crate::proc::unregister_file(&probe);
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(no_hard_links(dst, &e)),
        }
    }
    Err(no_hard_links(dst, &last.unwrap_or_else(|| std::io::Error::other("no free test name"))))
}

pub struct Normalized {
    pub before: Ln,
    pub after: Ln,
}

/// Write dst = src with its audio at `target` LUFS (video copied). Returns the loudnorm numbers before and after. Errors: CheckError.
/// The work is done in temporary files next to dst; dst appears only when a result qualifies (I within +-FIX_I_WIDTH of the target, TP at most
/// TP_ALLOWANCE over the limit), and it is created without ever replacing an existing file. An interrupt leaves nothing behind, and
/// nothing at dst is ever deleted by this function.
pub fn normalize(ctx: &Ctx, src: &str, dst: &str, target: f64, tp: f64, lra: f64, log: Log) -> Res<Normalized> {
    need_tools()?;
    check_number("target", target, RANGE_TARGET)?;
    check_number("tp", tp, RANGE_TP)?;
    check_number("lra", lra, RANGE_LRA)?;
    if crate::media::looks_like_url(dst) {
        return Err(CheckError::new(crate::media::url_refusal("output")));
    }
    let ext = splitext(dst).to_lowercase();
    if !OUT_EXT.contains(&ext.as_str()) {
        return Err(CheckError::new(format!(
            "the output extension must be one of {} (AAC audio in one file); got {}: {dst}",
            OUT_EXT.join(", "),
            if ext.is_empty() { "none" } else { &ext }
        )));
    }
    // the folder the output really goes into (links followed, `..` resolved by the file system): the temporary files are made there and the
    // output is put there, so both are always in the same place
    let raw_parent = match Path::new(dst).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let d = match std::fs::canonicalize(&raw_parent) {
        Ok(d) if d.is_dir() => d,
        // not resolvable: nothing is written (a path folded by text could point somewhere the file system would not)
        _ => {
            let shown = abspath(dst).parent().map(|p| p.to_path_buf()).unwrap_or_default();
            return Err(CheckError::new(format!("the output folder does not exist: {}", shown.display())));
        }
    };
    let final_dst = match Path::new(dst).file_name() {
        Some(n) => d.join(n),
        None => return Err(CheckError::new(format!("the output must be a file path: {dst}"))),
    };
    if same_file(src, &final_dst) {
        return Err(CheckError::new(format!("input and output are the same file (stopped to protect the input): {dst}")));
    }
    if std::fs::symlink_metadata(&final_dst).is_ok() {
        return Err(CheckError::new(format!("output already exists (not overwritten): {dst}")));
    }
    let info = probe(src)?;
    let Some(audio) = &info.audio else {
        return Err(CheckError::new(format!("no audio stream: {src}")));
    };
    let bitrate = match audio.bit_rate.as_deref() {
        Some(b) if !b.is_empty() && b.chars().all(|c| c.is_ascii_digit()) => b.parse::<i64>().unwrap_or(256_000).max(MIN_BITRATE),
        _ => 256_000,
    };
    let st = measure_simple(ctx, src)?;
    if !(st.input_i().is_finite() && st.input_tp().is_finite()) {
        return Err(CheckError::new(format!("the audio is silent or too short to measure (loudness {} LUFS): {src}", float_repr(st.input_i()))));
    }
    let before = st.clone();
    let mut made: Vec<PathBuf> = Vec::new();
    // a folder that other users can rename things in could have the work folder swapped for another one before ffmpeg opens its file: refused
    if let Some(why) = crate::folder_safety::shared_folder_problem(&d) {
        return Err(CheckError::new(format!(
            "the output folder is not safe to work in: {why}. Nothing was written. Use a folder that only you can change, or one with the sticky bit like /tmp."
        )));
    }
    // the work files live in a folder of their own that only this user can enter (Unix: 0700), next to the output (same file system, so the
    // finished file can be linked into place); on Windows directly under %LOCALAPPDATA% (see folder_safety)
    let base = crate::folder_safety::work_base(&d).map_err(CheckError::new)?;
    let work_dir = create_private_dir_registered(&base, ".video_check_")
        .map_err(|e| CheckError::new(format!("cannot create a temporary folder in {}: {}", base.display(), strerror(&e))))?;
    // the folder just made must really be yours alone (an access list of the output folder can be inherited into it)
    if let Some(why) = crate::folder_safety::work_dir_problem(&work_dir) {
        remove_dir_registered(&work_dir);
        return Err(CheckError::new(format!("the work folder is not private: {why}. Nothing was written. Use an output folder without inherited access-list entries.")));
    }
    let result = (|| -> Res<Ln> {
        let work = new_temp(&mut made, &work_dir, &ext)?;
        check_hard_links(&work, &d, &final_dst, &REAL_OPS)?;
        render(ctx, src, &work, &filter(target, tp, lra, &st), bitrate, &[], log)?;
        let (best, after) = fix_true_peak(ctx, src, &work, target, tp, lra, &st, bitrate, log, &mut made, &work_dir, &ext)?;
        publish(&best, &final_dst, &REAL_OPS)?;
        Ok(after)
    })();
    for k in &made {
        remove_registered(k);
    }
    remove_dir_registered(&work_dir);
    Ok(Normalized { before, after: result? })
}

/// Check the first render `work`; if its true peak is over `tp`, re-render (see the module notes).
/// Returns (path of the qualifying file, its loudnorm numbers). Errors: CheckError when no render qualifies.
#[allow(clippy::too_many_arguments)]
fn fix_true_peak(
    ctx: &Ctx,
    src: &str,
    work: &Path,
    target: f64,
    tp: f64,
    lra: f64,
    st: &Ln,
    bitrate: i64,
    log: Log,
    made: &mut Vec<PathBuf>,
    d: &Path,
    ext: &str,
) -> Res<(PathBuf, Ln)> {
    let mut m = measure_simple(ctx, work)?;
    let (mut now_tp, mut now_i) = (m.input_tp(), m.input_i());
    let i_ok = |i: f64| (i - target).abs() <= FIX_I_WIDTH + 1e-9;
    let tp_ok = |x: f64| x <= tp + TP_ALLOWANCE + 1e-9;
    let give_up = |why: &str, extra: &str| -> CheckError {
        CheckError::new(format!(
            "could not reach {} LUFS with the true peak at or below {} dBTP: {why} (a result needs I within +-{} of the target and TP at most {} over the limit). \
             No output was written. Lower --target, raise --tp, or tame the peaks in the mix.{}",
            fmt_g(target),
            fmt_g(tp),
            float_repr(FIX_I_WIDTH),
            float_repr(TP_ALLOWANCE),
            if extra.is_empty() { String::new() } else { format!(" {extra}") }
        ))
    };
    if now_tp <= tp {
        if i_ok(now_i) {
            return Ok((work.to_path_buf(), m));
        }
        return Err(give_up(&format!("the first render came out at {} LUFS (the loudest peaks stop the gain)", fmt_f(now_i, 2)), ""));
    }
    let mut best: Option<(PathBuf, f64, Ln)> = if i_ok(now_i) && tp_ok(now_tp) { Some((work.to_path_buf(), now_tp, m.clone())) } else { None };
    let mut limit = tp;
    let mut failure: Option<String> = None;
    for n in 1..=FIX_TRIES {
        if n > 1 {
            limit = round_n((limit.min(0.0)).min(RANGE_TP.0.max(limit - (now_tp - tp) - FIX_MARGIN)), 2);
        }
        let tmp = new_temp(made, d, ext)?;
        let tried = render(ctx, src, &tmp, &filter(target, limit, lra, st), bitrate, &["-aac_pns", "0"], log).and_then(|_| measure_simple(ctx, &tmp));
        match tried {
            Ok(mm) => m = mm,
            Err(e) => {
                let f = format!("re-render {n} failed: {}", head_chars(&e.to_string(), 300));
                log(&format!("  warning: {f}"));
                failure = Some(f);
                break;
            }
        }
        now_tp = m.input_tp();
        now_i = m.input_i();
        let ok_i = i_ok(now_i);
        let mut line = format!(
            "  true-peak fix {n}: noise substitution off, loudnorm limit {} -> TP {} dBTP, I {} LUFS",
            fmt_f(limit, 2),
            fmt_f(now_tp, 2),
            fmt_f(now_i, 2)
        );
        if !ok_i {
            line.push_str(&format!(" (I is more than {} from the target, not kept)", float_repr(FIX_I_WIDTH)));
        }
        log(&line);
        if ok_i && tp_ok(now_tp) && best.as_ref().is_none_or(|b| now_tp < b.1) {
            best = Some((tmp, now_tp, m.clone()));
        }
        if now_tp <= tp {
            break;
        }
    }
    match best {
        Some((p, _, bm)) => Ok((p, bm)),
        None => Err(give_up("no re-render qualified", failure.as_deref().unwrap_or(""))),
    }
}
