//! Mixer instruments. The root owns the routing panel; only its docked width is reserved here.

use std::{cell::Cell, rc::Rc, time::Instant};

use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::FluentBuilder as _,
    *,
};
use sonar_core::Channel;

use crate::ui::{
    components::{Button, ButtonKind, Fader, Icon, Tooltip, dot, icon, paint_ring, rect, ring},
    state::{AppState, LoadState, preset_label},
    theme::{Tokens, Type, alpha, ease_out},
};

actions!(sonar, [CancelVolumeEdit]);

const STRIP_WIDTH: f32 = 96.;
const STRIP_ROW_WIDTH: f32 = 648.;
const CHANNEL_LABELS: [&str; 6] = ["Game", "Chat", "Media", "AUX", "Voice", "Mic"];

#[derive(Default)]
struct MixPointer {
    bounds: Cell<Option<Bounds<Pixels>>>,
    drag_value: Cell<Option<f32>>,
}

impl MixPointer {
    fn position(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
        let width = (bounds.size.width - px(16.)).max(px(1.));
        snap_balance((((x - bounds.center().x) / width) * 200.).round() as i32)
    }
}

#[derive(Clone, Copy)]
struct VolumeEdit {
    strip: usize,
    invalid: bool,
}

pub struct MixerView {
    state: Entity<AppState>,
    mix_focus: FocusHandle,
    mix_pointer: Rc<MixPointer>,
    faders: [FocusHandle; 6],
    readouts: [FocusHandle; 6],
    mutes: [FocusHandle; 6],
    horizontal: ScrollHandle,
    vertical: ScrollHandle,
    input: Entity<InputState>,
    edit: Option<VolumeEdit>,
    requested: [Option<f32>; 6],
    daemon_dismissed: bool,
    sink_details: bool,
    dial_notice: Option<Instant>,
    started: Instant,
    _subscriptions: Vec<Subscription>,
}

impl MixerView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.bind_keys([KeyBinding::new("escape", CancelVolumeEdit, Some("SonarVolumeEdit && Input"))]);
        let input = cx.new(|cx| InputState::new(window, cx));
        let faders = std::array::from_fn(|_| cx.focus_handle());
        let readouts = std::array::from_fn(|_| cx.focus_handle());
        let mutes = std::array::from_fn(|_| cx.focus_handle());
        let mut subscriptions = vec![
            cx.subscribe_in(&input, window, |this, input, event, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_volume(
                        input.read(cx).value(), matches!(event, InputEvent::PressEnter { .. }), window, cx,
                    ),
                    InputEvent::Change => {
                        if let Some(edit) = &mut this.edit && edit.invalid {
                            edit.invalid = false;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }),
            cx.observe(&state, |this, state, cx| {
                let state = state.read(cx);
                if let Some(edit) = this.edit {
                    let channel = Channel::ALL.get(edit.strip).copied();
                    if !matches!(state.load, LoadState::Ready) || state.node(channel).is_none()
                        || channel.map_or_else(|| state.mic_applying(), |ch| state.mix_multiplier(ch) == 0.)
                    {
                        this.edit = None;
                    }
                }
                let notice = state.dial_moved;
                if let Some(moved) = notice && notice != this.dial_notice {
                    let t = Tokens::get(cx);
                    let delay = (t.motion.toast_fade + t.motion.dial_hold).saturating_sub(moved.elapsed());
                    let timer = cx.background_executor().timer(delay);
                    cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    }).detach();
                }
                this.dial_notice = notice;
                cx.notify();
            }),
        ];
        for (i, ((fader, readout), mute)) in faders.iter().zip(&readouts).zip(&mutes).enumerate() {
            for (focus, bottom) in [(fader, false), (readout, true), (mute, true)] {
                subscriptions.push(cx.on_focus(focus, window, move |this, window, _| {
                    this.horizontal.scroll_to_item(i);
                    if bottom {
                        this.vertical.scroll_to_bottom();
                    } else if this.vertical.offset().y < -px(44.) {
                        this.vertical.set_offset(point(px(0.), -px(44.)));
                    }
                    window.refresh();
                }));
            }
        }
        Self {
            state, mix_focus: cx.focus_handle(), mix_pointer: Rc::default(), faders, readouts, mutes,
            horizontal: ScrollHandle::new(), vertical: ScrollHandle::new(), input, edit: None,
            requested: [None; 6], daemon_dismissed: false, sink_details: false, dial_notice: None,
            started: Instant::now(),
            _subscriptions: subscriptions,
        }
    }

    fn set_volume(&mut self, i: usize, value: f32, cx: &mut Context<Self>) {
        let channel = Channel::ALL.get(i).copied();
        self.requested[i] = Some(value);
        // AppState converts effective Game/Chat levels to base levels at the current balance.
        self.state.update(cx, |state, cx| state.set_volume(channel, value, cx));
    }

    fn edit_volume(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let channel = self.state.read(cx).channel(Channel::ALL.get(i).copied());
        let value = if channel.write_failed { self.requested[i].unwrap_or(channel.volume) } else { channel.volume };
        self.edit = Some(VolumeEdit { strip: i, invalid: false });
        self.input.update(cx, |input, cx| {
            input.set_value(format!("{:.0}", value * 100.), window, cx);
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        self.horizontal.scroll_to_item(i);
        self.vertical.scroll_to_bottom();
        cx.notify();
    }

    fn commit_volume(&mut self, raw: SharedString, enter: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edit else { return };
        let raw = raw.trim();
        let digits = raw.strip_suffix('%').unwrap_or(raw).trim();
        if let Ok(value) = digits.parse::<i32>() {
            self.edit = None;
            self.set_volume(edit.strip, value.clamp(0, 150) as f32 / 100., cx);
            if enter { self.readouts[edit.strip].focus(window, cx); }
        } else {
            if !edit.invalid || !enter {
                self.state.update(cx, |state, cx| {
                    state.toast(crate::ui::components::Toast::info("Enter a whole volume percent (0–150%)."), cx);
                });
            }
            self.edit = enter.then_some(VolumeEdit { invalid: true, ..edit });
        }
        cx.notify();
    }

    fn chatmix(&self, enabled: bool, t: &Tokens, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let model = self.state.read(cx);
        let position = self.mix_pointer.drag_value.get().unwrap_or(model.chatmix_position);
        let dial = model.dial_connected.then_some(model.dial_position).flatten();
        let dial_error = model.dial_error.as_ref();
        let side = if position < 0. { "Chat" } else { "Game" };
        let magnitude = (position.abs() * 100.).round() as u32;
        let (dial_color, dial_label, dial_help): (_, _, SharedString) = if let Some(error) = dial_error {
            (t.error, "Dial error", format!("{error}. Use Rescan (Ctrl+R) to retry.").into())
        } else if model.dial_connected {
            (t.ok, "Dial connected", "Turn the headset dial to adjust the balance.".into())
        } else {
            (t.text.disabled, "Dial not found", "Connect the Arctis Nova 7 headset to use the dial.".into())
        };
        let sync_opacity = model.dial_moved.filter(|_| dial.is_some() && dial_error.is_none()).and_then(|moved| {
            let elapsed = moved.elapsed();
            let fade = t.motion.toast_fade;
            let hold_end = fade + t.motion.dial_hold;
            if elapsed < fade {
                window.request_animation_frame();
                Some(ease_out(elapsed.as_secs_f32() / fade.as_secs_f32()))
            } else if elapsed < hold_end {
                Some(1.)
            } else if elapsed < hold_end + fade {
                window.request_animation_frame();
                Some(1. - ease_out((elapsed - hold_end).as_secs_f32() / fade.as_secs_f32()))
            } else {
                None
            }
        });
        let value = Type::Label.style(div(), t).flex().items_baseline().gap(t.space.xs).text_color(t.text.strong)
            .when(position == 0., |el| el.child("Balanced"))
            .when(position != 0., |el| el.child(side).child(
                div().font_family(t.mono_font.clone()).child(format!("+{magnitude}%")),
            ));
        let dial_status = Tooltip::new(dial_help).attach(
            Type::Caption.style(div(), t).id("dial-status").relative().w(px(120.)).flex_none()
                .flex().items_center().gap(t.space.xs).ml(t.space.xl)
                .when(dial_error.is_some(), |el| el.text_color(t.error))
                .child(dot(dial_color)).child(dial_label)
                .when_some(sync_opacity, |el, opacity| el.child(
                    Type::Caption.style(div(), t).absolute().left(t.space.sm + px(2.)).top(px(14.))
                        .text_color(t.accent_text).opacity(opacity).child("Dial moved, synced"),
                )),
            cx,
        );
        let state = self.state.clone();
        div().flex_none().h(t.space.chatmix).border_b_1().border_color(t.border.hairline)
            .px(t.space.lg).flex().items_center()
            .child(div().w(px(120.)).flex_none().flex().flex_col()
                .child(Type::Small.style(div(), t).child("Balance")).child(value))
            .child(Type::Small.style(div(), t).w(px(44.)).flex_none().text_right().mr(t.space.sm)
                .text_color(t.channel(Some(Channel::Chat)).label).child("Chat"))
            .child(self.mix_slider(enabled, position, dial, side, magnitude, t, window, cx))
            .child(Type::Small.style(div(), t).w(px(44.)).flex_none().ml(t.space.sm)
                .text_color(t.channel(Some(Channel::Game)).label).child("Game"))
            .child(dial_status)
            .child(div().ml(t.space.lg).child(Button::new("chatmix-center").label("Center").disabled(!enabled)
                .tooltip("Center balance and restore base levels (C)")
                .on_click(move |_, cx| state.update(cx, |state, cx| state.set_chatmix(0., cx)))))
    }

    #[allow(clippy::too_many_arguments)]
    fn mix_slider(&self, enabled: bool, position: f32, dial: Option<f32>, side: &str, magnitude: u32,
        t: &Tokens, window: &Window, cx: &mut App,
    ) -> Stateful<Div> {
        let pointer = self.mix_pointer.clone();
        let move_pointer = pointer.clone();
        let state = self.state.clone();
        let move_state = state.clone();
        let theme = t.clone();
        let focused = self.mix_focus.is_focused(window);
        let mut track = div().id("chatmix-track").h(t.space.button).w(px(416.)).max_w(px(416.))
            .min_w(px(32.)).flex_shrink_1().role(Role::Slider).aria_label("ChatMix balance")
            .aria_value(if position == 0. { "Balanced".into() } else { format!("{side} {magnitude} percent") })
            .aria_numeric_value(position as f64 * 100.).aria_min_numeric_value(-100.).aria_max_numeric_value(100.)
            .aria_numeric_value_step(1.).aria_orientation(Orientation::Horizontal)
            .when(!enabled, |el| el.opacity(0.4))
            .child(canvas(
                move |b, _, _| pointer.bounds.set(Some(b)),
                move |b, (), window, _| {
                    let t = &theme;
                    let center = b.center();
                    let half = (b.size.width - px(16.)) * 0.5;
                    let x = center.x + half * position;
                    let track_y = center.y - px(2.);
                    rect(window, point(center.x - half, track_y), size(half * 2., px(4.)), t.radius.track, alpha(t.text.primary, 0.1));
                    let fill = if position < 0. { Channel::Chat } else { Channel::Game };
                    rect(window, point(x.min(center.x), track_y), size(half * position.abs(), px(4.)), t.radius.track, t.channel(Some(fill)).fill);
                    let notch = if position == 0. { alpha(t.text.strong, 0.8) } else { alpha(t.text.secondary, 0.6) };
                    rect(window, point(center.x - px(0.5), center.y - px(6.)), size(px(1.), px(12.)), px(0.), notch);
                    let dragging = enabled && move_pointer.drag_value.get().is_some();
                    let hot = enabled && position != 0. && (dragging || b.contains(&window.mouse_position()));
                    let r = if hot { t.space.sm } else { t.radius.chatmix_handle };
                    let thumb = Bounds::new(point(x - r, center.y - r), size(r * 2., r * 2.));
                    window.paint_quad(quad(thumb, Corners::all(r), t.text.strong, Edges::all(px(2.)),
                        t.surface.window, BorderStyle::Solid));
                    if focused { paint_ring(window, thumb, r, px(3.), t.focus); }
                    if dragging && let Some(dial) = dial {
                        let r = t.radius.chatmix_handle;
                        let ghost = Bounds::new(point(center.x + half * dial - r, center.y - r), size(r * 2., r * 2.));
                        window.paint_quad(quad(ghost, Corners::all(r), transparent_black(), Edges::all(px(1.)),
                            alpha(t.text.strong, 0.6), BorderStyle::Solid));
                    }
                    if enabled {
                        let pointer = move_pointer.clone();
                        let state = move_state;
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture || pointer.drag_value.get().is_none() { return; }
                            if event.pressed_button == Some(MouseButton::Left) {
                                let value = MixPointer::position(b, event.position.x);
                                if pointer.drag_value.replace(Some(value)) != Some(value) {
                                    state.update(cx, |state, cx| state.set_chatmix(value, cx));
                                }
                            } else {
                                pointer.drag_value.set(None);
                                window.refresh();
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                                && move_pointer.drag_value.take().is_some()
                            {
                                window.refresh();
                            }
                        });
                    }
                },
            ).size_full());
        if enabled {
            let focus = self.mix_focus.clone();
            let pointer = self.mix_pointer.clone();
            let keyboard = state.clone();
            let increase = state.clone();
            let decrease = state.clone();
            track = track.track_focus(&focus).tab_stop(true).cursor_pointer()
                .on_hover(|_, window, _| window.refresh())
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    let Some(b) = pointer.bounds.get() else { return };
                    focus.focus(window, cx);
                    let value = MixPointer::position(b, event.position.x);
                    pointer.drag_value.set(Some(value));
                    state.update(cx, |state, cx| state.set_chatmix(value, cx));
                    window.refresh();
                    cx.stop_propagation();
                })
                .on_key_down(move |event, _, cx| {
                    let modifiers = event.keystroke.modifiers;
                    if modifiers.control || modifiers.alt || modifiers.platform { return }
                    let step = if modifiers.shift { 1 } else { 5 };
                    let value = match event.keystroke.key.as_str() {
                        "left" => step_balance(position, -step),
                        "right" => step_balance(position, step),
                        "home" => -1.,
                        "end" => 1.,
                        "c" | "0" => 0.,
                        _ => return,
                    };
                    keyboard.update(cx, |state, cx| state.set_chatmix(value, cx));
                    cx.stop_propagation();
                })
                .on_a11y_action(AccessibleAction::Increment, move |_, _, cx| {
                    increase.update(cx, |state, cx| state.set_chatmix(step_balance(position, 1), cx));
                })
                .on_a11y_action(AccessibleAction::Decrement, move |_, _, cx| {
                    decrease.update(cx, |state, cx| state.set_chatmix(step_balance(position, -1), cx));
                });
        }
        Tooltip::new("ChatMix balance. Left or Right adjusts it; C restores both base levels.").attach(track, cx)
    }

    fn strip(&self, i: usize, app_count: usize, loading: bool, t: &Tokens, window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let name = CHANNEL_LABELS[i];
        let channel = Channel::ALL.get(i).copied();
        let model = self.state.read(cx);
        let level = model.channel(channel);
        let available = !loading && model.node(channel).is_some();
        let applying = channel.is_none() && model.mic_applying();
        let locked = channel.is_some_and(|ch| model.mix_multiplier(ch) == 0.);
        let can_mute = available && !applying;
        let can_edit = can_mute && !locked;
        let colors = t.channel(channel);
        let muted_colors = !can_mute || level.muted;
        let base = match (channel, model.chatmix_position != 0.) {
            (Some(Channel::Game), true) => Some(model.chatmix_base.game),
            (Some(Channel::Chat), true) => Some(model.chatmix_base.chat),
            _ => None,
        };
        let volume_help = if !available { "This channel is not loaded." }
            else if applying { "The mic is unavailable while its changes apply." }
            else if locked { "Move ChatMix away from its limit to adjust this channel." }
            else { "Arrow keys adjust volume. Enter edits it; M mutes; 0 resets to 100%." };
        let (caption, caption_color): (SharedString, _) = if loading { ("".into(), t.text.disabled) }
            else if !available { ("Not loaded".into(), t.text.disabled) }
            else if applying { ("Applying mic changes".into(), t.text.secondary) }
            else if level.write_failed { ("Write failed".into(), t.error) }
            else if locked { ("Mix at limit".into(), t.text.secondary) }
            else if level.muted { ("Muted".into(), t.text.secondary) }
            else if channel.is_some() {
                (match app_count { 0 => "No apps".into(), 1 => "1 app".into(), n => format!("{n} apps").into() }, t.text.secondary)
            } else if model.default_source.as_deref().is_some_and(|source| {
                source.starts_with("alsa_input.") || source == sonar_core::mic::input::HYPERX_MONO_TARGET
            }) {
                ("Raw mic is default".into(), t.warn)
            } else { (preset_label(&model.active_preset).into(), t.text.secondary) };
        let live = available && channel.is_none() && model.live_running();
        let live_opacity = if live && !t.motion.live_pulse.is_zero() {
            window.request_animation_frame();
            let phase = self.started.elapsed().as_secs_f32() / t.motion.live_pulse.as_secs_f32();
            0.7 + 0.3 * (phase * std::f32::consts::TAU).cos()
        } else { 1. };
        let caption_row = Type::Caption.style(div(), t).id(("channel-caption", i)).h(px(14.)).pl(t.space.sm)
            .text_color(caption_color).truncate().child(caption.clone());
        let caption_row = if loading { caption_row } else { Tooltip::new(caption).attach(caption_row, cx) };
        let change = cx.weak_entity();
        let edit = change.clone();
        let reset = change.clone();
        let mute = self.state.clone();
        let mut fader = Fader::new(("channel-fader", i), format!("{name} volume"), level.volume, colors.fill)
            .focus(&self.faders[i]).unavailable(!available).disabled(applying || locked)
            .muted(level.muted).failed(level.write_failed)
            .on_change(move |value, _, cx| { let _ = change.update(cx, |this, cx| this.set_volume(i, value, cx)); })
            .on_mute(move |_, cx| toggle_mute(&mute, channel, cx))
            .on_edit(move |window, cx| { let _ = edit.update(cx, |this, cx| this.edit_volume(i, window, cx)); });
        if !loading { fader = fader.tooltip(volume_help); }
        if let Some(base) = base { fader = fader.base(base); }
        let mute = self.state.clone();
        let focus = self.faders[i].clone();
        div().id(("channel-strip", i)).w(px(STRIP_WIDTH)).flex_none().flex().flex_col().justify_center()
            .when(i < 5, |el| el.mr(if i == 4 { t.space.xl } else { t.space.md }))
            .on_key_down(move |event, window, cx| {
                if can_edit && focus.is_focused(window) && event.keystroke.key == "0"
                    && event.keystroke.modifiers.number_of_modifiers() == 0
                {
                    let _ = reset.update(cx, |this, cx| this.set_volume(i, 1., cx));
                    cx.stop_propagation();
                }
            })
            .child(Type::Label.style(div(), t).h(px(20.)).flex_none().px(t.space.sm).flex().items_center().gap(t.space.xs)
                .text_color(if muted_colors { t.text.disabled } else { colors.label })
                .child(dot(if muted_colors { t.text.disabled } else { colors.fill })).child(name)
                .when(live, |el| el.child(
                    Type::Caption.style(div(), t).flex().items_center().gap(t.space.xs).ml_auto()
                        .text_color(t.live).child(dot(alpha(t.live, live_opacity))).child("Live"),
                )))
            .child(caption_row.flex_none())
            .child(div().relative().mt(t.space.md).flex_1().max_h(px(460.))
                .when(channel.is_none(), |el| el.child(div().absolute().left(-t.space.md)
                    .top_0().bottom_0().w(t.space.hairline).bg(t.border.hairline)))
                .child(fader))
            .child(div().mt(t.space.sm).flex_none().flex().justify_center()
                .child(self.readout(i, level.volume, available, can_edit, level.write_failed, t, window, cx)))
            .child(div().mt(t.space.xs).flex_none()
                .child(Button::new(("channel-mute", i)).width(px(STRIP_WIDTH)).focus(&self.mutes[i])
                    .label(if level.muted { "Muted" } else { "Mute" }).pressed(level.muted).muted(level.muted)
                    .accessibility_label(format!("Mute {name}"))
                    .icon(if level.muted { Icon::SpeakerOff } else { Icon::Speaker })
                    .tooltip(if level.muted { "Unmute (M)" } else { "Mute (M)" })
                    .disabled(!can_mute).on_click(move |_, cx| toggle_mute(&mute, channel, cx))))
    }

    #[allow(clippy::too_many_arguments)]
    fn readout(&self, i: usize, value: f32, available: bool, enabled: bool, failed: bool,
        t: &Tokens, window: &Window, cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let el = Type::Readout.style(div(), t).id(("volume-readout", i)).relative()
            .w(px(56.)).h(px(20.)).flex().items_center().justify_center().rounded(t.radius.control);
        if let Some(edit) = self.edit.filter(|edit| edit.strip == i).filter(|_| enabled) {
            let focus = self.input.focus_handle(cx);
            return el.key_context("SonarVolumeEdit")
                .on_action(cx.listener(|this, _: &CancelVolumeEdit, window, cx| {
                    if let Some(edit) = this.edit.take() { this.readouts[edit.strip].focus(window, cx); }
                    cx.notify();
                }))
                .bg(t.surface.window).border_1().border_color(if edit.invalid { t.error } else { t.border.control })
                .when(focus.is_focused(window), |el| el.child(ring(t.radius.control, px(3.), t.focus)))
                .child(Input::new(&self.input).size_full().appearance(false).focus_bordered(false).text_center()
                    .aria_label(format!("{} volume percent", CHANNEL_LABELS[i])));
        }
        let value = if available { format!("{:.0}%", value * 100.) } else { "—".into() };
        let el = el.when(!enabled, |el| el.text_color(t.text.disabled)).child(value.clone());
        if !enabled { return el; }
        let edit = cx.weak_entity();
        let a11y_edit = edit.clone();
        let focus = &self.readouts[i];
        let (hover, press) = (t.surface.hover, t.surface.press);
        Tooltip::new(if failed { "Edit the volume to retry the write." } else { "Edit volume (Enter)" }).attach(
            el.role(Role::Button).aria_label(format!("Edit {} volume, {value}", CHANNEL_LABELS[i]))
                .track_focus(focus).tab_stop(true).cursor_pointer()
                .hover(move |s| s.bg(hover)).active(move |s| s.bg(press))
                .when(focus.is_focused(window), |el| el.child(ring(t.radius.control, px(3.), t.focus)))
                .on_click(move |_, window, cx| { let _ = edit.update(cx, |this, cx| this.edit_volume(i, window, cx)); })
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                    let _ = a11y_edit.update(cx, |this, cx| this.edit_volume(i, window, cx));
                }),
            cx,
        )
    }

    fn strip_region(&self, width: Pixels, t: &Tokens, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let model = self.state.read(cx);
        let loading = matches!(model.load, LoadState::Loading);
        let unavailable = model.ids.channels.iter().all(Option::is_none);
        let daemon_stopped = !model.daemon_running && !self.daemon_dismissed;
        let region = div().flex_1().min_w_0().min_h_0().flex().flex_col();
        if let LoadState::Failed(error) = &model.load {
            let retry = self.state.clone();
            let retry_button = Button::new("retry-pipewire").kind(ButtonKind::Secondary).label("Retry")
                .tooltip(error.clone()).on_click(move |_, cx| retry.read(cx).refresh());
            return region.items_center().justify_center().gap(t.space.sm).px(t.space.lg)
                .child(Type::Title.style(div(), t).child("PipeWire isn't responding."))
                .child(Type::Caption.style(div(), t).text_center().max_w(px(240.))
                    .child("Sonar needs PipeWire and WirePlumber running."))
                .child(retry_button);
        }
        let start = self.state.clone();
        let dismiss = cx.weak_entity();
        let show_details = dismiss.clone();
        let padding = ((width - px(STRIP_ROW_WIDTH)) * 0.5).max(t.space.lg);
        let mut app_counts = [0; 5];
        if !loading {
            let apps = model.streams.iter().filter_map(|stream| Some((stream.channel?, stream.app_name.as_str())))
                .collect::<std::collections::BTreeSet<_>>();
            for (channel, _) in apps { app_counts[channel.index()] += 1; }
        }
        let strips: [_; 6] = std::array::from_fn(|i| {
            self.strip(i, app_counts.get(i).copied().unwrap_or(0), loading, t, window, cx)
        });
        region.when(!loading && (unavailable || daemon_stopped), |region| region.child(
            div().flex_none().px(t.space.lg).pt(t.space.sm).flex().flex_col().gap(t.space.xs)
                .when(unavailable, |el| el.child(
                    banner(t, "Sonar sinks aren't loaded. Check the sonar-daemon service and the PipeWire sink config.")
                        .child(Button::new("sonar-details").label(if self.sink_details { "Hide details" } else { "Show details" })
                            .pressed(self.sink_details).on_click(move |_, cx| {
                                let _ = show_details.update(cx, |this, cx| { this.sink_details = !this.sink_details; cx.notify(); });
                            })),
                ))
                .when(unavailable && self.sink_details, |el| el.child(
                    Type::Caption.style(div(), t).pl(t.space.xl)
                        .child("Missing sinks: Sonar_Game, Sonar_Chat, Sonar_Media, Sonar_AUX and Sonar_VoiceChat."),
                ))
                .when(daemon_stopped, |el| el.child(
                    banner(t, "Routing and ChatMix aren't enforced while the daemon is stopped.")
                        .child(Button::new("start-daemon").label("Start").accessibility_label("Start Sonar daemon")
                            .on_click(move |_, cx| start.update(cx, |state, cx| state.start_daemon(cx))))
                        .child(Button::new("dismiss-daemon-warning").icon(Icon::Close)
                            .tooltip("Dismiss daemon warning for this session").on_click(move |_, cx| {
                                let _ = dismiss.update(cx, |this, cx| { this.daemon_dismissed = true; cx.notify(); });
                            })),
                )),
        ))
        .child(div().id("mixer-vertical").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.vertical)
            .child(div().id("mixer-channels").w_full().h_full().min_h(px(338.)).flex().px(padding).py(t.space.lg)
                .overflow_x_scroll().track_scroll(&self.horizontal).children(strips)))
    }
}

fn toggle_mute(state: &Entity<AppState>, channel: Option<Channel>, cx: &mut App) {
    state.update(cx, |state, cx| state.set_mute(channel, !state.channel(channel).muted, cx));
}

fn step_balance(position: f32, step: i32) -> f32 {
    let current = (position * 100.).round() as i32;
    // A fine step from the detent must clear the dead zone or it never moves.
    let next = if current.abs() <= 3 { step.signum() * step.abs().max(4) } else { current + step };
    snap_balance(next)
}

fn snap_balance(percent: i32) -> f32 {
    if (-3..=3).contains(&percent) { 0. } else { percent.clamp(-100, 100) as f32 / 100. }
}

fn banner(t: &Tokens, caption: &'static str) -> Div {
    div().flex().items_center().gap(t.space.sm)
        .child(icon(Icon::Warning, px(16.)).text_color(t.warn))
        .child(Type::Caption.style(div(), t).flex_1().min_w_0().child(caption))
}

impl Render for MixerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let model = self.state.read(cx);
        let width = window.viewport_size().width;
        let docked = model.window.routing && width >= px(900.);
        let mix_available = matches!(model.load, LoadState::Ready)
            && model.ids.channels[..2].iter().any(Option::is_some);
        if !mix_available { self.mix_pointer.drag_value.set(None); }
        div().flex_1().min_w_0().min_h_0().size_full().flex().flex_col().bg(t.surface.window)
            .child(self.chatmix(mix_available, &t, window, cx))
            .child(div().flex_1().min_h_0().flex()
                .child(self.strip_region(width - px(if docked { 264. } else { 0. }), &t, window, cx))
                .when(docked, |body| body.child(div().w(px(264.)).flex_none())))
    }
}

#[cfg(test)]
mod tests {
    use super::step_balance;

    #[test]
    fn fine_steps_leave_and_reenter_the_center_detent() {
        assert_eq!(step_balance(0., -1), -0.04);
        assert_eq!(step_balance(-0.04, -1), -0.05);
        assert_eq!(step_balance(-0.04, 1), 0.);
        assert_eq!(step_balance(0., 1), 0.04);
        assert_eq!(step_balance(0.99, 5), 1.);
    }
}
