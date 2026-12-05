use std::{cell::Cell, rc::Rc};
use gpui_kit as gpui;
use gpui_kit::{component::input::{Input, InputEvent, InputState}, prelude::FluentBuilder as _, *};
use super::{Activate, Change, Meter, Tooltip, paint_ring, rect};
use crate::ui::theme::{Tokens, Type, alpha, over};

#[derive(Clone, Copy, Debug)]
pub struct SliderRange { pub min: f32, pub max: f32, pub step: f32, pub default: f32 }

impl SliderRange {
    pub const fn new(min: f32, max: f32, step: f32, default: f32) -> Self { Self { min, max, step, default } }
    fn fraction(self, value: f32) -> f32 { ((value - self.min) / (self.max - self.min)).clamp(0., 1.) }
    fn position(self, at: f32) -> f32 {
        let value = self.min + (self.max - self.min) * at.clamp(0., 1.);
        if at <= 0. { self.min } else if at >= 1. { self.max }
        else { ((value / self.step).round() * self.step).clamp(self.min, self.max) }
    }
}

const VOLUME: SliderRange = SliderRange::new(0., 1.5, 0.01, 1.);

#[derive(Default)]
struct Pointer {
    geometry: Cell<Option<Bounds<Pixels>>>,
    dragging: Cell<bool>,
    next_value: Cell<Option<f32>>,
}

fn focus_for(window: &mut Window, cx: &mut App, id: &ElementId, explicit: Option<FocusHandle>) -> FocusHandle {
    explicit.unwrap_or_else(|| window.use_keyed_state((id.clone(), "slider-focus"), cx, |_, cx| cx.focus_handle()).read(cx).clone())
}

#[derive(Clone, Copy)]
enum Axis { Vertical, Horizontal }

impl Axis {
    fn value(self, bounds: Bounds<Pixels>, p: Point<Pixels>, range: SliderRange) -> f32 {
        let position = match self {
            Self::Vertical => f32::from(bounds.bottom() - px(12.) - p.y) / f32::from(bounds.size.height - px(24.)),
            Self::Horizontal => f32::from(p.x - bounds.left() - px(6.)) / f32::from((bounds.size.width - px(12.)).max(px(1.))),
        };
        let value = range.position(position);
        if matches!(self, Self::Vertical) && (value - 1.).abs() < 0.015 { 1. } else { value }
    }
}

fn change_value(pointer: &Pointer, call: &Change<f32>, next: f32, win: &mut Window, cx: &mut App) {
    if pointer.next_value.replace(Some(next)) != Some(next) { call(next, win, cx); }
}

fn slider_canvas(pointer: Rc<Pointer>, axis: Axis, range: SliderRange, change: Option<Change<f32>>,
    draw: impl FnOnce(Bounds<Pixels>, &Pointer, &mut Window, &mut App) + 'static) -> impl IntoElement + Styled {
    canvas({
        let pointer = pointer.clone();
        move |bounds, _, _| { pointer.geometry.set(Some(bounds)); }
    }, move |bounds, (), window, cx| {
        draw(bounds, &pointer, window, cx);
        if let Some(change) = change {
            let tracking = pointer.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && tracking.dragging.get() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        change_value(&tracking, &change, axis.value(bounds, event.position, range), window, cx);
                    } else { tracking.dragging.set(false); window.refresh(); }
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left && pointer.dragging.replace(false) {
                    pointer.next_value.set(None);
                    window.refresh();
                }
            });
        }
    })
}

fn slider_pointer(el: Stateful<Div>, pointer: Rc<Pointer>, axis: Axis, range: SliderRange,
    focus: &FocusHandle, change: Option<Change<f32>>) -> Stateful<Div> {
    let Some(change) = change else { return el };
    let f = focus.clone();
    el.track_focus(focus).tab_stop(true).cursor_pointer().on_hover(|_, window, _| window.refresh())
        .on_mouse_down(MouseButton::Left, move |event, win, cx| {
        let Some(bounds) = pointer.geometry.get() else { return };
        f.focus(win, cx);
        if event.click_count == 2 && matches!(axis, Axis::Vertical) {
            pointer.dragging.set(false);
            pointer.next_value.set(None);
            change_value(&pointer, &change, range.default, win, cx);
        } else {
            pointer.dragging.set(true);
            pointer.next_value.set(None);
            change_value(&pointer, &change, axis.value(bounds, event.position, range), win, cx);
        }
        win.refresh();
        cx.stop_propagation();
    })
}

fn keyboard_value(event: &KeyDownEvent, value: f32, range: SliderRange, volume: bool) -> Option<f32> {
    let shift = event.keystroke.modifiers.shift;
    let step = range.step * if shift { 5. } else { 1. };
    let value = match event.keystroke.key.as_str() {
        "up" | "right" => value + step,
        "down" | "left" => value - step,
        "pageup" if volume => value + 0.1,
        "pagedown" if volume => value - 0.1,
        "home" => range.min,
        "end" => range.max,
        "r" if volume => range.default,
        _ => return None,
    };
    Some(value.clamp(range.min, range.max))
}

#[derive(IntoElement)]
pub struct Fader {
    id: ElementId, name: SharedString, value: f32, color: Hsla,
    base: Option<f32>, meter: Option<(f32, bool)>,
    disabled: bool, muted: bool, unavailable: bool, failed: bool,
    focus: Option<FocusHandle>, tooltip: Option<SharedString>,
    change: Option<Change<f32>>, on_mute: Option<Activate>, on_edit: Option<Activate>,
}

impl Fader {
    /// Volume and base use PipeWire's linear 0–1.5 units.
    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>, value: f32, color: Hsla) -> Self {
        Self { id: id.into(), name: name.into(), value, color, base: None, meter: None, disabled: false,
            muted: false, unavailable: false, failed: false, focus: None, tooltip: None, change: None,
            on_mute: None, on_edit: None }
    }
    pub fn base(mut self, value: f32) -> Self { self.base = Some(value); self }
    pub fn meter(mut self, level: f32, clipping: bool) -> Self { self.meter = Some((level, clipping)); self }
    pub fn disabled(mut self, disabled: bool) -> Self { self.disabled = disabled; self }
    pub fn muted(mut self, muted: bool) -> Self { self.muted = muted; self }
    pub fn unavailable(mut self, unavailable: bool) -> Self { self.unavailable = unavailable; self }
    pub fn failed(mut self, failed: bool) -> Self { self.failed = failed; self }
    pub fn focus(mut self, focus: &FocusHandle) -> Self { self.focus = Some(focus.clone()); self }
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self { self.tooltip = Some(tooltip.into()); self }
    pub fn on_change(mut self, change: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self { self.change = Some(Rc::new(change)); self }
    pub fn on_mute(mut self, call: impl Fn(&mut Window, &mut App) + 'static) -> Self { self.on_mute = Some(Rc::new(call)); self }
    pub fn on_edit(mut self, call: impl Fn(&mut Window, &mut App) + 'static) -> Self { self.on_edit = Some(Rc::new(call)); self }
}

impl RenderOnce for Fader {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, name, value, color, base, meter, disabled, muted, unavailable, failed,
            focus, tooltip, change, on_mute, on_edit } = self;
        let focus = focus_for(window, cx, &id, focus);
        let pointer = window.use_keyed_state((id.clone(), "fader-pointer"), cx, |_, _| Rc::new(Pointer::default())).read(cx).clone();
        let t = Tokens::get(cx).clone();
        let theme = t.clone();
        let focused = focus.is_focused(window);
        let enabled = !(disabled || unavailable);
        let change = if enabled { change } else { None };
        let mut el = div().id(id.clone()).relative().w(px(104.)).mx(px(-4.)).h_full().flex_none().role(Role::Slider)
            .aria_label(name).aria_value(format!("{:.0} percent", value * 100.))
            .aria_numeric_value(f64::from(value) * 100.).aria_min_numeric_value(0.).aria_max_numeric_value(150.)
            .aria_numeric_value_step(1.).aria_orientation(Orientation::Vertical)
            .when(disabled, |el| el.opacity(0.4))
            .child(slider_canvas(pointer.clone(), Axis::Vertical, VOLUME, change.clone(), move |b, pointer, window, _| {
                let hot = enabled && b.contains(&window.mouse_position());
                let drag = enabled && pointer.dragging.get();
                let t = &theme;
                let bg = if drag { over(alpha(t.text.primary, 0.03), t.surface.well) } else { t.surface.well };
                let border = if unavailable { alpha(t.border.hairline, 0.5) }
                    else if hot || drag { t.border.control } else { t.border.hairline };
                let border_style = if unavailable { BorderStyle::Dashed } else { BorderStyle::Solid };
                window.paint_quad(quad(b, Corners::all(t.radius.well), bg, Edges::all(px(1.)), border, border_style));
                if unavailable { return; }
                let bottom = b.bottom() - px(12.);
                let travel = b.size.height - px(24.);
                let x = b.center().x;
                let y = |v| bottom - travel * VOLUME.fraction(v);
                let track = alpha(t.text.primary, 0.10);
                let (fill, thumb) = if failed { (alpha(t.error, 0.6), t.error) }
                    else if disabled { (t.text.disabled, t.text.disabled) }
                    else if muted { (alpha(t.text.disabled, 0.6), alpha(t.text.disabled, 0.6)) }
                    else { (color, t.text.strong) };
                rect(window, point(x - px(2.), bottom - travel), size(px(4.), travel), t.radius.track, track);
                rect(window, point(x - px(2.), y(value)), size(px(4.), bottom - y(value)), t.radius.track, fill);
                rect(window, point(x - px(4.), y(1.) - px(0.5)), size(px(8.), px(1.)), px(0.), alpha(t.text.strong, 0.5));
                if let Some(base) = base.filter(|base| (*base - value).abs() > 0.01) {
                    rect(window, point(x - px(4.), y(base) - px(0.5)), size(px(8.), px(1.)), px(0.), alpha(t.text.secondary, 0.6));
                }
                let h = px(if hot || drag { 6. } else { 4. });
                rect(window, point(x - px(10.), y(value) - h * 0.5), size(px(20.), h), t.radius.thumb, thumb);
                if focused { paint_ring(window, b, t.radius.well, px(4.), t.focus); }
            }).mx(px(4.)).w(px(96.)).h_full())
            .when_some(meter.filter(|_| !unavailable), |el, (level, clip)| el.child(div().absolute()
                .top(px(12.)).bottom(px(12.)).left(px(66.))
                .child(Meter::new((id.clone(), "meter"), level, if muted { t.text.disabled } else { color }).clipping(clip))));
        el = slider_pointer(el, pointer, Axis::Vertical, VOLUME, &focus, change.clone());
        if let Some(call) = change {
            let scroll = call.clone();
            let increase = call.clone();
            let decrease = call.clone();
            el = el.on_scroll_wheel(move |event, window, cx| {
                let notches = match event.delta { ScrollDelta::Lines(p) => p.y, ScrollDelta::Pixels(p) => f32::from(p.y) / 40. };
                if notches != 0. {
                    let step = if event.modifiers.shift { 0.01 } else { 0.02 };
                    scroll((value + notches * step).clamp(0., 1.5), window, cx);
                    cx.stop_propagation();
                }
            }).on_key_down(move |event, window, cx| {
                if let Some(next) = keyboard_value(event, value, VOLUME, true) { call(next, window, cx); }
                else if event.keystroke.key == "m" && let Some(on_mute) = &on_mute { on_mute(window, cx); }
                else if event.keystroke.key == "enter" && let Some(on_edit) = &on_edit { on_edit(window, cx); }
                else { return; }
                cx.stop_propagation();
            }).on_a11y_action(AccessibleAction::Increment, move |_, w, cx| increase((value + 0.01).min(1.5), w, cx))
                .on_a11y_action(AccessibleAction::Decrement, move |_, w, cx| decrease((value - 0.01).max(0.), w, cx));
        }
        if let Some(text) = tooltip { el = Tooltip::new(text).attach(el, cx); }
        el
    }
}

#[derive(IntoElement)]
pub struct ParameterSlider {
    id: ElementId, label: SharedString, value: f32, range: SliderRange, unit: SharedString, precision: usize,
    disabled: bool, automatic: bool, label_width: Pixels, value_width: Pixels,
    focus: Option<FocusHandle>, tooltip: Option<SharedString>, change: Option<Change<f32>>,
    format: Option<Rc<dyn Fn(f32) -> String>>,
}

impl ParameterSlider {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, value: f32, range: SliderRange) -> Self {
        Self { id: id.into(), label: label.into(), value, range, unit: "".into(), precision: 0,
            disabled: false, automatic: false, label_width: px(84.), value_width: px(64.),
            focus: None, tooltip: None, change: None, format: None }
    }
    pub fn unit(mut self, unit: impl Into<SharedString>, precision: usize) -> Self { self.unit = unit.into(); self.precision = precision; self }
    pub fn format(mut self, format: impl Fn(f32) -> String + 'static) -> Self { self.format = Some(Rc::new(format)); self }
    pub fn widths(mut self, label: Pixels, value: Pixels) -> Self { self.label_width = label; self.value_width = value; self }
    pub fn disabled(mut self, disabled: bool) -> Self { self.disabled = disabled; self }
    pub fn automatic(mut self, automatic: bool) -> Self { self.automatic = automatic; self }
    pub fn focus(mut self, focus: &FocusHandle) -> Self { self.focus = Some(focus.clone()); self }
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self { self.tooltip = Some(text.into()); self }
    pub fn on_change(mut self, change: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self { self.change = Some(Rc::new(change)); self }
}

fn number(value: f32, precision: usize) -> String { format!("{value:.precision$}").replace('-', "−") }
fn with_unit(value: f32, precision: usize, unit: &str) -> String {
    let digits = number(value, precision);
    if unit.is_empty() { digits } else { format!("{digits} {unit}") }
}

struct Editor {
    input: Entity<InputState>,
    editing: Option<(SliderRange, SharedString, Change<f32>, FocusHandle)>,
    invalid: bool,
    _events: Subscription,
}

impl Editor {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let events = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                let Some((range, unit, change, focus)) = &this.editing else { return };
                let raw = input.read(cx).value();
                let raw = raw.trim();
                let digits = raw.strip_suffix(unit.as_ref()).unwrap_or(raw).trim().replace('−', "-");
                match digits.parse::<f32>().ok().filter(|n| (range.min..=range.max).contains(n)) {
                    Some(value) => {
                        let (change, focus) = (change.clone(), focus.clone());
                        this.editing = None;
                        this.invalid = false;
                        change(value, window, cx);
                        if matches!(event, InputEvent::PressEnter { .. }) { focus.focus(window, cx); }
                    }
                    None => this.invalid = true,
                }
                cx.notify();
            }
        });
        Self { input, editing: None, invalid: false, _events: events }
    }

    fn open(&mut self, value: f32, range: SliderRange, unit: SharedString, change: Change<f32>,
        focus: FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some((range, unit, change, focus));
        self.invalid = false;
        self.input.update(cx, |input, cx| {
            input.set_value(value.to_string(), window, cx);
            input.set_text_align(TextAlign::Right, cx);
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }
}

impl RenderOnce for ParameterSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, label, value, range, unit, precision, disabled, automatic, label_width, value_width,
            focus, tooltip, change, format } = self;
        let focus = focus_for(window, cx, &id, focus);
        let pointer = window.use_keyed_state((id.clone(), "parameter-pointer"), cx, |_, _| Rc::new(Pointer::default())).read(cx).clone();
        let editor = window.use_keyed_state((id.clone(), "inline-parameter"), cx, Editor::new);
        let t = Tokens::get(cx).clone();
        let theme = t.clone();
        let focused = focus.is_focused(window);
        let displayed = format.as_ref().map_or_else(|| with_unit(value, precision, unit.as_ref()), |format| format(value));
        let change = if disabled { None } else { change };
        let mut slider = div().id((id.clone(), "track")).relative().flex_1().min_w(px(108.)).h(px(24.))
            .role(Role::Slider).aria_label(label.clone()).aria_value(displayed.clone())
            .aria_numeric_value(value.into()).aria_min_numeric_value(range.min.into()).aria_max_numeric_value(range.max.into())
            .aria_numeric_value_step(range.step.into()).aria_orientation(Orientation::Horizontal)
            .child(slider_canvas(pointer.clone(), Axis::Horizontal, range, change.clone(), move |b, pointer, window, _| {
                let t = &theme;
                let origin = point(b.left() + px(6.), b.center().y);
                let travel = (b.size.width - px(12.)).max(px(0.));
                let offset = travel * range.fraction(value);
                let x = origin.x + offset;
                rect(window, origin - point(px(0.), px(1.)), size(travel, px(2.)), px(1.), alpha(t.text.primary, 0.1));
                rect(window, origin - point(px(0.), px(1.)), size(offset, px(2.)), px(1.), if automatic { t.live } else { t.accent });
                if (value - range.default).abs() > f32::EPSILON {
                    rect(window, origin + point(travel * range.fraction(range.default) - px(0.5), -px(3.)),
                        size(px(1.), px(6.)), px(0.), alpha(t.text.secondary, 0.5));
                }
                let hot = !disabled && (focused || pointer.dragging.get() || b.contains(&window.mouse_position()));
                let r = px(if hot { 6. } else { 5. });
                let thumb = point(x - r, origin.y - r);
                rect(window, thumb, size(r * 2., r * 2.), r, t.text.strong);
                if focused { paint_ring(window, Bounds::new(thumb, size(r * 2., r * 2.)), r, px(3.), t.focus); }
            }).size_full());
        slider = slider_pointer(slider, pointer, Axis::Horizontal, range, &focus, change.clone());
        let readout = editor.read(cx);
        let invalid = readout.invalid;
        let mut readout_el = Type::ReadoutSmall.style(div(), &t).w(value_width).flex_none().h(px(24.))
            .flex().items_center().justify_end().text_right().id((id.clone(), "readout"));
        let open = change.as_ref().map(|change| {
            let editor = editor.clone();
            let input_unit = unit.clone();
            let focus = focus.clone();
            let change = change.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| editor.update(cx, |editor, cx| {
                editor.open(value, range, input_unit.clone(), change.clone(), focus.clone(), window, cx);
            }))
        });
        if readout.editing.is_some() {
            let input = readout.input.clone();
            let cancel = editor.clone();
            let reset = editor.clone();
            readout_el = readout_el.child(Input::new(&input).appearance(false).size_full())
                .bg(t.surface.window).rounded(t.radius.control).border_1()
                .border_color(if invalid { t.error } else { t.border.control })
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    if event.click_count == 2 {
                        cx.stop_propagation();
                        reset.update(cx, |this, cx| {
                            if let Some((range, _, change, focus)) = this.editing.take() {
                                change(range.default, window, cx);
                                focus.focus(window, cx);
                            }
                            this.invalid = false;
                            cx.notify();
                        });
                    }
                })
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        cancel.update(cx, |this, cx| {
                            if let Some((_, _, _, focus)) = this.editing.take() { focus.focus(window, cx); }
                            this.invalid = false;
                            cx.notify();
                        });
                    }
                });
        } else {
            let reset = change.clone();
            readout_el = readout_el.child(div().truncate().child(displayed))
                .when_some(open.clone().zip(reset), |el, (open, reset)| el.cursor_pointer()
                    .on_click(move |event, window, cx| {
                        if event.click_count() == 2 { reset(range.default, window, cx); } else { open(window, cx); }
                    }));
        }
        if let Some(change) = change {
            let increase = change.clone();
            let decrease = change.clone();
            slider = slider.on_key_down(move |event, window, cx| {
                if let Some(next) = keyboard_value(event, value, range, false) { change(next, window, cx); }
                else if event.keystroke.key == "enter" && let Some(open) = &open { open(window, cx); }
                else { return; }
                cx.stop_propagation();
            }).on_a11y_action(AccessibleAction::Increment, move |_, w, cx| increase((value + range.step).min(range.max), w, cx))
                .on_a11y_action(AccessibleAction::Decrement, move |_, w, cx| decrease((value - range.step).max(range.min), w, cx));
        }
        if let Some(text) = tooltip { slider = Tooltip::new(text).attach(slider, cx); }
        div().w_full().min_w_0().flex().flex_col().when(disabled, |el| el.opacity(0.4))
            .child(div().h(t.space.button).flex().items_center().gap(t.space.xs)
                .child(Type::Label.style(div(), &t).w(label_width).min_w_0().flex_shrink_1().truncate().child(label))
                .child(slider).child(readout_el)
                .when(automatic, |el| el.child(Type::Caption.style(div(), &t).flex_none().px(t.space.xs)
                    .rounded(t.radius.control).border_1().border_color(alpha(t.live, 0.4))
                    .text_color(t.live).child("auto"))))
            .when(invalid, |el| el.child(Type::Caption.style(div(), &t).text_color(t.error)
                .child(format!("{}–{}", number(range.min, precision), with_unit(range.max, precision, unit.as_ref())))))
    }
}
