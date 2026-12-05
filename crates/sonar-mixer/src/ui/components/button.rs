use std::rc::Rc;
use gpui_kit as gpui;
use gpui_kit::{prelude::FluentBuilder as _, *};

use super::{Activate, Icon, Tooltip, icon, ring};
use crate::ui::theme::{Tokens, Type, alpha, over};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonKind { #[default] Ghost, Secondary, Primary, Destructive, Text }

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: Option<SharedString>,
    name: Option<SharedString>,
    tooltip: Option<SharedString>,
    kind: ButtonKind,
    icon: Option<Icon>,
    focus: Option<FocusHandle>,
    width: Option<Pixels>,
    disabled: bool,
    pressed: Option<bool>,
    muted: bool,
    on_click: Option<Activate>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self { id: id.into(), label: None, name: None, tooltip: None, kind: ButtonKind::Ghost,
            icon: None, focus: None, width: None, disabled: false, pressed: None, muted: false, on_click: None }
    }
    pub fn label(mut self, value: impl Into<SharedString>) -> Self { self.label = Some(value.into()); self }
    pub fn accessibility_label(mut self, value: impl Into<SharedString>) -> Self { self.name = Some(value.into()); self }
    pub fn tooltip(mut self, value: impl Into<SharedString>) -> Self { self.tooltip = Some(value.into()); self }
    pub fn kind(mut self, kind: ButtonKind) -> Self { self.kind = kind; self }
    pub fn icon(mut self, icon: Icon) -> Self { self.icon = Some(icon); self }
    pub fn focus(mut self, focus: &FocusHandle) -> Self { self.focus = Some(focus.clone()); self }
    pub fn width(mut self, width: Pixels) -> Self { self.width = Some(width); self }
    pub fn disabled(mut self, disabled: bool) -> Self { self.disabled = disabled; self }
    pub fn pressed(mut self, pressed: bool) -> Self { self.pressed = Some(pressed); self }
    pub fn muted(mut self, muted: bool) -> Self { self.muted = muted; self }
    pub fn on_click(mut self, call: impl Fn(&mut Window, &mut App) + 'static) -> Self { self.on_click = Some(Rc::new(call)); self }

    pub fn element(self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        let focus = self.focus.unwrap_or_else(|| window.use_keyed_state((self.id.clone(), "button-focus"), cx,
            |_, cx| cx.focus_handle()).read(cx).clone());
        let t = Tokens::get(cx);
        let (bg, fg, border, hover_bg, hover_fg, hover_border, press_bg, press_fg) = match self.kind {
            ButtonKind::Ghost if self.muted => (t.error_bg, t.error, t.error_border, alpha(t.error, 0.18), t.error,
                t.error_border, alpha(t.error, 0.22), t.error),
            ButtonKind::Ghost => (transparent_black(), t.text.secondary, transparent_black(), t.surface.hover,
                t.text.primary, transparent_black(), t.surface.press, t.text.strong),
            ButtonKind::Secondary => (t.surface.raised, t.text.primary, t.border.hairline, t.surface.raised,
                t.text.primary, t.border.control, over(t.surface.press, t.surface.raised), t.text.strong),
            ButtonKind::Primary => (t.accent, t.on_accent, transparent_black(), over(alpha(t.text.primary, 0.08), t.accent),
                t.on_accent, transparent_black(), alpha(t.accent, 0.8), t.on_accent),
            ButtonKind::Destructive => (transparent_black(), t.error, t.error_border, t.error_bg,
                t.error, t.error_border, alpha(t.error, 0.18), t.error),
            ButtonKind::Text => (transparent_black(), t.accent_text, transparent_black(), t.surface.hover,
                t.accent_text, transparent_black(), t.surface.press, t.text.strong),
        };
        let (bg, fg, border) = if self.disabled {
            if self.kind == ButtonKind::Primary { (alpha(t.accent, 0.3), alpha(t.on_accent, 0.5), border) }
            else { (bg, t.text.disabled, alpha(border, 0.5)) }
        } else if self.pressed == Some(true) && self.kind == ButtonKind::Ghost && !self.muted {
            (t.surface.hover, t.text.strong, border)
        }
        else { (bg, fg, border) };
        let icon_only = self.label.is_none();
        let name = self.name.or_else(|| self.label.clone()).or_else(|| self.tooltip.clone());
        let mut el = Type::Small.style(div(), t).relative().flex_none().flex().items_center().justify_center()
            .h(t.space.button).rounded(t.radius.control).gap(px(6.)).bg(bg).border_1().border_color(border)
            .text_color(fg)
            .when(self.kind == ButtonKind::Primary, |el| el.font_weight(FontWeight::SEMIBOLD))
            .when(!icon_only, |el| el.pr(px(10.)).pl(px(if self.icon.is_some() { 8. } else { 10. })))
            .when(icon_only, |el| el.w(t.space.button))
            .when_some(self.width, |el, width| el.w(width))
            .when_some(self.icon, |el, name| el.child(icon(name, px(if icon_only { 16. } else { 14. }))))
            .children(self.label).id(self.id).role(Role::Button)
            .when_some(name, |el, name| el.aria_label(name))
            .when_some(self.pressed, |el, pressed| el.aria_toggled(if pressed { Toggled::True } else { Toggled::False }))
            .when(focus.is_focused(window), |el| el.child(ring(t.radius.control, px(3.), t.focus)));
        if !self.disabled {
            el = el.track_focus(&focus).tab_stop(true).cursor_pointer()
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg).border_color(hover_border))
                .active(move |s| s.bg(press_bg).text_color(press_fg));
            if let Some(call) = self.on_click {
                let a11y = call.clone();
                el = el.on_click(move |_, window, cx| call(window, cx))
                    .on_a11y_action(AccessibleAction::Click, move |_, window, cx| a11y(window, cx));
            }
        }
        if let Some(text) = self.tooltip { el = Tooltip::new(text).attach(el, cx); }
        el
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement { self.element(window, cx) }
}
