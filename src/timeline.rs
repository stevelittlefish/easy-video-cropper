//! The filmstrip with its two trim handles, playhead and zoom.

use crate::theme;
use crate::zoom::Zoom;
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};

pub const STRIP_HEIGHT: f32 = 60.0;
const HANDLE_WIDTH: f32 = 14.0;
const KNOB_SPACE: f32 = 10.0;
const TICK_SPACE: f32 = 12.0;
/// The bar below the filmstrip that shows which part is zoomed in on.
const BAR_HEIGHT: f32 = 8.0;
/// Dragging this far past the edge scrolls at full speed.
const EDGE: f32 = 24.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Grab {
    Start,
    End,
    Playhead,
    /// The bar that scrolls a zoomed timeline.
    Bar,
}

pub struct View<'a> {
    pub duration: f64,
    pub start: f64,
    pub end: f64,
    pub playhead: f64,
    /// The best picture for a tile, given its middle and its length in time.
    pub thumb: &'a dyn Fn(f64, f64) -> Option<egui::TextureId>,
    pub aspect: f32,
    /// Where the start handle may land.
    pub ticks: &'a mut dyn Iterator<Item = f64>,
}

/// The filmstrip's tiles: tile `i` covers `i * step` to `(i + 1) * step`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tiles {
    pub first: usize,
    pub count: usize,
    pub step: f64,
}

impl Tiles {
    /// Tiles are fixed in time, not on screen, so they move when scrolling.
    fn covering(from: f64, to: f64, width: f32, aspect: f32) -> Self {
        let step = (to - from) * (tile_width(aspect) / width) as f64;
        let first = (from / step) as usize;
        let count = ((to / step).ceil() as usize).saturating_sub(first);
        Self { first, count, step }
    }

    /// The time in the middle of tile `i`.
    pub fn time(&self, i: usize) -> f64 {
        (i as f64 + 0.5) * self.step
    }
}

pub struct Output {
    /// What is being dragged, and the time under the pointer.
    pub dragging: Option<(Grab, f64)>,
    /// A handle or the playhead was picked up or let go.
    pub pressed: bool,
    pub released: bool,
    pub tiles: Tiles,
}

pub fn show(ui: &mut egui::Ui, grabbed: &mut Option<Grab>, zoom: &mut Zoom, view: View) -> Output {
    let height = KNOB_SPACE + STRIP_HEIGHT + TICK_SPACE + BAR_HEIGHT;
    let size = vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let strip = Rect::from_min_size(
        rect.min + vec2(HANDLE_WIDTH, KNOB_SPACE),
        vec2(rect.width() - 2.0 * HANDLE_WIDTH, STRIP_HEIGHT),
    );
    let bar = strip
        .with_min_y(rect.bottom() - BAR_HEIGHT)
        .with_max_y(rect.bottom());

    match grabbed {
        Some(Grab::Bar) => {
            let moved = ui.input(|i| i.pointer.delta().x) / bar.width();
            zoom.pan(moved as f64 * view.duration);
        }
        Some(_) => scroll_at_edges(ui, zoom, strip),
        None if response.hovered() => scroll(ui, zoom, strip),
        None => {}
    }

    let (from, to, span) = (zoom.from(), zoom.to(), zoom.span());
    let x_of = |t: f64| strip.left() + ((t - from) / span) as f32 * strip.width();
    let t_of = |x: f32| time_at(zoom, strip, x);

    // Handles sit just outside the part that is kept, so they never hide it.
    let column = |x: f32| {
        Rect::from_min_size(
            Pos2::new(x, strip.top() - 3.0),
            vec2(HANDLE_WIDTH, STRIP_HEIGHT + 6.0),
        )
    };
    let start_handle = column(x_of(view.start) - HANDLE_WIDTH);
    let end_handle = column(x_of(view.end));
    let (show_start, show_end) = (zoom.contains(view.start), zoom.contains(view.end));

    let zoomed = zoom.is_zoomed();
    let hit = |p: Pos2| {
        let near = |r: Rect| r.expand2(vec2(4.0, 6.0)).contains(p);
        if zoomed && p.y >= bar.top() - 2.0 {
            Grab::Bar
        } else if show_start && near(start_handle) {
            Grab::Start
        } else if show_end && near(end_handle) {
            Grab::End
        } else {
            Grab::Playhead
        }
    };

    let mut out = Output {
        dragging: None,
        pressed: false,
        released: false,
        tiles: Tiles::covering(from, to, strip.width(), view.aspect),
    };
    // Where on the bar the pointer asks to go, if not already there.
    let mut jump = None;
    let mut jump_to = |p: Pos2| {
        let t = ((p.x - bar.left()) / bar.width()) as f64 * view.duration;
        jump = Some(t).filter(|&t| !zoom.contains(t));
    };
    if response.is_pointer_button_down_on() {
        let (origin, now) = ui.input(|i| (i.pointer.press_origin(), i.pointer.latest_pos()));
        if let (Some(origin), Some(now)) = (origin, now) {
            let fresh = grabbed.is_none();
            let grab = *grabbed.get_or_insert_with(|| hit(origin));
            let moved = (now - origin).length() > 2.0;
            // Keep the handle where it was picked up instead of jumping.
            match grab {
                Grab::Start if moved => {
                    out.dragging = Some((grab, t_of(now.x + HANDLE_WIDTH / 2.0)));
                }
                Grab::End if moved => {
                    out.dragging = Some((grab, t_of(now.x - HANDLE_WIDTH / 2.0)));
                }
                Grab::Playhead => out.dragging = Some((grab, t_of(now.x))),
                Grab::Bar if fresh => jump_to(origin),
                _ => {}
            }
            out.pressed = fresh && grab != Grab::Bar;
        }
    } else if let Some(grab) = grabbed.take() {
        out.released = grab != Grab::Bar;
    } else if response.clicked()
        && let Some(p) = response.interact_pointer_pos()
    {
        // A tap can press and release within one frame, never seen as held.
        match hit(p) {
            Grab::Playhead => {
                out.pressed = true;
                out.released = true;
                out.dragging = Some((Grab::Playhead, t_of(p.x)));
            }
            Grab::Bar => jump_to(p),
            _ => {}
        }
    }
    let hot = grabbed.or_else(|| response.hover_pos().map(hit));
    if matches!(hot, Some(Grab::Start | Grab::End)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    let painter = ui.painter_at(rect);
    let square = CornerRadius::ZERO;
    painter.rect_filled(strip, square, theme::WELL);

    let clipped = painter.with_clip_rect(strip);
    let tiles = out.tiles;
    for i in tiles.first..tiles.first + tiles.count {
        let left = Pos2::new(x_of(i as f64 * tiles.step), strip.top());
        let tile = Rect::from_min_size(left, vec2(tile_width(view.aspect), STRIP_HEIGHT));
        if let Some(texture) = (view.thumb)(tiles.time(i).min(view.duration), tiles.step) {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            clipped.image(texture, tile, uv, Color32::WHITE);
        }
    }

    // Dim what will be cut away.
    let dim = Color32::from_black_alpha(185);
    let (x0, x1) = (
        x_of(view.start.clamp(from, to)),
        x_of(view.end.clamp(from, to)),
    );
    painter.rect_filled(strip.with_max_x(x0), square, dim);
    painter.rect_filled(strip.with_min_x(x1), square, dim);

    // Keyframe ticks, unless they'd be too dense to mean anything.
    let in_view = |t: &f64| zoom.contains(*t);
    let ticks: Vec<f32> = view.ticks.filter(in_view).map(x_of).collect();
    if strip.width() / ticks.len().max(1) as f32 > 5.0 {
        let y = strip.bottom() + 5.0;
        for x in ticks {
            painter.vline(x, y..=y + 4.0, Stroke::new(1.0, theme::FAINT));
        }
    }

    // The frame around the part that is kept.
    let frame = Rect::from_min_max(
        Pos2::new(x0, start_handle.top()),
        Pos2::new(x1, start_handle.bottom()),
    );
    for edge in [
        frame.with_max_y(strip.top()),
        frame.with_min_y(strip.bottom()),
    ] {
        painter.rect_filled(edge, square, theme::ACCENT);
    }
    let r = 5;
    let left = CornerRadius {
        nw: r,
        sw: r,
        ne: 0,
        se: 0,
    };
    let right = CornerRadius {
        ne: r,
        se: r,
        nw: 0,
        sw: 0,
    };
    for (handle, corners, which, visible) in [
        (start_handle, left, Grab::Start, show_start),
        (end_handle, right, Grab::End, show_end),
    ] {
        if !visible {
            continue;
        }
        let fill = if hot == Some(which) {
            theme::ACCENT_HOT
        } else {
            theme::ACCENT
        };
        painter.rect_filled(handle, corners, fill);
        let grip = Rect::from_center_size(handle.center(), vec2(2.0, 18.0));
        painter.rect_filled(grip, 1, theme::ON_ACCENT);
    }

    if zoomed {
        paint_bar(&painter, bar, zoom, &view, hot == Some(Grab::Bar));
    }
    if zoom.contains(view.playhead) {
        paint_playhead(&painter, x_of(view.playhead), rect.top(), strip.bottom());
    }

    if let Some(t) = jump {
        zoom.center_on(t);
        ui.ctx().request_repaint();
    }
    out
}

fn tile_width(aspect: f32) -> f32 {
    (STRIP_HEIGHT * aspect).max(8.0)
}

fn time_at(zoom: &Zoom, strip: Rect, x: f32) -> f64 {
    let place = ((x - strip.left()) / strip.width()).clamp(0.0, 1.0);
    zoom.from() + place as f64 * zoom.span()
}

/// The wheel zooms around the pointer; sideways (or with Shift) it scrolls.
fn scroll(ui: &egui::Ui, zoom: &mut Zoom, strip: Rect) {
    let (wheel, pinch, pointer) = ui.input(|i| {
        (
            i.smooth_scroll_delta(),
            i.zoom_delta(),
            i.pointer.hover_pos(),
        )
    });
    let Some(pointer) = pointer else { return };
    if wheel.x.abs() > wheel.y.abs() {
        zoom.pan(-(wheel.x / strip.width()) as f64 * zoom.span());
        return;
    }
    let factor = (wheel.y as f64 / 100.0).exp() * pinch as f64;
    if factor != 1.0 {
        zoom.zoom(factor, time_at(zoom, strip, pointer.x));
    }
}

/// Keeps going when something is dragged past the end of what's in view.
fn scroll_at_edges(ui: &egui::Ui, zoom: &mut Zoom, strip: Rect) {
    let (pointer, dt) = ui.input(|i| (i.pointer.latest_pos(), i.stable_dt.min(0.1)));
    let Some(x) = pointer.map(|p| p.x).filter(|_| zoom.is_zoomed()) else {
        return;
    };
    let past = (x - strip.right()).max(0.0) - (strip.left() - x).max(0.0);
    if past != 0.0 {
        let speed = (past / EDGE).clamp(-1.0, 1.0);
        zoom.pan((speed * dt) as f64 * zoom.span());
        ui.ctx().request_repaint();
    }
}

fn paint_bar(painter: &egui::Painter, bar: Rect, zoom: &Zoom, view: &View, hot: bool) {
    let x_of = |t: f64| bar.left() + (t / view.duration) as f32 * bar.width();
    let track = bar.shrink2(vec2(0.0, 2.0));
    painter.rect_filled(track, 2, theme::WELL);
    let kept = track
        .with_min_x(x_of(view.start))
        .with_max_x(x_of(view.end));
    painter.rect_filled(kept, 2, theme::ACCENT.gamma_multiply(0.45));

    // Never too small to see.
    let half = ((x_of(zoom.to()) - x_of(zoom.from())) / 2.0).max(8.0);
    let middle = x_of(zoom.from() + zoom.span() / 2.0);
    let middle = middle.clamp(bar.left() + half, bar.right() - half);
    let shown = bar.with_min_x(middle - half).with_max_x(middle + half);
    painter.rect_filled(shown, 4, if hot { theme::TEXT } else { theme::MUTED });
}

/// Outlined, so it shows against any picture.
fn paint_playhead(painter: &egui::Painter, x: f32, top: f32, bottom: f32) {
    let line = Rect::from_min_max(
        Pos2::new(x - 1.0, top + 4.0),
        Pos2::new(x + 1.0, bottom + 3.0),
    );
    let outline = Stroke::new(1.0, Color32::from_black_alpha(160));
    painter.rect(line, 1, Color32::WHITE, outline, StrokeKind::Outside);
    painter.circle(Pos2::new(x, top + 5.0), 4.5, Color32::WHITE, outline);
}
