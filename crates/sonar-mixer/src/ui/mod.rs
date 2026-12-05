pub(crate) mod components;
pub(crate) mod state;
pub(crate) mod theme;
pub(crate) mod views;

use std::{cell::RefCell, rc::Rc};
use gpui_kit::{base::Popover, component::TitleBar, prelude::FluentBuilder as _, *};
use components::{Button, Icon, dot, popup_surface};
use state::{AppState, ApplyState, LoadState, Page, WindowState};
use theme::{Tokens, Type, alpha};
use views::{MicView, MixerView, RoutingPanel};

actions!(sonar, [ShowMixer, ShowMic, ToggleRouting, Refresh, OpenConfig, ShowShortcuts, Dismiss, SavePreset]);

pub fn run() -> anyhow::Result<()> {
    let (window, load_error) = match WindowState::load() {
        Ok(window) => (window, None),
        Err(error) => (WindowState::default(), Some(format!("Couldn't read window settings: {error:#}"))),
    };
    let result = Rc::new(RefCell::new(Ok(())));
    let startup = result.clone();
    gpui_kit::application().with_assets(components::Assets).run(move |cx| {
        gpui_kit::init(cx);
        components::init(cx);
        Tokens::initialize(cx);
        cx.bind_keys([
            KeyBinding::new("ctrl-1", ShowMixer, Some("Sonar && !Input")),
            KeyBinding::new("ctrl-2", ShowMic, Some("Sonar && !Input")),
            KeyBinding::new("ctrl-4", ToggleRouting, Some("Sonar && !Input")),
            KeyBinding::new("ctrl-r", Refresh, Some("Sonar && !Input")),
            KeyBinding::new("ctrl-,", OpenConfig, Some("Sonar && !Input")),
            KeyBinding::new("?", ShowShortcuts, Some("Sonar && !Input")),
            KeyBinding::new("f1", ShowShortcuts, Some("Sonar && !Input")),
            KeyBinding::new("escape", Dismiss, Some("Sonar")),
            KeyBinding::new("ctrl-s", SavePreset, Some("Sonar && !Input")),
        ]);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(window.width), px(window.height)), cx)),
            titlebar: Some(TitlebarOptions { title: Some("Sonar Mixer".into()), ..TitleBar::title_bar_options() }),
            app_id: Some("io.github.sonar-mixer".into()),
            window_min_size: Some(size(px(720.), px(480.))),
            window_decorations: Some(WindowDecorations::Server),
            ..TitleBar::window_options()
        };
        if let Err(error) = gpui_kit::open_window(options, cx, |surface, cx| {
            let state = cx.new(|cx| AppState::new(window, cx));
            if let Some(error) = load_error { state.update(cx, |state, cx| state.toast(components::Toast::error(error), cx)); }
            cx.new(|cx| Root::new(state, surface, cx))
        }) {
            *startup.borrow_mut() = Err(error);
            cx.quit();
        }
    });
    std::mem::replace(&mut *result.borrow_mut(), Ok(()))
}

struct Root {
    state: Entity<AppState>,
    mixer: Entity<MixerView>,
    routing: Entity<RoutingPanel>,
    mic: Entity<MicView>,
    focus: FocusHandle,
    tabs: [FocusHandle; 2],
    shortcuts: bool,
    _subscriptions: [Subscription; 2],
}

impl Root {
    fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mixer = cx.new(|cx| MixerView::new(state.clone(), window, cx));
        let routing = cx.new(|cx| RoutingPanel::new(state.clone(), window, cx));
        let mic = cx.new(|cx| MicView::new(state.clone(), window, cx));
        let _subscriptions = [cx.observe(&state, |_, _, cx| cx.notify()),
            cx.observe_window_bounds(window, |this, window, cx| {
                let size = window.window_bounds().get_bounds().size;
                this.state.update(cx, |state, cx| state.save_window(WindowState {
                    width: f32::from(size.width), height: f32::from(size.height), ..state.window
                }, cx));
            })];
        Self { state, mixer, routing, mic, focus, tabs: [cx.focus_handle(), cx.focus_handle()], shortcuts: false, _subscriptions }
    }

    fn set_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            if state.window.page != page { state.save_window(WindowState { page, ..state.window }, cx); }
        });
        self.tabs[usize::from(page == Page::Mic)].focus(window, cx);
    }

    fn toggle_routing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.state.read(cx).window.routing;
        self.state.update(cx, |state, cx| state.save_window(WindowState { page: Page::Mixer, routing: !visible, ..state.window }, cx));
        self.tabs[0].focus(window, cx);
    }

    fn header(&self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = Tokens::get(cx).clone();
        let state = self.state.read(cx);
        let page = state.window.page;
        let routing = state.window.routing && page == Page::Mixer;
        let pending = !matches!(state.apply, ApplyState::Applied(_));
        let live = state.live_running();
        let tabs = [(Page::Mixer, "Mixer", 0), (Page::Mic, "Mic", 1)].map(|(tab, label, index)| {
            let active = page == tab;
            let focus = &self.tabs[index];
            let click = cx.listener(move |this, _, window, cx| this.set_page(tab, window, cx));
            let a11y = cx.weak_entity();
            (if active { Type::Title } else { Type::Small }).style(div(), &t)
                .relative().h(t.space.button).flex().items_center().gap(t.space.xs)
                .child(div().relative().child(label).when(active, |el| el.child(div().absolute()
                    .left_0().right_0().bottom(px(-4.)).h(px(2.)).bg(t.accent))))
                .when(tab == Page::Mic && pending, |el| el.child(dot(t.warn)))
                .when(tab == Page::Mic && live, |el| el.child(dot(t.live)))
                .id(label).role(Role::Tab).aria_selected(active).aria_label(label).track_focus(focus).tab_stop(true)
                .cursor_pointer().hover({ let primary = t.text.primary; move |s| s.text_color(primary) })
                .rounded(t.radius.control).border_2().border_color(transparent_black())
                .focus_visible({ let focus = t.focus; move |s| s.border_color(focus) })
                .on_click(click)
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                    let _ = a11y.update(cx, |this, cx| this.set_page(tab, window, cx));
                })
        });
        let buttons = div().flex().items_center().gap(t.space.sm)
            .child(Button::new("rescan").icon(Icon::Refresh).accessibility_label("Rescan")
                .tooltip("Rescan (Ctrl+R)").on_click(|window, cx| window.dispatch_action(Box::new(Refresh), cx)))
            .child(Button::new("toggle-routing").icon(Icon::Sidebar).pressed(routing)
                .accessibility_label(if routing { "Hide routing" } else { "Show routing" })
                .tooltip(if routing { "Hide routing (Ctrl+4)" } else { "Show routing (Ctrl+4)" })
                .on_click(|window, cx| window.dispatch_action(Box::new(ToggleRouting), cx)));
        div().flex_none().h(t.space.header).px(t.space.lg).flex().items_center().gap(t.space.xl)
            .bg(t.surface.window).border_b_1().border_color(t.border.hairline)
            .child(div().flex().items_center().gap(t.space.sm).id("window-drag")
                .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                .child(div().size(px(16.)).rounded(t.radius.control).bg(t.accent)
                    .border_1().border_color(alpha(t.text.primary, 0.1)))
                .child(Type::Title.style(div(), &t).child("Sonar")))
            .child(div().flex().items_center().gap(t.space.xl).id("views").role(Role::TabList).children(tabs))
            .child(div().flex_1()).child(buttons)
    }

    fn status(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = Tokens::get(cx).clone();
        let model = self.state.read(cx);
        let count = model.ids.channels.iter().flatten().count();
        let pipewire = matches!(model.load, LoadState::Ready);
        let loading = matches!(model.load, LoadState::Loading);
        let daemon = model.daemon_running;
        let filter = model.filter_running;
        let toast = model.toasts.visible();
        let status_label = if loading { "Connecting to PipeWire" } else { "PipeWire" };
        let sonar_label = format!("{count}/5");
        let state = self.state.downgrade();
        let dismiss = move |_: &mut Window, cx: &mut App| { let _ = state.update(cx, |state, cx| state.dismiss_toast(cx)); };
        let toast = toast.map(|toast| toast.render(window, cx, dismiss));
        let item = |id, label: &'static str, color, action: Rc<dyn Fn(&mut Window, &mut App)>| {
            status_item(&t, id, label, None, color, action)
        };
        let update = self.state.downgrade();
        let toner = self.state.downgrade();
        div().flex_none().h(t.space.status).w_full().px(t.space.lg).flex().items_center().gap(t.space.md)
            .bg(t.surface.window).border_t_1().border_color(t.border.hairline)
            .child(item("pipewire-status", status_label, if pipewire { t.ok } else if loading { t.warn } else { t.error },
                Rc::new(|window, cx| window.dispatch_action(Box::new(Refresh), cx))))
            .child(status_item(&t, "sonar-status", "Sonar", Some(sonar_label), if count == 5 { t.ok } else { t.warn },
                Rc::new(|window, cx| window.dispatch_action(Box::new(Refresh), cx))))
            .child(item("daemon-status", "Daemon", if daemon { t.ok } else { t.warn }, Rc::new(move |_, cx| {
                let _ = update.update(cx, |state, cx| if state.daemon_running { state.refresh(); } else { state.start_daemon(cx); });
            })))
            .child(item("filter-status", "Filter chain", if filter { t.ok } else { t.warn }, Rc::new(move |window, cx| {
                let stopped = toner.update(cx, |state, cx| {
                    if !state.filter_running { state.start_filter(cx); true } else { false }
                }).unwrap_or(false);
                if !stopped { window.dispatch_action(Box::new(ShowMic), cx); }
            })))
            .child(div().flex_1().min_w_0()).children(toast)
    }

    fn shortcut_sheet(&self, cx: &Context<Self>) -> Popover {
        let changed = cx.weak_entity();
        Popover::new("keyboard-shortcuts").open(self.shortcuts).offset(px(4.))
            .trigger_with(|_, _, _| div().size(px(1.)).into_any_element())
            .on_open_change(move |open, _, cx| {
                let _ = changed.update(cx, |this, cx| { this.shortcuts = *open; cx.notify(); });
            })
            .content(|_, _, cx| {
                let t = Tokens::get(cx);
                popup_surface(t).p(t.space.md).w(px(288.)).flex().flex_col().gap(t.space.sm)
                    .child(Type::Title.style(div(), t).child("Keyboard shortcuts"))
                    .children([
                        ("Mixer view", "Ctrl+1"), ("Mic view", "Ctrl+2"), ("Show or hide routing", "Ctrl+4"),
                        ("Rescan PipeWire", "Ctrl+R"), ("Open config folder", "Ctrl+,"), ("Save as", "Ctrl+S"),
                        ("Move focus", "Tab / Shift+Tab"), ("Adjust focused value", "Arrow keys"),
                        ("Reset channel volume", "R"), ("Mute focused channel", "M"),
                        ("Center ChatMix", "C"), ("Close or cancel", "Esc"),
                    ].map(|(label, keys)| div().flex().items_center().justify_between().gap(t.space.sm)
                        .child(Type::Body.style(div(), t).child(label))
                        .child(Type::ReadoutSmall.style(div(), t).text_right().child(keys))))
            })
    }
}

fn status_item(t: &Tokens, id: &'static str, label: &'static str, count: Option<String>, color: Hsla,
    action: Rc<dyn Fn(&mut Window, &mut App)>) -> Stateful<Div> {
    let assistive = action.clone();
    let primary = t.text.primary;
    Type::Caption.style(div(), t).h(t.space.button).flex_none().flex().items_center().gap(t.space.xs)
        .child(dot(color)).child(label).when_some(count, |el, count| el.child(div().font_family(t.mono_font.clone()).child(count)))
        .id(id).role(Role::Button).focusable().tab_stop(true).cursor_pointer()
        .hover(move |s| s.text_color(primary)).focus_visible({ let focus = t.focus; move |s| s.border_2().border_color(focus) })
        .on_click(move |_, window, cx| action(window, cx))
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| assistive(window, cx))
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let state = self.state.read(cx).window;
        let header = self.header(window, cx);
        let status = self.status(window, cx);
        let overlay = window.viewport_size().width < px(900.);
        let body = div().relative().flex_1().min_w_0().min_h_0().flex().flex_col()
            .when(state.page == Page::Mic, |el| el.key_context("SonarMic").child(self.mic.clone()))
            .when(state.page == Page::Mixer, |el| el.child(self.mixer.clone()))
            .when(state.page == Page::Mixer && state.routing, |el| {
                el.child(div().absolute().right_0().top(t.space.chatmix).bottom_0().w(px(264.))
                    .when(overlay, |el| el.shadow(t.shadow())).occlude().child(self.routing.clone()))
            });
        Type::Body.style(div(), &t).id("sonar-root").size_full().bg(t.surface.window).flex().flex_col()
            .key_context("Sonar").track_focus(&self.focus).tab_group()
            .on_action(cx.listener(|this, _: &ShowMixer, window, cx| this.set_page(Page::Mixer, window, cx)))
            .on_action(cx.listener(|this, _: &ShowMic, window, cx| this.set_page(Page::Mic, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleRouting, window, cx| this.toggle_routing(window, cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.state.read(cx).refresh()))
            .on_action(cx.listener(|this, _: &OpenConfig, _, cx| this.state.read(cx).open_config_folder()))
            .on_action(cx.listener(|this, _: &ShowShortcuts, _, cx| { this.shortcuts = !this.shortcuts; cx.notify(); }))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
                if this.shortcuts { this.shortcuts = false; cx.notify(); }
            }))
            // Ctrl+S anywhere on the Mic page opens save-as, even with focus on the tabs.
            .on_action(cx.listener(|this, _: &SavePreset, window, cx| {
                if this.state.read(cx).window.page == Page::Mic { this.mic.update(cx, |mic, cx| mic.open_save(window, cx)); }
            }))
            .child(header).child(body).child(status)
            .child(div().absolute().left(px(16.)).top(px(40.)).child(self.shortcut_sheet(cx)))
    }
}
