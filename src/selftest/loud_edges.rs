//! selftest items of loudness / normalize edge cases: cut files, odd inputs, signals, two runs at once, the encoder stall, no hard links.

use super::{ff, temp_leftovers, T};
use crate::loudness::{self as lo, Ctx};
use crate::media::{data_seconds, probe};
use crate::normalize::{publish, PublishOps};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn sleep(secs: f64) {
    std::thread::sleep(Duration::from_secs_f64(secs));
}

#[cfg(unix)]
fn send(pid: u32, sig: i32) {
    // SAFETY: a plain system call on a child process of this test
    unsafe {
        libc::kill(pid as libc::pid_t, sig);
    }
}

fn wait_for_temp(dir: &Path, limit: f64, nap: f64) {
    let end = Instant::now() + Duration::from_secs_f64(limit);
    while Instant::now() < end && temp_leftovers(dir).is_empty() {
        sleep(nap);
    }
}

pub fn loudness_edges(t: &mut T) {
    let ctx = t.ctx.clone();
    let src = t.s("quiet.mp4");
    // a file cut short (moov first so ffprobe still opens it) must not be greened: 70 % of the bytes, and only the last 10 bytes
    let (fast, cut, nick) = (t.s("fast.mp4"), t.s("cut.mp4"), t.s("nick.mp4"));
    let _ = ff(&["-i", &src, "-c", "copy", "-movflags", "+faststart", &fast]);
    let data = std::fs::read(&fast).unwrap_or_default();
    let _ = std::fs::write(&cut, &data[..(data.len() as f64 * 0.7) as usize]);
    let _ = std::fs::write(&nick, &data[..data.len().saturating_sub(10)]);
    let (rc, _, err) = t.cli(&["loudness", &cut]);
    let (rc_n, _, _) = t.cli(&["loudness", &nick]);
    t.record(
        rc == 2 && rc_n == 2,
        "loudness: an mp4 cut short (70 % of the bytes, or just the last 10 bytes) exits 2, not green",
        format!("exit {rc}/{rc_n} {}", lo::tail_chars(&err, 120)),
    );
    // a Matroska file cut short ("File ended prematurely", exit code 0 from ffmpeg): all of loudness / normalize / motion refuse it
    let (mk, mk_cut, mk_out) = (t.s("whole.mkv"), t.s("cut.mkv"), t.s("mk_out.mp4"));
    let _ = ff(&[
        "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=5", "-f", "lavfi", "-i", "anoisesrc=d=5:c=pink:a=0.02:seed=3:r=48000", "-c:v", "libx264", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-shortest", &mk,
    ]);
    let mk_data = std::fs::read(&mk).unwrap_or_default();
    let _ = std::fs::write(&mk_cut, &mk_data[..(mk_data.len() as f64 * 0.8) as usize]);
    let codes = [t.cli(&["loudness", &mk_cut]).0, t.cli(&["normalize", &mk_cut, "-o", &mk_out]).0, t.cli(&["motion", &mk_cut]).0];
    t.record(
        codes == [2, 2, 2] && !Path::new(&mk_out).exists(),
        "loudness / normalize / motion: a Matroska file cut short ('File ended prematurely') exits 2 and writes nothing",
        format!("exit {codes:?}"),
    );
    // words like 'truncated' in the file's own title are metadata, not damage
    let (titled, titled_out) = (t.s("titled.m4a"), t.s("titled_normalized.m4a"));
    let _ = ff(&["-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", "-metadata", "title=Truncated interview - Invalid data found - editor cut", &titled]);
    let (rc_t, _, _) = t.cli(&["loudness", &titled]);
    let (rc_tn, _, _) = t.cli(&["normalize", &titled]);
    t.record(
        (rc_t == 0 || rc_t == 1) && rc_tn == 0 && Path::new(&titled_out).exists(),
        "loudness / normalize: a title that says 'Truncated ... Invalid data found' is not read as damage",
        format!("exit {rc_t}/{rc_tn}"),
    );
    // an mp3 with cover art: the picture is not a video (default output .m4a; flash and motion exit 2)
    let (cover, mp3c) = (t.s("cover.png"), t.s("covered.mp3"));
    let made = ff(&["-f", "lavfi", "-i", "color=c=red:size=64x64:d=1", "-frames:v", "1", &cover]).and_then(|_| {
        ff(&[
            "-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=3:r=48000", "-i", &cover, "-map", "0:a", "-map", "1:v", "-c:a", "libmp3lame", "-c:v", "copy", "-disposition:v", "attached_pic",
            &mp3c,
        ])
    });
    if made.is_ok() {
        let (rc_c, _, _) = t.cli(&["normalize", &mp3c]);
        let rc_cf = t.cli(&["flash", &mp3c]).0;
        t.record(
            rc_c == 0 && t.path("covered_normalized.m4a").exists() && rc_cf == 2,
            "normalize: an mp3 with cover art is audio only (output .m4a); flash exits 2 (the cover is not a video)",
            format!("exit {rc_c}/{rc_cf}"),
        );
    } else {
        t.skip("normalize: an mp3 with cover art", "this ffmpeg cannot make one");
    }
    // output extension: a playlist / segment format would write several files next to it
    let seg = t.path("seg");
    let _ = std::fs::create_dir_all(&seg);
    let _ = std::fs::write(seg.join("keep.ts"), b"x");
    let (rc_m, _, _) = t.cli(&["normalize", &src, "-o", &super::p(&seg.join("out.m3u8"))]);
    let (rc_d, _, _) = t.cli(&["normalize", &src, "-o", &super::p(&seg.join("out.mpd"))]);
    let mut names: Vec<String> = std::fs::read_dir(&seg).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    t.record(
        rc_m == 2 && rc_d == 2 && names == ["keep.ts"],
        "normalize: an output extension that writes several files (.m3u8 / .mpd) is refused and nothing is written",
        format!("exit {rc_m}/{rc_d}, {names:?}"),
    );
    // WAV / MP3 in (audio only): the default output name is .m4a and it works
    for (kind, enc) in [("wav", vec!["-c:a", "pcm_s16le"]), ("mp3", vec!["-c:a", "libmp3lame", "-b:a", "128k"])] {
        let aud = t.s(&format!("voice_{kind}.{kind}"));
        let mut args = vec!["-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=3:r=48000"];
        args.extend(enc);
        args.push(&aud);
        if ff(&args).is_err() {
            t.skip(&format!("normalize: a {kind} file in"), "this ffmpeg has no encoder for it");
            continue;
        }
        let (rc_a, _, err_a) = t.cli(&["normalize", &aud]);
        let out_a = t.s(&format!("voice_{kind}_normalized.m4a"));
        let got = if Path::new(&out_a).exists() { lo::measure(&ctx, &out_a).ok().map(|m| m.integrated_lufs) } else { None };
        t.record(
            rc_a == 0 && got.is_some_and(|g| (g + 14.0).abs() <= 0.5),
            &format!("normalize: a {kind} file (audio only) comes out as .m4a at -14"),
            format!("exit {rc_a}, I {got:?} {}", lo::tail_chars(&err_a, 120)),
        );
    }
    // two audio streams: the first one (the one that is rewritten) is the one that is measured
    let (two, two_out) = (t.s("two.mp4"), t.s("two_normalized.mp4"));
    let _ = ff(&[
        "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=4", "-f", "lavfi", "-i", "anoisesrc=d=4:c=pink:a=0.02:seed=3:r=48000", "-f", "lavfi", "-i",
        "anoisesrc=d=4:c=pink:a=0.5:seed=4:r=48000", "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &two,
    ]);
    let (rc, _, err) = t.cli(&["normalize", &two]);
    let after = if Path::new(&two_out).exists() { lo::measure(&ctx, &two_out).ok().map(|m| m.integrated_lufs) } else { None };
    t.record(
        rc == 0 && after.is_some_and(|a| (a + 14.0).abs() <= 0.5),
        "normalize: with two audio streams the first one is measured and brought to -14",
        format!("exit {rc}, I {after:?} {}", lo::tail_chars(&err, 120)),
    );
    // silence: -inf must not reach the JSON
    let sil = t.s("silent.mp4");
    let _ = ff(&[
        "-f", "lavfi", "-i", "color=c=gray:size=160x90:rate=10:duration=2", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=mono:d=2", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
        "-shortest", &sil,
    ]);
    let (_, out, _) = t.cli(&["loudness", "--json", &sil]);
    t.record(serde_json::from_str::<serde_json::Value>(&out).is_ok(), "loudness: --json for an all-silent file is valid JSON (no -Infinity)", out.chars().take(120).collect::<String>());
    // two runs at once on the same new output: exactly one wins
    let out2 = t.s("race_out.mp4");
    let mut ps: Vec<_> = (0..2).map(|_| t.spawn(&["normalize", &src, "-o", &out2], None)).collect();
    let mut codes: Vec<i32> = ps.iter_mut().map(|c| c.wait().ok().and_then(|s| s.code()).unwrap_or(-1)).collect();
    codes.sort();
    t.record(codes == [0, 2] && Path::new(&out2).exists(), "normalize: two runs at once on the same output: one succeeds, the other exits 2", format!("exit codes {codes:?}"));
    let (rc_nf, _, err_nf) = t.cli(&["normalize", &src, "-o", &t.s("no_such_folder/x.mp4")]);
    t.record(
        rc_nf == 2 && err_nf.contains("does not exist"),
        "normalize: an output folder that does not exist exits 2 with a sentence (not a traceback, not 1)",
        format!("exit {rc_nf} {}", err_nf.chars().take(120).collect::<String>()),
    );
    signals(t);
    // audio only: loudness works, flash / motion need a video
    let aud = t.s("voice.m4a");
    let _ = ff(&["-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=3:r=48000", "-c:a", "aac", &aud]);
    let codes = [t.cli(&["loudness", &aud]).0, t.cli(&["flash", &aud]).0, t.cli(&["motion", &aud]).0];
    t.record(
        (codes[0] == 0 || codes[0] == 1) && codes[1..] == [2, 2],
        "an audio-only file: loudness runs (0 or 1), flash and motion exit 2",
        format!("exit {codes:?}"),
    );
}

/// SIGTERM / SIGINT in the middle leave no output and no temporary files and no ffmpeg; 'q' on stdin does not cut the render short
fn signals(t: &mut T) {
    let (long_src, killed, tmp) = (t.s("long.mp4"), t.s("killed.mp4"), t.tmp.clone());
    let _ = ff(&[
        "-f", "lavfi", "-i", "color=c=gray:size=160x90:rate=10:duration=120", "-f", "lavfi", "-i", "anoisesrc=d=300:c=pink:a=0.02:seed=3:r=48000", "-c:v", "libx264", "-preset", "ultrafast",
        "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", &long_src,
    ]);
    let leftovers = |dir: &Path, killed: &str| -> Vec<String> {
        let mut v = temp_leftovers(dir);
        if Path::new(killed).exists() {
            v.push(Path::new(killed).file_name().unwrap().to_string_lossy().into_owned());
        }
        v
    };
    #[cfg(unix)]
    {
        let mut pr = t.spawn(&["normalize", &long_src, "-o", &killed], None);
        wait_for_temp(&tmp, 30.0, 0.02);
        send(pr.id(), libc::SIGTERM); // at once: the interrupt lands while ffmpeg is still being started (the narrowest window)
        let st = pr.wait().expect("wait");
        sleep(1.0); // a child that was not killed would create its file again about now
        let left = leftovers(&tmp, &killed);
        if st.success() {
            t.skip("normalize: SIGTERM in the middle leaves nothing behind", "the run finished before the signal");
        } else {
            t.record(
                left.is_empty(),
                "normalize: SIGTERM after the first temporary file appeared leaves no output and no temporary files",
                format!("exit {:?}, left {left:?}", st.code()),
            );
        }
        // the same, with SIGINT and SIGTERM, five times each: the window is a few milliseconds wide
        let mut bad_runs = Vec::new();
        for k in 0..5 {
            for (nm, sg) in [("SIGINT", libc::SIGINT), ("SIGTERM", libc::SIGTERM)] {
                for f in temp_leftovers(&tmp) {
                    let _ = std::fs::remove_file(tmp.join(f));
                }
                let mut pk = t.spawn(&["normalize", &long_src, "-o", &killed], None);
                wait_for_temp(&tmp, 30.0, 0.002);
                send(pk.id(), sg);
                let _ = pk.wait();
                sleep(0.8);
                let rest = leftovers(&tmp, &killed);
                if !rest.is_empty() {
                    bad_runs.push(format!("{nm} #{k}: {rest:?}"));
                }
                let _ = std::fs::remove_file(&killed);
            }
        }
        t.record(
            bad_runs.is_empty(),
            "normalize: SIGINT / SIGTERM sent the moment the first temporary file appears (5 times each) leave nothing behind",
            bad_runs.iter().take(3).cloned().collect::<Vec<_>>().join("; "),
        );
        for cmd in ["loudness", "check"] {
            let mut pc = t.spawn(&[cmd, &long_src], None);
            let mut kid: Option<i32> = None;
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end && kid.is_none() {
                sleep(0.05);
                if let Ok(o) = Command::new("pgrep").args(["-P", &pc.id().to_string()]).output() {
                    kid = String::from_utf8_lossy(&o.stdout).split_whitespace().next().and_then(|x| x.parse().ok());
                }
            }
            let Some(kid) = kid else {
                t.skip(&format!("{cmd}: SIGTERM leaves no ffmpeg behind"), "no child process was seen (pgrep missing or the run was too fast)");
                let _ = pc.kill();
                let _ = pc.wait();
                continue;
            };
            send(pc.id(), libc::SIGTERM);
            let _ = pc.wait();
            sleep(0.5);
            // SAFETY: signal 0 only asks whether the process exists
            let alive = unsafe { libc::kill(kid, 0) } == 0;
            if alive {
                send(kid as u32, libc::SIGKILL);
            }
            t.record(!alive, &format!("{cmd}: SIGTERM stops the ffmpeg child too (nothing keeps running)"), format!("child {kid} was still running"));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (&tmp, &killed, &leftovers);
        t.skip("normalize: SIGTERM / SIGINT", "this test sends POSIX signals");
    }
    let qout = t.s("q_out.mp4");
    let mut pq = Command::new(&t.exe).args(["normalize", &long_src, "-o", &qout]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start");
    if let Some(mut si) = pq.stdin.take() {
        use std::io::Write;
        let _ = si.write_all(&b"qqqq\n".repeat(4));
    }
    let rc_q = pq.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
    let dur = if Path::new(&qout).exists() { probe(&qout).ok().and_then(|p| p.duration) } else { None };
    t.record(
        rc_q == 0 && dur.is_some_and(|d| (d - 120.0).abs() < 1.0),
        "normalize: 'q' typed on stdin does not cut the render short (the whole 120 s is written)",
        format!("exit {rc_q}, duration {dur:?}"),
    );
}

/// no hard links on this file system: nothing is written, and a file that another process made under the output name is left as it is
pub fn publish_without_hard_links(t: &mut T) {
    let (src, dst, other) = (t.path("pub_src.tmp"), t.path("pub_dst.mp4"), t.path("pub_other.mp4"));
    let _ = std::fs::write(&src, b"xxxxxxxxxx");
    let ops = PublishOps { link: |_, _| Err(std::io::Error::other("no hard links (simulated)")) };
    let r = publish(&src, &dst, &ops);
    let refused = r.as_ref().is_err_and(|e| e.msg.contains("hard links")) && !dst.exists();
    // the name was taken by another process in the meantime: the failure leaves that file alone (nothing is replaced or deleted)
    let _ = std::fs::write(&other, b"someone else's file");
    let r2 = publish(&src, &other, &ops);
    let kept = r2.is_err() && std::fs::read(&other).ok().as_deref() == Some(&b"someone else's file"[..]);
    t.record(
        refused && kept,
        "normalize: without hard links nothing is written (exit 2) and a file that appeared under the output name is neither replaced nor deleted",
        format!("left {} / other kept {kept}", dst.exists()),
    );
}

/// ffmpeg's AAC encoder stalls for good on some input (6 s of digital silence, then sound, at 192 kbps): normalize must not hang
pub fn encoder_stall(t: &mut T) {
    let src = t.s("lead_silence.m4a");
    let _ = ff(&[
        "-f", "lavfi", "-i", "anullsrc=r=48000:cl=mono:d=6", "-f", "lavfi", "-i", "anoisesrc=d=14:c=pink:a=0.1:seed=5:r=48000", "-filter_complex", "[0][1]concat=n=2:v=0:a=1", "-c:a", "aac",
        "-b:a", "128k", &src,
    ]);
    let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    // the first render is given 0.05 s, so it always stalls, whatever the ffmpeg version; the simpler coder then gets the usual limit (about 9 s here instead of 60)
    let ctx = Ctx { stall_per_sec: 0.2, stall_base: 6.0, ffmpeg_log: Some(seen.clone()), first_try_limit: Some(0.05) };
    let t0 = Instant::now();
    let out_path = t.s("lead_silence_out.m4a");
    let (rc, out, err) = t.cli_with(&["normalize", &src, "-o", &out_path, "--target", "-24"], &ctx);
    let cmds = seen.lock().unwrap().clone();
    let renders: Vec<&Vec<String>> = cmds.iter().filter(|c| c.iter().any(|a| a == "-movflags")).collect();
    let fast_ok = renders.len() >= 2
        && !renders[0].iter().any(|a| a == "-aac_coder")
        && renders[1].iter().position(|a| a == "-aac_coder").is_some_and(|i| renders[1].get(i + 1).map(|s| s.as_str()) == Some("fast"));
    t.record(
        fast_ok,
        "normalize: the first render has no -aac_coder option and the second one is given -aac_coder fast (the arguments ffmpeg really got)",
        format!("{} renders", renders.len()),
    );
    let ds = probe(&src).ok().and_then(|p| p.audio).and_then(|a| data_seconds(&src, &a));
    t.record(ds.is_some_and(|d| (d - 20.0).abs() < 0.5), "data_seconds: the span of the data in the file (about 20 s here)", format!("got {ds:?}"));
    t.record(
        out.contains("-aac_coder fast"),
        "normalize: the stalled first try is stopped and the second try (-aac_coder fast) is really made (it says so)",
        out.chars().rev().take(200).collect::<Vec<_>>().into_iter().rev().collect::<String>(),
    );
    t.record(
        (rc == 0 || rc == 1 || rc == 2) && t0.elapsed().as_secs() < 120,
        "normalize: audio that starts with digital silence does not hang (the stall is stopped, the simpler AAC coder is tried); it ends in minutes at most",
        format!("exit {rc}, {} s {}", t0.elapsed().as_secs(), err.chars().take(120).collect::<String>()),
    );
    // written with the simpler coder; on an ffmpeg whose AAC encoder cannot reach the target under the peak limit the run ends with the
    // documented "could not reach" error (exit 2) and no file, which is also a correct end
    let written = (rc == 0 || rc == 1) && Path::new(&out_path).exists();
    let honest_stop = rc == 2 && err.contains("could not reach") && !Path::new(&out_path).exists();
    t.record(written || honest_stop, "normalize: ... and the file is written with the simpler coder", format!("exit {rc} {}", err.chars().take(120).collect::<String>()));
}
