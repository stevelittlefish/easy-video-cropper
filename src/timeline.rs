//! The filmstrip with its two trim handles and playhead.

use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};

pub const STRIP_HEIGHT: f32 = 60.0;
const HANDLE_WIDTH: f32 = 14.0;
const KNOB_SPACE: f32 = 10.0;
const TICK_SPACE: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Grab {
    Start,
    End,
    Playhead,
}

pub struct View<'a> {
    pub duration: f64,
    pub start: f64,
    pub end: f64,
    pub playhead: f64,
    pub thumbs: &'a [Option<egui::TextureHandle>],
    pub aspect: f32,
    /// Where the start handle may land.
    pub ticks: &'a mut dyn Iterator<Item = f64>,
}

pub struct Output {
    /// What is being dragged, and the time under the pointer.
    pub dragging: Option<(Grab, f64)>,
    pub pressed: bool,
    pub released: bool,
}

pub fn show(ui: &mut egui::Ui, grabbed: &mut Option<Grab>, view: View) -> Output {
    let size = vec2(ui.available_width(), KNOB_SPACE + STRIP_HEIGHT + TICK_SPACE);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let strip = Rect::from_min_size(
        rect.min + vec2(HANDLE_WIDTH, KNOB_SPACE),
        vec2(rect.width() - 2.0 * HANDLE_WIDTH, STRIP_HEIGHT),
    );
    let x_of = |t: f64| strip.left() + (t / view.duration) as f32 * strip.width();
    let t_of =
        |x: f32| ((x - strip.left()) as f64 / strip.width() as f64).clamp(0.0, 1.0) * view.duration;

    // Handles sit just outside the part that is kept, so they never hide it.
    let column = |x: f32| {
        Rect::from_min_size(
            Pos2::new(x, strip.top() - 3.0),
            vec2(HANDLE_WIDTH, STRIP_HEIGHT + 6.0),
        )
    };
    let start_handle = column(x_of(view.start) - HANDLE_WIDTH);
    let end_handle = column(x_of(view.end));

    let hit = |p: Pos2| {
        let near = |r: Rect| r.expand2(vec2(4.0, 6.0)).contains(p);
        if near(start_handle) {
            Grab::Start
        } else if near(end_handle) {
            Grab::End
        } else {
            Grab::Playhead
        }
    };

    let mut out = Output {
        dragging: None,
        pressed: false,
        released: false,
    };
    if response.is_pointer_button_down_on() {
        let (origin, now) = ui.input(|i| (i.pointer.press_origin(), i.pointer.latest_pos()));
        if let (Some(origin), Some(now)) = (origin, now) {
            out.pressed = grabbed.is_none();
            let grab = *grabbed.get_or_insert_with(|| hit(origin));
            // Keep the handle where it was picked up instead of jumping.
            let x = match grab {
                Grab::Start => now.x + HANDLE_WIDTH / 2.0,
                Grab::End => now.x - HANDLE_WIDTH / 2.0,
                Grab::Playhead => now.x,
            };
            let moved = (now - origin).length() > 2.0;
            if grab == Grab::Playhead || moved {
                out.dragging = Some((grab, t_of(x)));
            }
        }
    } else if grabbed.take().is_some() {
        out.released = true;
    } else if response.clicked() {
        // A tap can press and release within one frame, never seen as held.
        let tapped = response.interact_pointer_pos();
        if let Some(p) = tapped.filter(|&p| hit(p) == Grab::Playhead) {
            out.pressed = true;
            out.released = true;
            out.dragging = Some((Grab::Playhead, t_of(p.x)));
        }
    }
    let hot = grabbed.or_else(|| response.hover_pos().map(hit));
    if matches!(hot, Some(Grab::Start | Grab::End)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    let painter = ui.painter_at(rect);
    let square = CornerRadius::ZERO;
    painter.rect_filled(strip, square, theme::WELL);

    // Filmstrip: as many tiles as fit, each showing the nearest thumbnail.
    let tile_width = (STRIP_HEIGHT * view.aspect).max(8.0);
    let clipped = painter.with_clip_rect(strip);
    let mut x = strip.left();
    while x < strip.right() && !view.thumbs.is_empty() {
        let tile = Rect::from_min_size(Pos2::new(x, strip.top()), vec2(tile_width, STRIP_HEIGHT));
        let at = (tile.center().x - strip.left()) / strip.width();
        let i = ((at * view.thumbs.len() as f32) as usize).min(view.thumbs.len() - 1);
        if let Some(texture) = &view.thumbs[i] {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            clipped.image(texture.id(), tile, uv, Color32::WHITE);
        }
        x += tile_width;
    }

    // Dim what will be cut away.
    let dim = Color32::from_black_alpha(185);
    let (x0, x1) = (x_of(view.start), x_of(view.end));
    painter.rect_filled(strip.with_max_x(x0), square, dim);
    painter.rect_filled(strip.with_min_x(x1), square, dim);

    // Keyframe ticks, unless they'd be too dense to mean anything.
    let ticks: Vec<f32> = view.ticks.map(x_of).collect();
    if ticks.len() > 1 && strip.width() / ticks.len() as f32 > 5.0 {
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
    for bar in [
        frame.with_max_y(strip.top()),
        frame.with_min_y(strip.bottom()),
    ] {
        painter.rect_filled(bar, square, theme::ACCENT);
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
    for (handle, corners, which) in [
        (start_handle, left, Grab::Start),
        (end_handle, right, Grab::End),
    ] {
        let fill = if hot == Some(which) {
            theme::ACCENT_HOT
        } else {
            theme::ACCENT
        };
        painter.rect_filled(handle, corners, fill);
        let grip = Rect::from_center_size(handle.center(), vec2(2.0, 18.0));
        painter.rect_filled(grip, 1, theme::ON_ACCENT);
    }

    // Playhead, outlined so it shows against any picture.
    let x = x_of(view.playhead);
    let line = Rect::from_min_max(
        Pos2::new(x - 1.0, rect.top() + 4.0),
        Pos2::new(x + 1.0, strip.bottom() + 3.0),
    );
    let outline = Stroke::new(1.0, Color32::from_black_alpha(160));
    painter.rect(line, 1, Color32::WHITE, outline, StrokeKind::Outside);
    painter.circle(Pos2::new(x, rect.top() + 5.0), 4.5, Color32::WHITE, outline);
    out
}
