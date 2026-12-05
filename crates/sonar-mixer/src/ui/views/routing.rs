//! Playback routing. The root hosts the same panel in both the dock and drawer.

use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Instant};

use gpui_kit::{base::actions::Confirm, prelude::FluentBuilder as _, *};
use sonar_core::{Channel, routing::default_channel};

use crate::ui::{
    components::{Button, ButtonKind, Select, SelectItem, Tooltip, rect, ring},
    state::{AppState, LoadState, RouteState},
    theme::{Tokens, Type, alpha},
};

#[derive(Default)]
struct Group {
    count: usize,
    detected: Option<Channel>,
    default: Option<Channel>,
}

struct RowControls {
    focus: FocusHandle,
    quick_focus: FocusHandle,
    attempted: Rc<Cell<Option<Channel>>>,
}

pub struct RoutingPanel {
    state: Entity<AppState>,
    rows: BTreeMap<String, RowControls>,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl RoutingPanel {
    pub fn new(state: Entity<AppState>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self { state, rows: BTreeMap::new(), scroll: ScrollHandle::new(), _subscription: subscription }
    }
}

impl Render for RoutingPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let state = self.state.read(cx);
        let loading = state.load == LoadState::Loading;
        let mut groups = BTreeMap::<&str, Group>::new();
        for stream in &state.streams {
            let group = groups.entry(&stream.app_name).or_default();
            group.count += 1;
            if let Some(channel) = stream.channel {
                // A consistent display even when this app's streams disagree.
                if group.detected.is_none_or(|old| channel.index() < old.index()) {
                    group.detected = Some(channel);
                }
            } else {
                let suggestion = default_channel(stream.media_role.as_deref());
                if group.default.is_none_or(|old| suggestion.index() < old.index()) {
                    group.default = Some(suggestion);
                }
            }
        }
        self.rows.retain(|app, _| groups.contains_key(app.as_str()) || state.route_states.contains_key(app));
        let mut rows = groups.into_iter().map(|(app, group)| {
            let saved = state.routing_prefs.0.get(app).copied();
            let status = state.route_states.get(app).cloned();
            (app.to_owned(), group, saved, status)
        }).collect::<Vec<_>>();
        rows.sort_by_key(|(_, group, _, _)| group.default.is_none());
        let count = rows.len();
        let unrouted = rows.iter().take_while(|(_, group, _, _)| group.default.is_some()).count();
        for (app, _, _, _) in &rows {
            if !self.rows.contains_key(app) {
                self.rows.insert(app.clone(), RowControls {
                    focus: cx.focus_handle(),
                    quick_focus: cx.focus_handle(),
                    attempted: Rc::new(Cell::new(None)),
                });
            }
        }

        let header = div().h(t.space.button).flex_none().flex().items_center().justify_between()
            .child(Type::Title.style(div(), &t).child("Routing"))
            .when(!loading, |el| el.child(Type::Caption.style(div(), &t).text_right().child(
                if unrouted > 0 {
                    format!("{count} {}, {unrouted} unrouted", if count == 1 { "app" } else { "apps" })
                } else {
                    format!("{count} {}", if count == 1 { "app" } else { "apps" })
                },
            )));
        let mut list = div().flex_1().min_h_0().flex().flex_col().rounded(t.radius.well).bg(t.surface.well)
            .border_1().border_color(t.border.hairline).id("routing-list").overflow_y_scroll()
            .track_scroll(&self.scroll);
        if loading {
            for _ in 0..3 {
                list = list.child(div().h(px(52.)).flex_none().flex().items_center().px(t.space.sm).gap(t.space.sm)
                    .opacity(0.4)
                    .child(div().size(t.space.xl).rounded(t.radius.app_mark).bg(t.surface.raised))
                    .child(div().w(t.space.xxl).h(t.space.sm).rounded(t.radius.control).bg(t.surface.raised)));
            }
        } else if rows.is_empty() {
            list = list.child(div().size_full().flex().flex_col().items_center().justify_center()
                .gap(t.space.xs).p(t.space.lg).text_center()
                .child(Type::Small.style(div(), &t).child("No apps playing"))
                .child(Type::Caption.style(div(), &t).child("Apps appear here when they produce audio.")));
        } else {
            let item_index = |row| row + 1 + usize::from(unrouted > 0 && row >= unrouted);
            for (index, (app, group, saved, status)) in rows.iter().enumerate() {
                if index == 0 || index == unrouted {
                    let (section, total) = if index < unrouted { ("Unrouted", unrouted) }
                        else { ("Routed", count - unrouted) };
                    list = list.child(Type::Small.style(div(), &t).flex_none().px(t.space.sm).pt(t.space.sm)
                        .pb(t.space.xs).child(format!("{section} · {total}")));
                }
                let target = |index: usize| rows.get(index).map(|(app, _, _, _)| {
                    (self.rows[app].focus.clone(), item_index(index))
                });
                list = list.child(route_row(
                    app, group, *saved, status.as_ref(), &self.rows[app], &self.state, &self.scroll,
                    index.checked_sub(1).and_then(target), target(index + 1), &t, window, cx,
                ));
            }
        }
        div().w(px(264.)).h_full().flex_none().flex().flex_col().min_h_0().gap(t.space.md).p(t.space.lg)
            .bg(t.surface.card).border_l_1().border_color(t.border.hairline).child(header).child(list)
    }
}

type Neighbor = Option<(FocusHandle, usize)>;

fn route_row(
    app: &str, group: &Group, saved: Option<Channel>, status: Option<&RouteState>,
    controls: &RowControls, state: &Entity<AppState>, scroll: &ScrollHandle,
    previous: Neighbor, next: Neighbor, t: &Tokens, window: &mut Window, cx: &mut App,
) -> impl IntoElement {
    let app = SharedString::from(app.to_owned());
    let id = ElementId::Name(app.clone());
    let unrouted = group.default.is_some();
    let moving = matches!(status, Some(RouteState::Moving(_)));
    let failed = matches!(status, Some(RouteState::Failed(_)));
    let channel = saved.or(group.detected).or(group.default).unwrap_or_else(|| default_channel(None));
    let suggested = saved.or(group.default).unwrap_or(channel);
    let focus = controls.focus.clone();
    let quick_focus = controls.quick_focus.clone();
    let focused = focus.is_focused(window) || (unrouted && quick_focus.is_focused(window));
    let attempted = controls.attempted.clone();
    let retry = attempted.get().unwrap_or(suggested);
    let route = {
        let app = app.clone();
        let state = state.clone();
        let focus = focus.clone();
        move |channel, window: &mut Window, cx: &mut App| {
            focus.focus(window, cx);
            attempted.set(Some(channel));
            state.update(cx, |state, cx| state.route_app(app.as_ref(), channel, cx));
        }
    };
    let mut row = div().relative().h(px(52.)).flex_none().flex().items_center().gap(t.space.sm)
        .px(t.space.sm).rounded(t.radius.well).id(id.clone())
        .hover(|s| s.bg(t.surface.hover)).active(|s| s.bg(t.surface.press));
    if unrouted || failed {
        row = row.child(div().absolute().left_0().top_0().bottom_0().w(t.space.focus)
            .bg(if failed { t.error } else { t.warn }));
    }
    let detail = if failed { format!("Couldn't move {app}") }
        else if unrouted { "unrouted".into() }
        else if saved.is_some() { "saved".into() }
        else { "auto".into() };
    let detail = if group.count > 1 { format!("{} streams · {detail}", group.count) } else { detail };
    let initial = app.chars().find(|ch| !ch.is_whitespace())
        .map_or_else(|| "?".to_owned(), |ch| ch.to_uppercase().collect());
    let mark = Type::Label.style(div(), t).size(t.space.xl).flex_none().rounded(t.radius.app_mark)
        .border_1().border_color(alpha(t.text.primary, 0.1)).bg(t.surface.raised)
        .flex().items_center().justify_center().child(initial);
    let name = Tooltip::new(app.clone()).attach(
        Type::Label.style(div(), t).truncate().id("app-name").child(app.clone()), cx,
    );
    row = row.child(mark).child(div().flex_1().min_w_0().child(name).child(
        Type::Caption.style(div(), t).truncate()
            .when(unrouted || failed, |el| el.text_color(if failed { t.error } else { t.warn }))
            .child(detail),
    ));

    if let Some(RouteState::Moving(since)) = status {
        row = row.child(moving_indicator(*since, &focus, window, t));
    } else if let Some(RouteState::Failed(error)) = status {
        let action = route.clone();
        row = row.child(Button::new("retry").label("Retry").kind(ButtonKind::Secondary)
            .accessibility_label(format!("Retry moving {app} to {}", retry.label()))
            .tooltip(error.clone()).focus(&focus)
            .on_click(move |window, cx| action(retry, window, cx)));
    } else {
        let action = route.clone();
        let popup_id = (id, "channel");
        let mut select = Select::new(popup_id, if unrouted { "" } else { channel.label() },
            Channel::ALL.into_iter().map(SelectItem::channel).collect())
            .chip((!unrouted).then_some(channel), saved.is_none())
            .accessibility_label(format!("Channel for {app}"))
            .tooltip(format!("Choose a channel for {app}")).focus(&focus)
            .on_select(move |value, window, cx| {
                if let Some(channel) = Channel::ALL.into_iter().find(|ch| ch.name() == value.as_ref()) {
                    action(channel, window, cx);
                }
            });
        if unrouted {
            let action = route.clone();
            row = row.child(Button::new("route").label(format!("Route to {}", suggested.label()))
                .accessibility_label(format!("Route {app} to {}", suggested.label()))
                .focus(&quick_focus).kind(ButtonKind::Primary).on_click(move |window, cx| {
                    cx.stop_propagation();
                    action(suggested, window, cx);
                }));
        } else {
            select = select.selected(channel.name());
        }
        let trigger = focus.clone();
        row = row.child(select).cursor_pointer().on_click(move |_, window, cx| {
            trigger.focus(window, cx);
            trigger.dispatch_action(&Confirm { secondary: false }, window, cx);
        });
    }
    let scroll = scroll.clone();
    row.when(focused, |el| el.child(ring(t.radius.well, -px(1.), t.focus)))
        .on_key_down(move |event, window, cx| {
            if !focus.is_focused(window) && !(unrouted && quick_focus.is_focused(window)) { return; }
            let mods = event.keystroke.modifiers;
            if mods.control || mods.alt || mods.platform || mods.shift { return; }
            match event.keystroke.key.as_str() {
                "up" | "down" => {
                    let neighbor = if event.keystroke.key == "up" { &previous } else { &next };
                    if let Some((focus, index)) = neighbor {
                        scroll.scroll_to_item(*index);
                        focus.focus(window, cx);
                        window.refresh();
                    }
                }
                "enter" | "space" if !event.is_held && !moving
                    && (failed || (unrouted && quick_focus.is_focused(window))) =>
                {
                    route(if failed { retry } else { suggested }, window, cx);
                }
                key @ ("1" | "2" | "3" | "4" | "5") if !moving && !event.is_held => {
                    route(Channel::ALL[usize::from(key.as_bytes()[0] - b'1')], window, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
        })
}

fn moving_indicator(since: Instant, focus: &FocusHandle, window: &mut Window, t: &Tokens) -> impl IntoElement {
    let elapsed = since.elapsed();
    let show = elapsed >= t.motion.spin_delay;
    if !show || !t.motion.spin.is_zero() { window.request_animation_frame(); }
    let color = t.text.secondary;
    let turn = if t.motion.spin.is_zero() { 0. }
        else { elapsed.as_secs_f32() / t.motion.spin.as_secs_f32() * std::f32::consts::TAU };
    Type::Small.style(div(), t).flex_none().flex().items_center().gap(t.space.xs)
        .h(t.space.button).px(t.space.sm).rounded(t.radius.control).bg(t.surface.raised)
        .border_1().border_color(t.border.hairline).id("moving").track_focus(focus)
        .when(show && t.reduced_motion, |el| el.child("…"))
        .when(show && !t.reduced_motion, |el| el.child(canvas(|_, _, _| (), move |bounds, (), window, _| {
            let center = bounds.center();
            for i in 0..8 {
                let angle = turn + i as f32 * std::f32::consts::TAU / 8.;
                let origin = center + point(px(4. * angle.cos() - 1.), px(4. * angle.sin() - 1.));
                rect(window, origin, size(px(2.), px(2.)), px(1.), alpha(color, (i + 1) as f32 / 8.));
            }
        }).size(px(12.)).flex_none()))
        .child("Moving")
}
