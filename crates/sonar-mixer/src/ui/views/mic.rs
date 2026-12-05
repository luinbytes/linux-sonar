//! Design §10: build the preset bar (§8.15), input/default and live sections
//! (§8.16–17), chain cards and EQ (§8.10–11), and apply footer (§8.18).
//! Keep the chain single-column below 860 px (§7.1) and bind draft state to AppState.

use gpui_kit::{prelude::FluentBuilder as _, *};
use crate::ui::{state::AppState, theme::Tokens};

pub struct MicView { _state: Entity<AppState> }

impl MicView {
    pub fn new(state: Entity<AppState>, _: &mut Window, _: &mut Context<Self>) -> Self { Self { _state: state } }
}

impl Render for MicView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        let narrow = window.viewport_size().width < px(860.);
        div().id("mic-scroll").flex_1().min_h_0().min_w_0().flex().flex_col().overflow_y_scroll()
            .bg(t.surface.window).px(t.space.xl).pt(t.space.lg).pb(t.space.md).gap(t.space.lg)
            .child(div().h(t.space.preset).flex_none().border_b_1().border_color(t.border.hairline))
            .child(div().flex_1().min_h_0().flex().gap(t.space.lg).when(narrow, |el| el.flex_col())
                .child(div().w(px(272.)).flex_none().flex().flex_col().gap(t.space.lg))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(t.space.lg)))
    }
}
