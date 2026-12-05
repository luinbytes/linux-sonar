use std::{cell::Cell, rc::Rc, time::Instant};
use gpui_kit as gpui;
use gpui_kit::{prelude::FluentBuilder as _, *};
use super::{Change, Tooltip, paint_ring, rect};
use crate::ui::theme::{Tokens, Type, alpha, ease_out, over};

struct MotionState { from: [f32; 2], to: [f32; 2], start: Instant }

#[derive(IntoElement)]
pub struct Switch {
    id: ElementId, checked: bool, disabled: bool,
    label: Option<SharedString>, name: Option<SharedString>, tooltip: Option<SharedString>,
    focus: Option<FocusHandle>, change: Option<Change<bool>>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self { id: id.into(), checked, disabled: false, label: None, name: None, tooltip: None, focus: None, change: None }
    }
    pub fn label(mut self, label: impl Into<SharedString>) -> Self { self.label = Some(label.into()); self }
    pub fn accessibility_label(mut self, name: impl Into<SharedString>) -> Self { self.name = Some(name.into()); self }
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self { self.tooltip = Some(text.into()); self }
    pub fn disabled(mut self, disabled: bool) -> Self { self.disabled = disabled; self }
    pub fn focus(mut self, focus: &FocusHandle) -> Self { self.focus = Some(focus.clone()); self }
    pub fn on_change(mut self, change: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self { self.change = Some(Rc::new(change)); self }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let disabled = self.disabled;
        let hover = window.use_keyed_state((self.id.clone(), "switch-pointer"), cx,
            |_, _| Rc::new(Cell::new((false, false)))).read(cx).clone();
        let (hot, held) = hover.get();
        let (hot, held) = (!disabled && hot, !disabled && held);
        let to = [if checked { 1. } else { 0. }, if held { 1. } else { 0. }];
        let motion = window.use_keyed_state((self.id.clone(), "switch-motion"), cx,
            |_, _| MotionState { from: to, to, start: Instant::now() });
        let focus = self.focus.unwrap_or_else(|| window.use_keyed_state((self.id.clone(), "switch-focus"), cx,
            |_, cx| cx.focus_handle()).read(cx).clone());
        let full = Tokens::get(cx).motion.switch;
        let [travel, squash] = motion.update(cx, |state, _| {
            let elapsed = state.start.elapsed();
            let previous = if elapsed < full {
                let progress = ease_out(elapsed.as_secs_f32() / full.as_secs_f32());
                std::array::from_fn(|i| state.from[i] + (state.to[i] - state.from[i]) * progress)
            } else { state.to };
            if state.to != to { *state = MotionState { from: previous, to, start: Instant::now() }; }
            if previous != to && !full.is_zero() { window.request_animation_frame(); }
            if full.is_zero() { to } else { previous }
        });
        let t = Tokens::get(cx);
        let off = if held { over(t.surface.press, t.surface.raised) } else { t.surface.raised };
        let on = if held { over(alpha(t.accent, 0.8), t.surface.window) }
            else if hot { over(alpha(t.text.primary, 0.08), t.accent) } else { t.accent };
        let track = over(alpha(on, travel), off);
        let outline = alpha(if hot { alpha(t.text.primary, 0.3) } else { t.border.control }, 1. - travel);
        let idle_thumb = if hot { t.text.primary } else { t.text.secondary };
        let thumb = over(alpha(t.text.strong, travel), idle_thumb);
        let focus_color = t.focus;
        let focused = focus.is_focused(window);
        let label = self.label;
        let track = canvas(|_, _, _| (), move |bounds, (), window, _| {
            let origin = bounds.origin + point(px(0.), px(4.));
            let bounds = Bounds::new(origin, size(px(36.), px(20.)));
            window.paint_quad(quad(bounds, Corners::all(px(10.)), track, Edges::all(px(1.)), outline, BorderStyle::Solid));
            let width = 14. + 2. * squash;
            let x = 3. + (30. - width) * travel;
            rect(window, origin + point(px(x), px(3.)), size(px(width), px(14.)), px(7.), thumb);
            if focused { paint_ring(window, bounds, px(10.), px(3.), focus_color); }
        }).w(px(36.)).h(px(28.)).flex_none().when(disabled, |el| el.opacity(0.4));
        let mut el = Type::Label.style(div(), t).flex().items_center().gap(t.space.sm).h(t.space.button)
            .text_color(if disabled { t.text.disabled } else if checked { t.text.strong } else { t.text.primary })
            .child(track).children(label.clone()).id(self.id).role(Role::Switch)
            .aria_toggled(if checked { Toggled::True } else { Toggled::False })
            .when_some(self.name.or(label), |el, name| el.aria_label(name));
        if !disabled {
            let down = hover.clone();
            let up = hover.clone();
            let out = hover.clone();
            el = el.track_focus(&focus).tab_stop(true).cursor_pointer()
                .on_hover(move |hot, window, _| { hover.set((*hot, hover.get().1)); window.refresh(); })
                .on_mouse_down(MouseButton::Left, move |_, win, _| { down.set((true, true)); win.refresh(); })
                .on_mouse_up(MouseButton::Left, move |_, win, _| { up.set((true, false)); win.refresh(); })
                .on_mouse_up_out(MouseButton::Left, move |_, win, _| { out.set((false, false)); win.refresh(); });
            if let Some(change) = self.change {
                let a11y = change.clone();
                el = el.on_click(move |event, window, cx| {
                    if !matches!(event, ClickEvent::Keyboard(key) if key.button == KeyboardButton::Enter) {
                        change(!checked, window, cx);
                    }
                }).on_a11y_action(AccessibleAction::Click, move |_, window, cx| a11y(!checked, window, cx));
            }
        }
        if let Some(text) = self.tooltip { el = Tooltip::new(text).attach(el, cx); }
        el
    }
}
