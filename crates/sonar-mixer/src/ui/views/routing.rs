//! Design §8.9 and §9.2: implement keyed, grouped application rows, unrouted
//! suggestions, channel chips/menus, pending/retry states, and the empty state.
//! The root switches between dock and drawer at the §7.1 breakpoint.

use gpui_kit::*;
use crate::ui::{state::AppState, theme::Tokens};

pub struct RoutingPanel { _state: Entity<AppState> }

impl RoutingPanel {
    pub fn new(state: Entity<AppState>, _: &mut Window, _: &mut Context<Self>) -> Self { Self { _state: state } }
}

impl Render for RoutingPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        div().w(px(264.)).h_full().flex_none().flex().flex_col().min_h_0().gap(t.space.md).p(t.space.lg)
            .bg(t.surface.card).border_l_1().border_color(t.border.hairline)
            .child(div().h(t.space.button).flex_none())
            .child(div().flex_1().min_h_0().rounded(t.radius.well).bg(t.surface.well)
                .border_1().border_color(t.border.hairline).id("routing-list").overflow_y_scroll())
    }
}
