//! The colors of the presets in [`config::THEMES`](crate::config::THEMES). None has a
//! background for the screen or a popup: that is the terminal's, which may be see-through.

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub fg: Color,
    pub fg_muted: Color,
    /// Of what is not in focus, and separators
    pub border: Color,
    /// The cursor: its marker, the card it is on, the active tab, and popups to read
    pub border_focused: Color,
    pub accent: Color,
    pub accent_alt: Color,
    /// Titles of sections; no status, so not `success`
    pub heading: Color,
    /// Behind selected rows, badges and buttons. `Reset` stands for reversed colors
    pub highlight_bg: Color,
    pub highlight_fg: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
}

const fn hex(rgb: u32) -> Color {
    Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const TERMINAL: Theme = Theme {
    // White would vanish on a light terminal
    fg: Color::Reset,
    fg_muted: Color::DarkGray,
    border: Color::DarkGray,
    border_focused: Color::Yellow,
    accent: Color::Cyan,
    accent_alt: Color::Magenta,
    heading: Color::Green,
    highlight_bg: Color::Reset,
    highlight_fg: Color::Reset,
    success: Color::Green,
    warning: Color::Yellow,
    error: Color::Red,
};

/// Mocha
const CATPPUCCIN: Theme = Theme {
    fg: hex(0xcdd6f4),
    fg_muted: hex(0x9399b2),
    border: hex(0x585b70),
    border_focused: hex(0xfab387),
    accent: hex(0x89b4fa),
    accent_alt: hex(0xcba6f7),
    heading: hex(0x94e2d5),
    highlight_bg: hex(0x313244),
    highlight_fg: hex(0xcdd6f4),
    success: hex(0xa6e3a1),
    warning: hex(0xf9e2af),
    error: hex(0xf38ba8),
};

/// Dark
const GRUVBOX: Theme = Theme {
    fg: hex(0xebdbb2),
    fg_muted: hex(0xa89984),
    border: hex(0x665c54),
    border_focused: hex(0xfabd2f),
    accent: hex(0xfe8019),
    accent_alt: hex(0xd3869b),
    heading: hex(0x8ec07c),
    highlight_bg: hex(0x3c3836),
    highlight_fg: hex(0xfbf1c7),
    success: hex(0xb8bb26),
    warning: hex(0xfabd2f),
    error: hex(0xfb4934),
};

const TOKYO_NIGHT: Theme = Theme {
    fg: hex(0xc0caf5),
    fg_muted: hex(0x737aa2),
    border: hex(0x565f89),
    border_focused: hex(0xff9e64),
    accent: hex(0x7aa2f7),
    accent_alt: hex(0xbb9af7),
    heading: hex(0x7dcfff),
    highlight_bg: hex(0x292e42),
    highlight_fg: hex(0xc0caf5),
    success: hex(0x9ece6a),
    warning: hex(0xe0af68),
    error: hex(0xf7768e),
};

const NORD: Theme = Theme {
    fg: hex(0xd8dee9),
    fg_muted: hex(0x7b88a1),
    border: hex(0x4c566a),
    border_focused: hex(0xebcb8b),
    accent: hex(0x88c0d0),
    accent_alt: hex(0xb48ead),
    heading: hex(0x81a1c1),
    highlight_bg: hex(0x3b4252),
    highlight_fg: hex(0xeceff4),
    success: hex(0xa3be8c),
    warning: hex(0xd08770),
    error: hex(0xbf616a),
};

/// Main, with the pine and overlay of Moon, which can be read on each other
const ROSE_PINE: Theme = Theme {
    fg: hex(0xe0def4),
    fg_muted: hex(0x908caa),
    border: hex(0x524f67),
    border_focused: hex(0xf6c177),
    accent: hex(0x9ccfd8),
    accent_alt: hex(0xc4a7e7),
    heading: hex(0xebbcba),
    highlight_bg: hex(0x393552),
    highlight_fg: hex(0xe0def4),
    success: hex(0x3e8fb0),
    warning: hex(0xf6c177),
    error: hex(0xeb6f92),
};

const DRACULA: Theme = Theme {
    fg: hex(0xf8f8f2),
    fg_muted: hex(0x6272a4),
    border: hex(0x6272a4),
    border_focused: hex(0xff79c6),
    accent: hex(0x8be9fd),
    accent_alt: hex(0xbd93f9),
    heading: hex(0xffb86c),
    highlight_bg: hex(0x44475a),
    highlight_fg: hex(0xf8f8f2),
    success: hex(0x50fa7b),
    warning: hex(0xf1fa8c),
    error: hex(0xff5555),
};

/// Crimson, gold and cream
const SILVER_AGE: Theme = Theme {
    fg: hex(0xf5e6c8),
    fg_muted: hex(0xa8977a),
    border: hex(0x6e5f4b),
    border_focused: hex(0xf2c14e),
    accent: hex(0xe0455a),
    accent_alt: hex(0xe8a87c),
    heading: hex(0xd9a441),
    highlight_bg: hex(0x4a2c2a),
    highlight_fg: hex(0xfff4dc),
    success: hex(0x8fb573),
    warning: hex(0xf0a03c),
    error: hex(0xff6b4a),
};

/// Grays and one red
const HALFTONE: Theme = Theme {
    fg: hex(0xd8d8d8),
    fg_muted: hex(0x8c8c8c),
    border: hex(0x5c5c5c),
    border_focused: hex(0xff2e3e),
    accent: hex(0xff2e3e),
    accent_alt: hex(0xb4b4b4),
    heading: hex(0xf5f5f5),
    highlight_bg: hex(0x3a3a3a),
    highlight_fg: hex(0xffffff),
    success: hex(0xffffff),
    warning: hex(0xc8c8c8),
    error: hex(0xff2e3e),
};

/// Ink on paper, for light terminals
const NEWSPRINT: Theme = Theme {
    fg: hex(0x2b2520),
    fg_muted: hex(0x6b5f52),
    border: hex(0xa39682),
    border_focused: hex(0x8f3b1b),
    accent: hex(0x1f4e79),
    accent_alt: hex(0x6a3d6e),
    heading: hex(0x5a3e1b),
    highlight_bg: hex(0xe2d6bf),
    highlight_fg: hex(0x1a1512),
    success: hex(0x2f6b2f),
    warning: hex(0x8a5a00),
    error: hex(0xa61c1c),
};

impl Theme {
    /// The preset of that name, or the terminal's own colors
    pub fn named(name: &str) -> Self {
        match name {
            "catppuccin" => CATPPUCCIN,
            "gruvbox" => GRUVBOX,
            "tokyo-night" => TOKYO_NIGHT,
            "nord" => NORD,
            "rose-pine" => ROSE_PINE,
            "dracula" => DRACULA,
            "silver-age" => SILVER_AGE,
            "halftone" => HALFTONE,
            "newsprint" => NEWSPRINT,
            _ => TERMINAL,
        }
    }

    /// Plain text
    pub fn text(self) -> Style {
        Style::default().fg(self.fg)
    }

    /// Selected rows, and buttons
    pub fn highlight(self) -> Style {
        self.raised(self.highlight_fg)
    }

    /// Badges and active tabs
    pub fn badge(self, color: Color) -> Style {
        self.raised(color).add_modifier(Modifier::BOLD)
    }

    fn raised(self, color: Color) -> Style {
        let style = Style::default().fg(color);
        match self.highlight_bg {
            Color::Reset => style.add_modifier(Modifier::REVERSED),
            background => style.bg(background),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::THEMES;

    #[test]
    fn every_name_has_its_own_preset() {
        let presets = THEMES.map(Theme::named);
        assert_eq!(presets[0], TERMINAL);
        for (index, preset) in presets.iter().enumerate() {
            assert!(!presets[..index].contains(preset), "{}", THEMES[index]);
        }
        assert_eq!(Theme::named("no such theme"), TERMINAL);
    }

    #[test]
    fn highlights_stand_out_in_every_preset() {
        for name in THEMES {
            let theme = Theme::named(name);
            for style in [theme.highlight(), theme.badge(theme.success)] {
                let reversed = style.add_modifier.contains(Modifier::REVERSED);
                assert_eq!(reversed, name == "terminal", "{name}");
                assert_eq!(style.bg.is_some_and(|bg| bg != Color::Reset && Some(bg) != style.fg), !reversed, "{name}");
            }
        }
    }
}
