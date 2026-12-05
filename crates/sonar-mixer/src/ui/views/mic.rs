//! Microphone input, presets and the filter-chain editor.

use std::{cell::Cell, rc::Rc, time::{Duration, Instant}};

use gpui_kit::{base::Popover, component::input::{Input, InputEvent, InputState},
    prelude::FluentBuilder as _, *};
use sonar_core::mic::{Effects, autotune::WARMUP_SAMPLES, effects::{Eq, EqBandKind}, input, presets};

use crate::ui::{
    SavePreset,
    components::{Button, ButtonKind, Icon, ParameterSlider, Select, SelectItem, SliderRange,
        Switch, dot, icon, paint_ring, popup_surface, rect, ring},
    state::{AppState, ApplyState, LoadState, preset_label},
    theme::{Tokens, Type, alpha},
};

const DEVICES: [(&str, &str, &str); 3] = [
    ("hyperx_mono", "HyperX QuadCast, mono", "via sonar_hyperx_mono remap"),
    ("hyperx", "HyperX QuadCast, stereo", ""),
    ("arctis", "Arctis Nova 7, mono", ""),
];
const APPLY_INDICATOR: Duration = Duration::from_millis(300);
const APPLIED_INDICATOR: Duration = Duration::from_millis(1500);
const SIDEBAR_BREAKPOINT: Pixels = px(860.);
const CHAIN_GRID_BREAKPOINT: Pixels = px(960.);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Anchor { Preset, Save, Delete, More }

enum Panel {
    Save,
    Replace(String),
    Delete(String),
    Discard(SharedString),
    More,
    Reset,
}

impl Panel {
    fn anchor(&self) -> Anchor {
        match self {
            Self::Save | Self::Replace(_) => Anchor::Save,
            Self::Delete(_) => Anchor::Delete,
            Self::Discard(_) => Anchor::Preset,
            Self::More | Self::Reset => Anchor::More,
        }
    }
}

pub struct MicView {
    state: Entity<AppState>,
    name: Entity<InputState>,
    panel: Option<Panel>,
    error: Option<String>,
    cancel_focus: FocusHandle,
    eq_input: Entity<InputState>,
    eq_edit: Option<(usize, FocusHandle)>,
    eq_focus: [FocusHandle; 6],
    eq_pointer: [Rc<BandPointer>; 6],
    card_focus: [FocusHandle; 5],
    sidebar_focus: FocusHandle,
    chain_scroll: ScrollHandle,
    eq_invalid: bool,
    live_epoch: Instant,
    live_action: Option<(String, Instant)>,
    deadline: Option<Instant>,
    _subscriptions: Vec<Subscription>,
}

impl MicView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Preset name"));
        let eq_input = cx.new(|cx| InputState::new(window, cx));
        let name_events = cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { .. } if matches!(this.panel, Some(Panel::Save)) => {
                    this.save(false, window, cx);
                }
                InputEvent::Change => { this.error = None; cx.notify(); }
                _ => {}
            }
        });
        let eq_events = cx.subscribe_in(&eq_input, window, |this, input, event: &InputEvent, window, cx| {
            let Some((index, focus)) = this.eq_edit.clone() else { return };
            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) { return; }
            let value = input.read(cx).value();
            let value = value.trim().trim_end_matches("dB").trim().replace('−', "-");
            if let Some(db) = value.parse::<f32>().ok().filter(|db| (-12. ..=12.).contains(db)) {
                this.eq_edit = None;
                this.write_band(index, db, cx);
                if matches!(event, InputEvent::PressEnter { .. }) { focus.focus(window, cx); }
            } else {
                this.eq_invalid = true;
            }
            cx.notify();
        });
        let changes = cx.observe(&state, |this, state, cx| {
            let state = state.read(cx);
            if state.live_running() {
                if let Some(action) = state.live_status.as_ref().and_then(|status| status.last_action.as_ref()) {
                    if this.live_action.as_ref().is_none_or(|(previous, since)|
                        previous != action || since.elapsed() >= Duration::from_secs(60))
                    {
                        this.live_action = Some((action.clone(), Instant::now()));
                    }
                }
            } else {
                this.live_action = None;
            }
            cx.notify();
        });
        let sidebar_focus = cx.focus_handle();
        let card_focus = std::array::from_fn(|_| cx.focus_handle());
        let mut subscriptions = vec![name_events, eq_events, changes];
        subscriptions.push(cx.on_focus_in(&sidebar_focus, window, |this, window, _| {
            if window.last_input_was_keyboard() && window.viewport_size().width < SIDEBAR_BREAKPOINT {
                this.chain_scroll.scroll_to_item(0);
                window.refresh();
            }
        }));
        for (index, focus) in card_focus.iter().enumerate() {
            subscriptions.push(cx.on_focus_in(focus, window, move |this, window, cx| {
                if !window.last_input_was_keyboard() { return; }
                let width = window.viewport_size().width;
                let row = if width >= CHAIN_GRID_BREAKPOINT { [0, 0, 1, 2, 2][index] } else { index };
                let before = usize::from(width < SIDEBAR_BREAKPOINT) + usize::from(filter_stopped(this.state.read(cx)));
                this.chain_scroll.scroll_to_item(row + before);
                window.refresh();
            }));
        }
        Self { state, name, panel: None, error: None, cancel_focus: cx.focus_handle(), eq_input, eq_edit: None,
            eq_invalid: false, eq_focus: std::array::from_fn(|_| cx.focus_handle()),
            eq_pointer: std::array::from_fn(|_| Rc::new(BandPointer::default())),
            card_focus, sidebar_focus, chain_scroll: ScrollHandle::new(),
            live_epoch: Instant::now(), live_action: None, deadline: None,
            _subscriptions: subscriptions }
    }

    pub fn open_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.panel, Some(Panel::Save | Panel::Replace(_))) { return; }
        self.name.update(cx, |name, cx| { name.set_value("", window, cx); });
        self.set_panel(Some(Panel::Save), cx);
    }

    fn set_panel(&mut self, panel: Option<Panel>, cx: &mut Context<Self>) {
        self.panel = panel;
        self.error = None;
        cx.notify();
    }

    fn save(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let value = match &self.panel {
            Some(Panel::Replace(name)) if replace => SharedString::from(name.clone()),
            Some(Panel::Save) if !replace => self.name.read(cx).value(),
            _ => return,
        };
        let name = value.trim();
        if !replace && self.state.read(cx).mic.custom_presets.contains_key(name) {
            self.set_panel(Some(Panel::Replace(name.to_owned())), cx);
            self.focus_cancel(window);
            return;
        }
        match self.state.update(cx, |state, cx| state.save_preset(name, replace, cx)) {
            Ok(()) => self.set_panel(None, cx),
            Err(error) => { self.error = Some(error.to_string()); cx.notify(); }
        }
    }

    fn focus_cancel(&self, window: &Window) {
        let focus = self.cancel_focus.clone();
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
    }

    fn choose_preset(&mut self, name: SharedString, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if name.as_ref() == state.active_preset.as_str() { return; }
        if state.preset_modified {
            self.set_panel(Some(Panel::Discard(name)), cx);
        } else {
            self.state.update(cx, |state, cx| state.apply_preset(&name, cx));
        }
    }

    fn ask_delete(&mut self, cx: &mut Context<Self>) {
        let name = &self.state.read(cx).active_preset;
        if name.starts_with(presets::CUSTOM_PREFIX) {
            self.set_panel(Some(Panel::Delete(name.clone())), cx);
        }
    }

    fn popup(&self, anchor: Anchor, id: &'static str, cx: &Context<Self>) -> Popover {
        let open = self.panel.as_ref().is_some_and(|panel| panel.anchor() == anchor);
        let view = cx.weak_entity();
        let changed = view.clone();
        let mut popup = Popover::new(id).open(open).offset(px(4.))
            .trigger_with(|_, _, _| div().size(px(1.)).into_any_element())
            .on_open_change(move |open, _, cx| {
                if !*open {
                    let _ = changed.update(cx, |this, cx| {
                        if this.panel.as_ref().is_some_and(|panel| panel.anchor() == anchor) {
                            this.set_panel(None, cx);
                        }
                    });
                }
            })
            .content(move |_, window, cx| view.upgrade()
                .map_or_else(|| div().into_any_element(), |view| Self::popup_contents(view, window, cx).into_any_element()));
        if open {
            if matches!(self.panel, Some(Panel::Save)) {
                popup = popup.track_focus(&self.name.read(cx).focus_handle(cx));
            } else if !matches!(self.panel, Some(Panel::More)) {
                popup = popup.track_focus(&self.cancel_focus);
            }
        }
        popup
    }

    fn popup_contents(view: Entity<Self>, window: &mut Window, cx: &mut App) -> Div {
        let t = Tokens::get(cx).clone();
        let this = view.read(cx);
        let Some(panel) = &this.panel else { return div() };
        let close = popup_button(&view, "mic-panel-cancel", "Cancel", ButtonKind::Ghost,
            |this, _, cx| this.set_panel(None, cx));
        let surface = popup_surface(&t).w(px(280.)).p(t.space.md).flex().flex_col().gap(t.space.sm);
        if matches!(panel, Panel::More) {
            return surface
                .child(popup_button(&view, "mic-reset", "Reset all effects to factory defaults", ButtonKind::Ghost,
                    |this, window, cx| {
                        this.set_panel(Some(Panel::Reset), cx);
                        this.focus_cancel(window);
                    }).element(window, cx))
                .child(popup_button(&view, "mic-open-config", "Open config folder", ButtonKind::Ghost,
                    |this, _, cx| {
                        this.state.read(cx).open_config_folder();
                        this.set_panel(None, cx);
                    }).element(window, cx));
        }
        let (title, message, confirm): (&str, Option<String>, Button) = match panel {
            Panel::Save => ("Save current mic settings as…", None,
                popup_button(&view, "mic-save-confirm", "Save", ButtonKind::Primary,
                    |this, window, cx| this.save(false, window, cx))),
            Panel::Replace(name) => ("Replace preset?", Some(format!("“{name}” exists. Replace it?")),
                popup_button(&view, "mic-replace-confirm", "Replace", ButtonKind::Destructive,
                    |this, window, cx| this.save(true, window, cx))),
            Panel::Delete(name) => {
                let label = format!("“{}” will be deleted. Your current effects will stay as they are.", preset_label(name));
                let name = name.clone();
                ("Delete preset?", Some(label),
                    popup_button(&view, "mic-delete-confirm", "Delete", ButtonKind::Destructive,
                        move |this, _, cx| {
                            this.state.update(cx, |state, cx| state.delete_preset(&name, cx));
                            this.set_panel(None, cx);
                        }))
            }
            Panel::Discard(name) => {
                let label = format!("Switching to “{}” replaces your unsaved changes.", preset_label(name));
                let name = name.clone();
                ("Discard changes?", Some(label),
                    popup_button(&view, "mic-discard-confirm", "Discard", ButtonKind::Destructive,
                        move |this, _, cx| {
                            this.state.update(cx, |state, cx| state.apply_preset(&name, cx));
                            this.set_panel(None, cx);
                        }))
            }
            Panel::Reset => ("Reset all effects?", Some("Restore the factory effects and select Default.".into()),
                popup_button(&view, "mic-reset-confirm", "Reset", ButtonKind::Destructive,
                    |this, _, cx| {
                        this.state.update(cx, |state, cx| state.reset_effects(cx));
                        this.set_panel(None, cx);
                    })),
            Panel::More => unreachable!(),
        };
        let save = matches!(panel, Panel::Save);
        let replace = matches!(panel, Panel::Replace(_));
        let field = save.then(|| {
            let count = this.name.read(cx).value().chars().count();
            let focused = this.name.read(cx).focus_handle(cx).is_focused(window);
            div().relative().flex().items_center().h(t.space.field).rounded(t.radius.control)
                .bg(t.surface.window).border_1().border_color(if this.error.is_some() { t.error } else { t.border.control })
                .when(focused, |el| el.child(ring(t.radius.control, px(2.), t.focus)))
                .child(Input::new(&this.name).appearance(false).focus_bordered(false).flex_1().min_w_0())
                .child(Type::Caption.style(div(), &t).px(t.space.sm).child(format!("{count}/24")))
        });
        let error = this.error.clone();
        let close = if replace {
            popup_button(&view, "mic-pick-name", "Pick another", ButtonKind::Ghost, |this, window, cx| {
                this.set_panel(Some(Panel::Save), cx);
                let input = this.name.clone();
                window.on_next_frame(move |window, cx| {
                    input.update(cx, |input, cx| { input.select_all(window, cx); input.focus(window, cx); });
                });
            })
        } else { close }.focus(&this.cancel_focus);
        surface.child(Type::Title.style(div(), &t).child(title)).children(field)
            .children(message.map(|message| caption(&t, message)))
            .children(error.map(|error| caption(&t, error).text_color(t.error)))
            .child(div().flex().justify_end().gap(t.space.sm)
                .child(close.element(window, cx)).child(confirm.element(window, cx)))
    }

    fn preset_bar(&self, t: &Tokens, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let name = state.active_preset.clone();
        let modified = state.preset_modified;
        let custom = name.starts_with(presets::CUSTOM_PREFIX);
        let mut items = vec![SelectItem::group("Built-in")];
        items.extend(presets::BUILTIN_NAMES.map(|name| SelectItem::new(name, name)));
        let mut custom_names: Vec<_> = state.preset_names.iter().filter(|name| name.starts_with(presets::CUSTOM_PREFIX)).collect();
        custom_names.sort_unstable_by(|left, right| preset_label(left).cmp(preset_label(right)));
        if !custom_names.is_empty() {
            items.push(SelectItem::group("Custom"));
            items.extend(custom_names.into_iter().map(|name| SelectItem::new(name.clone(), preset_label(name).to_owned())));
        }
        let view = cx.entity();
        let weak = view.downgrade();
        let select = Select::new("mic-preset", "Preset", items).width(px(220.)).selected(name)
            .on_select(move |name, _, cx| { let _ = weak.update(cx, |this, cx| this.choose_preset(name, cx)); });
        let select = if custom {
            let weak = view.downgrade();
            select.on_delete(move |_, cx| { let _ = weak.update(cx, |this, cx| this.ask_delete(cx)); })
        } else { select };
        let revert = state_button(&self.state, "mic-revert", "Revert", ButtonKind::Ghost, AppState::revert_preset)
            .disabled(!modified);
        let save = popup_button(&view, "mic-save-as", "Save as…", ButtonKind::Secondary, Self::open_save)
            .tooltip("Save as (Ctrl+S)");
        let delete = popup_button(&view, "mic-delete", "Delete", ButtonKind::Ghost,
            |this, _, cx| this.ask_delete(cx)).icon(Icon::Trash).disabled(!custom);
        let more = popup_button(&view, "mic-more", "More", ButtonKind::Ghost,
            |this, _, cx| this.set_panel(Some(Panel::More), cx))
            .icon(Icon::More).width(t.space.button).tooltip("More preset actions");
        div().h(t.space.preset).flex_none().flex().items_center().gap(t.space.sm)
            .border_b_1().border_color(t.border.hairline)
            .child(Type::Small.style(div(), t).mr(t.space.sm).child("Preset"))
            .child(anchored(select, self.popup(Anchor::Preset, "mic-discard-popover", cx)))
            .child(div().w(px(72.)).flex_none().flex().items_center().gap(t.space.xs)
                .when(modified, |el| el.child(dot(t.live)).child(caption(t, "Modified"))))
            .child(revert.element(window, cx))
            .child(anchored(save.element(window, cx), self.popup(Anchor::Save, "mic-save-popover", cx)))
            .child(anchored(delete.element(window, cx), self.popup(Anchor::Delete, "mic-delete-popover", cx)))
            .child(div().flex_1())
            .child(anchored(more.element(window, cx), self.popup(Anchor::More, "mic-more-popover", cx)))
    }

    fn input_section(&self, t: &Tokens, cx: &App) -> Div {
        let state = self.state.read(cx);
        let key = state.mic.state.mic_input.as_str();
        let &(key, product, _) = DEVICES.iter().find(|device| device.0 == key).unwrap_or(&DEVICES[0]);
        let items = DEVICES.map(|(key, name, detail)| {
            let item = SelectItem::new(key, name);
            if detail.is_empty() { item } else { item.caption(detail) }
        }).into();
        let processed = state.mic_is_default();
        let default_text = if processed {
            "Default: Sonar Mic (processed)".into()
        } else if state.default_source.as_deref() == input::target_for_key(key) {
            format!("Default: {product} (raw, no processing)")
        } else if state.default_source.is_some() {
            "Default: another input (not processed by Sonar)".into()
        } else {
            "No system input detected".into()
        };
        let device_state = self.state.clone();
        let default_state = self.state.clone();
        div().flex().flex_col().gap(t.space.sm)
            .child(Type::Title.style(div(), t).child("Input"))
            .child(Select::new("mic-device", "Input device", items).width(px(272.)).selected(key)
                .disabled(state.mic_applying())
                .on_select(move |key, _, cx| device_state.update(cx, |state, cx| state.set_mic_input(&key, cx))))
            .child(caption(t, format!("Processing: {product} → Sonar Mic")))
            .child(Switch::new("mic-default", processed).label("Use as system input")
                .tooltip("Set Sonar Mic as the default recording source.")
                .on_change(move |on, _, cx| default_state.update(cx, |state, cx| state.set_default_mic(on, cx))))
            .child(div().flex().items_start().gap(t.space.xs)
                .when(!processed, |el| el.child(icon(Icon::Warning, px(14.)).text_color(t.warn)))
                .child(caption(t, default_text).when(!processed, |el| el.text_color(t.warn))))
    }

    fn live_section(&self, t: &Tokens, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let status = state.live_status.as_ref();
        let enabled = state.live_enabled();
        let running = state.live_running();
        let daemon = state.daemon_running;
        let warming = status.filter(|s| s.warming_up == Some(true)).map(|s| {
            let total = s.warmup_total.unwrap_or(WARMUP_SAMPLES).min(WARMUP_SAMPLES);
            (s.warmup_count.unwrap_or(0).min(total), total)
        });
        let error = status.and_then(|s| s.error.as_deref());
        let (label, color): (String, Hsla) = if !daemon {
            ("Daemon stopped. Auto-tune needs the sonar-daemon service.".into(), t.warn)
        } else if !enabled {
            ("Off".into(), t.text.disabled)
        } else if let Some(error) = error {
            (if error.eq_ignore_ascii_case("mic unavailable") { "Mic unavailable. Retrying.".into() } else { error.into() }, t.error)
        } else if let Some((count, total)) = warming {
            (format!("Warming up, {count} of {total}"), t.live)
        } else if running {
            ("Running".into(), t.live)
        } else {
            ("Starting".into(), t.live)
        };
        let live = self.state.clone();
        let readings = status.filter(|_| running && warming.is_none() && error.is_none()).map(|status| {
            div().flex().gap(t.space.sm).children([
                ("Noise", status.noise_db), ("Voice", status.voice_db), ("Peak", status.peak_db),
            ].map(|(name, level)| div().w(px(72.)).flex().flex_col().items_end()
                .child(caption(t, name))
                .child(Type::ReadoutSmall.style(div(), t).text_color(t.text.strong)
                    .child(level.map_or_else(|| "—".into(), |db| db_text(db, 0, false))))))
        });
        let live_change = self.live_action.as_ref().filter(|(_, since)| since.elapsed() < Duration::from_secs(60));
        let holding = status.and_then(|status| status.cooldown_remain).filter(|&seconds| running && seconds > 0);
        let warming = warming.filter(|_| enabled && daemon && error.is_none());
        let start = (!daemon).then(|| state_button(&self.state, "mic-start-daemon", "Start daemon",
            ButtonKind::Secondary, AppState::start_daemon).element(window, cx));
        div().flex().flex_col().gap(t.space.sm)
            .child(div().flex().items_center().justify_between().child(Type::Title.style(div(), t).child("Live auto-tune"))
                .child(Switch::new("mic-live", running).accessibility_label("Live auto-tune")
                    .disabled(!daemon)
                    .on_change(move |_, _, cx| live.update(cx, |state, cx| state.set_live(!enabled, cx)))))
            .child(caption(t, "Adjusts gate, noise reduction and compressor while you’re silent. Saved to your effects."))
            .child(card(t).child(div().flex().items_start().gap(t.space.sm)
                    .child(div().pt(t.space.xs).child(status_dot(t, color, color == t.live, self.live_epoch)))
                    .child(Type::Label.style(div(), t).text_color(if color == t.error || !daemon { color } else { t.text.primary }).child(label)))
                .when_some(warming, |el, (count, total)| {
                    el.child(div().flex().gap(t.space.xs).children((0..total).map(|i| {
                        div().size(t.space.xs).rounded_full().bg(if i < count { t.live } else { t.border.control })
                    })))
                })
                .children(start).children(readings)
                .when_some(live_change, |el, (action, since)| el.child(caption(t,
                    format!("{} · {} s ago", live_action_label(action), since.elapsed().as_secs()))
                    .text_color(if since.elapsed() < Duration::from_secs(4) { t.live } else { t.text.secondary })))
                .when_some(holding, |el, seconds| el.child(caption(t, format!("Holding for {seconds} s")))))
    }

    fn schedule_status(&mut self, cx: &mut Context<Self>) {
        let live = self.live_action.as_ref().map(|(_, since)| *since);
        let apply = match self.state.read(cx).apply {
            ApplyState::Applying(since) => Some(since + APPLY_INDICATOR),
            ApplyState::Applied(Some(since)) => Some(since + APPLIED_INDICATOR),
            _ => None,
        };
        let now = Instant::now();
        let deadline = [apply, live.map(|t| t + Duration::from_secs(4)), live.map(|t| t + Duration::from_secs(60))]
            .into_iter().flatten().filter(|&deadline| deadline > now).min();
        if self.deadline == deadline { return; }
        self.deadline = deadline;
        if let Some(deadline) = deadline {
            let timer = cx.background_executor().timer(deadline.saturating_duration_since(now));
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| {
                    if this.deadline == Some(deadline) { this.deadline = None; cx.notify(); }
                });
            }).detach();
        }
    }

    fn footer(&self, t: &Tokens, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let (text, color, mark, action, extra) = match &state.apply {
            ApplyState::Applied(since) => ("Applied".into(), t.text.secondary,
                since.filter(|since| since.elapsed() < APPLIED_INDICATOR).map(|_| dot(t.ok).into_any_element()), None, None),
            ApplyState::Pending { changes } => (
                format!("{changes} {} waiting. Applies when you stop speaking.", if *changes == 1 { "change" } else { "changes" }),
                t.text.secondary, None, Some(apply_button(&self.state, "Apply now")), None),
            ApplyState::SpeechDetected => (
                "No quiet interval detected. Apply now (mic cuts out for about 1 s) or keep waiting.".into(), t.text.secondary, None,
                Some(apply_button(&self.state, "Apply now")), Some(state_button(&self.state,
                    "mic-keep-waiting", "Keep waiting", ButtonKind::Ghost, AppState::keep_waiting))),
            ApplyState::Applying(since) => ("Applying. Mic is back in about 1 s.".into(), t.text.secondary,
                (since.elapsed() >= APPLY_INDICATOR).then(|| spinner(t, *since).into_any_element()),
                None, None),
            ApplyState::Failed(error) => (format!("Couldn’t apply: {error}. The previous chain is still running."),
                t.error, Some(icon(Icon::Warning, px(14.)).text_color(t.error).into_any_element()),
                Some(apply_button(&self.state, "Retry")), Some(config_button(&self.state))),
        };
        div().min_h(t.space.status).flex().items_center().flex_wrap().gap(t.space.sm)
            .children(mark).child(Type::Caption.style(div(), t).text_color(color).child(text))
            .children(action.into_iter().chain(extra).map(|button| button.element(window, cx)))
    }

    fn write_band(&self, index: usize, db: f32, cx: &mut App) {
        let db = f64::from((db * 2.).round() / 2.);
        self.state.update(cx, |state, cx| state.update_effects(move |effects| effects.eq.bands[index].gain_db = db, cx));
    }
}

fn popup_button(view: &Entity<MicView>, id: &'static str, label: &'static str, kind: ButtonKind,
    action: impl Fn(&mut MicView, &mut Window, &mut Context<MicView>) + 'static) -> Button {
    let view = view.downgrade();
    let mut button = Button::new(id).kind(kind).accessibility_label(label)
        .on_click(move |window, cx| { let _ = view.update(cx, |this, cx| action(this, window, cx)); });
    if id != "mic-more" { button = button.label(label); }
    button
}

fn anchored(trigger: impl IntoElement, popup: Popover) -> Div {
    div().relative().flex_none().child(trigger).child(div().absolute().left_0().bottom_0().child(popup))
}

fn state_button(state: &Entity<AppState>, id: &'static str, label: &'static str, kind: ButtonKind,
    action: fn(&mut AppState, &mut Context<AppState>)) -> Button {
    let state = state.clone();
    Button::new(id).label(label).kind(kind).on_click(move |_, cx| state.update(cx, action))
}

fn apply_button(state: &Entity<AppState>, label: &'static str) -> Button {
    state_button(state, "mic-apply-now", label, ButtonKind::Ghost, AppState::apply_now)
}

fn config_button(state: &Entity<AppState>) -> Button {
    let state = state.clone();
    Button::new("mic-show-config").label("Show config").on_click(move |_, cx| state.read(cx).open_config_folder())
}

fn caption(t: &Tokens, value: impl Into<SharedString>) -> Div {
    Type::Caption.style(div(), t).max_w(px(240.)).child(value.into())
}

fn card(t: &Tokens) -> Div {
    div().bg(t.surface.card).border_1().border_color(t.border.hairline).rounded(t.radius.card)
        .p(t.space.md).flex().flex_col().gap(t.space.sm)
}

fn db_text(db: f64, precision: usize, signed: bool) -> String {
    let digits = if signed && db != 0. { format!("{db:+.precision$}") } else { format!("{db:.precision$}") };
    format!("{} dB", digits.replace('-', "−"))
}

fn filter_stopped(state: &AppState) -> bool {
    matches!(state.load, LoadState::Ready) && !state.filter_running
}

#[derive(Clone, Copy)]
enum Effect { Noise, Gate, Eq, Compressor, Limiter }

impl Effect {
    fn header(self, effects: &Effects) -> (u8, &'static str, bool, String, &'static str) {
        match self {
            Self::Noise => (1, "Noise reduction", effects.rnnoise.enabled,
                format!("{:.0} % strength", effects.rnnoise.threshold), "Reduce background noise such as fans and keyboard sounds with RNNoise."),
            Self::Gate => (2, "Noise gate", effects.gate.enabled,
                dynamics_preview(effects.gate.threshold_db, effects.gate.ratio), "Attenuate quiet sounds between words."),
            Self::Eq => {
                let count = effects.eq.bands.iter().filter(|band| band.gain_db.abs() >= 0.5).count();
                let preview = match count { 0 => "Flat".into(), 1 => "1 band active".into(), n => format!("{n} bands active") };
                (3, "Equalizer", effects.eq.enabled, preview, "Boost or cut frequency bands to shape your voice.")
            }
            Self::Compressor => (4, "Compressor", effects.compressor.enabled,
                dynamics_preview(effects.compressor.threshold_db, effects.compressor.ratio), "Reduce loud peaks to even out your voice level."),
            Self::Limiter => (5, "Limiter", effects.limiter.enabled,
                db_text(effects.limiter.ceiling_db, 1, false), "Set a hard output ceiling to prevent clipping."),
        }
    }

    fn enable(self, effects: &mut Effects, enabled: bool) {
        match self {
            Self::Noise => effects.rnnoise.enabled = enabled,
            Self::Gate => effects.gate.enabled = enabled,
            Self::Eq => effects.eq.enabled = enabled,
            Self::Compressor => effects.compressor.enabled = enabled,
            Self::Limiter => effects.limiter.enabled = enabled,
        }
    }

}

fn live_action_label(action: &str) -> &str {
    match action {
        "enable rnnoise" => "Enabled noise reduction",
        "enable gate" => "Enabled noise gate",
        "enable comp" => "Enabled compressor",
        "gate" => "Adjusted gate threshold",
        "noisy" => "Increased noise reduction",
        "clean" => "Decreased noise reduction",
        "level" => "Adjusted compressor makeup",
        "peaky" => "Lowered compressor threshold",
        _ => action,
    }
}

fn dynamics_preview(threshold: f64, ratio: f64) -> String {
    format!("{} · {ratio:.1} :1", db_text(threshold, 0, false))
}

impl MicView {
    fn effect(&self, effect: Effect, effects: &Effects, t: &Tokens, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let (index, title, enabled, preview, description) = effect.header(effects);
        let state = self.state.clone();
        let toggle = Switch::new(("mic-effect-enabled", index as usize), enabled)
            .accessibility_label(format!("Enable {title}")).tooltip(description)
            .on_change(move |enabled, _, cx|
                state.update(cx, |state, cx| state.update_effects(move |effects| effect.enable(effects, enabled), cx)));
        let body = if matches!(effect, Effect::Eq) {
            div().flex().flex_col().gap(t.space.md)
                .child(eq_plot(&effects.eq, t))
                .child(div().w_full().flex().justify_between().children(
                    effects.eq.bands.iter().enumerate().map(|(index, band)|
                        self.eq_band(index, band.kind, band.freq, band.gain_db, t, window, cx))))
        } else {
            self.parameters(effect, effects, t)
        };
        let border = t.border.control;
        let focus = &self.card_focus[index as usize - 1];
        card(t).id(("mic-effect", index as usize)).self_start().w_full().flex_none()
            .hover(move |el| el.border_color(border))
            .track_focus(focus).when(focus.contains_focused(window, cx), |el| el.border_color(border))
            .child(div().flex().items_center().h(t.space.field).gap(t.space.sm)
                .child(toggle)
                .child(caption(t, index.to_string()))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(Type::Title.style(div(), t).when(!enabled, |el| el.text_color(t.text.secondary)).child(title))
                    .child(caption(t, if enabled { preview } else { format!("Off · {preview}") }))))
            .child(body.when(!enabled, |el| el.opacity(0.6)))
    }

    fn parameters(&self, effect: Effect, effects: &Effects, t: &Tokens) -> Div {
        const ATTACK: SliderRange = SliderRange::new(0.1, 500., 1., 20.);
        const RELEASE: SliderRange = SliderRange::new(1., 2000., 1., 250.);
        const ATTACK_HELP: &str = "How quickly the effect responds after the signal crosses the threshold.";
        const RELEASE_HELP: &str = "How quickly the effect lets go after the signal falls below the threshold.";
        const RATIO_HELP: &str = "3.0 :1 means every 3 dB over the threshold comes out as 1 dB.";
        macro_rules! slider {
            ($effect:ident.$key:ident, $label:literal, $range:expr, $unit:literal, $precision:literal, $help:expr) => {{
                let state = self.state.clone();
                ParameterSlider::new(concat!("mic-", stringify!($effect), "-", stringify!($key)),
                    $label, effects.$effect.$key as f32, $range)
                    .unit($unit, $precision).tooltip($help)
                    .widths(px(88.), px(72.))
                    .on_change(move |value, _, cx| state.update(cx, |state, cx|
                        state.update_effects(move |effects| effects.$effect.$key = f64::from(value), cx)))
            }};
        }
        let attack = |ms: f32| if ms < 10. { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") };
        let body = div().flex().flex_col().gap(t.space.sm);
        match effect {
            Effect::Noise => body.child(slider!(rnnoise.threshold, "Strength", SliderRange::new(0., 100., 1., 50.),
                "%", 0, "RNNoise voice-activity threshold, measured in percent. Higher settings remove more noise but can cut quiet speech.")),
            Effect::Gate => body
                .child(slider!(gate.threshold_db, "Threshold", SliderRange::new(-80., 0., 1., -40.),
                    "dB", 0, "Signal level below which the gate starts to attenuate."))
                .child(slider!(gate.attack, "Attack", ATTACK, "ms", 0, ATTACK_HELP).format(attack))
                .child(slider!(gate.release, "Release", RELEASE, "ms", 0, RELEASE_HELP))
                .child(slider!(gate.ratio, "Ratio", SliderRange::new(1., 20., 0.1, 2.), ":1", 1, RATIO_HELP)),
            Effect::Compressor => body
                .child(slider!(compressor.threshold_db, "Threshold", SliderRange::new(-60., 0., 1., -18.),
                    "dB", 0, "Signal level above which the compressor starts to attenuate."))
                .child(slider!(compressor.ratio, "Ratio", SliderRange::new(1., 20., 0.1, 3.), ":1", 1, RATIO_HELP))
                .child(slider!(compressor.attack, "Attack", ATTACK, "ms", 0, ATTACK_HELP).format(attack))
                .child(slider!(compressor.release, "Release", RELEASE, "ms", 0, RELEASE_HELP))
                .child(slider!(compressor.makeup_db, "Makeup", SliderRange::new(0., 24., 0.5, 9.),
                    "dB", 1, "Output gain added after compression.")),
            Effect::Limiter => body.child(slider!(limiter.ceiling_db, "Ceiling", SliderRange::new(-20., 0., 0.1, -1.),
                "dB", 1, "Maximum output level allowed by the limiter.")),
            Effect::Eq => unreachable!("EQ uses band controls"),
        }
    }

    fn eq_band(&self, index: usize, kind: EqBandKind, hz: f64, value: f64,
        t: &Tokens, window: &Window, cx: &Context<Self>) -> Div {
        let range = SliderRange::new(-12., 12., 0.5, 0.);
        let freq = if hz >= 1000. { format!("{}k", hz / 1000.) } else { format!("{hz:.0}") };
        let shelf = match kind {
            EqBandKind::Ls => Some("Low shelf"),
            EqBandKind::Hs => Some("High shelf"),
            _ => None,
        };
        let name = format!("{}, {hz} Hz", shelf.unwrap_or("EQ band"));
        let shown = db_text(value, 1, true);
        let focus = self.eq_focus[index].clone();
        let pointer = self.eq_pointer[index].clone();
        let focused = focus.is_focused(window);
        let on_key = cx.weak_entity();
        let on_edit = cx.weak_entity();
        let on_move = self.state.clone();
        let on_down = self.state.clone();
        let theme = t.clone();
        let move_pointer = pointer.clone();
        let prepaint = pointer.clone();
        let key_focus = focus.clone();
        let edit_focus = focus.clone();
        let track = div().id(("mic-eq-band", index)).w(px(28.)).h(px(64.)).relative()
            .role(Role::Slider).aria_label(name).aria_value(shown.clone())
            .aria_numeric_value(value).aria_min_numeric_value(range.min.into()).aria_max_numeric_value(range.max.into())
            .aria_numeric_value_step(range.step.into()).aria_orientation(Orientation::Vertical)
            .track_focus(&focus).tab_stop(true).cursor_pointer()
            .on_hover(|_, window, _| window.refresh())
            .on_key_down(move |event, window, cx| {
                let step = f64::from(range.step) * if event.keystroke.modifiers.shift { 5. } else { 1. };
                let next = match event.keystroke.key.as_str() {
                    "up" | "right" => value + step,
                    "down" | "left" => value - step,
                    "home" => range.min.into(),
                    "end" => range.max.into(),
                    "enter" => {
                        cx.stop_propagation();
                        let _ = on_key.update(cx, |this, cx| this.edit_band(index, value, key_focus.clone(), window, cx));
                        return;
                    }
                    _ => return,
                };
                cx.stop_propagation();
                let _ = on_key.update(cx, |this, cx| this.write_band(index, next.clamp(-12., 12.) as f32, cx));
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let Some(bounds) = pointer.bounds.get() else { return };
                focus.focus(window, cx);
                let reset = event.click_count == 2;
                pointer.finish();
                pointer.dragging.set(!reset);
                pointer.write(&on_down, index, if reset { 0. } else { band_value(bounds, event.position.y) }, cx);
                window.refresh();
                cx.stop_propagation();
            })
            .child(canvas(move |bounds, _, _| prepaint.bounds.set(Some(bounds)), move |bounds, (), window, _| {
                draw_band(&theme, bounds, value as f32, focused, move_pointer.dragging.get(), window);
                let pointer = move_pointer.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !pointer.dragging.get() { return; }
                    if event.pressed_button == Some(MouseButton::Left) {
                        pointer.write(&on_move, index, band_value(bounds, event.position.y), cx);
                    } else {
                        pointer.finish();
                        window.refresh();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left && move_pointer.dragging.get() {
                        move_pointer.finish();
                        window.refresh();
                    }
                });
            }).size_full());
        let edit = if self.eq_edit.as_ref().is_some_and(|(i, _)| *i == index) {
            let cancel = cx.weak_entity();
            div().id(("mic-eq-input", index)).w_full().h(px(20.)).border_1().rounded(t.radius.control)
                .border_color(if self.eq_invalid { t.error } else { t.focus }).bg(t.surface.window)
                .child(Input::new(&self.eq_input).appearance(false).focus_bordered(false).size_full())
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        let _ = cancel.update(cx, |this, cx| {
                            if let Some((_, focus)) = this.eq_edit.take() { focus.focus(window, cx); }
                            cx.notify();
                        });
                    }
                }).into_any_element()
        } else {
            Type::ReadoutSmall.style(div(), t).id(("mic-eq-value", index)).h(px(20.)).text_right()
                .w_full().whitespace_nowrap().cursor_pointer().child(shown)
                .on_click(move |_, window, cx| {
                    let _ = on_edit.update(cx, |this, cx| this.edit_band(index, value, edit_focus.clone(), window, cx));
                }).into_any_element()
        };
        div().w(px(72.)).flex_none().flex().flex_col().items_center().gap(t.space.xs)
            .child(track).child(edit)
            .child(div().h(px(28.)).w_full().text_center()
                .child(caption(t, freq).truncate())
                .children(shelf.map(|name| caption(t, name).whitespace_nowrap())))
    }

    fn edit_band(&mut self, index: usize, value: f64, focus: FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        self.eq_edit = Some((index, focus));
        self.eq_invalid = false;
        self.eq_input.update(cx, |input, cx| {
            input.set_value(format!("{value:.1}"), window, cx);
            input.set_text_align(TextAlign::Right, cx);
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }
}

#[derive(Default)]
struct BandPointer {
    bounds: Cell<Option<Bounds<Pixels>>>,
    dragging: Cell<bool>,
    latest: Cell<Option<f64>>,
}

impl BandPointer {
    fn write(&self, state: &Entity<AppState>, index: usize, value: f64, cx: &mut App) {
        if self.latest.replace(Some(value)) != Some(value) {
            state.update(cx, |state, cx|
                state.update_effects(move |effects| effects.eq.bands[index].gain_db = value, cx));
        }
    }

    fn finish(&self) {
        self.dragging.set(false);
        self.latest.set(None);
    }
}

fn band_value(bounds: Bounds<Pixels>, y: Pixels) -> f64 {
    let fraction = f64::from(f32::from(bounds.bottom() - px(3.) - y))
        / f64::from(f32::from(bounds.size.height - px(6.)));
    ((fraction.clamp(0., 1.) * 24. - 12.) * 2.).round() / 2.
}

fn draw_band(t: &Tokens, bounds: Bounds<Pixels>, value: f32, focused: bool, dragging: bool, window: &mut Window) {
    let center = bounds.center();
    let travel = bounds.size.height - px(6.);
    let y = center.y - travel * (value.clamp(-12., 12.) / 24.);
    rect(window, point(center.x - px(1.), bounds.top() + px(3.)), size(px(2.), travel), px(1.), alpha(t.text.primary, 0.1));
    rect(window, point(center.x - px(1.), y.min(center.y)), size(px(2.), (y - center.y).abs()), px(1.),
        if value > 0. { t.accent } else { alpha(t.text.secondary, 0.6) });
    rect(window, point(center.x - px(4.), center.y - px(0.5)), size(px(8.), px(1.)), px(0.), alpha(t.text.secondary, 0.5));
    let h = px(if dragging || bounds.contains(&window.mouse_position()) { 6. } else { 4. });
    let thumb = Bounds::new(point(center.x - px(6.), y - h / 2.), size(px(12.), h));
    rect(window, thumb.origin, thumb.size, px(2.), t.text.strong);
    if focused { paint_ring(window, thumb, px(2.), px(2.), t.focus); }
}

fn eq_plot(eq: &Eq, t: &Tokens) -> Div {
    // Approximate response: smooth shelves and a one-octave bell around each peak.
    // The backend plugin remains authoritative for the actual transfer function.
    let bands = eq.bands.each_ref().map(|band| (band.kind, band.freq.max(1.).log2(), band.gain_db));
    let theme = t.clone();
    div().relative().w_full().h(px(56.)).overflow_hidden()
        .rounded(t.radius.well).bg(t.surface.well).border_1().border_color(t.border.hairline)
        .child(canvas(|_, _, _| (), move |bounds, (), window, _| {
            let left = 20_f64.log2();
            let span = 20_000_f64.log2() - left;
            let t = &theme;
            let mid = bounds.center().y;
            rect(window, point(bounds.left(), mid), size(bounds.size.width, px(1.)), px(0.), t.border.hairline);
            for hz in [100_f64, 1000., 10000.] {
                let x = bounds.left() + bounds.size.width * ((hz.log2() - left) / span) as f32;
                rect(window, point(x, bounds.top()), size(px(1.), bounds.size.height), px(0.), alpha(t.text.primary, 0.06));
            }
            let bottom = bounds.bottom();
            let mut fill = PathBuilder::fill();
            let mut line = PathBuilder::stroke(px(1.));
            fill.move_to(point(bounds.left(), bottom));
            for i in 0..=120 {
                let x = f64::from(i) / 120.;
                let hz = left + span * x;
                let db: f64 = bands.iter().map(|&(kind, center, gain)| {
                    let distance = hz - center;
                    gain * match kind {
                        EqBandKind::Ls => 1. / (1. + (distance * 4.).exp()),
                        EqBandKind::Hs => 1. / (1. + (-distance * 4.).exp()),
                        _ => (-2.77 * distance.powi(2)).exp(),
                    }
                }).sum();
                let p = point(bounds.left() + bounds.size.width * x as f32,
                    mid - (bounds.size.height / 2. - px(2.)) * (db / 24.).clamp(-1., 1.) as f32);
                fill.line_to(p);
                if i == 0 { line.move_to(p); } else { line.line_to(p); }
            }
            fill.line_to(point(bounds.right(), bottom));
            fill.close();
            if let Ok(fill) = fill.build() { window.paint_path(fill, alpha(t.accent, 0.12)); }
            if let Ok(line) = line.build() { window.paint_path(line, t.accent); }
        }).size_full())
        .child(caption(t, "Approximate").absolute().right(t.space.xs).top(t.space.xs))
}

impl Render for MicView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.schedule_status(cx);
        let t = Tokens::get(cx).clone();
        let width = window.viewport_size().width;
        let narrow = width < SIDEBAR_BREAKPOINT;
        let preset = self.preset_bar(&t, window, cx);
        let left = div().w(px(272.)).flex_none().flex().flex_col().gap(t.space.lg)
            .child(self.input_section(&t, cx))
            .child(div().h(t.space.hairline).bg(t.border.hairline))
            .child(self.live_section(&t, window, cx))
            .id("mic-sidebar").track_focus(&self.sidebar_focus)
            .when(!narrow, |el| el.py(t.space.lg).overflow_y_scroll());
        let (inline_sidebar, fixed_sidebar) = if narrow { (Some(left), None) } else { (None, Some(left)) };
        // Built before `state`/`effect` borrow window and cx for the cards.
        let stopped = filter_stopped(self.state.read(cx)).then(|| {
            let start = state_button(&self.state, "mic-start-filter", "Start", ButtonKind::Secondary, AppState::start_filter);
            card(&t).flex_none().child(div().flex().items_center().gap(t.space.sm)
                .child(icon(Icon::Warning, px(14.)).text_color(t.warn))
                .child(Type::Body.style(div(), &t).flex_1().child("The mic filter chain is stopped. Processing is off."))
                .child(start.element(window, cx)))
        });
        let state = self.state.read(cx);
        let effects = &state.mic.effects;
        let effect = |effect| self.effect(effect, effects, &t, window, cx);
        let chain = div().id("mic-scroll").flex_1().min_h_0().min_w_0()
            .flex().flex_col().gap(t.space.lg).pt(t.space.lg).pb(t.space.md)
            .overflow_y_scroll().track_scroll(&self.chain_scroll)
            .children(inline_sidebar).children(stopped);
        let chain = if width >= CHAIN_GRID_BREAKPOINT {
            let row = |a, b| div().flex_none().flex().items_start().gap(t.space.lg).children([a, b].map(|kind|
                div().flex_1().min_w_0().child(effect(kind))));
            chain.child(row(Effect::Noise, Effect::Gate)).child(effect(Effect::Eq))
                .child(row(Effect::Compressor, Effect::Limiter))
        } else {
            chain.children([Effect::Noise, Effect::Gate, Effect::Eq, Effect::Compressor, Effect::Limiter].map(effect))
        };
        let footer = self.footer(&t, window, cx);
        div().id("mic-view").key_context("SonarMic").flex_1().min_h_0().min_w_0().flex().flex_col()
            .bg(t.surface.window).px(t.space.xl)
            .on_action(cx.listener(|this, _: &SavePreset, window, cx| this.open_save(window, cx)))
            .child(preset)
            .child(div().flex_1().min_h_0().flex().gap(t.space.lg).children(fixed_sidebar)
                .child(div().flex_1().min_h_0().min_w_0().flex().flex_col()
                    .child(chain).child(footer.flex_none().pb(t.space.md))))
    }
}

fn status_dot(t: &Tokens, color: Hsla, pulse: bool, epoch: Instant) -> AnyElement {
    if !pulse || t.reduced_motion { return dot(color).into_any_element(); }
    canvas(|_, _, _| (), move |bounds, (), window, _| {
        let phase = epoch.elapsed().as_secs_f32() * std::f32::consts::TAU / 2.;
        let opacity = 0.8 + 0.2 * phase.cos();
        rect(window, bounds.origin, bounds.size, px(3.), alpha(color, opacity));
        window.request_animation_frame();
    }).size(px(6.)).flex_none().into_any_element()
}

fn spinner(t: &Tokens, since: Instant) -> impl IntoElement {
    let (color, reduced) = (t.live, t.reduced_motion);
    canvas(|_, _, _| (), move |bounds, (), window, _| {
        let phase = if reduced { 0. } else { since.elapsed().as_secs_f32() };
        let mut path = PathBuilder::stroke(px(1.));
        let center = bounds.center();
        for i in 0..=16 {
            let angle = std::f32::consts::TAU * (phase + i as f32 / 24.);
            let p = center + point(px(4.) * angle.cos(), px(4.) * angle.sin());
            if i == 0 { path.move_to(p); } else { path.line_to(p); }
        }
        if let Ok(path) = path.build() { window.paint_path(path, color); }
        if !reduced { window.request_animation_frame(); }
    }).size(px(12.)).flex_none()
}
