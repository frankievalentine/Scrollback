use gpui::{point, px, rgb, rgba, BoxShadow, Hsla, WindowAppearance};

/// Colours for one appearance. The names match the design canvas.
#[derive(Clone)]
pub struct Theme {
    pub bg: Hsla,
    pub rail: Hsla,
    pub raise: Hsla,
    pub fill: Hsla,
    /// The track of a switch that is off. Dark enough against the page
    /// (over 3:1) that an off switch is still plainly a control.
    pub control_off: Hsla,
    /// Rules between rows.
    pub line: Hsla,
    /// The outline of a box, or of something that can be pressed.
    pub edge: Hsla,
    pub ink: Hsla,
    pub ink2: Hsla,
    pub ink3: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    /// Lines a change added, and lines it took away.
    pub added: Hsla,
    pub removed: Hsla,
    /// Under an open menu, the one thing that floats over the page.
    pub menu_shadow: Vec<BoxShadow>,
}

/// The type scale. Every text size in the app is one of these.
pub mod text {
    /// Hints, counts, key labels and small facts.
    pub const CAPTION: f32 = 12.;
    /// Secondary text and buttons.
    pub const SMALL: f32 = 13.;
    /// Running text.
    pub const BODY: f32 = 14.;
    /// Summaries and other text meant to be read first.
    pub const LEAD: f32 = 15.;
    /// What the activity view says about its period.
    pub const DIGEST: f32 = 16.;
    /// The largest heading inside a transcript.
    pub const TITLE: f32 = 18.;
    /// A session's title.
    pub const HEADLINE: f32 = 22.;
    /// Headline figures.
    pub const FIGURE: f32 = 24.;
    /// The heading of a day or a view.
    pub const DISPLAY: f32 = 26.;
    /// The first-run heading.
    pub const HERO: f32 = 38.;
}

/// The system's own interface font, whatever it is called there.
pub const UI_FONT: &str = ".SystemUIFont";

/// The heading fonts: Geist and Geist Pixel with tighter spacing, compiled
/// into the program. `scripts/tighten-fonts.py` makes them.
pub const SHOW_FONT: &str = "Geist Tight";
pub const PIXEL_FONT: &str = "Geist Pixel Tight";

/// The three faces a line of the interface can mix.
#[derive(Clone, Copy)]
pub enum Face {
    Ui,
    Mono,
    Show,
}

/// For each [`Face`], how far its baseline sits below the middle of the
/// line, as a share of the type size.
static BASELINES: std::sync::OnceLock<[f32; 3]> = std::sync::OnceLock::new();

/// How many screen pixels there are to a point in the window being drawn,
/// kept as its bits. Windows on different displays can differ.
static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3F80_0000);

/// Each window says which display it is on before it draws.
pub fn set_scale(scale: f32) {
    SCALE.store(scale.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// How far down to move text so that it stands on the same baseline as its
/// neighbour, given the same line height. Text is centred in its line by its
/// font's own measurements, so two fonts, or two sizes, side by side would
/// otherwise sit a pixel or so apart.
pub fn line_up(face: Face, size: f32, beside: Face, beside_size: f32) -> gpui::Pixels {
    let below = BASELINES.get().copied().unwrap_or([0.378, 0.346, 0.355]);
    let scale = f32::from_bits(SCALE.load(std::sync::atomic::Ordering::Relaxed));
    px(pixels_apart(below[face as usize] * size, below[beside as usize] * beside_size, scale))
}

/// The distance between two baselines as they land on the screen. GPUI rounds
/// a baseline down to a whole screen pixel, so the difference is taken after
/// that; taken before, it could itself be rounded into a pixel too many.
fn pixels_apart(from: f32, to: f32, scale: f32) -> f32 {
    ((to * scale).floor() - (from * scale).floor()) / scale
}

static MONO: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// The fixed-width font, for paths, commands and figures.
pub fn mono() -> &'static str {
    MONO.get().copied().unwrap_or("Menlo")
}

/// Load the heading fonts, pick the fixed-width font from those installed,
/// and measure all three.
pub fn choose_fonts(cx: &gpui::App) {
    let bundled: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        include_bytes!("../assets/fonts/GeistTight-Regular.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/GeistTight-Medium.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/GeistPixelTight-Regular.ttf").as_slice().into(),
    ];
    if let Err(err) = cx.text_system().add_fonts(bundled) {
        eprintln!("the heading fonts could not be loaded: {err:#}");
    }
    choose_mono(cx);
    let measure = |family: &'static str| {
        let system = cx.text_system();
        let id = system.resolve_font(&gpui::font(family));
        // Systems differ in whether a descent is negative.
        let (up, down) = (system.ascent(id, px(100.)), system.descent(id, px(100.)));
        (f32::from(up) - f32::from(down).abs()) / 200.
    };
    BASELINES.set([measure(UI_FONT), measure(mono()), measure(SHOW_FONT)]).ok();
}

/// Menlo comes with every Mac; Windows and Linux each have their own, and
/// Linux has several.
fn choose_mono(cx: &gpui::App) {
    if cfg!(target_os = "macos") {
        return;
    }
    const KNOWN: [&str; 9] = [
        "Consolas",
        "Cascadia Mono",
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Noto Sans Mono",
        "Ubuntu Mono",
        "Adwaita Mono",
        "Source Code Pro",
        "Hack",
    ];
    let installed = cx.text_system().all_font_names();
    let found = KNOWN
        .into_iter()
        .find(|name| installed.iter().any(|have| have == name));
    if let Some(name) = found {
        MONO.set(name).ok();
    }
}

/// Claude Code's logo keeps its own colour in both appearances.
pub fn claude_orange() -> Hsla {
    rgb(0xD97757).into()
}

/// The appearance chosen in the settings: 0 follows the system, 1 is light,
/// 2 is dark. Kept here so every window can ask without being handed it.
static MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Apply the settings' appearance choice: `system`, `light` or `dark`.
pub fn set_mode(mode: &str) {
    let value = match mode {
        "light" => 1,
        "dark" => 2,
        _ => 0,
    };
    MODE.store(value, std::sync::atomic::Ordering::Relaxed);
}

impl Theme {
    /// The theme for the window's appearance, unless the settings pick one.
    /// `SCROLLBACK_THEME=light` or `dark` overrides both, for development.
    pub fn for_appearance(appearance: WindowAppearance) -> Theme {
        match std::env::var("SCROLLBACK_THEME").as_deref() {
            Ok("light") => return Theme::light(),
            Ok("dark") => return Theme::dark(),
            _ => {}
        }
        match MODE.load(std::sync::atomic::Ordering::Relaxed) {
            1 => return Theme::light(),
            2 => return Theme::dark(),
            _ => {}
        }
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Theme::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Theme::light(),
        }
    }

    fn light() -> Theme {
        Theme {
            bg: rgb(0xFFFFFF).into(),
            rail: rgb(0xFFFFFF).into(),
            raise: rgb(0xFFFFFF).into(),
            fill: rgb(0xF4F4F4).into(),
            control_off: rgb(0x8C8C8C).into(),
            line: rgb(0xE7E7E7).into(),
            edge: rgb(0xD0D0D0).into(),
            ink: rgb(0x141414).into(),
            ink2: rgb(0x525252).into(),
            ink3: rgb(0x6E6E6E).into(),
            accent: rgb(0x3B5BDB).into(),
            on_accent: rgb(0xFFFFFF).into(),
            added: rgb(0x1A7F37).into(),
            removed: rgb(0xC5221F).into(),
            menu_shadow: vec![shadow(0x00000026, 6., 18., -4.)],
        }
    }

    fn dark() -> Theme {
        Theme {
            bg: rgb(0x101010).into(),
            rail: rgb(0x101010).into(),
            raise: rgb(0x101010).into(),
            fill: rgb(0x1B1B1B).into(),
            control_off: rgb(0x7A7A7A).into(),
            line: rgb(0x282828).into(),
            edge: rgb(0x414141).into(),
            ink: rgb(0xEDEDED).into(),
            ink2: rgb(0xBDBDBD).into(),
            ink3: rgb(0x949494).into(),
            accent: rgb(0x8AA4FF).into(),
            on_accent: rgb(0x101010).into(),
            added: rgb(0x4AC26B).into(),
            removed: rgb(0xFF7B72).into(),
            menu_shadow: vec![shadow(0x000000AA, 6., 18., -4.)],
        }
    }
}

fn shadow(color: u32, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color: rgba(color).into(),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

#[cfg(test)]
mod tests {
    use super::pixels_apart;

    #[test]
    fn baselines_meet_on_whole_screen_pixels() {
        // Menlo at 12 beside San Francisco at 13.
        let (mono, ui) = (0.346 * 12., 0.378 * 13.);
        assert_eq!(pixels_apart(mono, ui, 1.), 0.);
        assert_eq!(pixels_apart(mono, ui, 2.), 0.5);
        // And beside a heading, whichever way round.
        let heading = 0.355 * 26.;
        assert_eq!(pixels_apart(mono, heading, 1.), 5.);
        assert_eq!(pixels_apart(heading, mono, 1.), -5.);
    }
}
