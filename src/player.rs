//! Preview playback: one ffmpeg decodes pictures, another decodes sound, and
//! the sound card's progress is the clock that both follow.

use crate::media::{self, KillOnDrop, MediaInfo, secs};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_FPS: f64 = 60.0;
const QUEUED_FRAMES: usize = 8;

pub struct Player {
    from: f64,
    frames: Receiver<(f64, Vec<u8>)>,
    next: Option<(f64, Vec<u8>)>,
    video_ended: bool,
    audio: Option<Audio>,
    /// Used without sound: when playback started, and from where.
    wall: Option<(Instant, f64)>,
    position: f64,
}

impl Player {
    pub fn start(info: &MediaInfo, from: f64, on_frame: impl Fn() + Send + 'static) -> Self {
        let fps = info.fps.min(MAX_FPS);
        let size = info.preview_size();
        let (tx, frames) = sync_channel(QUEUED_FRAMES);
        let mut cmd = info.decode_command(from, &[], Some(fps), size);
        std::thread::spawn(move || {
            let Ok(child) = cmd.arg("-").spawn() else {
                return;
            };
            let mut child = KillOnDrop(child);
            let mut out = child.0.stdout.take().unwrap();
            for n in 0u64.. {
                let mut buf = vec![0; size[0] * size[1] * 4];
                // Sending fails once the player is dropped, which ends ffmpeg.
                if out.read_exact(&mut buf).is_err()
                    || tx.send((from + n as f64 / fps, buf)).is_err()
                {
                    break;
                }
                if n == 0 {
                    on_frame();
                }
            }
        });
        Self {
            from,
            frames,
            next: None,
            video_ended: false,
            audio: info.has_audio.then(|| Audio::start(info, from)).flatten(),
            wall: None,
            position: from,
        }
    }

    /// Advances the clock. Returns the current time, and a new picture if one
    /// is due.
    pub fn tick(&mut self) -> (f64, Option<Vec<u8>>) {
        self.fill_next();
        if self.next.is_none() && !self.video_ended && self.position == self.from {
            return (self.position, None); // Still waiting for the first frame.
        }
        self.advance_clock();

        let mut due = None;
        while let Some((t, _)) = &self.next
            && *t <= self.position + 0.002
        {
            due = self.next.take().map(|(_, pixels)| pixels);
            self.fill_next();
        }
        (self.position, due)
    }

    fn fill_next(&mut self) {
        if self.next.is_none() {
            match self.frames.try_recv() {
                Ok(frame) => self.next = Some(frame),
                Err(TryRecvError::Disconnected) => self.video_ended = true,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn advance_clock(&mut self) {
        if let Some(audio) = &self.audio {
            match audio.elapsed() {
                Some(elapsed) => {
                    self.position = self.position.max(self.from + elapsed);
                    return;
                }
                None => self.audio = None, // The device went away.
            }
        }
        let (since, from) = *self.wall.get_or_insert((Instant::now(), self.position));
        self.position = from + since.elapsed().as_secs_f64();
    }
}

/// State shared by the decoder thread, the sound card callback and the clock.
struct Shared {
    samples: Mutex<VecDeque<f32>>,
    /// The decoder has nothing more to add.
    ended: AtomicBool,
    /// Set when the first picture is ready, so both start together.
    go: AtomicBool,
    clock: Mutex<Clock>,
}

struct Clock {
    /// Stereo frames handed over before the latest callback, and in it.
    before: u64,
    latest: u64,
    /// When the latest callback's sound reaches the speakers.
    audible: Instant,
}

struct Audio {
    shared: Arc<Shared>,
    rate: f64,
    stop: Arc<AtomicBool>,
    _stream: cpal::Stream,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Audio {
    /// Returns `None` if there is no usable sound output; playback is then
    /// silent.
    fn start(info: &MediaInfo, from: f64) -> Option<Self> {
        let device = cpal::default_host().default_output_device()?;
        let config = device.default_output_config().ok()?;
        let shared = Arc::new(Shared {
            samples: Mutex::default(),
            ended: AtomicBool::new(false),
            go: AtomicBool::new(false),
            clock: Mutex::new(Clock {
                before: 0,
                latest: 0,
                audible: Instant::now(),
            }),
        });
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        let rate = config.sample_rate;
        let stream = match format {
            SampleFormat::F32 => open::<f32>(&device, config, shared.clone()),
            SampleFormat::I16 => open::<i16>(&device, config, shared.clone()),
            SampleFormat::I32 => open::<i32>(&device, config, shared.clone()),
            SampleFormat::U8 => open::<u8>(&device, config, shared.clone()),
            _ => None,
        }?;

        let stop = Arc::new(AtomicBool::new(false));
        let mut cmd = media::command("ffmpeg");
        cmd.args(["-nostdin", "-ss", &secs(from), "-i"])
            .arg(&info.path)
            // Fill gaps with silence so sound can't drift from the picture.
            .args(["-map", "0:a:0", "-af", "aresample=async=1:first_pts=0"])
            .args(["-ac", "2", "-ar", &rate.to_string(), "-f", "f32le", "-"]);
        {
            let (shared, stop) = (shared.clone(), stop.clone());
            std::thread::spawn(move || {
                if let Ok(child) = cmd.spawn() {
                    decode(KillOnDrop(child), &shared, &stop, rate as usize * 2);
                }
                shared.ended.store(true, Ordering::Release);
            });
        }
        Some(Self {
            shared,
            rate: rate as f64,
            stop,
            _stream: stream,
        })
    }

    /// Seconds of sound heard so far, or `None` if the device stopped asking
    /// for more.
    fn elapsed(&self) -> Option<f64> {
        if !self.shared.go.swap(true, Ordering::Relaxed) {
            self.shared.clock.lock().unwrap().audible = Instant::now();
        }
        let clock = self.shared.clock.lock().unwrap();
        let since = match Instant::now().checked_duration_since(clock.audible) {
            Some(d) => d.as_secs_f64(),
            None => -clock.audible.duration_since(Instant::now()).as_secs_f64(),
        };
        let latest = clock.latest as f64 / self.rate;
        if since > latest + 1.5 {
            return None;
        }
        Some((clock.before as f64 / self.rate + since.min(latest)).max(0.0))
    }
}

/// Moves decoded samples into the queue, keeping about a second in hand.
fn decode(mut child: KillOnDrop, shared: &Shared, stop: &AtomicBool, high_water: usize) {
    let mut out = child.0.stdout.take().unwrap();
    let mut buf = [0u8; 16384];
    while !stop.load(Ordering::Relaxed) {
        if shared.samples.lock().unwrap().len() > high_water {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        // Whole blocks only, so a sample is never split between reads.
        let mut filled = 0;
        while filled < buf.len() {
            match out.read(&mut buf[filled..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => filled += n,
            }
        }
        let samples = buf[..filled]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b));
        shared.samples.lock().unwrap().extend(samples);
        if filled < buf.len() {
            break;
        }
    }
}

fn open<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: Arc<Shared>,
) -> Option<cpal::Stream> {
    let channels = config.channels as usize;
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                let time = info.timestamp();
                let latency = time
                    .playback
                    .duration_since(time.callback)
                    .min(Duration::from_millis(500));
                let mut played = 0;
                if shared.go.load(Ordering::Relaxed) {
                    let ended = shared.ended.load(Ordering::Acquire);
                    let mut queue = shared.samples.lock().unwrap();
                    for out in data.chunks_mut(channels) {
                        let (l, r) = match (queue.pop_front(), queue.pop_front()) {
                            (Some(l), Some(r)) => (l, r),
                            // After the last sample, silence keeps time.
                            _ if ended => (0.0, 0.0),
                            // Decoder is behind: hold the clock until it's back.
                            _ => {
                                out.fill(T::EQUILIBRIUM);
                                continue;
                            }
                        };
                        played += 1;
                        if let [mono] = out {
                            *mono = T::from_sample((l + r) / 2.0);
                        } else {
                            out.fill(T::EQUILIBRIUM);
                            out[0] = T::from_sample(l);
                            out[1] = T::from_sample(r);
                        }
                    }
                } else {
                    data.fill(T::EQUILIBRIUM);
                }
                let mut clock = shared.clock.lock().unwrap();
                clock.before += clock.latest;
                clock.latest = played;
                clock.audible = Instant::now() + latency;
            },
            |_| {}, // A dead stream is noticed by `Audio::elapsed`.
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(stream)
}
