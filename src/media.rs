//! Everything that asks ffmpeg/ffprobe about a file: metadata, keyframes and
//! still frames.
//!
//! All times are in seconds relative to the container's start time, which is
//! also how ffmpeg interprets `-ss`.

use serde_json::Value;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// Previews are decoded to fit in this box; the export never touches pixels.
const PREVIEW_BOX: (f64, f64) = (1280.0, 720.0);

#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub duration: f64,
    /// Container start time: subtracted from raw packet timestamps.
    pub start_time: f64,
    pub video_index: u64,
    /// Displayed size, after rotation and pixel aspect ratio.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
    /// How far decoding order may run ahead of display order.
    pub reorder_delay: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe {
    /// When the frame is shown.
    pub pts: f64,
    /// When the frame is decoded. ffmpeg compares cut points against this.
    pub dts: f64,
}

/// A child process that never outlives its owner.
pub struct KillOnDrop(pub Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(["-v", "error"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

pub fn spawn_error(program: &str, e: io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        format!("{program} was not found. Install FFmpeg (e.g. “sudo apt install ffmpeg”).")
    } else {
        format!("Could not run {program}: {e}")
    }
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

/// Parses "30000/1001" or "16:15".
fn ratio(v: &Value) -> Option<f64> {
    let (a, b) = v.as_str()?.split_once(['/', ':'])?;
    let r = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
    (r.is_finite() && r > 0.0).then_some(r)
}

pub fn probe(path: &Path) -> Result<MediaInfo, String> {
    // An absolute path can't be mistaken for an option or a protocol.
    let path = path
        .canonicalize()
        .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let out = command("ffprobe")
        .args(["-of", "json", "-show_format", "-show_streams"])
        .arg(&path)
        .output()
        .map_err(|e| spawn_error("ffprobe", e))?;
    let json: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let is_kind = |s: &Value, kind: &str| s["codec_type"] == kind;
    let video = streams
        .iter()
        .find(|s| is_kind(s, "video") && s["disposition"]["attached_pic"] != 1)
        .ok_or("That file doesn’t contain a video FFmpeg can read.")?;

    let duration = number(&json["format"]["duration"])
        .or_else(|| number(&video["duration"]))
        .filter(|d| *d > 0.0)
        .ok_or("That video has no known duration, so it can’t be trimmed.")?;

    let coded_w = number(&video["width"]).unwrap_or(0.0);
    let coded_h = number(&video["height"]).unwrap_or(0.0);
    if coded_w < 1.0 || coded_h < 1.0 {
        return Err("That video has no picture size.".into());
    }
    let (mut w, mut h) = (
        coded_w * ratio(&video["sample_aspect_ratio"]).unwrap_or(1.0),
        coded_h,
    );
    let rotation = video["side_data_list"]
        .as_array()
        .and_then(|l| l.iter().find_map(|d| number(&d["rotation"])))
        .unwrap_or(0.0);
    if (rotation.abs() / 90.0).round() as i64 % 2 == 1 {
        (w, h) = (h, w);
    }

    let fps = ratio(&video["avg_frame_rate"])
        .or_else(|| ratio(&video["r_frame_rate"]))
        .unwrap_or(25.0)
        .clamp(1.0, 1000.0);

    Ok(MediaInfo {
        duration,
        start_time: number(&json["format"]["start_time"]).unwrap_or(0.0),
        video_index: video["index"].as_u64().unwrap_or(0),
        width: w.round().max(1.0) as u32,
        height: h.round().max(1.0) as u32,
        fps,
        has_audio: streams.iter().any(|s| is_kind(s, "audio")),
        reorder_delay: number(&video["has_b_frames"]).unwrap_or(0.0) / fps,
        path,
    })
}

impl MediaInfo {
    pub fn frame_len(&self) -> f64 {
        1.0 / self.fps
    }

    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height as f32
    }

    /// The size preview frames are decoded at.
    pub fn preview_size(&self) -> [usize; 2] {
        let (w, h) = (self.width as f64, self.height as f64);
        let scale = (PREVIEW_BOX.0 / w).min(PREVIEW_BOX.1 / h).min(1.0);
        [w, h].map(|n| ((n * scale / 2.0).round() as usize * 2).max(2))
    }

    /// An ffmpeg command decoding this video to raw RGBA on stdout. `t` is the
    /// time of the first frame wanted; seeking half a frame early makes ffmpeg
    /// pick the nearest frame rather than the next one.
    pub fn decode_command(
        &self,
        t: f64,
        input_opts: &[&str],
        fps: Option<f64>,
        size: [usize; 2],
    ) -> Command {
        let mut filter = format!("scale={}:{}:flags=bilinear,setsar=1", size[0], size[1]);
        if let Some(fps) = fps {
            filter = format!("fps={fps}:start_time=0,{filter}");
        }
        let mut cmd = command("ffmpeg");
        cmd.arg("-nostdin")
            .args(input_opts)
            .args(["-ss", &secs((t - self.frame_len() / 2.0).max(0.0))])
            .arg("-i")
            .arg(&self.path)
            .args(["-map", &format!("0:{}", self.video_index)])
            .args(["-vf", &filter, "-f", "rawvideo", "-pix_fmt", "rgba"]);
        cmd
    }

    fn grab(&self, t: f64, input_opts: &[&str], size: [usize; 2]) -> Option<Vec<u8>> {
        let mut child = KillOnDrop(
            self.decode_command(t, input_opts, None, size)
                .args(["-frames:v", "1", "-"])
                .spawn()
                .ok()?,
        );
        let mut buf = vec![0; size[0] * size[1] * 4];
        child.0.stdout.take()?.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    /// The frame shown at `t`. The picture often ends a little before the
    /// container does, so near the end this looks backwards until it finds one.
    pub fn frame_at(&self, t: f64) -> Option<Vec<u8>> {
        [0.0, 0.1, 0.5, 2.0, 10.0]
            .iter()
            .find_map(|back| self.grab((t - back).max(0.0), &[], self.preview_size()))
    }

    /// A quick, approximate picture for the timeline.
    pub fn thumbnail(&self, t: f64, size: [usize; 2]) -> Option<Vec<u8>> {
        self.grab(t, &["-noaccurate_seek", "-skip_frame", "nokey"], size)
            .or_else(|| self.grab(t, &["-noaccurate_seek"], size))
    }

    /// Exact pictures at `first`, `first + step`, … from a single decode, which
    /// is much quicker than seeking to each. Stops early if `each` says so.
    pub fn filmstrip(
        &self,
        first: f64,
        step: f64,
        count: usize,
        size: [usize; 2],
        mut each: impl FnMut(usize, Vec<u8>) -> bool,
    ) {
        // Start a frame early to catch the picture already showing at `first`,
        // then shift time back. Rounding up means "the latest frame so far".
        let seek = (first - self.frame_len()).max(0.0);
        let filter = format!(
            "setpts=PTS-{}/TB,fps={}:start_time=0:round=up,scale={}:{}:flags=bilinear,setsar=1",
            secs(first - seek),
            1.0 / step,
            size[0],
            size[1]
        );
        let child = command("ffmpeg")
            .args(["-nostdin", "-ss", &secs(seek), "-i"])
            .arg(&self.path)
            .args(["-map", &format!("0:{}", self.video_index)])
            .args(["-vf", &filter, "-frames:v", &count.to_string()])
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .spawn();
        let Ok(child) = child else { return };
        let mut child = KillOnDrop(child);
        let mut out = child.0.stdout.take().unwrap();
        for i in 0..count {
            let mut buf = vec![0; size[0] * size[1] * 4];
            if out.read_exact(&mut buf).is_err() || !each(i, buf) {
                return;
            }
        }
    }

    /// Lists every keyframe. This reads the whole file (without decoding), so
    /// it can take a few seconds for large ones. Returns `None` if cancelled.
    pub fn keyframes(&self, cancel: &AtomicBool) -> Option<Vec<Keyframe>> {
        let mut child = KillOnDrop(
            command("ffprobe")
                .args(["-select_streams", &self.video_index.to_string()])
                .args(["-show_entries", "packet=pts_time,dts_time,flags"])
                .args(["-of", "csv=p=0"])
                .arg(&self.path)
                .spawn()
                .ok()?,
        );
        let mut found = Vec::new();
        for line in BufReader::new(child.0.stdout.take()?).lines() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            found.extend(self.parse_packet(&line.ok()?));
        }
        found.sort_by(|a, b| a.pts.total_cmp(&b.pts));
        Some(found)
    }

    fn parse_packet(&self, line: &str) -> Option<Keyframe> {
        let mut fields = line.split(',');
        let pts = fields.next()?.parse::<f64>().ok();
        let dts = fields.next()?.parse::<f64>().ok();
        if !fields.next()?.starts_with('K') {
            return None;
        }
        let shown = pts.or(dts)?;
        Some(Keyframe {
            pts: shown - self.start_time,
            dts: dts.unwrap_or(shown - self.reorder_delay) - self.start_time,
        })
    }
}

/// Formats seconds for an ffmpeg argument.
pub fn secs(t: f64) -> String {
    format!("{t:.6}")
}
