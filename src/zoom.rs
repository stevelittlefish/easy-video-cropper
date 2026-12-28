//! Which part of the video the timeline is showing.

/// Closest zoom, in frames across the whole timeline.
const MIN_FRAMES: f64 = 12.0;

#[derive(Clone, Debug)]
pub struct Zoom {
    duration: f64,
    min_span: f64,
    from: f64,
    span: f64,
}

impl Zoom {
    pub fn new(duration: f64, frame_len: f64) -> Self {
        Self {
            duration,
            min_span: (MIN_FRAMES * frame_len).min(duration),
            from: 0.0,
            span: duration,
        }
    }

    pub fn from(&self) -> f64 {
        self.from
    }

    pub fn to(&self) -> f64 {
        self.from + self.span
    }

    pub fn span(&self) -> f64 {
        self.span
    }

    pub fn is_zoomed(&self) -> bool {
        self.span < self.duration
    }

    pub fn can_zoom_in(&self) -> bool {
        self.span > self.min_span
    }

    pub fn contains(&self, t: f64) -> bool {
        // Forgiving, so a mark exactly on the edge isn't lost to rounding.
        let slack = self.span * 1e-6;
        (self.from - slack..=self.to() + slack).contains(&t)
    }

    /// Zooms in (`factor` > 1) or out, keeping `anchor` in the same place.
    pub fn zoom(&mut self, factor: f64, anchor: f64) {
        let place = ((anchor - self.from) / self.span).clamp(0.0, 1.0);
        self.span = (self.span / factor).clamp(self.min_span, self.duration);
        self.move_to(anchor - place * self.span);
    }

    pub fn fit(&mut self) {
        self.span = self.duration;
        self.from = 0.0;
    }

    pub fn pan(&mut self, by: f64) {
        self.move_to(self.from + by);
    }

    pub fn center_on(&mut self, t: f64) {
        self.move_to(t - self.span / 2.0);
    }

    /// Brings `t` into view, if it isn't already.
    pub fn reveal(&mut self, t: f64) {
        if !self.contains(t) {
            self.center_on(t);
        }
    }

    /// Moves on so that playback which just ran off the edge has room ahead.
    pub fn turn_page(&mut self, t: f64) {
        self.move_to(t - self.span * 0.05);
    }

    fn move_to(&mut self, from: f64) {
        self.from = from.clamp(0.0, self.duration - self.span);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_anchor_in_place() {
        let mut z = Zoom::new(100.0, 0.04);
        z.zoom(4.0, 60.0);
        assert_eq!((z.from(), z.span()), (45.0, 25.0));
        z.zoom(0.5, 60.0);
        assert_eq!((z.from(), z.span()), (30.0, 50.0));
    }

    #[test]
    fn stays_within_the_video() {
        let mut z = Zoom::new(100.0, 0.04);
        assert!(!z.is_zoomed());
        z.zoom(1e9, 100.0);
        assert!(!z.can_zoom_in());
        assert!((z.span() - 0.48).abs() < 1e-9 && (z.to() - 100.0).abs() < 1e-9);
        z.pan(5.0);
        assert!(z.to() <= 100.0 + 1e-9);
        z.pan(-500.0);
        assert_eq!(z.from(), 0.0);
        z.zoom(1e-9, 0.2);
        assert_eq!((z.from(), z.span()), (0.0, 100.0));
        assert!(!z.is_zoomed());
    }

    #[test]
    fn reveals_only_when_needed() {
        let mut z = Zoom::new(100.0, 0.04);
        z.zoom(10.0, 0.0);
        z.reveal(10.0);
        assert_eq!(z.from(), 0.0);
        z.reveal(50.0);
        assert_eq!(z.from(), 45.0);
    }

    #[test]
    fn copes_with_a_video_shorter_than_the_closest_zoom() {
        let mut z = Zoom::new(0.1, 0.04);
        z.zoom(3.0, 0.05);
        assert_eq!((z.from(), z.span()), (0.0, 0.1));
    }
}
