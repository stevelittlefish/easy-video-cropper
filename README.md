<img src="assets/icon.svg" width="96" alt="">

# Easy Video Cropper

A dead simple video trimmer. Open a video, drag the two handles to choose the
start and end, and save. The video is copied, not re-encoded, so saving takes
seconds and loses no quality.

## Install

You need [FFmpeg](https://ffmpeg.org) (`ffmpeg` and `ffprobe`) and
[Rust](https://rustup.rs). On Debian, Ubuntu or Mint:

```sh
sudo apt install ffmpeg libasound2-dev pkg-config
./install.sh
```

This adds Easy Video Cropper to your applications menu and to the “Open with”
menu of video files. `./install.sh --uninstall` removes it.

To run it without installing: `cargo run --release -- video.mp4`

## Use

Open a video with the button, by dropping it on the window, or from your file
manager. Drag the yellow handles, or play to the right spot and press
**Set start** or **Set end**. You can also type the times.

| Key | Does |
| --- | --- |
| Space | Play or pause |
| I / O | Set the start / end to the current position |
| ← / → | Step one frame (one second with Shift) |
| Home / End | Go to the start / end of the trimmed part |
| Ctrl+O / Ctrl+S | Open / save |

## Why the start snaps

Most frames in a video only store what changed since an earlier one. Only
*keyframes* are complete pictures, so without re-encoding, a video can only
start on one. They are shown as tick marks under the timeline, typically every
few seconds or less. **Set start** picks the one at or before the current
position, so nothing you wanted is lost.

The end can go anywhere, though a few extra frames may be kept.

## Development

`cargo test` checks real cuts in several formats, using FFmpeg to make the
sample videos (its build needs libx264, libx265, libvpx and libopus).

After changing `assets/icon.svg`, update the PNG:
`inkscape assets/icon.svg -w 256 -h 256 -o assets/icon-256.png`
