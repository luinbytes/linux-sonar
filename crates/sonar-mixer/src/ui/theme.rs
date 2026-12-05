use std::{fs, path::{Path, PathBuf}, process::Command, sync::Arc, time::Duration};

use anyhow::{Context as _, Result};
use gpui_kit::{component::{ActiveTheme, theme::{Theme, ThemeMode}}, prelude::FluentBuilder as _, *};
use notify::{RecursiveMode, Watcher};
use sonar_core::Channel;

#[derive(Clone, Copy)]
pub struct ChannelColor {
    pub fill: Hsla,
    pub label: Hsla,
}

#[derive(Clone, Copy)]
pub struct Surfaces {
    pub window: Hsla,
    pub well: Hsla,
    pub card: Hsla,
    pub raised: Hsla,
    pub hover: Hsla,
    pub press: Hsla,
}

#[derive(Clone, Copy)]
pub struct Borders {
    pub hairline: Hsla,
    pub control: Hsla,
}

#[derive(Clone, Copy)]
pub struct TextColors {
    pub strong: Hsla,
    pub primary: Hsla,
    pub secondary: Hsla,
    pub disabled: Hsla,
}

#[derive(Clone, Copy)]
pub enum Type {
    Title, Label, Body, Small, Caption, Readout, ReadoutSmall,
}

impl Type {
    pub fn style<E: Styled + gpui_kit::prelude::FluentBuilder>(self, element: E, t: &Tokens) -> E {
        let (size, line, weight, color, mono) = match self {
            Self::Title => (13., 18., FontWeight::SEMIBOLD, t.text.strong, false),
            Self::Label => (13., 18., FontWeight::MEDIUM, t.text.primary, false),
            Self::Body => (13., 18., FontWeight::NORMAL, t.text.primary, false),
            Self::Small => (12., 16., FontWeight::MEDIUM, t.text.secondary, false),
            Self::Caption => (11., 14., FontWeight::NORMAL, t.text.secondary, false),
            Self::Readout => (14., 18., FontWeight::MEDIUM, t.text.strong, true),
            Self::ReadoutSmall => (12., 16., FontWeight::NORMAL, t.text.primary, true),
        };
        element.text_size(px(size)).line_height(px(line)).font_weight(weight).text_color(color)
            .font_family(if mono { t.mono_font.clone() } else { t.ui_font.clone() })
            .when(!mono, |element| element.font_features(t.tabular.clone()))
    }
}

#[derive(Clone, Copy)]
pub struct Spacing {
    pub xs: Pixels, pub sm: Pixels, pub md: Pixels, pub lg: Pixels, pub xl: Pixels, pub xxl: Pixels,
    pub header: Pixels, pub chatmix: Pixels, pub status: Pixels, pub preset: Pixels,
    pub button: Pixels, pub field: Pixels, pub hairline: Pixels, pub focus: Pixels,
}

#[derive(Clone, Copy)]
pub struct Radii {
    pub control: Pixels, pub well: Pixels, pub card: Pixels, pub popover: Pixels,
    pub switch: Pixels, pub thumb: Pixels, pub track: Pixels, pub chatmix_handle: Pixels,
    pub app_mark: Pixels,
}

#[derive(Clone, Copy)]
pub struct Motion {
    pub instant: Duration, pub switch: Duration, pub menu_in: Duration, pub menu_out: Duration,
    pub tooltip_delay: Duration, pub tooltip_neighbor: Duration, pub tooltip_fade: Duration,
    pub expand: Duration, pub toast_fade: Duration, pub toast_info: Duration,
    pub toast_success: Duration, pub applied_hold: Duration, pub dial_hold: Duration,
    pub spin: Duration, pub spin_delay: Duration, pub meter_release: Duration, pub live_pulse: Duration,
    pub peak_hold: Duration, pub peak_fade: Duration,
}

impl Motion {
    fn new(reduced: bool) -> Self {
        let ms = |n| Duration::from_millis(if reduced { 0 } else { n });
        Self {
            instant: Duration::ZERO, switch: ms(120), menu_in: ms(100), menu_out: ms(80),
            tooltip_delay: Duration::from_millis(500), tooltip_neighbor: Duration::from_secs(1),
            tooltip_fade: ms(100), expand: ms(120), toast_fade: ms(150),
            toast_info: Duration::from_secs(4), toast_success: Duration::from_secs(3),
            applied_hold: Duration::from_millis(1500), dial_hold: Duration::from_secs(2),
            spin: ms(800), spin_delay: Duration::from_millis(300), meter_release: ms(250),
            live_pulse: ms(1600), peak_hold: Duration::from_secs(1), peak_fade: ms(250),
        }
    }
}

#[derive(Clone)]
pub struct Tokens {
    pub surface: Surfaces,
    pub border: Borders,
    pub text: TextColors,
    pub accent: Hsla, pub accent_text: Hsla, pub on_accent: Hsla, pub focus: Hsla,
    pub live: Hsla, pub ok: Hsla, pub warn: Hsla, pub error: Hsla,
    pub warn_bg: Hsla, pub error_bg: Hsla, pub error_border: Hsla, pub accent_bg: Hsla,
    pub channels: [ChannelColor; 6],
    pub space: Spacing, pub radius: Radii, pub motion: Motion,
    pub ui_font: SharedString, pub mono_font: SharedString,
    pub tabular: FontFeatures,
    pub reduced_motion: bool,
    mode: ThemeMode,
}

impl Global for Tokens {}

pub fn alpha(mut color: Hsla, opacity: f32) -> Hsla {
    color.a *= opacity;
    color
}

pub fn over(foreground: Hsla, background: Hsla) -> Hsla {
    let f: Rgba = foreground.into();
    let b: Rgba = background.into();
    let a = f.a + b.a * (1. - f.a);
    let mix = |fg, bg| if a == 0. { 0. } else { (fg * f.a + bg * b.a * (1. - f.a)) / a };
    Rgba { r: mix(f.r, b.r), g: mix(f.g, b.g), b: mix(f.b, b.b), a }.into()
}

pub fn ease_out(x: f32) -> f32 {
    // Invert the x coordinate of cubic-bezier(.2, 0, 0, 1).
    let (mut left, mut right) = (0., 1.);
    for _ in 0..12 {
        let t = (left + right) * 0.5;
        if 0.6 * (1. - t) * (1. - t) * t + t * t * t < x { left = t; } else { right = t; }
    }
    let t = (left + right) * 0.5;
    t * t * (3. - 2. * t)
}

impl Tokens {
    pub fn get(cx: &App) -> &Self { cx.global::<Self>() }

    pub fn channel(&self, channel: Option<Channel>) -> ChannelColor {
        self.channels[channel.map_or(5, Channel::index)]
    }

    pub fn shadow(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: alpha(black(), 0.3), offset: point(px(0.), px(8.)),
            blur_radius: px(24.), spread_radius: px(0.), inset: false,
        }]
    }

    pub(super) fn initialize(cx: &mut App) {
        let old = cx.theme();
        let tokens = Self::from_colors(old.mode, [old.background, old.background, old.popover,
            old.foreground, old.foreground, old.muted_foreground, old.muted, old.primary,
            old.primary, old.primary_foreground, old.ring, old.success],
            "sans-serif".into(), "monospace".into(), reduced_motion(cx));
        match theme_path().and_then(|path| Self::read(&path, tokens.reduced_motion)) {
            Ok(mut palette) => {
                palette.ui_font = tokens.ui_font;
                palette.mono_font = tokens.mono_font;
                palette.install(cx);
            }
            Err(_) => tokens.install(cx),
        }
    }

    fn from_colors(mode: ThemeMode, colors: [Hsla; 12], ui_font: SharedString,
        mono_font: SharedString, reduced_motion: bool) -> Self {
        let [window, darker, lighter, primary, strong, secondary, disabled, accent,
            accent_text, on_accent, focus, ok] = colors;
        let well = if mode == ThemeMode::Light { over(alpha(primary, 0.06), window) } else { darker };
        let raised = if mode == ThemeMode::Light { over(alpha(primary, 0.06), window) } else { lighter };
        let (warn, error) = (rgb(0xf5b041).into(), rgb(0xf87171).into());
        Self {
            surface: Surfaces { window, well, raised, card: over(alpha(lighter, 0.4), window),
                hover: alpha(primary, 0.06), press: alpha(primary, 0.12) },
            border: Borders { hairline: alpha(primary, 0.12), control: alpha(primary, 0.20) },
            text: TextColors { strong, primary, secondary, disabled },
            accent, accent_text, on_accent, focus, live: accent_text, ok, warn, error,
            warn_bg: alpha(warn, 0.12), error_bg: alpha(error, 0.14), error_border: alpha(error, 0.4),
            accent_bg: alpha(accent, 0.16),
            channels: [(0x4a9eff, 0x8cc1ff), (0xa855f7, 0xc08bfa), (0x22c55e, 0x6fe096),
                (0xf59e0b, 0xf9c25a), (0xef4444, 0xf57c7c), (0xec4899, 0xf27db9)]
                .map(|(fill, label)| ChannelColor { fill: rgb(fill).into(), label: rgb(label).into() }),
            space: Spacing { xs: px(4.), sm: px(8.), md: px(12.), lg: px(16.), xl: px(24.),
                xxl: px(32.), header: px(40.), chatmix: px(64.), status: px(28.), preset: px(56.),
                button: px(28.), field: px(32.), hairline: px(1.), focus: px(2.) },
            radius: Radii { control: px(4.), well: px(6.), card: px(8.), popover: px(10.),
                switch: px(10.), thumb: px(2.), track: px(2.), chatmix_handle: px(7.), app_mark: px(6.) },
            motion: Motion::new(reduced_motion), ui_font, mono_font, reduced_motion, mode,
            tabular: FontFeatures(Arc::new(vec![("tnum".into(), 1)])),
        }
    }

    pub(super) fn read(path: &Path, reduced: bool) -> Result<Self> {
        let table = fs::read_to_string(path)?.parse::<toml::Table>()?;
        let string = |key: &str| table.get(key).and_then(toml::Value::as_str)
            .with_context(|| format!("Missing theme key {key}"));
        let color = |key: &str| -> Result<Hsla> {
            let raw = string(key)?;
            let hex = raw.strip_prefix('#').filter(|hex| hex.len() == 6)
                .with_context(|| format!("Expected #rrggbb for {key}"))?;
            Ok(rgb(u32::from_str_radix(hex, 16)?).into())
        };
        let mode = match string("mode")? {
            "light" => ThemeMode::Light, "dark" => ThemeMode::Dark,
            other => anyhow::bail!("Invalid theme mode {other}"),
        };
        Ok(Self::from_colors(mode, [color("background")?, color("darker_background")?,
            color("lighter_background")?, color("foreground")?, color("bright_foreground")?,
            color("dark_foreground")?, color("muted")?, color("accent")?, color("bright_blue")?,
            color("selection_foreground")?, color("bright_magenta")?, color("cyan")?],
            "sans-serif".into(), "monospace".into(), reduced))
    }

    pub(super) fn read_fonts(&mut self) {
        self.ui_font = system_font("sans-serif");
        self.mono_font = system_font("monospace");
    }

    pub(super) fn install(self, cx: &mut App) {
        if cx.theme().mode != self.mode { Theme::change(self.mode, None, cx); }
        Theme::update(cx, |theme| {
            theme.font_family = self.ui_font.clone();
            theme.mono_font_family = self.mono_font.clone();
            theme.radius = self.radius.control;
            theme.radius_lg = self.radius.popover;
            let colors = &mut theme.colors;
            colors.background = self.surface.window;
            colors.foreground = self.text.primary;
            colors.primary = self.accent;
            colors.primary_foreground = self.on_accent;
            colors.accent = self.accent;
            colors.muted = self.surface.raised;
            colors.muted_foreground = self.text.secondary;
            colors.border = over(self.border.hairline, self.surface.raised);
            colors.input = over(self.border.control, self.surface.window);
            colors.ring = self.focus;
            colors.slider_bar = self.accent;
            colors.slider_thumb = self.text.strong;
            colors.title_bar = self.surface.window;
            colors.title_bar_border = self.border.hairline;
            colors.popover = self.surface.raised;
            colors.popover_foreground = self.text.primary;
            colors.list_active = over(self.accent_bg, self.surface.raised);
        });
        cx.set_global(self);
    }
}

pub(super) fn reduced_motion(cx: &App) -> bool {
    cx.reduce_motion() || std::env::var_os("SONAR_REDUCE_MOTION").is_some_and(|v| v == "1")
}

fn system_font(generic: &'static str) -> SharedString {
    let family = Command::new("fc-match").args(["-f", "%{family[0]}", generic]).output().ok()
        .filter(|output| output.status.success()).and_then(|output| String::from_utf8(output.stdout).ok());
    family.filter(|name| !name.is_empty()).map_or_else(|| generic.into(), Into::into)
}

pub(super) fn theme_path() -> Result<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .context("Could not resolve the Omarchy state directory")?;
    Ok(state.join("omarchy/current/theme/colors.toml"))
}

pub(super) fn watch(path: &Path, changed: impl Fn() + Send + 'static) -> notify::Result<notify::RecommendedWatcher> {
    let target = path.to_owned();
    let Some(root) = path.ancestors().nth(3) else { unreachable!("Omarchy palette has three parents") };
    let watch_root = root.ancestors().find(|ancestor| ancestor.is_dir()).unwrap_or(root);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event && (event.kind.is_modify() || event.kind.is_create() || event.kind.is_remove())
            && event.paths.iter().any(|path| target.starts_with(path)) { changed(); }
    })?;
    watcher.watch(watch_root, RecursiveMode::Recursive)?;
    Ok(watcher)
}
