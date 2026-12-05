use crate::model::Settings;
use gpui::{Hsla, Rgba, WindowAppearance, rgb};

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Hsla,
    pub panel: Hsla,
    pub sidebar: Hsla,
    pub card: Hsla,
    /// Large bordered containers such as quadrants and day cards.
    pub surface: Hsla,
    pub subtle: Hsla,
    pub hover: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub selected: Hsla,
    pub quadrant: [Hsla; 4],
    pub dark: bool,
}

impl Palette {
    pub fn is_dark(settings: &Settings, appearance: WindowAppearance) -> bool {
        match settings.theme.as_str() {
            "light" => false,
            "system" => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
            _ => true,
        }
    }

    pub fn new(settings: &Settings, appearance: WindowAppearance) -> Self {
        let dark = Self::is_dark(settings, appearance);
        let color = |v| Hsla::from(rgb(v));
        let colors = settings.workspace_theme.colors(dark);
        let foreground = color(colors.text);
        let accent = color(colors.accent);
        let accent_text = if contrast(color(0), accent) > contrast(color(0xffffff), accent) {
            color(0)
        } else {
            color(0xffffff)
        };
        let glass = dark && settings.glass;
        // The palette's darkest panel is nearly black, and most light panels are
        // white. Use the chromatic surface colors for large workspace panels.
        let panel = if dark {
            color(colors.solid)
        } else {
            color(colors.surface).blend(color(colors.panel).opacity(0.30))
        };
        let subtle = foreground.opacity(if dark { 0.025 } else { 0.018 });
        Self {
            // Keep the content more opaque than the sidebar in dark glass mode.
            bg: color(colors.surface).opacity(if glass { 0.94 } else { 1. }),
            panel: if glass {
                foreground.opacity(0.045)
            } else {
                panel
            },
            sidebar: panel.opacity(if glass { 0.94 } else { 1. }),
            card: color(colors.solid),
            surface: subtle,
            subtle,
            hover: foreground.opacity(if dark { 0.085 } else { 0.065 }),
            text: foreground,
            muted: foreground.opacity(0.72),
            border: foreground.opacity(if dark { 0.08 } else { 0.12 }),
            accent,
            accent_text,
            selected: foreground.opacity(if dark { 0.10 } else { 0.07 }),
            quadrant: if dark {
                [
                    color(0xd8908c),
                    color(0x8eadd2),
                    color(0xc6ad7a),
                    color(0x8fbaa4),
                ]
            } else {
                [
                    color(0xa55650),
                    color(0x5379a4),
                    color(0x93743d),
                    color(0x4e8068),
                ]
            },
            dark,
        }
    }
}

fn luminance(color: Hsla) -> f32 {
    let color = Rgba::from(color);
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn contrast(a: Hsla, b: Hsla) -> f32 {
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn tr<'a>(settings: &Settings, zh: &'a str, en: &'a str) -> &'a str {
    if settings.language == "en" { en } else { zh }
}

pub fn quadrant_name(q: usize, english: bool) -> &'static str {
    if english {
        [
            "Urgent & Important",
            "Important, Not Urgent",
            "Urgent, Not Important",
            "Neither",
        ][q]
    } else {
        ["紧急且重要", "重要不紧急", "紧急不重要", "不紧急不重要"][q]
    }
}

pub fn quadrant_description(q: usize, english: bool) -> &'static str {
    if english {
        [
            "Do now",
            "Schedule",
            "Delegate / quick",
            "Consider dropping",
        ][q]
    } else {
        ["立即做", "计划做", "委派 / 快速做", "考虑删减"][q]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::WorkspaceTheme;
    #[test]
    fn all_pairs_use_the_accent_for_the_resolved_display_mode() {
        for theme in WorkspaceTheme::ALL {
            for mode in ["light", "dark", "system"] {
                for system in [WindowAppearance::Dark, WindowAppearance::Light] {
                    let dark =
                        mode == "dark" || (mode == "system" && system == WindowAppearance::Dark);
                    for glass in [false, true] {
                        let s = Settings {
                            theme: mode.into(),
                            workspace_theme: theme,
                            glass,
                            ..Default::default()
                        };
                        let colors = theme.colors(dark);
                        let p = Palette::new(&s, system);
                        assert_eq!(p.dark, dark);
                        if dark && glass {
                            assert_eq!((p.sidebar.a, p.bg.a), (0.94, 0.94));
                        } else {
                            assert_eq!((p.sidebar.a, p.bg.a), (1., 1.));
                        }
                        assert_eq!(p.text, Hsla::from(rgb(colors.text)));
                        let sidebar = Hsla { a: 1., ..p.sidebar };
                        if dark {
                            assert_eq!(sidebar, Hsla::from(rgb(colors.solid)));
                        }
                        if dark && glass {
                            assert!(p.bg.a + p.panel.a < 1.);
                        } else {
                            assert_eq!(p.panel, sidebar);
                        }
                        assert!(contrast(p.text, sidebar) > 4.5);
                        assert_eq!(p.accent, Hsla::from(rgb(colors.accent)));
                        assert!(contrast(p.text, p.bg) > 4.5);
                        assert!(contrast(p.accent_text, p.accent) >= 4.5);
                    }
                }
            }
        }
    }
}
