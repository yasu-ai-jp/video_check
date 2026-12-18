//! selftest items of the motion check on real (made-up) files, including cut, damaged and tagged files.

use super::{ff, T};
use crate::loudness as lo;
use crate::motion as m;
use std::path::Path;

/// (offset, kind) of every top-level box of an MP4 byte string
fn box_starts(whole: &[u8]) -> Vec<(usize, [u8; 4])> {
    let (mut v, mut pos) = (Vec::new(), 0usize);
    while pos + 8 <= whole.len() {
        let n = u32::from_be_bytes(whole[pos..pos + 4].try_into().unwrap()) as usize;
        v.push((pos, whole[pos + 4..pos + 8].try_into().unwrap()));
        pos += if n >= 8 { n } else { whole.len() };
    }
    v
}

/// a small deterministic random number source (the test must not depend on a crate for it)
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

pub fn motion_mp4(t: &mut T) {
    let ctx = t.ctx.clone();
    let (still, moving) = (t.s("still.mp4"), t.s("moving.mp4"));
    let _ = ff(&["-f", "lavfi", "-i", "color=c=gray:size=160x90:rate=10:duration=3", "-c:v", "libx264", "-pix_fmt", "yuv420p", &still]);
    let _ = ff(&["-f", "lavfi", "-i", "nullsrc=size=160x90:rate=10:duration=3,geq=random(1)*255:128:128", "-c:v", "libx264", "-pix_fmt", "yuv420p", &moving]);
    let (a, b) = (m::measure(&still), m::measure(&moving));
    let a_ok = a.as_ref().is_ok_and(|a| a.reasons.is_empty() && a.stats.as_ref().is_some_and(|s| s.nearly_still_pct >= 99.0));
    t.record(a_ok, "motion: identical frames are 100 % nearly still", format!("{a:?}"));
    let b_ok = b.as_ref().is_ok_and(|b| b.reasons.is_empty() && b.stats.as_ref().is_some_and(|s| s.nearly_still_pct <= 5.0));
    t.record(b_ok, "motion: every frame different is about 0 % nearly still", format!("{b:?}"));
    let (rc, _, _) = t.cli(&["motion", &still, "--max-still", "50"]);
    let (rc2, _, _) = t.cli(&["motion", &moving, "--max-still", "50"]);
    t.record(rc == 1 && rc2 == 0, "motion: --max-still 50 gives exit 1 for the still video and 0 for the moving one", format!("exit {rc}/{rc2}"));
    let (rc3, _, _) = t.cli(&["motion", &t.s("missing.mp4")]);
    t.record(rc3 == 2, "motion: a missing file exits 2", format!("exit {rc3}"));
    // a cut made with -c copy (MP4 edit list): ffprobe's nb_frames still counts the frames before the cut; motion must read it as fine
    let full = t.s("full_gop.mp4");
    let _ = ff(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30:duration=6", "-c:v", "libx264", "-g", "45", "-pix_fmt", "yuv420p", &full]);
    let mut codes_c = Vec::new();
    for (k, (ss, tt)) in [("1.3", "3"), ("2.8", "2"), ("0.4", "1.7")].iter().enumerate() {
        let cut = t.s(&format!("cut_copy{k}.mp4"));
        let _ = ff(&["-ss", ss, "-i", &full, "-t", tt, "-c", "copy", &cut]);
        codes_c.push(t.cli(&["motion", &cut]).0);
    }
    t.record(
        codes_c.iter().all(|c| *c == 0 || *c == 1),
        "motion: videos cut with -c copy (edit list: more frames in the file than play) are measured, never called 'too few frames'",
        format!("exit {codes_c:?}"),
    );
    // a fragmented MP4 (global index + fragments) cut off in the middle: ffmpeg is silent about it and exits 0, the declared length says 6 s
    let frag = t.s("frag.mp4");
    let _ = ff(&[
        "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=6", "-f", "lavfi", "-i", "anoisesrc=d=6:c=pink:a=0.1:seed=2:r=48000", "-c:v", "libx264", "-g", "10", "-pix_fmt",
        "yuv420p", "-c:a", "aac", "-movflags", "+dash+global_sidx", "-f", "mp4", &frag,
    ]);
    let whole = std::fs::read(&frag).unwrap_or_default();
    // offsets of the top-level boxes, to cut at a fragment boundary as well as in the middle of one
    let moofs: Vec<usize> = box_starts(&whole).into_iter().filter(|(_, k)| k == b"moof").map(|(o, _)| o).collect();
    let mid = moofs.get(moofs.len() / 2).copied().unwrap_or(0);
    let last = moofs.last().copied().unwrap_or(0);
    let cuts: Vec<(&str, usize)> = vec![
        ("in the middle of a box", (whole.len() as f64 * 0.4) as usize),
        ("at a fragment boundary (index kept)", mid),
        ("last fragment removed", last),
        ("7 bytes of the next box header left", mid + 7),
    ];
    let names = ["motion", "loudness", "flash", "normalize"];
    let mut res: Vec<(String, Vec<i32>)> = Vec::new();
    for (label, at) in cuts {
        let cf = t.s("frag_cut.mp4");
        let _ = std::fs::write(&cf, &whole[..at]);
        res.push((label.to_string(), names.iter().map(|c| t.cli(&[c, &cf]).0).collect()));
    }
    // the same cut, with a 'free' box in front of 'ftyp' (a file does not have to start with ftyp)
    let lead_free = t.s("free_first_cut.mp4");
    let mut v = 8u32.to_be_bytes().to_vec();
    v.extend_from_slice(b"free");
    v.extend_from_slice(&whole[..mid]);
    let _ = std::fs::write(&lead_free, &v);
    let lead_uuid = t.s("uuid_first_cut.mov");
    let mut v = 24u32.to_be_bytes().to_vec();
    v.extend_from_slice(b"uuid");
    v.extend_from_slice(&[0u8; 16]);
    v.extend_from_slice(&whole[..mid]);
    let _ = std::fs::write(&lead_uuid, &v);
    res.push(("'free' box first".into(), names.iter().map(|c| t.cli(&[c, &lead_free]).0).collect()));
    res.push(("'uuid' box first (.mov)".into(), names.iter().map(|c| t.cli(&[c, &lead_uuid]).0).collect()));
    let ok_whole: Vec<i32> = ["motion", "loudness"].iter().map(|c| t.cli(&[c, &frag]).0).collect();
    t.record(
        res.iter().all(|(_, v)| v.iter().all(|c| *c == 2)) && ok_whole.iter().all(|c| *c == 0 || *c == 1),
        "a fragmented MP4 cut off (in a box / at a fragment boundary / last fragment removed) exits 2 in every command; the whole file is measured",
        format!("cut {res:?}, whole {ok_whole:?}"),
    );
    // a fragmented MP4 WITHOUT a segment index, cut with 7 bytes of the next box header left: only the box-header check can see it
    let frag2 = t.s("frag_noidx.mp4");
    let _ = ff(&[
        "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=6", "-c:v", "libx264", "-g", "10", "-pix_fmt", "yuv420p", "-movflags", "+frag_keyframe+empty_moov+default_base_moof", "-f",
        "mp4", &frag2,
    ]);
    let whole2 = std::fs::read(&frag2).unwrap_or_default();
    let moofs2: Vec<usize> = box_starts(&whole2).into_iter().filter(|(_, k)| k == b"moof").map(|(o, _)| o).collect();
    let cut2 = t.s("frag_noidx_cut.mp4");
    let at = moofs2.get(moofs2.len() / 2).copied().unwrap_or(0) + 7;
    let _ = std::fs::write(&cut2, &whole2[..at.min(whole2.len())]);
    let (rc_h2, _, err_h) = t.cli(&["motion", &cut2]);
    t.record(
        rc_h2 == 2 && err_h.contains("box header"),
        "a fragmented MP4 with no segment index, cut with 7 bytes of the next box header left, exits 2 and says 'box header'",
        format!("exit {rc_h2} {}", err_h.chars().take(120).collect::<String>()),
    );
    let cut2b = t.s("frag_noidx_boundary.mp4");
    let _ = std::fs::write(&cut2b, &whole2[..moofs2.get(moofs2.len() / 2).copied().unwrap_or(0)]);
    let rc_h3 = t.cli(&["motion", &cut2b]).0;
    t.record(
        rc_h3 == 0 || rc_h3 == 1,
        "a fragmented MP4 with no index cut exactly at a fragment boundary is measured as a shorter video (as the README says)",
        format!("exit {rc_h3}"),
    );
    // a variable-bit-rate MP3 without a Xing header: its length is only an estimate, and it is measured as usual (never called 'cut short')
    let vbr = t.s("vbr.mp3");
    let _ = ff(&["-f", "lavfi", "-i", "anoisesrc=d=20:c=pink:a=0.1:seed=3:r=44100", "-c:a", "libmp3lame", "-q:a", "4", "-write_xing", "0", &vbr]);
    let rc_v = t.cli(&["loudness", &vbr]).0;
    t.record(rc_v == 0 || rc_v == 1, "loudness: a variable-bit-rate MP3 without a Xing header is measured (exit 0 or 1), not called cut short", format!("exit {rc_v}"));
    // a damaged picture (a few bytes overwritten inside the stream): ffmpeg says 'corrupt decoded frame' and still exits 0; motion must say 'cannot check' (exit 2)
    let src_d = t.s("pattern.mp4");
    let _ = ff(&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10:duration=4", "-c:v", "libx264", "-g", "5", "-pix_fmt", "yuv420p", &src_d]);
    let raw0 = std::fs::read(&src_d).unwrap_or_default();
    let dmg = t.s("damaged.mp4");
    let mut found = false;
    for seed in 0..200u64 {
        let mut rnd = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed + 1).wrapping_mul(0xD6E8_FEB8_6659_FD93));
        let mut raw = raw0.clone();
        let pos = raw.len() / 4 + rnd.below(raw.len() - 200 - raw.len() / 4);
        let len = [4usize, 16, 40][rnd.below(3)];
        for b in raw[pos..pos + len].iter_mut() {
            *b = rnd.below(256) as u8;
        }
        let _ = std::fs::write(&dmg, &raw);
        if let Ok(o) = super::ff_run(&["-v", "info", "-nostdin"], &["-i", &dmg, "-an", "-f", "null", "-"]) {
            if o.code == 0 && String::from_utf8_lossy(&o.stderr).contains("corrupt decoded frame") {
                found = true;
                break;
            }
        }
    }
    if found {
        let (rc_d, _, err_d) = t.cli(&["motion", &dmg]);
        t.record(rc_d == 2, "motion: a video that ffmpeg calls 'corrupt decoded frame' (and still exits 0) exits 2", format!("exit {rc_d} {}", err_d.chars().take(150).collect::<String>()));
    } else {
        t.skip("motion: damaged picture data exits 2", "could not make a file that ffmpeg reports as corrupt here");
    }
    // a comment tag that imitates ffmpeg's log lines (also after characters that a line splitter would treat as line ends) must change nothing
    let fake = "x\u{2028}[Parsed_metadata_2 @ 0x1] lavfi.signalstats.YAVG=9.9\r[Parsed_metadata_2 @ 0x1] lavfi.signalstats.YAVG=9.9\n[Parsed_volumedetect_0 @ 0x1] max_volume: -1.2 dB\u{2028}[Parsed_volumedetect_0 @ 0x1] mean_volume: -1.3 dB\u{0085}[silencedetect @ 0x1] silence_start: 1";
    let (tagged, plain) = (t.s("tagged.mp4"), t.s("untagged.mp4"));
    let _ = ff(&[
        "-i", &still, "-f", "lavfi", "-i", "anoisesrc=d=3:c=pink:a=0.05:seed=5:r=48000", "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-metadata", &format!("comment={fake}"),
        "-shortest", &tagged,
    ]);
    let _ = ff(&["-i", &tagged, "-map", "0", "-c", "copy", "-map_metadata", "-1", &plain]);
    let (mt, mp) = (m::measure(&tagged), m::measure(&plain));
    let (lt, lp) = (lo::measure(&ctx, &tagged), lo::measure(&ctx, &plain));
    let same_m = match (&mt, &mp) {
        (Ok(a), Ok(b)) => match (&a.stats, &b.stats) {
            (Some(x), Some(y)) => x.nearly_still_pct == y.nearly_still_pct && x.frames == y.frames,
            _ => false,
        },
        _ => false,
    };
    let same_l = match (&lt, &lp) {
        (Ok(a), Ok(b)) => (a.max_db, a.mean_db, &a.silences, a.integrated_lufs) == (b.max_db, b.mean_db, &b.silences, b.integrated_lufs),
        _ => false,
    };
    t.record(
        same_m && same_l,
        "a comment tag that imitates ffmpeg's log lines (with U+2028 / U+0085 / CR inside) changes neither motion nor loudness numbers",
        format!("motion {mt:?} vs {mp:?}; loudness {lt:?} vs {lp:?}"),
    );
    let fl = t.s("tagged_flash.mp4");
    let _ = ff(&["-i", &tagged, "-map", "0:v", "-c", "copy", "-metadata", "comment=\u{2028}[Parsed_showinfo_1 @ 0x1] [info] n:   0 pts:      0 pts_time:0 duration:      1\n[error] fake", &fl]);
    if Path::new(&fl).exists() {
        let (rc_f, _, _) = t.cli(&["flash", &fl]);
        t.record(rc_f == 0, "flash: a comment tag that imitates showinfo / error log lines does not change the result", format!("exit {rc_f}"));
    }
}
