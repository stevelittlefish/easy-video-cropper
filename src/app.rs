use crate::export::{self, Cut, ExportError};
use crate::folders;
use crate::media::{self, Keyframe, MediaInfo};
use crate::player::Player;
use crate::timeline::{self, Grab, Tiles};
use crate::zoom::Zoom;
use crate::{theme, timecode};
use eframe::egui::{self, Align, Button, Color32, Key, Layout, Modifiers, Rect, RichText, vec2};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const TITLE: &str = "Easy Video Cropper";

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "mkv", "webm", "m4v", "avi", "ts", "mts", "m2ts", "mpg", "mpeg", "wmv", "flv",
    "3gp", "ogv",
];
const THUMB_HEIGHT: f32 = timeline::STRIP_HEIGHT * 1.5;
const THUMB_THREADS: usize = 4;
/// Extra thumbnails kept from zooming in, before the oldest are dropped.
const MAX_DETAIL: usize = 300;
/// Zoomed in to this many seconds, the filmstrip shows exact frames. Beyond
/// that they'd take too long to decode, and the nearest keyframe will do.
const EXACT_SPAN: f64 = 15.0;
/// How long the timeline must rest before it's worth fetching thumbnails.
const SETTLE: Duration = Duration::from_millis(200);

/// Results from background threads. The number says which opened video a
/// result belongs to, so late ones for a previous video can be ignored.
enum Msg {
    PickedInput(Option<PathBuf>),
    PickedOutput(Option<PathBuf>),
    Opened(u64, Result<MediaInfo, String>),
    Keyframes(u64, Vec<Keyframe>),
    Thumb(u64, Thumb<Vec<u8>>),
    Still(u64, u64, Vec<u8>),
    Progress(f32),
    Exported(PathBuf, Result<(), ExportError>),
}

struct Thumb<Image> {
    time: f64,
    image: Image,
    /// Fetched for the whole video when it was opened.
    overview: bool,
    /// Shows precisely `time`, rather than a keyframe somewhere near it.
    exact: bool,
}

/// Asks for thumbnails at `first`, `first + step`, …
struct ThumbRequest {
    first: f64,
    step: f64,
    count: usize,
    exact: bool,
}

/// Sends to the UI thread, and wakes it up.
#[derive(Clone)]
struct Mailbox {
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl Mailbox {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }
}

enum Status {
    None,
    Info(String),
    Error(String),
    Saved(PathBuf),
}

struct Export {
    progress: f32,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct App {
    mailbox: Mailbox,
    rx: Receiver<Msg>,
    icon: egui::TextureHandle,
    opened: u64,
    opening: bool,
    dialog_open: bool,
    video: Option<Video>,
    export: Option<Export>,
    save_folder: Option<PathBuf>,
    status: Status,
}

/// The open video and what has been chosen in it.
struct Video {
    info: MediaInfo,
    /// Tells background work on this video to stop.
    closed: Arc<AtomicBool>,
    /// `None` until the file has been scanned.
    keyframes: Option<Vec<Keyframe>>,
    start: f64,
    end: f64,
    playhead: f64,
    picture: Option<egui::TextureHandle>,
    thumbs: Vec<Thumb<egui::TextureHandle>>,
    /// More of them, fetched after zooming in.
    detail: VecDeque<Thumb<egui::TextureHandle>>,
    thumb_requests: Sender<ThumbRequest>,
    thumb_size: [usize; 2],
    zoom: Zoom,
    /// The tiles last shown, since when, and whether that's been acted on.
    tiles: Option<(Tiles, Instant, bool)>,
    stills: Sender<(u64, f64)>,
    /// Stills numbered below this are out of date.
    oldest_still: u64,
    last_still: u64,
    player: Option<Player>,
    stop_at: f64,
    grabbed: Option<Grab>,
    resume_after_drag: bool,
    /// The time field being typed in.
    editing: Option<(Grab, String)>,
}

impl Drop for Video {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

fn color_image(size: [usize; 2], rgba: &[u8]) -> egui::ColorImage {
    // Opaque, so premultiplied and unmultiplied are the same; this is faster.
    egui::ColorImage::from_rgba_premultiplied(size, rgba)
}

impl Video {
    fn new(info: MediaInfo, id: u64, mailbox: &Mailbox) -> Self {
        let closed = Arc::new(AtomicBool::new(false));

        std::thread::spawn({
            let (info, closed, mailbox) = (info.clone(), closed.clone(), mailbox.clone());
            move || {
                let keyframes = info.keyframes(&closed).unwrap_or_default();
                mailbox.send(Msg::Keyframes(id, keyframes));
            }
        });

        let thumb_size = [
            ((THUMB_HEIGHT * info.aspect()) as usize).clamp(2, 640),
            THUMB_HEIGHT as usize,
        ];
        let thumb_count = (1800.0 / thumb_size[0] as f32).ceil().clamp(8.0, 32.0) as usize;
        for worker in 0..THUMB_THREADS {
            let (info, closed, mailbox) = (info.clone(), closed.clone(), mailbox.clone());
            std::thread::spawn(move || {
                for i in (worker..thumb_count).step_by(THUMB_THREADS) {
                    if closed.load(Ordering::Relaxed) {
                        return;
                    }
                    let t = info.duration * (i as f64 + 0.5) / thumb_count as f64;
                    if let Some(image) = info.thumbnail(t, thumb_size) {
                        let thumb = Thumb {
                            time: t,
                            image,
                            overview: true,
                            exact: false,
                        };
                        mailbox.send(Msg::Thumb(id, thumb));
                    }
                }
            });
        }

        let (thumb_requests, requests) = channel();
        std::thread::spawn({
            let (info, mailbox) = (info.clone(), mailbox.clone());
            move || {
                fetch_detail(&info, thumb_size, &requests, |t| {
                    mailbox.send(Msg::Thumb(id, t))
                })
            }
        });

        // Decodes one still at a time, always skipping to the latest request.
        let (stills, requests) = channel::<(u64, f64)>();
        std::thread::spawn({
            let (info, mailbox) = (info.clone(), mailbox.clone());
            move || {
                while let Ok(request) = requests.recv() {
                    let (n, t) = requests.try_iter().last().unwrap_or(request);
                    if let Some(rgba) = info.frame_at(t) {
                        mailbox.send(Msg::Still(id, n, rgba));
                    }
                }
            }
        });

        let mut video = Self {
            closed,
            keyframes: None,
            start: 0.0,
            end: info.duration,
            playhead: 0.0,
            picture: None,
            thumbs: Vec::new(),
            detail: VecDeque::new(),
            thumb_requests,
            thumb_size,
            zoom: Zoom::new(info.duration, info.frame_len()),
            tiles: None,
            stills,
            oldest_still: 0,
            last_still: 0,
            player: None,
            stop_at: info.duration,
            grabbed: None,
            resume_after_drag: false,
            editing: None,
            info,
        };
        video.request_still();
        video
    }

    fn show_picture(&mut self, ctx: &egui::Context, rgba: &[u8]) {
        let image = color_image(self.info.preview_size(), rgba);
        let options = egui::TextureOptions::LINEAR;
        match &mut self.picture {
            Some(texture) => texture.set(image, options),
            None => self.picture = Some(ctx.load_texture("picture", image, options)),
        }
    }

    fn request_still(&mut self) {
        // At the end mark, show the last frame that is kept, not the first
        // one that isn't.
        let at_end = (self.playhead - self.end).abs() < self.info.frame_len() / 4.0;
        let t = if at_end {
            self.end - self.info.frame_len()
        } else {
            self.playhead
        };
        self.last_still += 1;
        let _ = self.stills.send((self.last_still, t.max(0.0)));
    }

    fn seek(&mut self, t: f64) {
        let t = t.clamp(0.0, self.info.duration);
        if t != self.playhead {
            self.playhead = t;
            self.request_still();
        }
    }

    fn play(&mut self, ctx: &egui::Context) {
        let slack = self.info.frame_len();
        if self.playhead >= self.info.duration - slack {
            self.playhead = self.start;
        }
        // Stop at the end mark, unless playback starts beyond it.
        self.stop_at = if self.playhead < self.end - slack {
            self.end
        } else {
            self.info.duration
        };
        self.oldest_still = self.last_still + 1;
        let ctx = ctx.clone();
        self.player = Some(Player::start(&self.info, self.playhead, move || {
            ctx.request_repaint()
        }));
    }

    fn pause(&mut self) {
        self.player = None;
    }

    fn toggle_play(&mut self, ctx: &egui::Context) {
        if self.player.is_some() {
            self.pause();
        } else {
            self.play(ctx);
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let Some(player) = &mut self.player else {
            return;
        };
        let (position, picture) = player.tick();
        let was_visible = self.zoom.contains(self.playhead);
        self.playhead = position.min(self.stop_at);
        // Follow playback, unless the user has scrolled away from it.
        if was_visible && !self.zoom.contains(self.playhead) {
            self.zoom.turn_page(self.playhead);
        }
        if let Some(rgba) = picture {
            self.show_picture(ctx, &rgba);
        }
        if position >= self.stop_at {
            self.pause();
            self.request_still();
        }
        ctx.request_repaint();
    }

    /// Where the start may go: the beginning, or any later keyframe that
    /// leaves something to keep.
    fn start_points(&self) -> impl Iterator<Item = f64> + '_ {
        let later = self.keyframes.iter().flatten().skip(1).map(|k| k.pts);
        std::iter::once(0.0).chain(later)
    }

    /// The start point nearest to `t`, or the last one before it.
    fn snap_start(&self, t: f64, nearest: bool) -> f64 {
        let latest = self.end - self.info.frame_len();
        if self.keyframes.is_none() {
            return t.clamp(0.0, latest.max(0.0)); // Snapped once they're known.
        }
        let allowed = self.start_points().take_while(|&p| p == 0.0 || p < latest);
        if nearest {
            allowed
                .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
                .unwrap_or(0.0)
        } else {
            let limit = t + self.info.frame_len() / 2.0;
            allowed.take_while(|&p| p <= limit).last().unwrap_or(0.0)
        }
    }

    fn set_start(&mut self, t: f64) {
        if t >= self.end - self.info.frame_len() {
            self.end = self.info.duration;
        }
        // Earlier rather than later: never cut something that was wanted.
        self.start = self.snap_start(t, false);
    }

    fn set_end(&mut self, t: f64) {
        let t = t.clamp(self.info.frame_len(), self.info.duration);
        if t <= self.start + self.info.frame_len() / 2.0 {
            self.start = 0.0;
        }
        self.end = t;
    }

    fn drag(&mut self, grab: Grab, t: f64) {
        match grab {
            Grab::Start => {
                self.start = self.snap_start(t, true);
                self.seek(self.start);
            }
            Grab::End => {
                self.end = t.max(self.start + self.info.frame_len());
                self.seek(self.end);
            }
            Grab::Playhead => self.seek(t),
            Grab::Bar => {}
        }
    }

    fn is_trimmed(&self) -> bool {
        self.start > 0.0 || self.end < self.info.duration
    }

    fn cut(&self) -> Cut {
        Cut {
            start: (self.start > 0.0)
                .then(|| {
                    self.keyframes
                        .iter()
                        .flatten()
                        .find(|k| k.pts == self.start)
                })
                .flatten()
                .copied(),
            end: (self.end < self.info.duration - self.info.frame_len() / 2.0).then_some(self.end),
        }
    }

    fn suggested_name(&self, folder: &Path) -> String {
        let stem = self.info.path.file_stem().unwrap_or_default();
        folders::free_name(folder, &stem.to_string_lossy(), &self.extension())
    }

    /// Zooms around the playhead, or the middle if that's out of view.
    fn zoom_by(&mut self, factor: f64) {
        let anchor = if self.zoom.contains(self.playhead) {
            self.playhead
        } else {
            self.zoom.from() + self.zoom.span() / 2.0
        };
        self.zoom.zoom(factor, anchor);
    }

    /// The best thumbnail so far for a tile `step` long around `t`.
    fn thumb(&self, t: f64, step: f64) -> Option<egui::TextureId> {
        let distance = |thumb: &Thumb<_>| (thumb.time - t).abs();
        let nearest = |exact: bool| {
            let all = self.thumbs.iter().chain(&self.detail);
            all.filter(|thumb| !exact || (thumb.exact && distance(thumb) <= step / 2.0))
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        };
        let best = nearest(true).or_else(|| nearest(false));
        best.map(|thumb| thumb.image.id())
    }

    /// Once the timeline has settled, fetches the thumbnails it lacks.
    fn fetch_thumbs(&mut self, ctx: &egui::Context, tiles: Tiles) {
        let since = match self.tiles {
            Some((shown, _, true)) if shown == tiles => return,
            Some((shown, since, _)) if shown == tiles => since,
            _ => Instant::now(),
        };
        let settled = since.elapsed() >= SETTLE;
        self.tiles = Some((tiles, since, settled));
        if !settled {
            ctx.request_repaint_after(SETTLE);
            return;
        }
        let exact = self.zoom.span() <= EXACT_SPAN;
        if !exact && !self.zoom.is_zoomed() {
            return; // The overview is just right.
        }
        let lacking = |i: &usize| {
            let t = tiles.time(*i);
            let near = |thumb: &Thumb<_>| (thumb.time - t).abs() < tiles.step * 0.25;
            let mut all = self.thumbs.iter().chain(&self.detail);
            t < self.info.duration && !all.any(|thumb| near(thumb) && (thumb.exact || !exact))
        };
        let mut all = tiles.first..tiles.first + tiles.count;
        if let Some(first) = all.clone().find(lacking)
            && let Some(last) = all.rfind(lacking)
        {
            let _ = self.thumb_requests.send(ThumbRequest {
                first: tiles.time(first),
                step: tiles.step,
                count: last - first + 1,
                exact,
            });
        }
    }

    fn extension(&self) -> String {
        let ext = self.info.path.extension().unwrap_or("mp4".as_ref());
        ext.to_string_lossy().into_owned()
    }
}

/// Answers thumbnail requests, dropping whatever it's doing for a newer one.
fn fetch_detail(
    info: &MediaInfo,
    size: [usize; 2],
    requests: &Receiver<ThumbRequest>,
    send: impl Fn(Thumb<Vec<u8>>),
) {
    let mut newer = None;
    while let Some(request) = newer.take().or_else(|| requests.recv().ok()) {
        let request = requests.try_iter().last().unwrap_or(request);
        let time = |i: usize| request.first + i as f64 * request.step;
        // Sends one, and says whether to go on.
        let mut deliver = |i: usize, image: Vec<u8>| {
            send(Thumb {
                time: time(i),
                image,
                overview: false,
                exact: request.exact,
            });
            newer = requests.try_iter().last();
            newer.is_none()
        };
        if request.exact {
            info.filmstrip(request.first, request.step, request.count, size, deliver);
        } else {
            for i in 0..request.count {
                if let Some(image) = info.thumbnail(time(i), size)
                    && !deliver(i, image)
                {
                    break;
                }
            }
        }
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext, icon: &egui::IconData, file: Option<PathBuf>) -> Self {
        theme::apply(&cc.egui_ctx);
        let (tx, rx) = channel();
        let size = [icon.width as usize, icon.height as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
        let mut app = Self {
            mailbox: Mailbox {
                tx,
                ctx: cc.egui_ctx.clone(),
            },
            rx,
            icon: cc
                .egui_ctx
                .load_texture("icon", image, egui::TextureOptions::LINEAR),
            opened: 0,
            opening: false,
            dialog_open: false,
            video: None,
            export: None,
            save_folder: folders::recall(),
            status: Status::None,
        };
        if let Some(file) = file {
            app.open(file);
        }
        app
    }

    fn open(&mut self, path: PathBuf) {
        self.opened += 1;
        self.opening = true;
        self.status = Status::None;
        let (id, mailbox) = (self.opened, self.mailbox.clone());
        std::thread::spawn(move || mailbox.send(Msg::Opened(id, media::probe(&path))));
    }

    /// Shows a file dialog without freezing the window.
    fn dialog(
        &mut self,
        frame: &eframe::Frame,
        dialog: rfd::FileDialog,
        run: impl FnOnce(rfd::FileDialog) -> Msg + Send + 'static,
    ) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let dialog = dialog.set_parent(frame);
        let mailbox = self.mailbox.clone();
        std::thread::spawn(move || mailbox.send(run(dialog)));
    }

    fn ask_input(&mut self, frame: &eframe::Frame) {
        let upper = VIDEO_EXTENSIONS.iter().map(|e| e.to_uppercase());
        let extensions: Vec<String> = VIDEO_EXTENSIONS
            .iter()
            .map(|e| e.to_string())
            .chain(upper)
            .collect();
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open video")
            .add_filter("Videos", &extensions)
            .add_filter("All files", &["*"]);
        if let Some(dir) = self.video.as_ref().and_then(|v| v.info.path.parent()) {
            dialog = dialog.set_directory(dir);
        }
        self.dialog(frame, dialog, |d| Msg::PickedInput(d.pick_file()));
    }

    fn can_save(&self) -> bool {
        let ready = |v: &Video| v.keyframes.is_some() && v.is_trimmed();
        self.export.is_none() && !self.dialog_open && self.video.as_ref().is_some_and(ready)
    }

    fn ask_output(&mut self, frame: &eframe::Frame) {
        let Some(video) = self.video.as_mut().filter(|_| self.export.is_none()) else {
            return;
        };
        video.pause();
        let beside = video.info.path.parent().unwrap_or(Path::new("/"));
        let remembered = self.save_folder.as_deref().filter(|f| f.is_dir());
        let folder = remembered.unwrap_or(beside);
        let dialog = rfd::FileDialog::new()
            .set_title("Save trimmed video")
            .set_directory(folder)
            .set_file_name(video.suggested_name(folder));
        self.dialog(frame, dialog, |d| Msg::PickedOutput(d.save_file()));
    }

    fn start_export(&mut self, mut output: PathBuf) {
        let Some(video) = &self.video else { return };
        if let Some(folder) = output.parent() {
            folders::remember(folder);
            self.save_folder = Some(folder.to_owned());
        }
        if output.extension().is_none() {
            output.set_extension(video.extension());
            // The dialog only asked about replacing the name as typed.
            if output.exists() {
                let name = file_name(&output);
                self.status = Status::Error(format!("{name} already exists. Choose another name."));
                return;
            }
        }
        let (info, cut, mailbox) = (video.info.clone(), video.cut(), self.mailbox.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let thread = std::thread::spawn(move || {
            let progress = |p| mailbox.send(Msg::Progress(p));
            let result = export::run(&info, &cut, &output, &cancelled, progress);
            mailbox.send(Msg::Exported(output, result));
        });
        self.status = Status::None;
        self.export = Some(Export {
            progress: 0.0,
            cancel,
            thread,
        });
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::PickedInput(path) => {
                    self.dialog_open = false;
                    if let Some(path) = path {
                        self.open(path);
                    }
                }
                Msg::PickedOutput(path) => {
                    self.dialog_open = false;
                    if let Some(path) = path {
                        self.start_export(path);
                    }
                }
                Msg::Opened(id, result) if id == self.opened => {
                    self.opening = false;
                    match result {
                        Ok(info) => {
                            let title = format!("{} – {TITLE}", file_name(&info.path));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
                            self.video = Some(Video::new(info, id, &self.mailbox));
                        }
                        Err(e) => self.status = Status::Error(e),
                    }
                }
                Msg::Progress(p) => {
                    if let Some(export) = &mut self.export {
                        export.progress = p;
                    }
                }
                Msg::Exported(path, result) => {
                    self.export = None;
                    self.status = match result {
                        Ok(()) => Status::Saved(path),
                        Err(ExportError::Cancelled) => Status::Info("Save cancelled.".into()),
                        Err(ExportError::Failed(e)) => Status::Error(e),
                    };
                }
                Msg::Keyframes(id, keyframes) => {
                    if let Some(video) = self.video_numbered(id) {
                        video.keyframes = Some(keyframes);
                        let snapped = video.snap_start(video.start, false);
                        if snapped != video.start {
                            // Follow the start only if it was being looked at.
                            let follow = video.playhead == video.start;
                            video.start = snapped;
                            if follow && video.player.is_none() {
                                video.seek(snapped);
                            }
                        }
                    }
                }
                Msg::Thumb(id, thumb) => {
                    if let Some(video) = self.video_numbered(id) {
                        let options = egui::TextureOptions::LINEAR;
                        let image = color_image(video.thumb_size, &thumb.image);
                        let thumb = Thumb {
                            time: thumb.time,
                            image: ctx.load_texture("thumb", image, options),
                            overview: thumb.overview,
                            exact: thumb.exact,
                        };
                        if thumb.overview {
                            video.thumbs.push(thumb);
                        } else {
                            video.detail.push_back(thumb);
                            if video.detail.len() > MAX_DETAIL {
                                video.detail.pop_front();
                            }
                        }
                    }
                }
                Msg::Still(id, n, rgba) => {
                    if let Some(video) = self.video_numbered(id)
                        && n >= video.oldest_still
                    {
                        video.show_picture(ctx, &rgba);
                    }
                }
                Msg::Opened(..) => {}
            }
        }
    }

    fn video_numbered(&mut self, id: u64) -> Option<&mut Video> {
        // While another video is opening, `video` is still the previous one.
        let current = id == self.opened && !self.opening;
        self.video.as_mut().filter(|_| current)
    }

    fn shortcuts(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(Modifiers::COMMAND, Key::O) {
            self.ask_input(frame);
        }
        if pressed(Modifiers::COMMAND, Key::S) && self.can_save() {
            self.ask_output(frame);
        }
        if ctx.text_edit_focused() {
            return;
        }
        let Some(video) = &mut self.video else { return };
        if pressed(Modifiers::NONE, Key::Space) {
            video.toggle_play(ctx);
        }
        if pressed(Modifiers::NONE, Key::I) {
            video.set_start(video.playhead);
        }
        if pressed(Modifiers::NONE, Key::O) {
            video.set_end(video.playhead);
        }
        if pressed(Modifiers::NONE, Key::Plus) || pressed(Modifiers::NONE, Key::Equals) {
            video.zoom_by(2.0);
        }
        if pressed(Modifiers::NONE, Key::Minus) {
            video.zoom_by(0.5);
        }
        if pressed(Modifiers::NONE, Key::Num0) {
            video.zoom.fit();
        }
        let frame_len = video.info.frame_len();
        for (modifiers, key, target) in [
            (Modifiers::SHIFT, Key::ArrowLeft, video.playhead - 1.0),
            (Modifiers::SHIFT, Key::ArrowRight, video.playhead + 1.0),
            (Modifiers::NONE, Key::ArrowLeft, video.playhead - frame_len),
            (Modifiers::NONE, Key::ArrowRight, video.playhead + frame_len),
            (Modifiers::NONE, Key::Home, video.start),
            (Modifiers::NONE, Key::End, video.end),
        ] {
            if pressed(modifiers, key) {
                video.pause();
                video.seek(target);
                video.zoom.reveal(video.playhead);
            }
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let height = 270.0;
        ui.vertical_centered(|ui| {
            ui.add_space(((ui.available_height() - height) / 2.0).max(0.0));
            ui.add(egui::Image::new(&self.icon).fit_to_exact_size(vec2(112.0, 112.0)));
            ui.add_space(12.0);
            if self.opening {
                ui.heading("Opening…");
                return;
            }
            ui.heading("Drop a video here");
            ui.add_space(8.0);
            if ui.add(primary("Open video…")).clicked() {
                self.ask_input(frame);
            }
            ui.add_space(8.0);
            if let Status::Error(e) = &self.status {
                ui.colored_label(theme::ERROR, e);
            }
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let can_save = self.can_save();
        let mut save = false;
        let Some(video) = &mut self.video else { return };

        let mut ticks = video.keyframes.iter().flatten().skip(1).map(|k| k.pts);
        let view = timeline::View {
            duration: video.info.duration,
            start: video.start,
            end: video.end,
            playhead: video.playhead,
            thumb: &|t, step| video.thumb(t, step),
            aspect: video.info.aspect(),
            ticks: &mut ticks,
        };
        let (mut grabbed, mut zoom) = (video.grabbed, video.zoom.clone());
        let out = timeline::show(ui, &mut grabbed, &mut zoom, view);
        (video.grabbed, video.zoom) = (grabbed, zoom);
        video.fetch_thumbs(ui.ctx(), out.tiles);
        if out.pressed {
            video.resume_after_drag = video.player.is_some();
        }
        if let Some((grab, t)) = out.dragging {
            video.pause();
            video.drag(grab, t);
        }
        if out.released {
            // The start may have snapped to somewhere out of view.
            video.zoom.reveal(video.playhead);
        }
        if out.released && video.resume_after_drag && video.player.is_none() {
            video.play(ui.ctx());
        }

        ui.horizontal(|ui| {
            if play_button(ui, video.player.is_some()).clicked() {
                video.toggle_play(ui.ctx());
            }
            ui.monospace(timecode::format(video.playhead));
            let total = RichText::new(format!("/ {}", timecode::format(video.info.duration)));
            ui.label(total.monospace().color(theme::MUTED));
            ui.add_space(16.0);

            let hint = "Start the trimmed video here (I)";
            if ui.button("Set start").on_hover_text(hint).clicked() {
                video.set_start(video.playhead);
            }
            time_field(ui, video, Grab::Start);
            ui.colored_label(theme::MUTED, "to");
            time_field(ui, video, Grab::End);
            let hint = "End the trimmed video here (O)";
            if ui.button("Set end").on_hover_text(hint).clicked() {
                video.set_end(video.playhead);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = ui.add_enabled(can_save, primary("Save trimmed…"));
                save = button
                    .on_hover_text("Save without re-encoding (Ctrl+S)")
                    .on_disabled_hover_text("Move the start or end first")
                    .clicked();
            });
        });
        if save {
            self.ask_output(frame);
        }
    }

    fn status_line(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Open…").on_hover_text("Ctrl+O").clicked() {
                    self.ask_input(frame);
                }
                if let Some(video) = &mut self.video {
                    ui.add_space(8.0);
                    zoom_buttons(ui, video);
                    ui.add_space(8.0);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.status_text(ui)
                });
            });
        });
    }

    fn status_text(&mut self, ui: &mut egui::Ui) {
        if let Some(export) = &self.export {
            if ui.button("Cancel").clicked() {
                export.cancel.store(true, Ordering::Relaxed);
            }
            let bar = egui::ProgressBar::new(export.progress)
                .fill(theme::ACCENT)
                .desired_height(8.0)
                .desired_width(ui.available_width().min(320.0));
            ui.add(bar);
            ui.colored_label(theme::MUTED, "Saving…");
            return;
        }
        if self.opening {
            ui.spinner();
            ui.colored_label(theme::MUTED, "Opening…");
            return;
        }
        match &self.status {
            Status::Saved(path) => {
                if ui.button("Show in folder").clicked() {
                    show_in_folder(path);
                }
                ui.add(egui::Label::new(format!("Saved {}", file_name(path))).truncate());
                return;
            }
            Status::Error(e) => {
                let text = RichText::new(e).color(theme::ERROR);
                ui.add(egui::Label::new(text).truncate());
                return;
            }
            Status::Info(text) => {
                ui.colored_label(theme::MUTED, text);
                return;
            }
            Status::None => {}
        }
        let Some(video) = &self.video else { return };
        if video.keyframes.is_none() {
            ui.spinner();
            ui.colored_label(theme::MUTED, "Finding the points where a cut can start…");
        } else {
            let text = format!(
                "Keeping {}. The start snaps to the tick marks, where a cut needs no re-encoding.",
                timecode::format(video.end - video.start)
            );
            let text = RichText::new(text).small().color(theme::MUTED);
            ui.add(egui::Label::new(text).truncate());
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        let chosen = |app: &Self| app.video.as_ref().map(|v| (v.start, v.end));
        let before = chosen(self);
        let dropped = ctx.input(|i| Some(i.raw.dropped_files.first()?.path().to_owned()));
        if let Some(path) = dropped {
            self.open(path);
        }
        self.shortcuts(&ctx, frame);
        if let Some(video) = &mut self.video {
            video.tick(&ctx);
        }

        if self.video.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.welcome(ui, frame));
        } else {
            egui::Panel::bottom("controls")
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BACKGROUND)
                        .inner_margin(egui::Margin::symmetric(14, 10)),
                )
                .show(ui, |ui| {
                    self.controls(ui, frame);
                    self.status_line(ui, frame);
                });
            let well = egui::Frame::new().fill(theme::WELL);
            egui::CentralPanel::default().frame(well).show(ui, |ui| {
                if let Some(video) = &mut self.video {
                    picture(ui, video);
                }
            });
        }

        if chosen(self) != before {
            self.status = Status::None; // “Saved” is about the previous choice.
        }

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("drop"),
            ));
            let rect = ctx.content_rect();
            painter.rect_filled(rect, 0, Color32::from_black_alpha(190));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop to open",
                egui::TextStyle::Heading.resolve(&ctx.global_style()),
                theme::ACCENT,
            );
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Let a running save stop and tidy up its partial file.
        if let Some(export) = self.export.take() {
            export.cancel.store(true, Ordering::Relaxed);
            let _ = export.thread.join();
        }
    }
}

fn picture(ui: &mut egui::Ui, video: &mut Video) {
    let area = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(area, egui::Sense::click());
    if let Some(texture) = &video.picture {
        let aspect = video.info.aspect();
        let width = area.width().min(area.height() * aspect);
        let rect = Rect::from_center_size(area.center(), vec2(width, width / aspect));
        egui::Image::new(texture).paint_at(ui, rect);
    } else {
        ui.put(
            Rect::from_center_size(area.center(), vec2(32.0, 32.0)),
            egui::Spinner::new(),
        );
    }
    if response.clicked() {
        video.toggle_play(ui.ctx());
    }
}

fn primary(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(theme::ON_ACCENT)).fill(theme::ACCENT)
}

fn play_button(ui: &mut egui::Ui, playing: bool) -> egui::Response {
    let response = ui.add(Button::new("").min_size(vec2(44.0, 32.0)));
    let label = if playing { "Pause" } else { "Play" };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    // Drawn rather than typed, as fonts disagree about these symbols.
    let c = response.rect.center();
    let painter = ui.painter();
    if playing {
        for x in [-4.0, 4.0] {
            let bar = Rect::from_center_size(c + vec2(x, 0.0), vec2(4.0, 13.0));
            painter.rect_filled(bar, 1, theme::TEXT);
        }
    } else {
        let points = vec![
            c + vec2(-4.5, -7.0),
            c + vec2(7.0, 0.0),
            c + vec2(-4.5, 7.0),
        ];
        let shape = egui::Shape::convex_polygon(points, theme::TEXT, egui::Stroke::NONE);
        painter.add(shape);
    }
    response.on_hover_text(format!("{label} (Space)"))
}

/// Laid out from right to left.
fn zoom_buttons(ui: &mut egui::Ui, video: &mut Video) {
    let mut button = |label: &str, enabled: bool, hint: &str| {
        let button = Button::new(label).min_size(vec2(32.0, 32.0));
        let response = ui.add_enabled(enabled, button).on_hover_text(hint);
        response.clicked()
    };
    let (zoomed, closer) = (video.zoom.is_zoomed(), video.zoom.can_zoom_in());
    if button("Fit", zoomed, "Show the whole video (0)") {
        video.zoom.fit();
    }
    if button("+", closer, "Zoom in (+, or scroll on the timeline)") {
        video.zoom_by(2.0);
    }
    if button("−", zoomed, "Zoom out (−)") {
        video.zoom_by(0.5);
    }
}

/// Shows the start or end time, and lets it be typed.
fn time_field(ui: &mut egui::Ui, video: &mut Video, which: Grab) {
    let value = match which {
        Grab::Start => video.start,
        _ => video.end,
    };
    let mut text = match &video.editing {
        Some((field, text)) if *field == which => text.clone(),
        _ => timecode::format(value),
    };
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .font(egui::TextStyle::Monospace)
            .align(egui::Align2::CENTER_CENTER)
            .desired_width(108.0),
    );
    if response.lost_focus() {
        let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
        let typed = timecode::parse(&text).filter(|_| !cancelled);
        video.editing = None;
        // Leaving the field untouched must not move anything.
        if let Some(t) = typed.filter(|_| text != timecode::format(value)) {
            video.pause();
            if which == Grab::Start {
                video.set_start(t);
                video.seek(video.start);
            } else {
                video.set_end(t);
                video.seek(video.end);
            }
            video.zoom.reveal(video.playhead);
        }
    } else if response.has_focus() {
        video.editing = Some((which, text));
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn show_in_folder(path: &Path) {
    let Some(dir) = path.parent() else { return };
    if let Ok(mut child) = std::process::Command::new("xdg-open").arg(dir).spawn() {
        std::thread::spawn(move || child.wait());
    }
}
