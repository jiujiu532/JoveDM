//! 仿 Winc 圆润清新双主题 Token 与日志语义色板。
//!
//! 浅色模式采用极淡雾绿白底与纯白浮层卡片，配翡翠薄荷绿强调色；
//! 深色模式采用温润冷松墨底色，保持与浅色一致的柔和圆角与动效节奏。
use cpui::{Color, Theme};
use proxy::LogTag;

/// 清新浅色主题：淡雾绿底 + 纯白卡片 + 翡翠薄荷绿强调色
pub fn fresh_light() -> Theme {
    let accent = Color::hex(0x149675);
    Theme {
        background: Color::hex(0xf4f8f6),
        foreground: Color::hex(0x162620),
        surface: Color::hex(0xffffff),
        muted: Color::hex(0xeaf2ef),
        muted_foreground: Color::hex(0x5f766d),
        border: Color::hex(0xdce8e3),
        border_strong: Color::hex(0xb8d1c7),
        accent,
        accent_hover: Color::hex(0x0f7f62),
        accent_active: Color::hex(0x0b6b52),
        accent_foreground: Color::hex(0xffffff),
        secondary: Color::hex(0xe8f1ed),
        secondary_foreground: Color::hex(0x1b3029),
        danger: Color::hex(0xc95243),
        danger_hover: Color::hex(0xb34335),
        danger_active: Color::hex(0x9a372b),
        danger_foreground: Color::hex(0xffffff),
        success: Color::hex(0x149675),
        success_foreground: Color::hex(0xffffff),
        warning: Color::hex(0xc4801a),
        warning_foreground: Color::hex(0xffffff),
        ring: accent.alpha(0.26),
        shadow: Color::hex(0x10241c).alpha(0.08),
        scrim: Color::hex(0x0e1d17).alpha(0.28),
        tooltip: Color::hex(0x182a23),
        tooltip_foreground: Color::hex(0xf4faf7),
        selection: accent.alpha(0.20),
        radius_sm: 7.0,
        radius: 10.0,
        radius_lg: 14.0,
        control_height_sm: 26.0,
        control_height: 32.0,
        control_height_lg: 38.0,
        row_height: 22.0,
        spacing: 8.0,
        motion: 0.14,
        ..Theme::light()
    }
}

/// 温润深色主题：低眩光松墨底 + 翡翠亮绿强调色
pub fn fresh_dark() -> Theme {
    let accent = Color::hex(0x2cc299);
    Theme {
        background: Color::hex(0x101614),
        foreground: Color::hex(0xecf5f1),
        surface: Color::hex(0x17201d),
        muted: Color::hex(0x1e2a26),
        muted_foreground: Color::hex(0x88a096),
        border: Color::hex(0x25342e),
        border_strong: Color::hex(0x394f46),
        accent,
        accent_hover: Color::hex(0x41d4ac),
        accent_active: Color::hex(0x1fa681),
        accent_foreground: Color::hex(0x07241c),
        secondary: Color::hex(0x212e29),
        secondary_foreground: Color::hex(0xe2efe9),
        danger: Color::hex(0xe06c5d),
        danger_hover: Color::hex(0xeb8073),
        danger_active: Color::hex(0xc95547),
        danger_foreground: Color::hex(0xffffff),
        success: Color::hex(0x2cc299),
        success_foreground: Color::hex(0x07241c),
        warning: Color::hex(0xe3a53b),
        warning_foreground: Color::hex(0x291a03),
        ring: accent.alpha(0.30),
        shadow: Color::hex(0x000000).alpha(0.36),
        scrim: Color::hex(0x000000).alpha(0.50),
        tooltip: Color::hex(0xeaf4f0),
        tooltip_foreground: Color::hex(0x111715),
        selection: accent.alpha(0.24),
        radius_sm: 7.0,
        radius: 10.0,
        radius_lg: 14.0,
        control_height_sm: 26.0,
        control_height: 32.0,
        control_height_lg: 38.0,
        row_height: 22.0,
        spacing: 8.0,
        motion: 0.14,
        ..Theme::dark()
    }
}

/// 按语义标签与当前深浅色返回柔和可读的日志文字颜色
pub fn log_color(tag: LogTag, theme: &Theme) -> Color {
    let dark = theme.is_dark();
    match tag {
        LogTag::Hot => theme.accent,
        LogTag::Ok => {
            if dark {
                Color::hex(0x4fd1a5)
            } else {
                Color::hex(0x168065)
            }
        }
        LogTag::Via => {
            if dark {
                Color::hex(0x6bb8d9)
            } else {
                Color::hex(0x2f758f)
            }
        }
        LogTag::Err => theme.danger,
        LogTag::Dim => theme.muted_foreground,
        LogTag::Info => theme.foreground.mix(theme.muted_foreground, 0.25),
    }
}
