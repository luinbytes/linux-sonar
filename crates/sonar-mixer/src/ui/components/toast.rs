use std::{collections::VecDeque, rc::Rc, time::{Duration, Instant}};
use gpui_kit::{component::live_region::LiveRegion, prelude::FluentBuilder as _, *};
use super::{Activate, Button, ButtonKind, Icon, Tooltip, icon};
use crate::ui::theme::{Motion, Tokens, Type, ease_out};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind { Info, Success, Error }

#[derive(Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: SharedString,
    action: Option<(SharedString, Activate)>,
}

impl Toast {
    pub fn new(kind: ToastKind, message: impl Into<SharedString>) -> Self { Self { kind, message: message.into(), action: None } }
    pub fn info(message: impl Into<SharedString>) -> Self { Self::new(ToastKind::Info, message) }
    pub fn success(message: impl Into<SharedString>) -> Self { Self::new(ToastKind::Success, message) }
    pub fn error(message: impl Into<SharedString>) -> Self { Self::new(ToastKind::Error, message) }
    pub fn action(mut self, label: impl Into<SharedString>, call: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.action = Some((label.into(), Rc::new(call))); self
    }
}

#[derive(Default)]
pub struct ToastStack {
    current: Option<(Toast, Instant)>,
    queue: VecDeque<Toast>,
    leaving: Option<Instant>,
}

impl ToastStack {
    pub fn push(&mut self, toast: Toast, fade: Duration) {
        if self.current.as_ref().is_some_and(|(old, _)| old.message == toast.message)
            || self.queue.iter().any(|old| old.message == toast.message) { return; }
        if self.current.is_none() { self.current = Some((toast, Instant::now())); return; }
        if self.queue.len() == 3 {
            if let Some(index) = self.queue.iter().position(|queued| queued.kind != ToastKind::Error) { self.queue.remove(index); }
            else if toast.kind == ToastKind::Error { self.queue.pop_front(); }
            else { return; }
        }
        if toast.kind == ToastKind::Error {
            self.queue.push_front(toast);
            if self.current.as_ref().is_some_and(|(old, _)| old.kind != ToastKind::Error) { self.dismiss(fade); }
        } else { self.queue.push_back(toast); }
    }

    pub fn dismiss(&mut self, fade: Duration) {
        if self.current.is_none() || self.leaving.is_some() { return; }
        if fade.is_zero() { self.advance(); } else { self.leaving = Some(Instant::now()); }
    }

    pub fn deadline(&self, motion: &Motion) -> Option<Instant> {
        let (toast, shown) = self.current.as_ref()?;
        if let Some(leaving) = self.leaving { return Some(leaving + motion.toast_fade); }
        match toast.kind {
            ToastKind::Error => None,
            ToastKind::Info => Some(*shown + motion.toast_fade + motion.toast_info),
            ToastKind::Success => Some(*shown + motion.toast_fade + motion.toast_success),
        }
    }

    pub fn tick(&mut self, motion: &Motion) -> bool {
        if !self.deadline(motion).is_some_and(|deadline| deadline <= Instant::now()) { return false; }
        if self.leaving.is_some() { self.advance(); } else { self.dismiss(motion.toast_fade); }
        true
    }

    fn advance(&mut self) {
        self.current = self.queue.pop_front().map(|next| (next, Instant::now()));
        self.leaving = None;
    }

    pub fn visible(&self) -> Option<VisibleToast> {
        let (toast, shown) = self.current.as_ref()?;
        Some(VisibleToast { toast: toast.clone(), shown: *shown, leaving: self.leaving })
    }
}

pub struct VisibleToast { toast: Toast, shown: Instant, leaving: Option<Instant> }

impl VisibleToast {
    pub fn render(self, window: &mut Window, cx: &mut App,
        dismiss: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
        let Self { toast, shown, leaving } = self;
        let t = Tokens::get(cx);
        let error = toast.kind == ToastKind::Error;
        let duration = t.motion.toast_fade;
        let opacity = if duration.is_zero() { 1. } else if let Some(leaving) = leaving {
            if leaving.elapsed() < duration { window.request_animation_frame(); }
            1. - ease_out((leaving.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.))
        } else if shown.elapsed() < duration {
            window.request_animation_frame();
            ease_out(shown.elapsed().as_secs_f32() / duration.as_secs_f32())
        } else { 1. };
        let message = toast.message;
        let mut el = Type::Body.style(div(), t).h(t.space.status).max_w(px(360.))
            .min_w_0().flex().items_center().gap(t.space.sm).pl(t.space.md).pr(t.space.xs)
            .bg(t.surface.raised).border_1().border_color(t.border.hairline).rounded(t.radius.card).opacity(opacity)
            .when(error, |el| el.child(icon(Icon::Warning, px(14.)).text_color(t.error)))
            .child({
                let region = LiveRegion::new("message", message.clone()).flex_1().min_w_0().truncate();
                if error { region.assertive() } else { region }
            })
            .when_some(toast.action, |el, (label, call)| el.child(Button::new("toast-action").kind(ButtonKind::Text)
                .label(label).on_click(move |window, cx| call(window, cx))))
            .when(error, |el| el.child(Button::new("toast-dismiss").icon(Icon::Close)
                .accessibility_label("Dismiss notification").on_click(dismiss)))
            .id("toast");
        el = Tooltip::new(message).attach(el, cx);
        el.into_any_element()
    }
}
