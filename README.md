# video-check: finishing checks for a rendered video

[日本語](README.ja.md)

A command-line tool (and an Agent Skill for Claude Code). Run it on a rendered mp4 before you publish.

**Written in Rust, no runtime to install (one binary), fast** (the flash check used about half the CPU time of the earlier Python + numpy version in my measurement; see [Speed](#speed)). It calls `ffmpeg` and `ffprobe`, which must be on your PATH; nothing else is needed.

| Platform | File on the [Releases page](https://github.com/yasu-ai-jp/video_check/releases/latest) |
|---|---|
| macOS (Apple silicon) | `video_check-macos-arm64` |
| macOS (Intel) | `video_check-macos-x86_64` |
| Linux (x86_64, static) | `video_check-linux-x86_64` |
| Windows (x86_64) | `video_check-windows-x86_64.exe` |

```bash
# macOS / Linux: installs into ~/.local/bin (a failed download leaves an existing copy alone).
# This is the Apple-silicon file; for the others replace video_check-macos-arm64 with the file name from the table.
t=; d=~/.local/bin; mkdir -p "$d" && [ ! -d "$d/video_check" ] && t=$(mktemp "$d/.video_check.XXXXXX") && curl -fsSL https://github.com/yasu-ai-jp/video_check/releases/latest/download/video_check-macos-arm64 -o "$t" && chmod 755 "$t" && mv -f "$t" "$d/video_check" || { [ -n "$t" ] && rm -f "$t"; false; }
```
```powershell
# Windows (PowerShell): installs into %LOCALAPPDATA%\video_check
$d="$env:LOCALAPPDATA\video_check"; New-Item -ItemType Directory -Force $d -ErrorAction Stop | Out-Null; $t=Join-Path $d ("video_check." + [guid]::NewGuid() + ".tmp"); try { Invoke-WebRequest https://github.com/yasu-ai-jp/video_check/releases/latest/download/video_check-windows-x86_64.exe -UseBasicParsing -OutFile $t -ErrorAction Stop; if (Test-Path -LiteralPath (Join-Path $d "video_check.exe") -PathType Container) { throw "video_check.exe is a folder" }; Move-Item -LiteralPath $t -Destination (Join-Path $d "video_check.exe") -Force -ErrorAction Stop } finally { Remove-Item -LiteralPath $t -ErrorAction SilentlyContinue }
```
Put that folder on your PATH, or run the program by its full path (`~/.local/bin/video_check --selftest`; in PowerShell `& "$env:LOCALAPPDATA\video_check\video_check.exe" --selftest`). The self test needs ffmpeg.

It checks three things:

1. **Loudness**: integrated loudness (LUFS), true peak, loudness range and silences; and a `normalize` command that writes a copy at -14 LUFS.
2. **Flashing light**: a flash check based on ITU-R BT.1702 and WCAG 2.3.1 (the guidelines for photosensitive seizures).
3. **Standing still**: the share of frames that barely change from the previous frame.

## Why
When an AI assistant renders videos for you, the last mile is easy to skip: nobody listens to the whole file at a measured level, and nobody counts flashes. This tool turns those three checks into one command with a clear exit code, and a `SKILL.md` that tells Claude Code when to run it and how to report the result.

- One Rust binary and ffmpeg. The tool opens no network connection of its own and needs no account (a file you name on a network share is opened by your operating system, which then uses the network). It reads your video and writes nothing, except `normalize`, which writes a new file (it never overwrites an existing file), and `--selftest`, which makes and removes its test files in the system's temporary folder (on Windows directly under `%LOCALAPPDATA%`, on the drive that `normalize` works on). `FFREPORT` is not passed on to ffmpeg, so ffmpeg writes no log file of its own.
- The numbers behind the thresholds, and the places where the count is only an approximation, are written at the top of `src/flash/mod.rs` and `src/loudness.rs`.

## Requirements
- `ffmpeg` and `ffprobe` on your PATH (tested with ffmpeg 9.1; the release workflow runs the tests on the ffmpeg that `apt` installs on its Ubuntu 24.04 runner, 6.1.x when this was written, and prints the version in its log. ffmpeg versions older than 6.1 are not tested)
- Nothing else at run time. To build from source: Rust (edition 2021; a recent stable toolchain)

## Install
1. **Download a finished binary** from the [Releases page](https://github.com/yasu-ai-jp/video_check/releases/latest) (the table above), rename it to `video_check` (`video_check.exe` on Windows), and put it in a folder on your PATH. Make the folder first if it does not exist: `mkdir -p ~/.local/bin` (macOS / Linux; then `chmod +x` the file) or `New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\video_check"` (PowerShell).
2. Or build it yourself:
```bash
cargo install --git https://github.com/yasu-ai-jp/video_check     # puts `video_check` in ~/.cargo/bin
# or
git clone https://github.com/yasu-ai-jp/video_check && cd video_check && cargo build --release   # the binary is target/release/video_check
# to put it on your PATH (macOS / Linux): make the folder, then copy
mkdir -p ~/.local/bin && cp target/release/video_check ~/.local/bin/
```
(PowerShell: `New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\video_check"`, then copy `target\release\video_check.exe` into it.)

## Quick start
```bash
# as a Claude Code skill: copy SKILL.md to ~/.claude/skills/video-check/ (or <project>/.claude/skills/video-check/) and keep `video_check` on your PATH
video_check --selftest          # tests on made-up video and audio; read the last line: failed 0 and skipped 0 = every item ran (exit 0 alone does not show that)
video_check check render.mp4    # all three checks on your file
```

`--selftest` runs 79 items. Some use only made-up numbers and text; the others build their test video and audio in a temporary folder with ffmpeg (they need `ffmpeg` and `ffprobe`, and an ffmpeg with the libx264 encoder, which makes the test videos; if one of them is missing they print `SKIP` and do not fail, so exit 0 alone does not show that they ran: without ffmpeg the last line reads `17 passed, 0 failed, 1 skipped`). A complete run on macOS or Linux ends with `79 passed, 0 failed, 0 skipped`. The passed / failed / skipped counts are printed separately (on Windows the one item `normalize: SIGTERM / SIGINT`, which sends POSIX signals, prints `SKIP`; any other skip means an item or a group did not run; its line says why, for example that this ffmpeg cannot make a video with a rotation flag), and the temporary folder is removed also when you stop the test with Ctrl-C or `kill` (the ffmpeg runs of the test are stopped first). The later items start `video_check` itself as a child process; if only the main process is killed (not the whole process group, which Ctrl-C reaches), such a child is not stopped by it and runs on to its end. `cargo test` runs the same 79 items (in 9 tests) and, besides them, regression tests for the command line (arguments, exit codes, file permissions, output folders, `FFREPORT`, a closed output); they need ffmpeg in the same way.

Real output (a made-up 3-second video that flashes 5 times a second, with quiet pink noise as the sound; shortened):

```
$ video_check check render.mp4
loudness check: render.mp4
  I -49.17 LUFS  TP -35.24 dBTP  LRA 0.00 LU  max -35.3 dB  mean -48.4 dB
  green: true peak -35.2 dBTP (limit -1 or lower)
  red: integrated loudness -49.2 LUFS is 35.2 LU away from the target -14 (allowed +-1.0); ...
  overall: red

flash check: render.mp4
  red 0.10-3.00 s  general flashes: max 5.0/s, area 100%  (...)
  overall: red (counts are this tool's approximation: opposite changes / 2)

motion check: render.mp4
  89 frame pairs: nearly still 67.4% (YAVG < 0.05), ...

summary for render.mp4: loudness: red | flash: red | motion: green

$ video_check normalize render.mp4
input : render.mp4
output: render_normalized.mp4
  integrated -49.2 -> -14.0 LUFS | true peak -35.2 -> -1.1 dBTP | LRA 0.0 -> 0.0 LU
```

## Usage
```
video_check check     VIDEO [--json]
video_check loudness  VIDEO... [--target -14] [--tp -1.0] [--json]
video_check normalize VIDEO [-o OUT] [--target -14] [--tp -1.0] [--lra 7]
video_check flash     VIDEO... [--standard both|itu|wcag] [--json]
video_check motion    VIDEO... [--max-still PERCENT] [--json]
video_check --selftest
```
A file name that starts with `-` needs `./` in front of it (or `--` before the names).

### loudness / normalize
- `loudness` and `normalize` also accept an audio-only file; `flash` and `motion` need a video stream (exit 2 without one; cover art in an mp3 / m4a is not a video). They measure the first audio stream; if ffmpeg reports a decode error, or says the input is cut short or damaged, they exit 2 (a damaged file is not greened from a partial read). A video whose picture size changes in the middle exits 2 in `flash` and `motion` (ffmpeg scales every frame to the first size, so positions and differences would not be the video's own); the size of the first decoded frame, not the stream header's, is what `flash` reads. An MP4 / MOV / M4A that is cut off in the middle of a box, or is shorter than its own segment index (`sidx`) says, exits 2 as well (a fragmented file cut exactly at a fragment boundary with no index cannot be told from a shorter video). With several video tracks, `flash` and `motion` read the one flagged default (else the first), the track a player shows; the others are not checked. Only ffmpeg's own log lines are read as measurements, never text inside the file's metadata (a comment tag).
- `loudness` measures in one ffmpeg pass: integrated loudness I, true peak TP, LRA, max / mean volume, and silences (default: -50 dB or lower for 0.5 s or more). Verdict: the true peak and the integrated loudness are judged separately and the worse one counts. TP at or below the limit is green, up to 0.5 dB over is yellow, more than that is red (on its own, whatever I is). I more than 1.0 LU from the target is red (whatever TP is). So yellow needs I within +-1.0 LU of the target and TP between the limit and 0.5 dB over it.
- `normalize` runs a two-pass `loudnorm` (linear gain; ffmpeg switches to dynamic processing when the gain alone would push the peaks over the limit, or when `--lra` is lower than the input's own loudness range), copies the video streams (no re-encode; every video track of the input, and the metadata that ffmpeg carries over by default, stay in the output, also those the checks did not look at) and writes AAC audio. The default output is `<name>_normalized<ext>` next to the input (the input's own extension, in lower case, when it is `.mp4`, `.m4v`, `.mov` or `.m4a`; otherwise `.mp4`, or `.m4a` for an audio-only input such as WAV or MP3); `-o` takes `.mp4`, `.m4v`, `.mov` or `.m4a`. ffmpeg's own AAC encoder can stall for good on some audio (for example audio that starts with digital silence, at some bit rates); `normalize` stops a render that takes far longer than the file is long and tries once more with the simpler `-aac_coder fast`. It works in a private folder next to the output (on Windows directly under `%LOCALAPPDATA%`, see the limits below) and creates the output only at the end, as a new name, with a hard link, which never replaces an existing file (so two runs cannot both write it, and a file that another process makes under that name is never replaced or deleted). A destination that has no hard links (some network shares, exFAT/FAT drives) cannot give that guarantee, so `normalize` does not write there: before it encodes anything it tries a hard link from its first temporary file (still empty) into the output folder, under a name of its own that it removes again at once (only a link it made itself is ever removed), and when that fails it exits 2 with no video written (the private folder and its empty file are removed; write to a local disk, then move the file; the Python version fell back to reserving the name and renaming over it, which could replace a file made in between). It refuses to run if the output exists, is the input, looks like a URL, or has another extension. An input or output that looks like a URL (`scheme://...`) is refused with exit 2 and is never printed back, not in the text and not in the JSON of `check`, because a URL can carry a secret (a mistake in the command line is covered too: a mistyped option, a wrong value or an extra word that is, or holds, a `scheme://...` text is reported as "a URL: not shown" in the usage error, also when the URL is glued to a mistyped option name such as `--ouptut=https://...`); give the path of a file on this computer (prefix a folder that has such a name with `./`). After writing, it measures the true peak again; AAC encoding can push it over the limit, so it re-renders (up to 3 times) with the encoder's noise substitution off and a lower peak limit, and keeps a result only if I is within +-0.5 LU of the target and TP is at most 0.5 dB over the limit (a result between the limit and +0.5 is kept and shown as yellow). If no result qualifies, nothing is written and it exits 2. If the run is interrupted (Ctrl-C, SIGTERM) its temporary files are removed. ffmpeg runs with stdin closed. Only the first audio stream is kept.
- -14 LUFS is this tool's default target (a level often used as a reference for online video). How a platform plays your file depends on the platform and on the viewer's settings; this tool does not promise it.

### flash
Counts flashes (in the stored orientation of the picture; a rotation flag is ignored) in linear light on a grid of about 320 cells along the long side, in the whole screen (ITU) and in 1/3 x 1/3 windows (WCAG). Red = more than 3 flashes in any 1 second over more than 25 % of the window, for luminance changes of 0.1 or more (darker side below 0.8) or for saturated-red changes. Yellow = the same at 80 % of each threshold (this tool's own early warning, not a violation). Custom small windows can only make yellow. The output gives the time span, the flashes per second and the position of the worst window. A pattern that swaps in place (bright and dark cells mixed finer than 1/60 of the short side) is not counted as a flash.

### motion
Reads ffmpeg's `signalstats` YAVG of the difference to the previous frame. "Nearly still" = YAVG below 0.05, a cut-off of this tool and not a standard. `--max-still PERCENT` makes the exit code 1 when the share is above it.

## Exit codes
| Code | Meaning |
|---|---|
| 0 | pass (green or yellow) |
| 1 | red: flash over the threshold, loudness off target (integrated loudness more than 1 LU away, or true peak more than 0.5 dB over the limit), nearly-still share over `--max-still` |
| 2 | could not check: missing file, not a video, no audio (loudness), ffmpeg missing, ffmpeg failed part-way. A result is never reported as green from a partial read |

When several files or checks are run, a red (1) wins over a 2.

## What it cannot do
- A pass is not a safety guarantee. The flash count approximates the wording of BT.1702 and WCAG; it can count more or fewer than a person or the official tools (for example the Harding test) would.
- Not checked: stripe patterns (BT.1702 Guideline 2), HDR and wide gamut, the length (duration) of the flashing as an extra risk (the count per second is checked over the whole video), the real display size and viewing distance.
- Pattern swaps finer than 1/60 of the short side that really flicker in place are dropped (it can miss them); a short flash on top of moving texture may not be counted.
- Small custom windows can be too strict for a video shown small.
- Loudness is measured with ffmpeg's `loudnorm` analysis, not a certified meter. Videos whose loudest peaks stop the gain (a very quiet bed with sharp clicks) cannot reach -14 LUFS under the peak limit: `normalize` stops with exit 2 and leaves no output. With `--json`, a value that is not a finite number (for example the -inf LUFS of a silent file) is written as `null`.
- Long videos are read frame by frame and take time; the flash check keeps in memory a small summary of about the last second of frames (60 frames at 60 fps), never the whole video, plus a record of every moment it flagged (red, yellow or custom), which grows with the number of flagged frames, not with the length of the video.
- On Windows the owner-only modes (0700 / 0600) and the check for an output folder that others can change are Unix features, and the access list of the output folder is not read on Windows. So `normalize` keeps its work files out of the output folder: they are made directly under your own folder `%LOCALAPPDATA%` (the tool makes no folder of its own above them, so there is no folder whose rights could be set apart), and the output folder gets only a short-lived empty test link (`.video_check_probe_...`, made before the encoding and removed at once; an interrupt (Ctrl-C) removes it too, and the work files; if the system refuses a removal, for example because another program holds the file open, the removal is tried again a few times, on an interrupt as well, and then the path is named in a message) and then the finished file, put there with a hard link, which needs the output folder to be on the same drive (otherwise it exits 2 before encoding, nothing written). The work folder inherits the rights of `%LOCALAPPDATA%`, which Windows gives to you alone. The tool reads the owner and the access list of `%LOCALAPPDATA%` before it makes anything, and those of the work folder right after it is made, and refuses (exit 2, nothing written) when anyone but you, SYSTEM and Administrators owns them or may list, read, add to, delete from or change the rights of them (a rule that only reaches the files inside counts for the work folder), when there is no access list, or when it cannot be read. If you have opened that folder to other users, take those rights off it. In a shared output folder other users may still read or rename the finished file; the tool never replaces a file there. The Windows parts (stopping on Ctrl-C, static runtime) are built by the release workflow but have not been run by the author.
- Known limits on Windows (not fixed in this version, not tested on a Windows machine): (1) on a shared output folder, if another user renames the hard-link test file while `normalize` runs, a partly written video can stay behind under that name; (2) the work folder under `%LOCALAPPDATA%` is checked, but not the folders above it, so a setup where `%LOCALAPPDATA%` sits under a folder that other users may change is not refused; (3) when another program keeps a temporary file open and Windows does not let it be deleted, `normalize` can still exit with 0 and leave that file without naming it. Use your own, unshared folders on Windows.
- The Agent Skill is instructions for Claude Code; the program does not need Claude Code.

## Differences from the earlier Python version
The output and exit codes are the same for one video. What is different:
- `check` and `normalize` take exactly one video file and exit 2 when given more or fewer (the Python version silently used only the first file).
- `motion` runs ffmpeg with `-nostats`, because ffmpeg's progress line could swallow a measurement line when the machine was busy and the pair count came out one short.
- `flash` reads the picture size from the first frame that ffmpeg really decodes (the current Python version also reads the first decoded frame through ffmpeg's `showinfo` and falls back to the stream header when that fails; the Rust version does not fall back and exits 2 when no frame can be decoded).
- The output folder is resolved by the file system (links followed, `..` resolved); if it cannot be resolved nothing is written and the exit code is 2. On Unix `normalize` works in a folder of its own inside it (`.video_check_...`, readable only by you, 0700), so other users cannot read or change what is inside it (on Windows the work folder is under `%LOCALAPPDATA%`, see the limits above). "Input and output are the same file" is judged on this resolved folder too, so `latest/../x.mp4` is the folder above where the link `latest` points, not the text-folded name. On Unix, `normalize` also refuses (exit 2, nothing written or made) an output folder, or a folder above it, in which other users can rename or remove entries: one that anyone can write to without the sticky bit (like a mode 0777 folder; `/tmp` has the sticky bit and is fine), or one that belongs to a user other than you and root (its owner can rename what is inside), or one that a group can write to (whoever owns it: a member of the group cannot be told from another user; the permission bits are read, and on macOS also access-list entries that allow adding or deleting; other access lists, for example NFSv4 on a network file system, are not read). So a folder of mode 0775 is refused too (the message names the right fix: `chmod g-w` it); with a umask of 002, as on Debian and Ubuntu, new folders are made this way, even when the group is your own private one. In such a folder the work folder could be swapped for another one before ffmpeg opens a file in it. Use an output folder that only you can change (for example `chmod go-w`). The finished file is put into place with a hard link (a destination without hard links is refused, see `normalize` above), and the work folder is removed. The folder the file system resolves to may have a name that is not UTF-8 text (behind a link); it is given to ffmpeg as it is.
- ffmpeg and ffprobe are started by the full path that was found on your PATH (an empty or relative PATH entry is skipped, and on Unix a file counts only when you may execute it; on Windows a bare program name is looked up in the folder of the running program and the current folder before the PATH), so the ffmpeg you put on your PATH is the one that runs.
- Arguments that are not valid UTF-8 are refused with exit code 2 (file names must be UTF-8 text).
- If the result cannot be written to standard output (a closed pipe, a full disk) the exit code is 2, not 0.
- A change of picture size in the middle of a video is detected from the frames themselves (`motion` exits 2), not from a message that only some ffmpeg versions print. This was written from ffmpeg 6.1's source and tested with ffmpeg 9.1 and with made-up ffmpeg lines; it has not been run on a real ffmpeg 6.1 here.
- `FFREPORT` and `AV_LOG_FORCE_COLOR` are not passed on to ffmpeg and ffprobe (`AV_LOG_FORCE_NOCOLOR=1` is set), and colour codes (ESC [ ... m) are also removed from the text that is read. With colour forced on, the earlier Python version could not recognise ffmpeg's log lines and exited 2.
- The flash report names the window(s) that were judged: `--standard itu` prints `reference window (ITU whole screen)`, `--standard wcag` prints `reference window (WCAG 1/3)`; the Python version always printed both names. The last line of the report says the length (duration) of the flashing is not judged as an extra risk (the Python version said `runs longer than 5 s`; more than 3 flashes in any 1 second is checked over the whole video either way).
- `flash` also reads ffmpeg versions whose `showinfo` prints no `duration:` (the regression test uses a made-up log line without `duration:`; ffmpeg 6.1.1's source prints it, so this is a guard only; ffmpeg 6.1 itself was never run here, only 9.1).
- A few words in the printed text name the tool as `video_check normalize` instead of `video_check.py normalize`.

## Speed
Measured on an Apple M1 Max (macOS), ffmpeg 9.1, against the earlier Python 3.10.7 + numpy 2.2.6 version of this tool, which printed the same output (apart from the differences listed above, two of which were made after the measurement: the flash report heading and its last line). Best of 5 runs (the third run of the measurement), CPU time (user + system, including the ffmpeg child), made-up videos. The machine was heavily loaded by other jobs during the run, so wall-clock times are not reported.

| Run | Python + numpy | Rust |
|---|---|---|
| `flash`, 1280x720, 60 frames | 2.43 s | 1.07 s |
| `flash`, 1920x1080, 36 frames | 2.37 s | 1.08 s |
| `loudness`, 4 s clip | 0.18 s | 0.14 s |
| `motion`, 4 s clip | 0.18 s | 0.15 s |
| `--help` (start up and exit) | 0.04 s | under 0.01 s |

Every one of the 5 x 5 pairs of runs (Python and Rust) gave the same exit code, standard output and standard error (after replacing the command name `video_check.py` with `video_check`), including `--help` (checked in the same script, which keeps the raw time of every run).

The Rust numbers are from the code as it was at that third run, before the later review fixes (the flash heading and last line, how `normalize` treats the output folder, and starting ffmpeg / ffprobe by the full path found on PATH). Those fixes are not identified by a commit and the commands above were not timed again after them. The timing log keeps the raw time of every run.

`loudness` and `motion` spend almost all their time inside ffmpeg, so they hardly change. Your numbers will differ with the video and the machine.

## Files
`SKILL.md` (the skill), `src/main.rs` and `src/cli.rs` (entry and commands), `src/loudness.rs` and `src/normalize.rs`, `src/flash/` (the flash check), `src/motion.rs`, `src/media.rs` (ffmpeg helpers), `src/selftest/` (the self test), `tests/` (`cargo test`), `RELEASING.md` (how a release is made).

## License
MIT. See [LICENSE](LICENSE).
