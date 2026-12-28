//! Writes the trimmed file by copying packets: no decoding, no quality loss.

use crate::media::{self, Keyframe, KillOnDrop, MediaInfo, secs};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

/// How far before the cut to start reading. Seeking alone isn't reliable: in
/// some containers (Matroska with B-frames) ffmpeg lands a whole keyframe
/// early. So we seek roughly, then drop packets precisely.
const RUN_UP: f64 = 5.0;

#[derive(Clone, Debug)]
pub struct Cut {
    /// `None` keeps everything from the beginning.
    pub start: Option<Keyframe>,
    /// `None` keeps everything to the end.
    pub end: Option<f64>,
}

#[derive(Debug, PartialEq)]
pub enum ExportError {
    Cancelled,
    Failed(String),
}

fn failed(msg: impl Into<String>) -> ExportError {
    ExportError::Failed(msg.into())
}

fn args(info: &MediaInfo, cut: &Cut, output: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(OsString::from));

    let seek = cut.start.map_or(0.0, |k| (k.dts - RUN_UP).max(0.0));
    // A hair early, so rounding can't drop the keyframe itself.
    let from = cut.start.map_or(0.0, |k| k.dts - 0.001);
    if seek > 0.0 {
        push(&["-ss", &secs(seek)]);
    }
    push(&["-i"]);
    a.push(info.path.clone().into());

    let mut push = |items: &[&str]| a.extend(items.iter().map(OsString::from));
    if from > seek {
        push(&["-ss", &secs(from - seek)]);
    }
    if let Some(end) = cut.end {
        push(&["-t", &secs(end - from.max(seek))]);
    }
    if same_extension(&info.path, output) {
        // Everything but data tracks (timecodes, camera telemetry), which
        // ffmpeg can read but usually refuses to write.
        push(&["-map", "0", "-map", "-0:d?"]);
    } else {
        // Subtitles and attachments rarely survive a change of container.
        push(&["-map", &format!("0:{}", info.video_index), "-map", "0:a?"]);
    }
    push(&["-c", "copy", "-avoid_negative_ts", "make_zero"]);
    a.push(output.into());
    a
}

fn same_extension(a: &Path, b: &Path) -> bool {
    match (a.extension(), b.extension()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

/// Runs the export, reporting progress from 0 to 1. The result only appears at
/// `output` once it is complete.
pub fn run(
    info: &MediaInfo,
    cut: &Cut,
    output: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> Result<(), ExportError> {
    if output.canonicalize().is_ok_and(|o| o == info.path) {
        return Err(failed(
            "Choose a different name: that would overwrite the original video.",
        ));
    }
    let partial = partial_path(output);
    let result = copy(info, cut, &partial, cancel, progress).and_then(|()| {
        std::fs::rename(&partial, output)
            .map_err(|e| failed(format!("Could not write {}: {e}", output.display())))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

/// A hidden sibling, keeping the extension because ffmpeg picks the format
/// from it.
fn partial_path(output: &Path) -> PathBuf {
    let mut name = OsString::from(format!(".partial-{}-", std::process::id()));
    name.push(output.file_name().unwrap_or_default());
    output.with_file_name(name)
}

fn copy(
    info: &MediaInfo,
    cut: &Cut,
    partial: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> Result<(), ExportError> {
    let mut child = KillOnDrop(
        media::command("ffmpeg")
            .args(["-nostdin", "-y", "-progress", "pipe:1"])
            .args(args(info, cut, partial))
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| failed(media::spawn_error("ffmpeg", e)))?,
    );
    let mut stderr = child.0.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });

    let length = cut.end.unwrap_or(info.duration) - cut.start.map_or(0.0, |k| k.pts);
    for line in BufReader::new(child.0.stdout.take().unwrap()).lines() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let Ok(line) = line else { break };
        if let Some(us) = line.strip_prefix("out_time_us=")
            && let Ok(us) = us.trim().parse::<f64>()
        {
            progress((us / 1e6 / length).clamp(0.0, 1.0) as f32);
        }
    }
    let status = child.0.wait().map_err(|e| failed(e.to_string()))?;
    let errors = errors.join().unwrap_or_default();
    if cancel.load(Ordering::Relaxed) {
        return Err(ExportError::Cancelled);
    }
    if !status.success() {
        let detail = errors.lines().next().unwrap_or("unknown error").to_owned();
        return Err(failed(format!("FFmpeg could not save the video: {detail}")));
    }
    // ffmpeg reports success even when it wrote no packets at all.
    media::probe(partial)
        .map(|_| ())
        .map_err(|_| failed("The trimmed video came out empty."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Makes a 9 s clip, 30 fps, with a keyframe every 1.5 s.
    fn sample(dir: &Path, name: &str, codec: &[&str]) -> MediaInfo {
        let path = dir.join(name);
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi"])
            .args(["-i", "testsrc2=s=320x180:r=30", "-f", "lavfi"])
            .args(["-i", "sine=440:r=48000", "-t", "9", "-g", "45"])
            .args(["-pix_fmt", "yuv420p", "-threads", "2"])
            .args(codec)
            .arg(&path)
            .status()
            .unwrap()
            .success();
        assert!(ok, "could not make {name}");
        media::probe(&path).unwrap()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("evc-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn count_frames(info: &MediaInfo) -> usize {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-count_frames"])
            .args(["-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"])
            .arg(&info.path)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let first = text.lines().next().unwrap();
        first.trim_matches(',').parse().unwrap()
    }

    fn codec_of(info: &MediaInfo) -> Vec<u8> {
        let mut cmd = media::command("ffprobe");
        cmd.args([
            "-show_entries",
            "stream=codec_name,profile",
            "-of",
            "csv=p=0",
        ]);
        cmd.arg(&info.path).output().unwrap().stdout
    }

    fn check(name: &str, codec: &[&str]) {
        let dir = temp_dir(name);
        let info = sample(&dir, name, codec);
        let never = AtomicBool::new(false);
        let keyframes = info.keyframes(&never).unwrap();
        assert!(keyframes.len() >= 6, "{name}: {keyframes:?}");

        // A middle cut starts on exactly the chosen picture.
        let start = keyframes[3];
        let cut = Cut {
            start: Some(start),
            end: Some(start.pts + 2.0),
        };
        let output = dir.join(format!("out-{name}"));
        run(&info, &cut, &output, &never, |_| {}).unwrap();
        let result = media::probe(&output).unwrap();
        assert!(result.has_audio);
        assert_eq!(codec_of(&result), codec_of(&info), "{name} was re-encoded");
        // Reordered frames and packet boundaries make this inexact.
        assert!((result.duration - 2.0).abs() < 0.3, "{name}: {result:?}");
        let frames = count_frames(&result);
        assert!((60..=63).contains(&frames), "{name}: {frames} frames");
        let first = result.keyframes(&never).unwrap()[0].pts;
        assert!(
            info.frame_at(start.pts) == result.frame_at(first),
            "{name}: wrong first picture"
        );

        // Cutting only the end keeps the beginning, and the reverse.
        let cut = Cut {
            start: None,
            end: Some(4.0),
        };
        run(&info, &cut, &output, &never, |_| {}).unwrap();
        let frames = count_frames(&media::probe(&output).unwrap());
        assert!((119..=123).contains(&frames), "{name}: {frames} frames");
        let cut = Cut {
            start: Some(start),
            end: None,
        };
        run(&info, &cut, &output, &never, |_| {}).unwrap();
        let frames = count_frames(&media::probe(&output).unwrap());
        assert_eq!(frames, 135, "{name}");

        // Nothing but the two real files is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    const H264: &[&str] = &[
        "-c:v",
        "libx264",
        "-bf",
        "3",
        "-sc_threshold",
        "0",
        "-c:a",
        "aac",
    ];

    #[test]
    fn mp4() {
        check("a.mp4", H264);
    }

    #[test]
    fn mov() {
        check("a.mov", H264);
    }

    #[test]
    fn mkv() {
        check("a.mkv", H264);
    }

    #[test]
    fn mpeg_ts() {
        check("a.ts", H264);
    }

    #[test]
    fn webm() {
        let vp9 = [
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
        ];
        check("a.webm", &[&vp9[..], &["-c:a", "libopus"]].concat());
    }

    #[test]
    fn hevc() {
        let x265 = ["-c:v", "libx265", "-preset", "ultrafast", "-tag:v", "hvc1"];
        let params = [
            "-x265-params",
            "keyint=45:min-keyint=45:scenecut=0:log-level=none",
        ];
        check("h.mp4", &[&x265[..], &params, &["-c:a", "aac"]].concat());
    }

    #[test]
    fn refuses_and_cancels_cleanly() {
        let dir = temp_dir("refuse");
        let info = sample(&dir, "it's a 100% test.mp4", H264);
        let size = std::fs::metadata(&info.path).unwrap().len();
        let cut = Cut {
            start: None,
            end: Some(3.0),
        };
        let go = AtomicBool::new(false);
        let result = run(&info, &cut, &info.path, &go, |_| {});
        assert!(matches!(result, Err(ExportError::Failed(_))));
        assert_eq!(std::fs::metadata(&info.path).unwrap().len(), size);

        let output = dir.join("out.mp4");
        let result = run(&info, &cut, &output, &AtomicBool::new(true), |_| {});
        assert_eq!(result, Err(ExportError::Cancelled));
        // A container that can't hold this video fails with a message.
        let result = run(&info, &cut, &dir.join("out.webm"), &go, |_| {});
        assert!(matches!(result, Err(ExportError::Failed(_))));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Phones and cameras add covers, subtitles, timecodes and rotation.
    #[test]
    fn extra_tracks() {
        let dir = temp_dir("extra");
        let plain = sample(&dir, "plain.mp4", H264);
        std::fs::write(
            dir.join("s.srt"),
            "1\n00:00:01,000 --> 00:00:08,000\nHello\n",
        )
        .unwrap();
        let ffmpeg = |args: &[&str]| {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-v", "error", "-nostdin", "-y"]).args(args);
            assert!(cmd.current_dir(&dir).status().unwrap().success());
        };
        ffmpeg(&["-i", "plain.mp4", "-frames:v", "1", "cover.png"]);
        let inputs = [
            "-display_rotation",
            "90",
            "-i",
            "plain.mp4",
            "-i",
            "s.srt",
            "-i",
            "cover.png",
        ];
        let maps = [
            "-map", "0", "-map", "1", "-map", "2", "-c", "copy", "-c:s", "mov_text",
        ];
        let extra = [
            "-disposition:v:1",
            "attached_pic",
            "-timecode",
            "01:00:00:00",
            "in.mp4",
        ];
        ffmpeg(&[&inputs[..], &maps, &extra].concat());

        let info = media::probe(&dir.join("in.mp4")).unwrap();
        assert_eq!((info.width, info.height), (plain.height, plain.width));
        let never = AtomicBool::new(false);
        let start = info.keyframes(&never).unwrap()[2];
        let cut = Cut {
            start: Some(start),
            end: Some(6.0),
        };
        for name in ["out.mp4", "out.mkv"] {
            let output = dir.join(name);
            run(&info, &cut, &output, &never, |_| {}).unwrap();
            let result = media::probe(&output).unwrap();
            assert_eq!(
                (result.width, result.height),
                (info.width, info.height),
                "{name}"
            );
            assert!((result.duration - 3.0).abs() < 0.3, "{name}: {result:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filmstrip_shows_exact_frames() {
        let dir = temp_dir("strip");
        for name in ["a.mp4", "a.mkv"] {
            let info = sample(&dir, name, H264);
            let first_frame = info.keyframes(&AtomicBool::new(false)).unwrap()[0].pts;
            let time_of = |frame: usize| first_frame + frame as f64 / 30.0;
            for (first, every) in [(1, 12), (126, 4), (180, 1)] {
                // In the middle of a frame: at the boundary between two,
                // Matroska's rounding to 1 ms makes either one right.
                let (start, step) = (time_of(first) + 0.5 / 30.0, every as f64 / 30.0);
                let mut got = Vec::new();
                info.filmstrip(start, step, 6, info.preview_size(), |i, rgba| {
                    assert_eq!(i, got.len());
                    got.push(rgba);
                    true
                });
                assert_eq!(got.len(), 6, "{name} from frame {first}");
                for (i, rgba) in got.iter().enumerate() {
                    let frame = first + i * every;
                    let same = info.frame_at(time_of(frame)).as_ref() == Some(rgba);
                    assert!(same, "{name}: tile {i} isn't frame {frame}");
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
