//! Design §9: build the full-width ChatMix bar (§8.7), then the six channel
//! strips with editable percent, mute, and the Mixer loading/error states.
//! The root owns the responsive routing slot (§7.1, §8.9); keep it outside
//! the scrollable strips and below the ChatMix bar.

use gpui_kit::{prelude::FluentBuilder as _, *};
use crate::ui::{state::AppState, theme::Tokens};

pub struct MixerView { state: Entity<AppState> }

impl MixerView {
    pub fn new(state: Entity<AppState>, _: &mut Window, _: &mut Context<Self>) -> Self { Self { state } }
}

impl Render for MixerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        let docked = self.state.read(cx).window.routing && window.viewport_size().width >= px(900.);
        div().flex_1().min_w_0().min_h_0().size_full().flex().flex_col().bg(t.surface.window)
            .child(div().flex_none().h(t.space.chatmix).border_b_1().border_color(t.border.hairline).px(t.space.lg))
            .child(div().flex_1().min_h_0().flex().child(div().flex_1().p(t.space.lg).flex().justify_center())
                .when(docked, |body| body.child(div().w(px(264.)).flex_none())))
    }
}
