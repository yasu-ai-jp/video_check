//! Regression tests for mistakes found in review: one video per `check` / `normalize`, private temporary files, the output folder,
//! FFREPORT, the size of the first picture, full-width digits, multi-byte option names, older showinfo lines.

use std::path::{Path, PathBuf};
use std::process::Command;
use video_check::selftest::{ff, have_ffmpeg, TempDir};

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_video_check"))
}

fn run(args: &[&str], cwd: Option<&Path>) -> (i32, String, String) {
    let mut c = Command::new(exe());
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let o = c.output().expect("run");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// Folders only you can change (0755 whatever the umask is): with a umask of 002 (Debian / Ubuntu) a plain create_dir_all makes 0775 folders,
/// which normalize rightly refuses as group-writable
#[cfg(unix)]
fn own_dirs(p: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o755).create(p).unwrap();
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn check_and_normalize_take_exactly_one_file() {
    for cmd in ["check", "normalize"] {
        let (rc, out, err) = run(&[cmd, "a.mp4", "b.mp4"], None);
        assert_eq!(rc, 2, "{cmd}");
        assert!(out.is_empty());
        assert!(err.contains("exactly one video file"), "{err}");
    }
}

#[cfg(unix)]
#[test]
fn temporary_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vc_fix_perm_");
    let p = video_check::proc::create_temp_registered(&dir.0, ".video_check_", ".mp4").unwrap();
    let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
    video_check::proc::remove_registered(&p);
    assert_eq!(mode, 0o600);
}

#[cfg(unix)]
#[test]
fn output_goes_where_the_system_resolves_the_path() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_out_");
    let real = dir.0.join("real");
    let inner = real.join("inner");
    own_dirs(&inner);
    std::os::unix::fs::symlink(&inner, dir.0.join("link")).unwrap();
    let src = s(&dir.0.join("in.m4a"));
    ff(&["-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", &src]).unwrap();
    // link/.. is `real` for the file system (not the folder that holds `link`)
    let out = format!("{}/link/../out.m4a", s(&dir.0));
    let (rc, _, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 0, "{err}");
    assert!(real.join("out.m4a").exists());
    assert!(!dir.0.join("out.m4a").exists());
    let leftovers = |d: &Path| std::fs::read_dir(d).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with(".video_check_"));
    assert!(!leftovers(&real) && !leftovers(&dir.0));
}

#[test]
fn ffreport_is_not_passed_on() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_rep_");
    let src = s(&dir.0.join("in.m4a"));
    ff(&["-f", "lavfi", "-i", "anoisesrc=d=2:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", &src]).unwrap();
    let report = dir.0.join("report");
    std::fs::create_dir_all(&report).unwrap();
    let mut c = Command::new(exe());
    c.args(["loudness", &src]).env("FFREPORT", format!("file={}/ff-%t.log", s(&report)));
    let o = c.output().unwrap();
    assert!(o.status.code() == Some(0) || o.status.code() == Some(1));
    assert_eq!(std::fs::read_dir(&report).unwrap().count(), 0, "ffmpeg wrote a report file");
}

#[test]
fn first_frame_size_reads_a_cut_with_an_edit_list() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_size_");
    let (full, cut) = (s(&dir.0.join("full.mp4")), s(&dir.0.join("cut.mp4")));
    ff(&["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=6", "-c:v", "libx264", "-g", "45", "-pix_fmt", "yuv420p", &full]).unwrap();
    ff(&["-ss", "1.3", "-i", &full, "-t", "3", "-c", "copy", &cut]).unwrap();
    let st = video_check::media::probe(&cut).unwrap().video.unwrap();
    assert_eq!(video_check::media::first_frame_size(&cut, &st), Some((320, 180)));
    let (rc, _, err) = run(&["flash", &cut], None);
    assert!(rc == 0 || rc == 1, "{err}");
}

#[test]
fn full_width_digits_are_numbers_and_multibyte_options_do_not_panic() {
    assert_eq!(video_check::pyfmt::py_float("-１４"), Some(-14.0));
    assert_eq!(video_check::pyfmt::py_float("１．５"), None); // Python reads full-width digits, not a full-width point
    assert_eq!(video_check::pyfmt::py_float("１e２"), Some(100.0));
    let (rc, _, err) = run(&["loudness", "--target=-１４", "missing.mp4"], None);
    assert_eq!(rc, 2); // the number is accepted; the file is missing
    assert!(err.contains("file not found"), "{err}");
    for a in ["-あ", "-あい", "-oあ.mp4", "--あ"] {
        let (rc, _, err) = run(&["flash", a], None);
        assert!(!err.contains("panicked"), "{a}: {err}");
        assert!(rc == 2, "{a}");
    }
}

#[test]
fn showinfo_line_without_a_duration_is_read() {
    let re = video_check::flash::read::showinfo_re();
    let new = "[Parsed_showinfo_0 @ 0x1] n:   3 pts:   3003 pts_time:0.1 duration:   1001 duration_time:0.033 fmt:yuv420p s:320x180";
    let old = "[Parsed_showinfo_0 @ 0x1] n:   3 pts:   3003 pts_time:0.1 pos:12345 fmt:yuv420p sar:1/1 s:320x180 i:P iskey:1 type:I";
    let c = re.captures(new).unwrap();
    assert_eq!((&c[1], c.get(2).map(|m| m.as_str())), ("3003", Some("1001")));
    let c = re.captures(old).unwrap();
    assert_eq!((&c[1], c.get(2).map(|m| m.as_str())), ("3003", None));
}

#[test]
fn an_output_folder_that_cannot_be_resolved_stops_before_anything_is_written() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_nofolder_");
    let src = s(&dir.0.join("in.m4a"));
    ff(&["-f", "lavfi", "-i", "anoisesrc=d=2:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", &src]).unwrap();
    // `no_such/..` folds to the folder itself by text, but the file system cannot resolve it
    let out = format!("{}/no_such/../out.m4a", s(&dir.0));
    let (rc, _, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 2);
    assert!(err.contains("does not exist"), "{err}");
    assert!(!dir.0.join("out.m4a").exists());
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1); // only the input
}

#[cfg(unix)]
#[test]
fn work_folder_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vc_fix_workdir_");
    let w = video_check::proc::create_private_dir_registered(&dir.0, ".video_check_").unwrap();
    let mode = std::fs::metadata(&w).unwrap().permissions().mode() & 0o777;
    video_check::proc::remove_dir_registered(&w);
    assert_eq!(mode, 0o700);
    assert!(!w.exists());
}

#[test]
fn ffmpeg_is_never_started_with_ffreport() {
    let Ok(c) = video_check::proc::ffmpeg_command("ffmpeg") else { return }; // no ffmpeg here: nothing to test
    assert!(c.get_envs().any(|(k, v)| k == "FFREPORT" && v.is_none()));
}

#[test]
fn a_full_width_negative_number_after_a_space_is_a_value() {
    let (rc, _, err) = run(&["loudness", "--target", "-１４", "missing.mp4"], None);
    assert_eq!(rc, 2);
    assert!(err.contains("file not found"), "{err}");
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_not_utf8_is_refused_with_exit_2() {
    use std::os::unix::ffi::OsStrExt;
    let o = Command::new(exe()).arg("flash").arg(std::ffi::OsStr::from_bytes(b"bad\xff\xfe.mp4")).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("not valid UTF-8"));
}

#[cfg(unix)]
#[test]
fn a_result_that_cannot_be_written_is_not_exit_0() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_pipe_");
    let src = s(&dir.0.join("in.m4a"));
    ff(&["-f", "lavfi", "-i", "anoisesrc=d=2:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", &src]).unwrap();
    let mut child = Command::new(exe()).args(["loudness", "--json", &src]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take()); // nobody reads: the pipe is closed
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn a_size_change_is_seen_from_the_frames_even_without_ffmpegs_reconfigure_message() {
    let line = |n: u32, size: &str| format!("[Parsed_showinfo_0 @ 0x1] n:   {n} pts:      {n} pts_time:0 pos:1 fmt:yuv420p sar:1/1 s:{size} i:P iskey:1 type:I\n");
    let same = format!("{}{}", line(0, "160x90"), line(1, "160x90"));
    let changed = format!("{}{}", line(0, "160x90"), line(1, "320x180"));
    assert!(!video_check::motion::picture_changes(&same));
    assert!(video_check::motion::picture_changes(&changed));
    // a tag that imitates the line is printed indented, not as ffmpeg's own log line
    let tag = format!("{same}    comment         : [Parsed_showinfo_0 @ 0x1] fmt:yuv420p s:320x180\n");
    assert!(!video_check::motion::picture_changes(&tag));
}

#[cfg(unix)]
#[test]
fn stopping_the_self_test_removes_its_temporary_folder() {
    if !have_ffmpeg() {
        return;
    }
    let outer = TempDir::new("vc_fix_selftmp_");
    let mut child = Command::new(exe()).arg("--selftest").env("TMPDIR", &outer.0).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let ours = |d: &Path| std::fs::read_dir(d).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("video_check_selftest_"));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while std::time::Instant::now() < end && !ours(&outer.0) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(ours(&outer.0), "the self test never made its folder");
    // SAFETY: a plain system call on the child that this test started
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let _ = child.wait();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!ours(&outer.0), "the self test left its folder behind");
}

#[test]
fn ffmpeg_is_started_without_forced_colour() {
    let Ok(c) = video_check::proc::ffmpeg_command("ffmpeg") else { return }; // no ffmpeg here: nothing to test
    assert!(c.get_envs().any(|(k, v)| k == "AV_LOG_FORCE_COLOR" && v.is_none()));
    assert!(c.get_envs().any(|(k, v)| k == "AV_LOG_FORCE_NOCOLOR" && v.is_some_and(|v| v == "1")));
}

#[test]
fn colour_codes_are_removed_from_ffmpeg_text() {
    use video_check::media::{decode, strip_color};
    assert_eq!(strip_color("\u{1b}[0;33m[Parsed_showinfo_1 @ 0x1]\u{1b}[0m n:   0"), "[Parsed_showinfo_1 @ 0x1] n:   0");
    assert_eq!(strip_color("plain \u{1b}[ text \u{1b}x \u{1b}[31"), "plain \u{1b}[ text \u{1b}x \u{1b}[31");
    assert_eq!(strip_color("日本語\u{1b}[1;31m赤\u{1b}[0m"), "日本語赤");
    assert_eq!(decode("\u{1b}[31m[error]\u{1b}[0m".as_bytes()), "[error]");
}

/// with AV_LOG_FORCE_COLOR=1 in the caller's environment the verdicts and exit codes are the same as without it
#[test]
fn forced_colour_does_not_change_the_result() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_colour_");
    let v = s(&dir.0.join("c.mp4"));
    ff(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=3", "-f", "lavfi", "-i", "sine=frequency=440:duration=3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", &v]).unwrap();
    for cmd in ["loudness", "motion", "flash"] {
        let plain = run(&[cmd, &v], None);
        let mut c = Command::new(exe());
        c.args([cmd, v.as_str()]).env("AV_LOG_FORCE_COLOR", "1");
        let o = c.output().unwrap();
        let col = (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned());
        assert_eq!(plain.0, col.0, "{cmd}: exit code {}", col.2);
        assert_eq!(plain.1, col.1, "{cmd}: output");
        assert_ne!(plain.0, 2, "{cmd}: {}", plain.2);
    }
}

#[test]
fn the_flash_heading_names_the_windows_that_were_judged() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_head_");
    let v = s(&dir.0.join("h.mp4"));
    ff(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=2", "-c:v", "libx264", "-pix_fmt", "yuv420p", &v]).unwrap();
    for (std, want, not) in [("itu", "reference window (ITU whole screen):", "WCAG"), ("wcag", "reference window (WCAG 1/3):", "ITU"), ("both", "reference windows (ITU whole screen, WCAG 1/3):", "")] {
        let (rc, out, err) = run(&["flash", "--standard", std, &v], None);
        assert!(rc == 0 || rc == 1, "{std}: {rc} {err}");
        let line = out.lines().find(|l| l.contains("reference window")).unwrap_or_default();
        assert!(line.contains(want), "{std}: {line}");
        assert!(not.is_empty() || !line.contains(not), "{std}: {line}");
    }
}

#[cfg(unix)]
fn sample_m4a(dir: &Path) -> String {
    let src = s(&dir.join("in.m4a"));
    ff(&["-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", &src]).unwrap();
    src
}

/// a folder where any user can rename or remove entries (mode 0777, no sticky bit) is refused before anything is made in it; with the sticky bit (1777) it works
#[cfg(unix)]
#[test]
fn an_output_folder_that_other_users_can_change_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_shared_");
    let src = sample_m4a(&dir.0);
    let open = dir.0.join("open");
    std::fs::create_dir_all(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let out = s(&open.join("out.m4a"));
    let (rc, o, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 2, "{o}{err}");
    assert!(err.contains("not safe to work in") && err.contains("Nothing was written") && err.contains("chmod go-w"), "{err}");
    assert_eq!(std::fs::read_dir(&open).unwrap().count(), 0, "something was made in the shared folder");
    // an inner folder is refused too when a folder above it is open
    let inner = open.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (rc, _, err) = run(&["normalize", &src, "-o", &s(&inner.join("out.m4a"))], None);
    assert_eq!(rc, 2, "{err}");
    assert_eq!(std::fs::read_dir(&inner).unwrap().count(), 0);
    // sticky bit: only the owner of an entry can rename it
    std::fs::remove_dir_all(&inner).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o1777)).unwrap();
    let (rc, _, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 0, "{err}");
    assert!(open.join("out.m4a").exists());
}

/// a destination with no hard links is refused (exit 2, nothing written) instead of being filled by a reserve-then-rename
#[cfg(unix)]
#[test]
fn no_hard_links_means_nothing_is_replaced_or_deleted() {
    use video_check::normalize::{publish, PublishOps};
    let dir = TempDir::new("vc_fix_nolink_");
    let (src, dst) = (dir.0.join("t.tmp"), dir.0.join("d.mp4"));
    std::fs::write(&src, b"new").unwrap();
    let ops = PublishOps { link: |_, _| Err(std::io::Error::other("no hard links (simulated)")) };
    let e = publish(&src, &dst, &ops).unwrap_err();
    assert!(e.msg.contains("hard links") && !dst.exists(), "{e}");
    std::fs::write(&dst, b"theirs").unwrap();
    assert!(publish(&src, &dst, &ops).is_err());
    assert_eq!(std::fs::read(&dst).unwrap(), b"theirs");
}

/// the real folder behind a link may have a name that is not UTF-8 text: ffmpeg must be given that exact folder
#[cfg(unix)]
#[test]
fn a_link_to_a_folder_whose_real_name_is_not_utf8_works() {
    use std::os::unix::ffi::OsStrExt;
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_nonutf_");
    let src = sample_m4a(&dir.0);
    let odd = dir.0.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    // 0755 whatever the umask is (a umask of 002 would make it group-writable, which normalize refuses)
    if std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o755).create(&odd).is_err() {
        return; // this file system only takes UTF-8 names (macOS APFS): nothing to test here
    }
    std::os::unix::fs::symlink(&odd, dir.0.join("link")).unwrap();
    let (rc, o, err) = run(&["normalize", &src, "-o", &s(&dir.0.join("link").join("out.m4a"))], None);
    assert_eq!(rc, 0, "{o}{err}");
    assert!(odd.join("out.m4a").exists());
    assert_eq!(std::fs::read_dir(&odd).unwrap().count(), 1, "a work folder was left behind");
}

/// the program that runs is the one found on PATH (its full path), not a bare name that Windows would look up next to this program first
#[test]
fn ffmpeg_and_ffprobe_start_from_the_path_that_was_found() {
    for name in ["ffmpeg", "ffprobe"] {
        if let Some(found) = video_check::proc::which(name) {
            let c = video_check::proc::ffmpeg_command(name).unwrap();
            assert_eq!(Path::new(c.get_program()), found.as_path(), "{name}");
            assert!(c.get_program().to_string_lossy().contains(std::path::MAIN_SEPARATOR) || !found.is_absolute());
        }
    }
}

/// a path that is not UTF-8 text reaches the child byte for byte (no `�` put in its place on the way)
#[cfg(unix)]
#[test]
fn a_non_utf8_path_reaches_the_child_unchanged() {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let p = Path::new(OsStr::from_bytes(b"/a/caf\xe9/x.mp4"));
    assert_eq!(video_check::media::ffpath_os(p).into_vec(), b"file:/a/caf\xe9/x.mp4".to_vec());
    let args: Vec<OsString> = vec![OsString::from("%s"), OsString::from_vec(b"caf\xe9".to_vec())];
    // (no printf program here: nothing to test)
    if let Ok(c) = video_check::proc::run_capture("printf", &args, None) {
        assert_eq!(c.stdout, b"caf\xe9".to_vec());
    }
}

/// a folder that the group can write in is refused whoever owns it (a member of the group cannot be told from another user); one that only you can write in works
#[cfg(unix)]
#[test]
fn a_group_writable_output_folder_is_refused_even_when_you_own_it() {
    use std::os::unix::fs::PermissionsExt;
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_group_");
    let src = sample_m4a(&dir.0);
    let grp = dir.0.join("grp");
    std::fs::create_dir_all(&grp).unwrap();
    std::fs::set_permissions(&grp, std::fs::Permissions::from_mode(0o770)).unwrap();
    let out = s(&grp.join("out.m4a"));
    let (rc, _, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 2, "{err}");
    assert!(err.contains("not safe to work in") && err.contains("its group") && err.contains("Nothing was written"), "{err}");
    // the sentence names the right fix: the group bit (a 0775 folder is not helped by `chmod o-w`)
    assert!(err.contains("chmod g-w") && !err.contains("chmod o-w"), "{err}");
    assert_eq!(std::fs::read_dir(&grp).unwrap().count(), 0, "something was made in the group folder");
    std::fs::set_permissions(&grp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (rc, _, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 0, "{err}");
}

/// the hard-link probe runs before any encoding: a folder with no hard links is refused and nothing stays behind
#[cfg(unix)]
#[test]
fn the_hard_link_probe_refuses_before_encoding_and_leaves_nothing() {
    use video_check::normalize::{check_hard_links, PublishOps};
    let dir = TempDir::new("vc_fix_probe_");
    let tmp = dir.0.join("t.tmp");
    std::fs::write(&tmp, b"x").unwrap();
    let dst = dir.0.join("d.mp4");
    let none = PublishOps { link: |_, _| Err(std::io::Error::other("no hard links (simulated)")) };
    let e = check_hard_links(&tmp, &dir.0, &dst, &none).unwrap_err();
    assert!(e.msg.contains("hard links") && e.msg.contains("No output was written"), "{e}");
    let real = PublishOps { link: |a, b| std::fs::hard_link(a, b) };
    check_hard_links(&tmp, &dir.0, &dst, &real).unwrap();
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "the probe name was left behind");
}

/// on Unix a backslash is a character of a file name, not a folder separator: `clip\.mp4` has the extension `.mp4`
#[cfg(unix)]
#[test]
fn a_backslash_in_an_output_name_does_not_hide_its_extension() {
    if !have_ffmpeg() {
        return;
    }
    let (rc, _, err) = run(&["normalize", "does_not_exist.mp4", "-o", "clip\\.mp4"], None);
    assert_eq!(rc, 2);
    assert!(!err.contains("extension must be"), "{err}");
}

/// PATH search: a file that this user may not execute is passed over, and an empty or relative PATH entry is not used
#[cfg(unix)]
#[test]
fn which_passes_over_what_cannot_run_and_ignores_relative_entries() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vc_fix_which_");
    let (a, b, c) = (dir.0.join("a"), dir.0.join("b"), dir.0.join("c"));
    for d in [&a, &b, &c] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("tool_x"), b"#!/bin/sh\n").unwrap();
    }
    let mode = |d: &Path, m: u32| std::fs::set_permissions(d.join("tool_x"), std::fs::Permissions::from_mode(m)).unwrap();
    mode(&a, 0o644); // not executable
    mode(&b, 0o755);
    mode(&c, 0o755);
    let path = std::env::join_paths([a.clone(), b.clone(), c.clone()]).unwrap();
    assert_eq!(video_check::proc::which_in("tool_x", &path), Some(b.join("tool_x")));
    // relative and empty entries are skipped even when they hold the program
    let rel = std::ffi::OsString::from(format!(":.:{}", c.display()));
    let got = video_check::proc::which_in("tool_x", &rel);
    assert_eq!(got, Some(c.join("tool_x")));
    assert_eq!(video_check::proc::which_in("tool_x", std::ffi::OsStr::new("")), None);
}

/// `latest/../in.m4a` is the file system's answer (the folder above what `latest` points to), not the text-folded `in.m4a` next to the input
#[cfg(unix)]
#[test]
fn dot_dot_after_a_link_is_not_mistaken_for_the_input() {
    if !have_ffmpeg() {
        return;
    }
    let dir = TempDir::new("vc_fix_dotdot_");
    let src = sample_m4a(&dir.0);
    let real = dir.0.join("archive").join("day");
    own_dirs(&real);
    std::os::unix::fs::symlink(&real, dir.0.join("latest")).unwrap();
    let out = format!("{}/latest/../in.m4a", dir.0.display());
    let (rc, o, err) = run(&["normalize", &src, "-o", &out], None);
    assert_eq!(rc, 0, "{o}{err}");
    assert!(dir.0.join("archive").join("in.m4a").exists());
    // the input itself, named through the link, is still the same file
    let (rc, _, err) = run(&["normalize", &src, "-o", &format!("{}/archive/day/../../in.m4a", dir.0.display())], None);
    assert_eq!(rc, 2);
    assert!(err.contains("same file"), "{err}");
}

/// a probe name that already exists is never deleted, and the run stops with the hard-link sentence
#[cfg(unix)]
#[test]
fn the_hard_link_probe_never_deletes_a_name_it_did_not_make() {
    use video_check::normalize::{check_hard_links, PublishOps};
    let dir = TempDir::new("vc_fix_probe2_");
    let (tmp, decoy) = (dir.0.join("t.tmp"), dir.0.join(".video_check_probe_decoy"));
    std::fs::write(&tmp, b"").unwrap();
    std::fs::write(&decoy, b"theirs").unwrap();
    let exists = PublishOps { link: |_, _| Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)) };
    let e = check_hard_links(&tmp, &dir.0, &dir.0.join("d.mp4"), &exists).unwrap_err();
    assert!(e.msg.contains("hard links"), "{e}");
    assert_eq!(std::fs::read(&decoy).unwrap(), b"theirs");
}

/// the work folder must be yours alone: mode 0700 passes, a group or other bit does not
#[cfg(unix)]
#[test]
fn the_work_folder_must_be_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vc_fix_workpriv_");
    let w = dir.0.join("w");
    std::fs::create_dir(&w).unwrap();
    std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(video_check::folder_safety::work_dir_problem(&w), None);
    std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o750)).unwrap();
    assert!(video_check::folder_safety::work_dir_problem(&w).is_some_and(|m| m.contains("by others")));
}

/// a temporary folder that cannot be made is a message and exit 2, not a panic (101)
#[cfg(unix)]
#[test]
fn selftest_without_a_usable_temporary_folder_exits_2() {
    if !have_ffmpeg() {
        return;
    }
    let o = Command::new(exe()).arg("--selftest").env("TMPDIR", "/nonexistent_video_check_tmp").output().expect("run");
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("cannot make a temporary folder"), "{}", String::from_utf8_lossy(&o.stderr));
}
