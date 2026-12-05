use std::time::Instant;
use gpui_kit as gpui;
use gpui_kit::*;
use super::rect;
use crate::ui::theme::{Tokens, alpha};

struct Ballistics {
    level: f32,
    target: f32,
    change: Instant,
    peak: f32,
    held: Instant,
    clip: bool,
}

#[derive(IntoElement)]
pub struct Meter {
    id: ElementId,
    level: f32,
    color: Hsla,
    clipping: bool,
}

impl Meter {
    /// Level is a normalized displayed amplitude (0–1), not dBFS.
    pub fn new(id: impl Into<ElementId>, level: f32, color: Hsla) -> Self {
        Self { id: id.into(), level: level.clamp(0., 1.), color, clipping: level >= 1. }
    }
    pub fn clipping(mut self, clip: bool) -> Self { self.clipping = clip; self }
}

impl RenderOnce for Meter {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let motion = t.motion;
        let (strong, error) = (t.text.strong, t.error);
        let now = Instant::now();
        let model = window.use_keyed_state(self.id, cx, |_, _| Ballistics {
            level: self.level, target: self.level, change: now, peak: self.level, held: now, clip: self.clipping,
        });
        let (level, peak, peak_alpha, clipped, moving) = model.update(cx, |b, _| {
            let fraction = |duration: std::time::Duration, start: Instant| {
                if duration.is_zero() { 1. } else { (now.duration_since(start).as_secs_f32() / duration.as_secs_f32()).min(1.) }
            };
            let current = (b.level * (1. - fraction(motion.meter_release, b.change))).max(b.target);
            if self.level != b.target {
                b.level = self.level.max(current);
                b.target = self.level;
                b.change = now;
            }
            let hold_over = now.duration_since(b.held) >= motion.peak_hold;
            if self.level >= b.peak || (hold_over && fraction(motion.peak_hold + motion.peak_fade, b.held) == 1.) {
                b.peak = self.level;
                b.held = now;
                b.clip = self.clipping;
            }
            let fade = if hold_over { 1. - fraction(motion.peak_fade, b.held + motion.peak_hold) } else { 1. };
            let level = b.target.max(b.level * (1. - fraction(motion.meter_release, b.change)));
            (level, b.peak, fade, b.clip, level > b.target || b.peak > b.target && fade > 0.)
        });
        if moving { window.request_animation_frame(); }
        canvas(|_, _, _| (), move |bounds, (), window, _| {
            let bottom = bounds.bottom();
            let fill = bounds.size.height * level;
            rect(window, point(bounds.left(), bottom - fill), size(px(2.), fill), px(0.), alpha(self.color, 0.6));
            if peak > 0. && peak_alpha > 0. {
                let y = (bottom - bounds.size.height * peak).min(bottom - px(1.));
                rect(window, point(bounds.left(), y), size(px(2.), px(1.)), px(0.),
                    if clipped { alpha(error, peak_alpha) } else { alpha(strong, peak_alpha * 0.7) });
            }
        }).w(px(2.)).h_full()
    }
}
