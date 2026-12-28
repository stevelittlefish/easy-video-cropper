<img src="assets/icon.svg" width="96" alt="">

# Easy Video Cropper

A dead simple video trimmer. Open a video, drag the two handles to choose the
start and end, and save. The video is copied, not re-encoded, so saving takes
seconds and loses no quality.

## Install

You need [FFmpeg](https://ffmpeg.org); on Debian, Ubuntu or Mint that's
`sudo apt install ffmpeg`.

Download `easy-video-cropper-vX.Y.Z-linux-amd64.tar.gz` from the
[Releases](https://github.com/stevelittlefish/easy-video-cropper/releases) page,
then:

```sh
tar -xzf easy-video-cropper-vX.Y.Z-linux-amd64.tar.gz
cd easy-video-cropper-vX.Y.Z-linux-amd64
./install.sh
```

This adds Easy Video Cropper to your applications menu and to the “Open with”
menu of video files. `./install.sh --uninstall` removes it. The
`easy-video-cropper` file also runs on its own, without installing.

It needs a 64-bit PC with glibc 2.35 or newer (Ubuntu 22.04, Mint 21, Debian 12
or later).

### From source

With [Rust](https://rustup.rs) installed, `./install.sh` in a copy of this
repository builds the app and then installs it:

```sh
sudo apt install ffmpeg libasound2-dev pkg-config
./install.sh
```

To run it without installing: `cargo run --release -- video.mp4`

## Use

Open a video with the button, by dropping it on the window, or from your file
manager. Drag the yellow handles, or play to the right spot and press
**Set start** or **Set end**. You can also type the times.

For fine editing, scroll on the timeline to zoom in around the pointer, down to
single frames. Drag the bar underneath to move along, or scroll sideways (or
with Shift).

Saving starts in the folder you last saved to, with a name that isn't taken yet,
so cutting several clips from one video is quick.

| Key | Does |
| --- | --- |
| Space | Play or pause |
| I / O | Set the start / end to the current position |
| ← / → | Step one frame (one second with Shift) |
| Home / End | Go to the start / end of the trimmed part |
| + / − / 0 | Zoom in / zoom out / show the whole video |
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

### Releasing

```sh
./make_release.sh            # shows the latest tag and suggests the next one
./make_release.sh v1.2.0     # tags HEAD and pushes the tag
```

Pushing a `v*` tag triggers the **Build** workflow
(`.github/workflows/build.yml`), which runs the tests, builds and packages the
app, checks that the package installs and starts, and attaches it to a GitHub
Release. Pushes to `main` and pull requests do the same without publishing.
