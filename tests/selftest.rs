//! Every item of the built-in self test (`video_check --selftest`) as `cargo test` tests, one test per group of items.
//! Items that need ffmpeg run only when ffmpeg and ffprobe are on PATH.

use video_check::selftest::{have_ffmpeg, loud_edges, loud_items, motion_items, units, flash_items, Status, TempDir, T};

fn exe() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_video_check"))
}

fn finish(t: T) {
    let bad: Vec<String> = t.results.iter().filter(|r| r.status == Status::Ng).map(|r| format!("{}: {}", r.name, r.detail)).collect();
    assert!(bad.is_empty(), "failed items:\n{}", bad.join("\n"));
    assert!(!t.results.is_empty());
}

fn with_tmp(f: impl FnOnce(&mut T)) {
    if !have_ffmpeg() {
        eprintln!("ffmpeg / ffprobe not found: skipped");
        return;
    }
    let dir = TempDir::new("video_check_test_");
    let mut t = T::new(dir.0.clone(), exe());
    f(&mut t);
    finish(t);
}

fn no_ffmpeg(f: impl FnOnce(&mut T)) {
    let mut t = T::new(std::path::PathBuf::new(), exe());
    f(&mut t);
    finish(t);
}

#[test]
fn motion_parsing() {
    no_ffmpeg(units::motion_parsing);
}

#[test]
fn loudness_units() {
    no_ffmpeg(units::loudness_units);
}

#[test]
fn damage_lines() {
    no_ffmpeg(units::damage_lines);
}

#[test]
fn flash_on_made_up_frames() {
    no_ffmpeg(flash_items::flash_frames);
}

#[test]
fn loudness_and_normalize_on_real_files() {
    with_tmp(|t| {
        loud_items::loudness_ffmpeg(t);
        loud_edges::loudness_edges(t);
    });
}

#[test]
fn publish_without_hard_links() {
    with_tmp(loud_edges::publish_without_hard_links);
}

#[test]
fn encoder_stall() {
    with_tmp(loud_edges::encoder_stall);
}

#[test]
fn motion_on_real_files() {
    with_tmp(motion_items::motion_mp4);
}

#[test]
fn flash_on_real_files() {
    with_tmp(|t| {
        flash_items::size_change(t);
        flash_items::flash_mp4(t);
        flash_items::check_all(t);
    });
}
