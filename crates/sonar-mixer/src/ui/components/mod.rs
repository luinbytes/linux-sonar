pub mod button;
pub mod chip;
pub mod fader;
pub mod meter;
pub mod select;
pub mod switch;
pub mod toast;
pub mod tooltip;

use std::{borrow::Cow, rc::Rc};
use gpui_kit::{prelude::FluentBuilder as _, *};
use super::theme::Tokens;

pub use button::{Button, ButtonKind};
pub use chip::Chip;
pub use fader::{Fader, ParameterSlider, SliderRange};
pub use meter::Meter;
pub use select::{Select, SelectItem};
pub use switch::Switch;
pub use toast::{Toast, ToastKind, ToastStack};
pub use tooltip::Tooltip;

pub(crate) type Activate = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type Change<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

pub(super) fn init(cx: &mut App) { select::init(cx); }

pub fn dot(color: Hsla) -> Div {
    div().size(px(6.)).flex_none().rounded_full().bg(color)
}

pub(crate) fn rect(window: &mut Window, origin: Point<Pixels>, extent: Size<Pixels>, radius: Pixels, color: Hsla) {
    if extent.width > px(0.) && extent.height > px(0.) {
        window.paint_quad(quad(Bounds::new(origin, extent), Corners::all(radius), color,
            Edges::all(px(0.)), transparent_black(), BorderStyle::Solid));
    }
}

pub(crate) fn ring(radius: Pixels, offset: Pixels, color: Hsla) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, (), window, _| {
        let b = Bounds::new(bounds.origin - point(offset, offset), bounds.size + size(2. * offset, 2. * offset));
        window.paint_quad(quad(b, Corners::all(radius + offset), transparent_black(),
            Edges::all(px(2.)), color, BorderStyle::Solid));
    }).absolute().inset_0().size_full()
}

pub(crate) fn paint_ring(window: &mut Window, bounds: Bounds<Pixels>, radius: Pixels, offset: Pixels, color: Hsla) {
    let bounds = Bounds::new(bounds.origin - point(offset, offset), bounds.size + size(2. * offset, 2. * offset));
    window.paint_quad(quad(bounds, Corners::all(radius + offset), transparent_black(),
        Edges::all(px(2.)), color, BorderStyle::Solid));
}

pub(crate) fn popup_surface(t: &Tokens) -> Div {
    div().bg(t.surface.raised).border_1().border_color(t.border.hairline)
        .rounded(t.radius.popover).shadow(t.shadow())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Speaker, SpeakerOff, Refresh, Sidebar, Save, Trash, Undo, ChevronDown, ChevronRight,
    Warning, Mic, Headphones, Play, Stop, More, Check, Dash, Close,
}

macro_rules! icons {
    ($($variant:ident $name:literal $path:literal),+ $(,)?) => {
        impl Icon {
            fn asset(self) -> &'static str {
                match self { $(Self::$variant => concat!("sonar/", $name, ".svg")),+ }
            }
        }
        fn icon_data(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("sonar/", $name, ".svg") => Some(concat!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d=""#,
                    $path, r#""/></svg>"#).as_bytes())),+,
                _ => None,
            }
        }
    };
}

// Drawn on the same 16 px grid so the app doesn't depend on a runtime icon font.
icons! {
    Speaker "speaker" "M2 6h3l4-3v10L5 10H2zM11 6a3 3 0 0 1 0 4m2-6a6 6 0 0 1 0 8",
    SpeakerOff "speaker-off" "M2 6h3l4-3v10L5 10H2zM11 6l4 4m0-4l-4 4",
    Refresh "refresh" "M13.5 6A5.7 5.7 0 0 0 3.2 4.5L2 6m0-3v3h3m-2.5 4a5.7 5.7 0 0 0 10.3 1.5L14 10m0 3v-3h-3",
    Sidebar "sidebar" "M2.5 3h11a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM10 3v10",
    Save "save" "M3 2.5h8l2.5 2.5V13a.5.5 0 0 1-.5.5H3a.5.5 0 0 1-.5-.5V3a.5.5 0 0 1 .5-.5zM5 2.5v4h5v-4m-5 11V9h6v4.5",
    Trash "trash" "M2.5 4.5h11m-8-2h5m-7 2 .7 9h7.6l.7-9M6.5 7v4m3-4v4",
    Undo "undo" "M5.5 3 2 6.5 5.5 10M2 6.5h7a4.5 4.5 0 0 1 4.5 4.5v1.5",
    ChevronDown "chevron-down" "m4 6 4 4 4-4",
    ChevronRight "chevron-right" "m6 4 4 4-4 4",
    Warning "warning" "M7.2 3.1a.9.9 0 0 1 1.6 0l5.3 9.2a.8.8 0 0 1-.7 1.2H2.6a.8.8 0 0 1-.7-1.2zM8 6.5v3m0 1.8v.1",
    Mic "mic" "M6 4a2 2 0 0 1 4 0v4a2 2 0 0 1-4 0zM3.5 7.5v.7a4.5 4.5 0 1 0 9 0v-.7M8 12.7V15m-2 0h4",
    Headphones "headphones" "M2 9V8a6 6 0 0 1 12 0v1M2 9h2a1 1 0 0 1 1 1v2a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1zm12 0h-2a1 1 0 0 0-1 1v2a1 1 0 0 0 1 1h1a1 1 0 0 0 1-1z",
    Play "play" "M5 3.5v9l7-4.5z",
    Stop "stop" "M4 4h8v8H4z",
    More "more" "M3 8h.1m4.9 0h.1m4.9 0h.1",
    Check "check" "m3.5 8 3 3 6-6",
    Dash "dash" "M4 8h8",
    Close "close" "m4 4 8 8m0-8-8 8",
}

pub fn icon(name: Icon, size: Pixels) -> Div {
    div().flex_none().flex().items_center().justify_center().size(size)
        .when(matches!(name, Icon::Speaker | Icon::SpeakerOff | Icon::Sidebar), |el| el.relative().left(px(1.)))
        .when(name == Icon::Warning, |el| el.relative().top(px(0.5)))
        .child(gpui_kit::component::Icon::default().path(name.asset()).size(size))
}

pub(super) struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match icon_data(path) {
            Some(data) => Ok(Some(Cow::Borrowed(data))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> { gpui_kit::assets::Assets.list(path) }
}
