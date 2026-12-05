use std::{cell::Cell, rc::Rc, time::Instant};
use gpui_kit::*;
use crate::ui::theme::{Tokens, Type, ease_out};

#[derive(Default)]
struct LastTooltip(Rc<Cell<Option<Instant>>>);
impl Global for LastTooltip {}

pub struct Tooltip { text: SharedString, shown: Instant, dismissed: Option<Rc<Cell<Option<Instant>>>> }

impl Tooltip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), shown: Instant::now(), dismissed: None }
    }

    pub fn attach(self, target: Stateful<Div>, cx: &mut App) -> Stateful<Div> {
        if !cx.has_global::<LastTooltip>() { cx.set_global(LastTooltip::default()); }
        let t = Tokens::get(cx);
        let delay = if cx.global::<LastTooltip>().0.get().is_some_and(|last| last.elapsed() < t.motion.tooltip_neighbor) {
            t.motion.instant
        } else { t.motion.tooltip_delay };
        let clock = cx.global::<LastTooltip>().0.clone();
        let text = self.text.clone();
        target.aria_description(text.clone()).tooltip_show_delay(delay).tooltip(move |_, cx| {
            cx.new(|_| Self { text: text.clone(), shown: Instant::now(), dismissed: Some(clock.clone()) }).into()
        })
    }
}

impl Drop for Tooltip {
    fn drop(&mut self) {
        if let Some(clock) = &self.dismissed { clock.set(Some(Instant::now())); }
    }
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        let duration = t.motion.tooltip_fade;
        let elapsed = self.shown.elapsed();
        let opacity = if elapsed < duration {
            window.request_animation_frame();
            ease_out(elapsed.as_secs_f32() / duration.as_secs_f32())
        } else { 1. };
        Type::Small.style(div(), t).max_w(px(240.)).rounded(t.radius.control).bg(t.surface.raised)
            .border_1().border_color(t.border.hairline).shadow(t.shadow()).py(px(6.)).px(t.space.sm)
            .text_color(t.text.primary).opacity(opacity).child(self.text.clone())
    }
}
