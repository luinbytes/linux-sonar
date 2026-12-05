use std::{cell::Cell, rc::Rc, time::Instant};
use gpui_kit as gpui;
use gpui_kit::{base::{Popover, PopoverState, actions::{Cancel, Confirm}}, prelude::FluentBuilder as _, *};
use sonar_core::Channel;
use super::{Activate, Change, Chip, Icon, Tooltip, dot, icon, popup_surface, ring};
use crate::ui::theme::{Tokens, Type, ease_out, over};

#[derive(Clone)]
pub enum SelectItem {
    Option { value: SharedString, label: SharedString, caption: Option<SharedString>, channel: Option<Channel> },
    Group(SharedString),
    Divider,
}

impl SelectItem {
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self::Option { value: value.into(), label: label.into(), caption: None, channel: None }
    }
    pub fn caption(mut self, text: impl Into<SharedString>) -> Self {
        if let Self::Option { caption, .. } = &mut self { *caption = Some(text.into()); }
        self
    }
    pub fn channel(channel: Channel) -> Self {
        Self::Option { value: channel.name().into(), label: channel.label().into(), caption: None, channel: Some(channel) }
    }
    pub fn group(label: impl Into<SharedString>) -> Self { Self::Group(label.into()) }
    pub fn divider() -> Self { Self::Divider }
    fn value(&self) -> Option<&SharedString> { if let Self::Option { value, .. } = self { Some(value) } else { None } }
}

#[derive(IntoElement)]
pub struct Select {
    id: ElementId, name: SharedString, label: SharedString, selected: Option<SharedString>, items: Vec<SelectItem>,
    width: Option<Pixels>, disabled: bool, focus: Option<FocusHandle>, tooltip: Option<SharedString>,
    chip: Option<(Option<Channel>, bool)>,
    on_select: Option<Change<SharedString>>, on_delete: Option<Activate>,
}

impl Select {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, items: Vec<SelectItem>) -> Self {
        let label = label.into();
        Self { id: id.into(), name: label.clone(), label, selected: None, items, width: None, disabled: false,
            focus: None, tooltip: None, chip: None, on_select: None, on_delete: None }
    }
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self { self.name = label.into(); self }
    pub fn selected(mut self, value: impl Into<SharedString>) -> Self { self.selected = Some(value.into()); self }
    pub fn width(mut self, width: Pixels) -> Self { self.width = Some(width); self }
    pub fn disabled(mut self, disabled: bool) -> Self { self.disabled = disabled; self }
    pub fn focus(mut self, focus: &FocusHandle) -> Self { self.focus = Some(focus.clone()); self }
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self { self.tooltip = Some(tooltip.into()); self }
    pub fn chip(mut self, channel: Option<Channel>, automatic: bool) -> Self { self.chip = Some((channel, automatic)); self }
    pub fn on_select(mut self, call: impl Fn(SharedString, &mut Window, &mut App) + 'static) -> Self { self.on_select = Some(Rc::new(call)); self }
    pub fn on_delete(mut self, call: impl Fn(&mut Window, &mut App) + 'static) -> Self { self.on_delete = Some(Rc::new(call)); self }
}

#[derive(Default)]
struct MenuState { shown: Cell<Option<Instant>>, closing: Cell<Option<Instant>>, highlighted: Cell<usize>, scroll: ScrollHandle }

pub(super) fn init(cx: &mut App) {
    cx.bind_keys(["enter", "space"].map(|key| KeyBinding::new(
        key, Confirm { secondary: false }, Some("SonarSelectMenu")
    )));
}

fn close_menu(
    popover: WeakEntity<PopoverState>, state: Rc<MenuState>, window: &mut Window, cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if state.closing.get().is_some() { return; }
    let duration = Tokens::get(cx).motion.menu_out;
    if duration.is_zero() {
        let _ = popover.update(cx, |state, cx| state.dismiss(window, cx));
        then(window, cx);
        return;
    }
    let closing = Instant::now();
    state.closing.set(Some(closing));
    window.refresh();
    let timer = cx.background_executor().timer(duration);
    window.spawn(cx, async move |cx| {
        timer.await;
        let _ = cx.update(|window, cx| {
            if state.closing.get() == Some(closing)
                && popover.update(cx, |state, cx| state.dismiss(window, cx)).is_ok() {
                then(window, cx);
            }
        });
    }).detach();
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, name, label, selected, items, width, disabled, focus, tooltip, chip, on_select, on_delete } = self;
        let focus = focus.unwrap_or_else(|| window.use_keyed_state((id.clone(), "select-focus"), cx,
            |_, cx| cx.focus_handle()).read(cx).clone());
        let menu_focus = window.use_keyed_state((id.clone(), "menu-focus"), cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let state = window.use_keyed_state((id.clone(), "select-state"), cx,
            |_, _| Rc::new(MenuState::default())).read(cx).clone();
        let t = Tokens::get(cx).clone();
        let current_label = items.iter().find_map(|item| match item {
            SelectItem::Option { value, label, .. } if Some(value) == selected.as_ref() => Some(label.clone()),
            _ => None,
        }).unwrap_or(label);
        let empty = items.iter().all(|item| item.value().is_none());
        let disabled = disabled || empty || on_select.is_none();
        let focus_for_trigger = focus.clone();
        let menu_id = (id.clone(), "menu");
        let field_tooltip = if chip.is_none() { tooltip.clone() } else { None };
        let trigger = move |open: bool, window: &Window, _: &App| {
            if let Some((channel, automatic)) = chip {
                let mut chip = Chip::new((id.clone(), "chip"), channel).label(current_label).focus(&focus_for_trigger)
                    .automatic(automatic).open(open).disabled(disabled);
                if let Some(text) = tooltip { chip = chip.tooltip(text); }
                return chip.into_any_element();
            }
            let border = if open { t.border.control } else { t.border.hairline };
            let hover = t.border.control;
            let press = over(t.surface.press, t.surface.raised);
            let foreground = if disabled { t.text.disabled } else { t.text.primary };
            let chevron = if disabled { t.text.disabled } else { t.text.secondary };
            let el = Type::Body.style(div(), &t).h(t.space.field).relative().flex().items_center()
                .justify_between().px(t.space.sm).gap(t.space.sm).rounded(t.radius.control).border_1()
                .border_color(border).bg(t.surface.raised).text_color(foreground)
                .when_some(width, |el, width| el.w(width))
                .child(div().flex_1().min_w_0().truncate().child(current_label.clone()))
                .child(icon(Icon::ChevronDown, px(12.)).mr(px(1.)).text_color(chevron))
                .id((id.clone(), "trigger")).role(Role::ComboBox).aria_label(name).aria_value(current_label)
                .aria_expanded(open).when(!disabled, |el| el.track_focus(&focus_for_trigger).tab_stop(true)
                    .cursor_pointer().hover(move |s| s.border_color(hover))
                    .active(move |s| s.bg(press).border_color(hover)))
                .when(focus_for_trigger.is_focused(window), |el| el.child(ring(t.radius.control, px(3.), t.focus)))
                .when_some(on_delete, |el, call| el.on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "delete" && !event.is_held { cx.stop_propagation(); call(window, cx); }
                }));
            el.into_any_element()
        };
        if disabled { return trigger(false, window, cx); }
        let on_select = on_select.expect("enabled select has callback");
        let shown = state.clone();
        let first = items.iter().position(|item| item.value().is_some() && item.value() == selected.as_ref())
            .or_else(|| items.iter().position(|item| item.value().is_some())).unwrap_or(0);
        let items: Rc<[SelectItem]> = items.into();
        let menu_focus_copy = menu_focus.clone();
        // Base Popover handles anchor collision, outside clicks, and Escape focus restoration.
        let popover = Popover::new(menu_id).offset(px(4.)).track_focus(&menu_focus)
            .trigger_with(trigger)
            .on_open_change(move |open, _, _| {
                if *open { shown.shown.set(Some(Instant::now())); shown.highlighted.set(first); }
                shown.closing.set(None);
            })
            .content(move |_, window, cx| {
                let t = Tokens::get(cx).clone();
                let highlighted = state.highlighted.get();
                let opacity = if let Some(at) = state.closing.get() {
                    window.request_animation_frame();
                    1. - ease_out((at.elapsed().as_secs_f32() / t.motion.menu_out.as_secs_f32()).min(1.))
                } else {
                    state.shown.get().filter(|at| at.elapsed() < t.motion.menu_in).map_or(1., |at| {
                        window.request_animation_frame();
                        ease_out(at.elapsed().as_secs_f32() / t.motion.menu_in.as_secs_f32())
                    })
                };
                let popover = cx.weak_entity();
                let cancel = popover.clone();
                let cancel_state = state.clone();
                let dismiss = popover.clone();
                let options = items.clone();
                let cursor = state.clone();
                let confirm = on_select.clone();
                let choose_items = items.clone();
                let choose_state = state.clone();
                let wrapper = popup_surface(&t).min_w(width.unwrap_or(px(144.))).max_h(px(320.))
                    .opacity(opacity).p(px(6.)).flex().flex_col().id("options").role(Role::ListBox)
                    .overflow_y_scroll().track_scroll(&state.scroll).track_focus(&menu_focus_copy)
                    .key_context("SonarSelectMenu")
                    .on_action(move |_: &Cancel, window, cx| {
                        close_menu(cancel.clone(), cancel_state.clone(), window, cx, |_, _| {});
                    })
                    .on_action(move |_: &Confirm, window, cx| {
                        let at = choose_state.highlighted.get();
                        if let Some(value) = choose_items.get(at).and_then(SelectItem::value).cloned() {
                            let confirm = confirm.clone();
                            close_menu(dismiss.clone(), choose_state.clone(), window, cx, move |window, cx| {
                                confirm(value, window, cx);
                            });
                        }
                    })
                    .on_key_down(move |event, window, cx| {
                        let at = cursor.highlighted.get();
                        match event.keystroke.key.as_str() {
                            "up" | "down" | "home" | "end" => {
                                let next = match event.keystroke.key.as_str() {
                                    "up" => (0..at).rev().find(|&i| options[i].value().is_some()),
                                    "down" => (at + 1..options.len()).find(|&i| options[i].value().is_some()),
                                    "home" => options.iter().position(|item| item.value().is_some()),
                                    _ => options.iter().rposition(|item| item.value().is_some()),
                                };
                                if let Some(next) = next {
                                    cursor.highlighted.set(next);
                                    cursor.scroll.scroll_to_item(next);
                                    window.refresh();
                                }
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                    });
                wrapper.children(items.iter().enumerate().map(|(i, item)| match item {
                    SelectItem::Divider => div().mx(px(6.)).my(t.space.xs).h(px(1.)).bg(t.border.hairline).into_any_element(),
                    SelectItem::Group(label) => Type::Small.style(div(), &t).px(t.space.md).py(t.space.xs)
                        .child(label.clone()).into_any_element(),
                    SelectItem::Option { value, label, caption, channel } => {
                        let is_current = Some(value) == selected.as_ref();
                        let value = value.clone();
                        let label = label.clone();
                        let caption = caption.clone();
                        let on_click = on_select.clone();
                        let popover = popover.clone();
                        let color = t.accent_bg;
                        let state = state.clone();
                        let call = move |window: &mut Window, cx: &mut App| {
                            let value = value.clone();
                            let on_click = on_click.clone();
                            close_menu(popover.clone(), state.clone(), window, cx, move |window, cx| {
                                on_click(value, window, cx);
                            });
                        };
                        let accessible = call.clone();
                        Type::Label.style(div(), &t).flex_none().h(px(if caption.is_some() { 40. } else { 28. }))
                            .px(t.space.md).flex().items_center().gap(t.space.sm).rounded(t.radius.control)
                            .when(i == highlighted, |el| el.bg(color))
                            .when_some(*channel, |el, channel| el.child(dot(t.channel(Some(channel)).fill)))
                            .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().child(label.clone()))
                                .when_some(caption, |el, text| el.child(Type::Caption.style(div(), &t).child(text))))
                            .when(is_current, |el| el.child(icon(Icon::Check, px(12.)).text_color(t.text.strong)))
                            .id(i).role(Role::ListBoxOption).aria_label(label).aria_selected(is_current)
                            .when(i == highlighted, |el| el.aria_active_descendant())
                            .cursor_pointer().hover(move |s| s.bg(color))
                            .on_click(move |_, window, cx| call(window, cx))
                            .on_a11y_action(AccessibleAction::Click, move |_, window, cx| accessible(window, cx)).into_any_element()
                    }
                }))
            });
        match field_tooltip {
            Some(text) => Tooltip::new(text).attach(div().id((ElementId::from(&focus), "select-tooltip")).child(popover), cx).into_any_element(),
            None => popover.into_any_element(),
        }
    }
}
