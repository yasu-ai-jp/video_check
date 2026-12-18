---
name: video-check
description: Final checks for a rendered video (mp4) before it is published. Measures loudness and can bring it to -14 LUFS, checks for flashing light that can trigger photosensitive seizures (ITU-R BT.1702, WCAG 2.3.1), and measures how much of the video stands still. Use right after rendering or exporting a video, or when asked whether a video is too quiet or loud, flashes, or is mostly static.
---

# video-check

Three finishing checks for a rendered mp4, run by one program: `video_check` (a single binary; no Python or other runtime). Needs `ffmpeg` and `ffprobe` on PATH. It only reads the video, except `normalize`, which writes a new file.

## When to use
- A video was just rendered or exported and is about to be handed over or published.
- The user asks whether the sound is too quiet or too loud, whether the video flashes, or whether too much of it stands still.

## Commands
Run `video_check` from PATH, or give the full path to the binary (download it from the Releases page of the repository). A file name that starts with `-` needs `./` in front (or `--` before the names).

```bash
video_check check VIDEO.mp4                # all three, one verdict each
video_check loudness VIDEO.mp4             # I (LUFS), true peak, LRA, silences; verdict against -14 LUFS / -1.0 dBTP
video_check normalize VIDEO.mp4            # writes VIDEO_normalized.mp4 at -14 LUFS (video copied, never overwrites)
video_check flash VIDEO.mp4                # flash check (red / yellow / green)
video_check motion VIDEO.mp4 --max-still 40   # share of frames that barely change
video_check --selftest                     # tests on made-up video and audio
```

Options: `--target -14` and `--tp -1.0` (loudness), `--lra 7` and `-o OUT` (normalize), `--standard both|itu|wcag` (flash), `--max-still PERCENT` (motion), `--json` (check, loudness, flash, motion; not normalize).

## Reading the result
Exit code: 0 = pass (green or yellow), 1 = red, 2 = could not check (missing file, no audio, ffmpeg missing, ffmpeg died part-way). A red wins over a 2.

- **Loudness**: red when the integrated loudness is more than 1 LU from the target, or the true peak is more than 0.5 dB over the limit. A quiet mix is the common case: run `normalize`, then `loudness` on the new file. If normalize says the target cannot be reached under the peak limit, tell the user the peaks are too high for that target; do not loosen the limits yourself.
- **Flash**: red = more than 3 flashes in any 1 second over a large enough area, by the ITU / WCAG numbers. Report the time span and the window position the tool prints. Yellow = this tool's own early warning (80 % of the thresholds); say it is not a violation. Do not edit the video to hide a red; show the time span to the user.
- **Motion**: `nearly still` is the share of frame pairs with almost no change. There is no standard behind it; it is a number to compare between versions, and it only fails when `--max-still` is given.

## Limits to state when reporting
- Passing is not a safety guarantee. The flash count approximates the guidelines; stripe patterns, HDR, the length (duration) of the flashing as an extra risk, and the real display size and viewing distance are not checked.
- The first audio stream only is measured and rewritten by `normalize`; other audio streams are not copied into the new file. `normalize` writes no output when it cannot reach the target (exit 2); tell the user why instead of retrying with looser limits.
- `loudness` and `normalize` also take audio-only files; `flash` and `motion` need a video stream.
- It does not make anything better by itself: it measures, and `normalize` only changes the loudness.
