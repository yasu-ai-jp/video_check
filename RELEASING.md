# Releasing video_check

A release is made by pushing a version tag. The workflow `.github/workflows/release.yml` does the rest.

1. Set the version in `Cargo.toml` (`version = "x.y.z"`) and run `cargo build --release` once so `Cargo.lock` is current.
2. Run the tests on your machine: `cargo test` (needs `ffmpeg` and `ffprobe` on `PATH`; the tests build their own test video and audio in a temporary folder with ffmpeg's libx264 encoder, which most builds have).
3. Commit `Cargo.toml` and `Cargo.lock`.
4. Tag and push: `git tag vx.y.z && git push origin main vx.y.z`.
5. The workflow runs `cargo test` (on an Ubuntu 24.04 runner with the ffmpeg that `apt` installs there; the runner image and the ffmpeg version change over time, and the version is printed in the log), builds four binaries, attaches them to a draft Release of that tag and only then publishes it:

   | File | Platform |
   |---|---|
   | `video_check-macos-arm64` | macOS, Apple silicon |
   | `video_check-macos-x86_64` | macOS, Intel |
   | `video_check-linux-x86_64` | Linux, x86_64 (static, musl) |
   | `video_check-windows-x86_64.exe` | Windows, x86_64 |

6. Open the Release page and check that the four files are there. Download the one for your platform, rename it to `video_check` (`video_check.exe` on Windows), make it executable (`chmod +x` on macOS and Linux) and run it by its path from the folder you downloaded it to, so that an older `video_check` on your PATH is not the one that runs: `./video_check --selftest` (macOS and Linux) or `.\video_check.exe --selftest` (PowerShell). Read the last line: `failed` must be 0, and `skipped` should be 0 too (a skipped item did not run; exit code 0 does not tell; every SKIP line gives its reason, read it: a build of ffmpeg without one encoder skips the items that need it). On Windows the only skip allowed is the one item named `normalize: SIGTERM / SIGINT` (it sends POSIX signals).

If a job fails before the Release is published, fix the cause, delete the tag (`git push origin :refs/tags/vx.y.z` and `git tag -d vx.y.z`) and tag again; a draft Release is reused and its files are replaced (`--clobber`). A Release that is already published is never changed by the workflow (it stops with an error): release the fix under a new version (for example `v0.1.0` → `v0.1.1`).
