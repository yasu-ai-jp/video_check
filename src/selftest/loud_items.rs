//! selftest items of loudness and normalize on real (made-up) files.

use super::{ff, T};
use crate::loudness as lo;
use crate::media::probe;
use std::path::Path;

/// sine 2 s + silence 1 s + sine 2 s + silence 1.2 s (to the end), halved amplitude, with video; PCM so AAC padding cannot shift the times
fn make_tone_video(t: &T) -> String {
    let out = t.s("tone.mov");
    let fc = "[1]atrim=0:2[s1];[2]atrim=0:1[z1];[1]atrim=2:4,asetpts=PTS-STARTPTS[s2];[2]atrim=1:2.2,asetpts=PTS-STARTPTS[z2];[s1][z1][s2][z2]concat=n=4:v=0:a=1,volume=0.5[o]";
    let _ = ff(&[
        "-f", "lavfi", "-i", "color=c=gray:size=160x90:rate=10:duration=6.2", "-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000:duration=4", "-f", "lavfi", "-i",
        "anullsrc=r=48000:cl=mono:d=2.2", "-filter_complex", fc, "-map", "0:v", "-map", "[o]", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", "-t", "6.2", &out,
    ]);
    out
}

/// bytes of the video packets, as ffmpeg's md5 muxer sees them
fn vmd5(f: &str) -> String {
    super::ff_run(&["-v", "error"], &["-i", f, "-map", "0:v", "-c", "copy", "-f", "md5", "-"]).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

pub fn loudness_ffmpeg(t: &mut T) {
    let ctx = t.ctx.clone();
    let tone = make_tone_video(t);
    let d = lo::measure(&ctx, &tone);
    match &d {
        Ok(d) => {
            let sil = &d.silences;
            let ok = sil.len() == 2
                && (sil[0][0] - 2.0).abs() < 0.05
                && (sil[0][1] - 3.0).abs() < 0.05
                && (sil[1][0] - 5.0).abs() < 0.05
                && (sil[1][1] - 6.2).abs() < 0.1;
            t.record(ok, "loudness: silences found at 2-3 s and 5-6.2 s (the last one has no end in the file)", format!("got {sil:?}"));
            // lavfi's sine has amplitude 1/8 (-18.06 dB); half of that is 20*log10(1/16) = -24.08 dB
            t.record(d.max_db.is_some_and(|m| (m + 24.08).abs() < 0.2), "loudness: max volume is -24.1 dB for the known test tone", format!("got {:?}", d.max_db));
            t.record(-30.0 < d.integrated_lufs && d.integrated_lufs < -5.0, "loudness: integrated loudness is a plausible LUFS number", format!("got {}", d.integrated_lufs));
            // the numbers must equal a plain loudnorm run on the same file (the asplit chain must not change them)
            let plain = lo::measure_simple(&ctx, &tone);
            let same = plain.as_ref().is_ok_and(|pl| d.integrated_lufs == pl.input_i() && d.true_peak_dbtp == pl.input_tp() && d.lra_lu == pl.input_lra());
            t.record(same, "loudness: the one-pass measurement equals a plain loudnorm analysis", format!("{}/{:?}", d.integrated_lufs, plain.map(|x| x.input_i())));
        }
        Err(e) => {
            for n in [
                "loudness: silences found at 2-3 s and 5-6.2 s (the last one has no end in the file)",
                "loudness: max volume is -24.1 dB for the known test tone",
                "loudness: integrated loudness is a plausible LUFS number",
                "loudness: the one-pass measurement equals a plain loudnorm analysis",
            ] {
                t.record(false, n, e.to_string());
            }
        }
    }
    // a signal over 0 dBFS: TP must be read as over (volumedetect in front of loudnorm would clip it)
    let (hot_w, hot_m) = (t.s("hot.wav"), t.s("hot.mp4"));
    let _ = ff(&["-f", "lavfi", "-i", "sine=frequency=997:sample_rate=48000:duration=3", "-af", "volume=24dB", "-c:a", "pcm_f32le", &hot_w]);
    let _ = ff(&["-i", &hot_w, "-c:a", "aac", "-b:a", "192k", &hot_m]);
    let mut bad = Vec::new();
    for f in [&hot_w, &hot_m] {
        match (lo::measure(&ctx, f), lo::measure_simple(&ctx, f)) {
            (Ok(d2), Ok(p2)) => {
                if p2.input_tp().partial_cmp(&3.0) != Some(std::cmp::Ordering::Greater) || d2.true_peak_dbtp != p2.input_tp() {
                    bad.push(format!("{f}: {} vs plain {}", d2.true_peak_dbtp, p2.input_tp()));
                }
            }
            _ => bad.push(format!("{f}: could not measure")),
        }
    }
    t.record(bad.is_empty(), "loudness: a +6 dBTP signal is read as over 0 dBFS (not clipped by the volume step)", bad.join("; "));
    // no audio -> cannot check (exit 2)
    let silent = t.s("novoice.mp4");
    let _ = ff(&["-f", "lavfi", "-i", "color=c=gray:size=160x90:rate=10:duration=1", "-c:v", "libx264", "-pix_fmt", "yuv420p", &silent]);
    let (rc, _, _) = t.cli(&["loudness", &silent]);
    let (rc2, _, _) = t.cli(&["loudness", &t.s("missing.mp4")]);
    t.record(rc == 2 && rc2 == 2, "loudness: a video with no audio, and a missing file, exit with 2 (not a silent pass)", format!("exit codes {rc}, {rc2}"));
    // a quiet mp4 is red; normalize brings it to -14 +-0.5; the video is copied; nothing is overwritten
    let (src, dst) = (t.s("quiet.mp4"), t.s("quiet_normalized.mp4"));
    let _ = ff(&[
        "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=5", "-f", "lavfi", "-i", "anoisesrc=d=5:c=pink:a=0.02:seed=3:r=48000", "-c:v", "libx264", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-shortest", &src,
    ]);
    let (rc_before, _, _) = t.cli(&["loudness", &src]);
    let (rc_n, _, err_n) = t.cli(&["normalize", &src]);
    let after = if Path::new(&dst).exists() { lo::measure(&ctx, &dst).ok() } else { None };
    let ok = rc_before == 1 && rc_n == 0 && after.as_ref().is_some_and(|a| (a.integrated_lufs + 14.0).abs() <= 0.5 && a.true_peak_dbtp <= -0.5);
    t.record(
        ok,
        "normalize: a quiet file (red) comes out at -14 +-0.5 LUFS with true peak within the limit",
        format!("exit {rc_before}/{rc_n}, after {:?} {}", after.map(|a| (a.integrated_lufs, a.true_peak_dbtp)), lo::tail_chars(&err_n, 200)),
    );
    let (pv, pa) = (probe(&src), probe(&dst));
    let same_v = match (&pv, &pa) {
        (Ok(a), Ok(b)) => match (&a.video, &b.video) {
            (Some(x), Some(y)) => x.codec_name == y.codec_name && x.width == y.width,
            _ => false,
        },
        _ => false,
    };
    t.record(same_v, "normalize: the video stream is copied (same codec and size)", "");
    let (rc_again, _, err_again) = t.cli(&["normalize", &src, "-o", &dst]);
    let (rc_same, _, _) = t.cli(&["normalize", &src, "-o", &src]);
    t.record(
        rc_again == 2 && rc_same == 2 && err_again.contains("not overwritten"),
        "normalize: an existing output, and the input itself, are never overwritten",
        format!("exit {rc_again}/{rc_same}"),
    );
    let left = super::temp_leftovers(&t.tmp);
    t.record(left.is_empty(), "normalize: no temporary files are left behind", format!("{left:?}"));
    let (rc_t, _, _) = t.cli(&["loudness", &src, "--target", "nan"]);
    let url_dir = t.path("https:").join("example.invalid");
    let _ = std::fs::create_dir_all(&url_dir); // a folder that would make a URL-looking name writable as a local path
    let tmp = t.tmp.clone();
    let (rc_u, _, _) = t.run_exe(&["normalize", &src, "-o", "https://example.invalid/x.mp4"], Some(&tmp));
    let made = url_dir.join("x.mp4").exists();
    t.record(
        rc_t == 2 && rc_u == 2 && !made,
        "loudness / normalize: --target nan, and an output written as a URL, are refused (exit 2, nothing written)",
        format!("exit {rc_t}/{rc_u}, file made: {made}"),
    );
    let bad: Vec<&str> = ["nan", "inf", "-inf", "101", "-1"].into_iter().filter(|v| t.cli(&["motion", &src, "--max-still", v]).0 != 2).collect();
    t.record(bad.is_empty(), "motion: --max-still nan / inf / -inf / 101 / -1 are refused (exit 2)", format!("accepted: {bad:?}"));
    // the video packets must be byte-identical after normalize (copied, not re-encoded)
    let (a, b) = (vmd5(&src), vmd5(&dst));
    t.record(Path::new(&dst).exists() && a == b && !a.is_empty(), "normalize: the video packets are byte-identical to the input's", "");
}
