//! video_check: three finishing checks for a rendered video (mp4): loudness (-14 LUFS), flashing light, standing-still share.
//! It calls `ffmpeg` and `ffprobe` as separate programs. The command line is in `cli`; the checks are the other modules.

#![allow(clippy::doc_lazy_continuation)]

pub mod args;
pub mod cli;
pub mod flash;
pub mod folder_safety;
pub mod loudness;
pub mod media;
pub mod motion;
pub mod normalize;
pub mod proc;
pub mod pyfmt;
pub mod sddl;
pub mod selftest;
#[cfg(windows)]
mod win_acl;
