use std::rc::Rc;
use gpui_kit as gpui;
use gpui_kit::{prelude::FluentBuilder as _, *};
use sonar_core::Channel;
use super::{Activate, Icon, Tooltip, dot, icon, ring};
use crate::ui::theme::{Tokens, Type, alpha, over};

#[derive(IntoElement)]
pub struct Chip {
    id: ElementId,
    channel: Option<Channel>,
    automatic: bool,
    open: bool,
    disabled: bool,
    label: Option<SharedString>,
    focus: Option<FocusHandle>,
    tooltip: Option<SharedString>,
    on_click: Option<Activate>,
}

impl Chip {
    pub fn new(id: impl Into<ElementId>, channel: Option<Channel>) -> Self {
        Self { id: id.into(), channel, automatic: false, open: false, disabled: false,
            label: None, focus: None, tooltip: None, on_click: None }
    }
    pub fn automatic(mut self, yes: bool) -> Self { self.automatic = yes; self }
    pub fn open(mut self, yes: bool) -> Self { self.open = yes; self }
    pub fn disabled(mut self, yes: bool) -> Self { self.disabled = yes; self }
    pub fn label(mut self, text: impl Into<SharedString>) -> Self { self.label = Some(text.into()); self }
    pub fn focus(mut self, focus: &FocusHandle) -> Self { self.focus = Some(focus.clone()); self }
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self { self.tooltip = Some(text.into()); self }
    pub fn on_click(mut self, call: impl Fn(&mut Window, &mut App) + 'static) -> Self { self.on_click = Some(Rc::new(call)); self }
}

impl RenderOnce for Chip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = self.focus.unwrap_or_else(|| window.use_keyed_state((self.id.clone(), "chip-focus"), cx,
            |_, cx| cx.focus_handle()).read(cx).clone());
        let t = Tokens::get(cx);
        let hue = self.channel.map(|ch| t.channel(Some(ch)));
        let label = self.label.unwrap_or_else(|| self.channel.map_or("Route", Channel::label).into());
        let border = if self.open { hue.map_or(t.border.control, |hue| alpha(hue.fill, 0.6)) } else { t.border.hairline };
        let foreground = if self.disabled { t.text.disabled } else { hue.map_or(t.text.primary, |hue| hue.label) };
        let chevron = if self.disabled { t.text.disabled } else { t.text.secondary };
        let hover = over(alpha(t.text.primary, 0.08), t.surface.raised);
        let press = over(t.surface.press, t.surface.raised);
        let border_hover = if self.open { border } else { t.border.control };
        let mut el = Type::Small.style(div(), t).relative().flex_none().flex().items_center().justify_between()
            .h(t.space.button).px(t.space.sm).gap(px(6.)).bg(t.surface.raised).border_1().border_color(border)
            .rounded(t.radius.control).text_color(foreground)
            .when_some(hue, |el, hue| el.child(dot(if self.disabled { t.text.disabled } else { hue.fill })))
            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
            .when(self.automatic && hue.is_some(), |el| el.child(Type::Caption.style(div(), t).child("auto")))
            .child(icon(Icon::ChevronDown, px(12.)).text_color(chevron))
            .id(self.id).role(Role::Button).aria_label(label).aria_expanded(self.open)
            .when(focus.is_focused(window), |el| el.child(ring(t.radius.control, px(3.), t.focus)));
        if !self.disabled {
            el = el.track_focus(&focus).tab_stop(true).cursor_pointer()
                .hover(move |s| s.bg(hover).border_color(border_hover)).active(move |s| s.bg(press));
            if let Some(call) = self.on_click {
                let a11y = call.clone();
                el = el.on_click(move |_, window, cx| call(window, cx))
                    .on_a11y_action(AccessibleAction::Click, move |_, w, cx| a11y(w, cx));
            }
        }
        if let Some(text) = self.tooltip { el = Tooltip::new(text).attach(el, cx); }
        el
    }
}
