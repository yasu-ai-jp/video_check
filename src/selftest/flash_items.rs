//! selftest items of the flash check: made-up frames, real mp4 files, a size change, and `check` on one file.

use super::{ff, p, T};
use crate::flash::{self, analyze::analyze_with, read::Frame, track::Tb, FlashResult, Source, DIFF};
use std::io::Write;
use std::process::Stdio;

pub const W: usize = 320;
pub const H: usize = 180;

type FrameFn = Box<dyn Fn(usize) -> Vec<u8>>;

fn full(v: [u8; 3]) -> Vec<u8> {
    (0..W * H).flat_map(|_| v).collect()
}

fn f_steady() -> FrameFn {
    Box::new(|_| full([100; 3]))
}

fn f_strobe(per: usize) -> FrameFn {
    Box::new(move |k| if (k / per) & 1 == 0 { full([255; 3]) } else { full([0; 3]) })
}

fn f_corner() -> FrameFn {
    Box::new(|k| {
        let mut a = full([0; 3]);
        if (k / 3) % 2 == 0 {
            for y in 0..40 {
                for x in 0..40 {
                    a[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&[255; 3]);
                }
            }
        }
        a
    })
}

fn f_red() -> FrameFn {
    Box::new(|k| if (k / 3) % 2 == 0 { full([255, 0, 0]) } else { full([128; 3]) })
}

fn f_band() -> FrameFn {
    Box::new(|k| {
        let mut a = full([0; 3]);
        if (k / 3) % 2 == 0 {
            for y in 0..H {
                for x in 0..W / 2 {
                    a[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&[255; 3]);
                }
            }
        }
        a
    })
}

/// a different random picture for every frame (xorshift, seeded by the frame number)
fn f_noise() -> FrameFn {
    Box::new(|k| {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15 ^ ((k as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9));
        (0..W * H * 3)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    })
}

fn source_of(f: FrameFn, n: usize, fps: i128) -> Source {
    let frames = (0..n).map(move |k| {
        Ok(Frame { ticks: k as i128, dur_ticks: Some(1), tb: Tb { num: 1, den: fps }, data: f(k) })
    });
    Source { fps: fps as f64, duration: None, w: W, h: H, frames: Box::new(frames) }
}

fn analyze_fake(f: FrameFn, n: usize, fps: i128, standard: &str, diff: f64) -> FlashResult {
    analyze_with("synthetic", standard, Some(source_of(f, n, fps)), diff).expect("synthetic frames")
}

fn spans_text(r: &FlashResult) -> String {
    format!("verdict {} spans {:?}", r.verdict, r.spans.iter().map(|s| (&s.level, &s.kind)).collect::<Vec<_>>())
}

pub fn flash_frames(t: &mut T) {
    type Case = (&'static str, FrameFn, usize, i128, Option<&'static str>, Option<&'static str>);
    let cases: Vec<Case> = vec![
        ("steady grey", f_steady(), 60, 30, Some("green"), None),
        ("whole screen white/black, 5 flashes a second", f_strobe(3), 60, 30, Some("red"), Some("general")),
        ("whole screen at 60 fps, 5 flashes a second", f_strobe(6), 120, 60, Some("red"), Some("general")),
        ("1 flash a second (below the limit)", f_strobe(15), 90, 30, Some("green"), None),
        ("left half of the screen, 5 flashes a second", f_band(), 60, 30, Some("red"), Some("general")),
        ("saturated red against grey, 5 flashes a second (equal luminance, colour only)", f_red(), 60, 30, Some("red"), Some("red")),
        ("small 40x40 corner, 5 flashes a second (about 4 % of the screen)", f_corner(), 60, 30, None, None),
        ("random noise redrawn every frame (a pattern swap, not a flash)", f_noise(), 60, 30, Some("green"), None),
    ];
    for (name, f, n, fps, want, kind) in cases {
        let r = analyze_fake(f, n, fps, "both", DIFF);
        if name.starts_with("small") {
            t.record(r.verdict_standard != "red", &format!("flash: {name} -> never red"), spans_text(&r));
            continue;
        }
        let want = want.unwrap_or("");
        let ok = r.verdict == want && kind.is_none_or(|k| r.spans.iter().any(|s| s.kind == k && s.level == "red"));
        t.record(ok, &format!("flash: {name} -> {want}"), spans_text(&r));
    }
    let r = analyze_fake(f_strobe(3), 60, 30, "itu", DIFF);
    let names: Vec<&str> = r.spans.first().map(|s| s.windows.iter().map(|w| w.0.as_str()).collect()).unwrap_or_default();
    t.record(r.verdict == "red" && names == ["ITU screen"], "flash: --standard itu uses the whole-screen window only", format!("{:?}", r.spans.first()));
    // the test can fail: with a deliberately broken threshold the strobe is let through
    let broken = analyze_fake(f_strobe(3), 60, 30, "both", 5.0).verdict;
    t.record(
        broken == "green",
        "flash: with the difference threshold broken on purpose the strobe is missed (so the red above is a real result)",
        format!("verdict {broken}"),
    );
}

/// write frames to an mp4 through ffmpeg's stdin
pub fn write_mp4(path: &std::path::Path, f: &dyn Fn(usize) -> Vec<u8>, n: usize, fps: u32) -> Result<(), String> {
    let enc = super::ff_run(&["-hide_banner"], &["-encoders"]).map(|o| String::from_utf8_lossy(&o.stdout).contains("libx264")).unwrap_or(false);
    let enc: Vec<&str> = if enc { vec!["-c:v", "libx264", "-preset", "ultrafast", "-crf", "18"] } else { vec!["-c:v", "mpeg4", "-q:v", "2"] };
    let mut cmd = crate::proc::ffmpeg_command("ffmpeg").map_err(|e| e.to_string())?;
    cmd.args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{W}x{H}"), "-r", &fps.to_string(), "-i", "-"])
        .args(&enc)
        .args(["-pix_fmt", "yuv420p"])
        .arg(path)
        .stdin(Stdio::piped());
    let mut c = crate::proc::spawn_registered(&mut cmd).map_err(|e| e.to_string())?;
    {
        let mut si = c.stdin.take().ok_or("no stdin")?;
        for k in 0..n {
            si.write_all(&f(k)).map_err(|e| e.to_string())?;
        }
    }
    let st = c.wait().map_err(|e| e.to_string());
    crate::proc::unregister_pid(c.id());
    if st?.success() {
        Ok(())
    } else {
        Err("could not make the test video".into())
    }
}

/// the picture size changes in the middle (two clips joined without re-encoding): the positions flash would print are not the video's own -> exit 2
pub fn size_change(t: &mut T) {
    let (a, b, ts) = (t.s("sz_a.mp4"), t.s("sz_b.mp4"), t.s("sz_change.ts"));
    let lst = t.s("sz_list.txt");
    let _ = ff(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=2", "-c:v", "libx264", "-pix_fmt", "yuv420p", &a]);
    let _ = ff(&["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=10:duration=2", "-c:v", "libx264", "-pix_fmt", "yuv420p", &b]);
    let _ = std::fs::write(&lst, format!("file '{a}'\nfile '{b}'\n"));
    let _ = ff(&["-f", "concat", "-safe", "0", "-i", &lst, "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "mpegts", &ts]);
    let rcm = t.cli(&["motion", &ts]).0;
    t.record(rcm == 2, "motion: a video whose picture size changes in the middle exits 2 (a pair across the change is lost)", format!("exit {rcm}"));
    // a cut made with -c copy whose stream header says 320x180 but whose frames are 160x90: the frames' own size is what is read
    let (big_then_small, lst2, both) = (t.s("sz_hdr.mp4"), t.s("sz_list2.txt"), t.s("sz_both.ts"));
    let _ = std::fs::write(&lst2, format!("file '{b}'\nfile '{a}'\n"));
    let _ = ff(&["-f", "concat", "-safe", "0", "-i", &lst2, "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "mpegts", &both]);
    let _ = ff(&["-ss", "2.0", "-i", &both, "-c", "copy", "-f", "mp4", &big_then_small]);
    let pr = crate::media::probe(&big_then_small).ok().and_then(|x| x.video);
    let fs = pr.as_ref().and_then(|v| crate::media::first_frame_size(&big_then_small, v));
    t.record(
        fs == Some((160, 90)),
        "first_frame_size: the size of the first decoded frame (160x90) is read, not the stream header's",
        format!("got {fs:?} header {:?}", pr.as_ref().and_then(|v| v.width)),
    );
    // a title that merely reads like ffmpeg's size-change message is not a size change (ffmpeg's own line starts at the line start; metadata is printed indented)
    let titled = t.s("sz_title.mp4");
    let _ = ff(&["-i", &a, "-c", "copy", "-metadata", "title=Reconfiguring filter graph because video parameters changed", &titled]);
    let (rct, _, errt) = t.cli(&["motion", &titled]);
    t.record(
        rct == 0,
        "motion: a fixed-size video whose TITLE reads like ffmpeg's size-change message is still measured (exit 0)",
        format!("exit {rct} {}", &errt[..errt.len().min(120)]),
    );
    let (rc, _, err) = t.cli(&["flash", &ts]);
    t.record(rc == 2 && err.contains("size changes"), "flash: a video whose picture size changes in the middle exits 2 and says so", format!("exit {rc} {}", &err[..err.len().min(150)]));
}

pub fn flash_mp4(t: &mut T) {
    let (strobe, steady, slow) = (t.path("strobe.mp4"), t.path("steady.mp4"), t.path("slow.mp4"));
    let _ = write_mp4(&strobe, &*f_strobe(3), 60, 30);
    let _ = write_mp4(&steady, &*f_steady(), 60, 30);
    let _ = write_mp4(&slow, &*f_strobe(15), 90, 30);
    let (rc1, out1, _) = t.cli(&["flash", &p(&strobe)]);
    let (rc2, out2, _) = t.cli(&["flash", &p(&steady)]);
    let (rc3, _, _) = t.cli(&["flash", &p(&slow)]);
    t.record(rc1 == 1 && out1.contains("overall: red"), "flash: a real mp4 with 5 flashes a second exits 1 (red)", format!("exit {rc1}"));
    t.record(rc2 == 0 && out2.contains("overall: green"), "flash: a real steady mp4 exits 0 (green)", format!("exit {rc2}"));
    t.record(rc3 == 0, "flash: a real mp4 with 1 flash a second exits 0", format!("exit {rc3}"));
    // two video tracks: the first is a still picture, the second (flagged default) strobes. The default one is what a player shows, so that is the one checked
    let (two, two_first) = (t.path("two_tracks.mp4"), t.path("two_tracks_first.mp4"));
    for (out_f, dflt) in [(&two, true), (&two_first, false)] {
        let _ = ff(&[
            "-i",
            &p(&steady),
            "-i",
            &p(&strobe),
            "-map",
            "0:v",
            "-map",
            "1:v",
            "-c",
            "copy",
            "-disposition:v:0",
            if dflt { "0" } else { "default" },
            "-disposition:v:1",
            if dflt { "default" } else { "0" },
            &p(out_f),
        ]);
    }
    let (rc_t1, _, _) = t.cli(&["flash", &p(&two)]);
    let (rc_t2, _, _) = t.cli(&["flash", &p(&two_first)]);
    t.record(
        rc_t1 == 1 && rc_t2 == 0,
        "flash: with two video tracks the one flagged default is checked (strobe default -> 1, steady default -> 0)",
        format!("exit {rc_t1}, {rc_t2}"),
    );
    let rot = t.path("rotated.mp4");
    if ff(&["-display_rotation", "90", "-i", &p(&strobe), "-c", "copy", &p(&rot)]).is_ok() {
        let (rc_r, _, _) = t.cli(&["flash", &p(&rot)]);
        // a picture that is white only in the top-left 100x50: the frames must come out in the stored orientation, un-scrambled
        let (corner, cr) = (t.path("corner.mp4"), t.path("corner_rot.mp4"));
        let top_left: FrameFn = Box::new(|_| {
            let mut a = full([0; 3]);
            for y in 0..50 {
                for x in 0..100 {
                    a[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&[255; 3]);
                }
            }
            a
        });
        let _ = write_mp4(&corner, &*top_left, 5, 30);
        let _ = ff(&["-display_rotation", "90", "-i", &p(&corner), "-c", "copy", &p(&cr)]);
        let mut placed = false;
        let mut shape = (0, 0);
        if let Ok(src) = flash::read_video(&p(&cr)) {
            shape = (src.h, src.w);
            let mut it = src.frames;
            if let Some(Ok(fr)) = it.next() {
                let mean = |y0: usize, y1: usize, x0: usize, x1: usize| -> f64 {
                    let (mut s, mut n) = (0.0, 0.0);
                    for y in y0..y1 {
                        for x in x0..x1 {
                            for c in 0..3 {
                                s += fr.data[(y * src.w + x) * 3 + c] as f64;
                                n += 1.0;
                            }
                        }
                    }
                    s / n
                };
                placed = shape == (H, W) && mean(0, 50, 0, 100) > 200.0 && mean(60, H, 0, W) < 30.0 && mean(0, H, 120, W) < 30.0;
            }
        }
        t.record(
            rc_r == 1 && placed,
            "flash: an mp4 with a rotation flag (90 degrees) is read in its stored orientation: red, and the picture is not scrambled",
            format!("exit {rc_r}, shape {shape:?}"),
        );
    } else {
        t.skip("flash: an mp4 with a rotation flag", "this ffmpeg cannot write one");
    }
    let (rc4, _, _) = t.cli(&["flash", &t.s("missing.mp4")]);
    t.record(rc4 == 2, "flash: a missing file exits 2", format!("exit {rc4}"));
    let junk = t.path("junk.mp4");
    let _ = std::fs::write(&junk, b"not a video");
    let (rc5, _, _) = t.cli(&["flash", &p(&junk)]);
    t.record(rc5 == 2, "flash: a file that is not a video exits 2", format!("exit {rc5}"));
}

pub fn check_all(t: &mut T) {
    let (strobe, steady) = (t.path("strobe.mp4"), t.path("steady.mp4"));
    // starts with '-' and (on Unix) has a colon: must be read as a plain file name. Windows does not allow ':' in a name: there only the '-' is tried
    let odd = t.path(if cfg!(windows) { "-odd name.mp4" } else { "-odd:name.mp4" });
    let _ = std::fs::copy(&steady, &odd);
    let codes: Vec<i32> = ["flash", "motion"].iter().map(|c| t.cli(&[c, &p(&odd)]).0).collect();
    t.record(codes == [0, 0], "flash / motion: a file name that starts with '-' (and on Unix contains ':') is read as a plain file", format!("exit {codes:?}"));
    let (rc, out, _) = t.cli(&["check", &p(&strobe)]);
    t.record(rc == 1 && out.contains("flash: red"), "check: all three checks run on one file and a flashing video makes the exit 1", format!("exit {rc}"));
    let (rc2, out2, _) = t.cli(&["check", "--json", &p(&steady)]);
    t.record(
        rc2 == 2 && out2.contains("\"verdicts\"") && out2.contains("could not check"),
        "check: --json on a steady video with no audio: loudness is 'could not check' (exit 2), flash and motion pass",
        format!("exit {rc2}"),
    );
}
