use terminal_size::{terminal_size, Height, Width};

/// Detect the current terminal width, defaulting to 80.
pub fn width() -> u16 {
    terminal_size()
        .map_or(80, |(Width(w), _)| w)
}

/// Detect the current terminal height, defaulting to 24.
pub fn height() -> u16 {
    terminal_size()
        .map_or(24, |(_, Height(h))| h)
}

/// The narrowest cell taken to be on a HiDPI screen: a 10 point font at double
/// density, or a 20 point one at normal density.
const HIDPI_CELL_WIDTH: u32 = 12;

/// Size of one terminal cell in pixels. Neither side is ever zero, so it is
/// safe to divide by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSize {
    width: u32,
    height: u32,
}

impl CellSize {
    /// `None` if either side is zero, which is how terminals say "unknown".
    pub fn new(width: u32, height: u32) -> Option<Self> {
        (width > 0 && height > 0).then_some(Self { width, height })
    }

    /// The size of one cell in a window of `cols` × `rows` cells that is
    /// `width_px` × `height_px` pixels, if the terminal reported them all.
    pub fn in_window(cols: u16, rows: u16, width_px: u16, height_px: u16) -> Option<Self> {
        Self::new(width_px.checked_div(cols)?.into(), height_px.checked_div(rows)?.into())
    }

    /// Whether the cell is so wide that its pixels are likely those of a HiDPI
    /// screen. Terminals don't report their pixel density, so this is a guess:
    /// a 12 point font is about 7 pixels wide at normal density, and 14 at
    /// double.
    pub fn is_hidpi(self) -> bool {
        self.width >= HIDPI_CELL_WIDTH
    }

    pub fn width(self) -> u32 {
        self.width
    }

    pub fn height(self) -> u32 {
        self.height
    }
}

/// Returns the size of the terminal's cells in pixels.
///
/// Queries via CSI 16 t (Report Character Cell Size in Pixels), which is
/// supported by iTerm2, Kitty, Ghostty, and WezTerm. Falls back to the
/// TIOCGWINSZ pixel fields for the width, then to a reasonable default of
/// 10 × 20.
pub fn cell_size() -> CellSize {
    #[cfg(unix)]
    if let Some(size) = query_cell_size_csi16t() {
        return size;
    }
    #[cfg(unix)]
    if let Some(width) = query_cell_width_tiocgwinsz().filter(|w| *w > 0) {
        return CellSize { width, height: 20 };
    }
    CellSize { width: 10, height: 20 }
}

/// Query cell pixel dimensions using the CSI 16 t escape sequence.
#[cfg(unix)]
fn query_cell_size_csi16t() -> Option<CellSize> {
    // Response: ESC [ 6 ; {height_px} ; {width_px} t
    let reply = query_tty(b"\x1b[16t", |buf| buf.ends_with(b"t"))?;
    parse_cell_size(&reply)
}

fn parse_cell_size(reply: &[u8]) -> Option<CellSize> {
    let s = std::str::from_utf8(reply).ok()?;
    let s = s.strip_prefix("\x1b[6;")?.strip_suffix('t')?;
    let (height_str, width_str) = s.split_once(';')?;
    CellSize::new(width_str.parse().ok()?, height_str.parse().ok()?)
}

/// Send `request` to the controlling terminal and read its reply until `done`
/// says the bytes so far are complete, the terminal stays quiet for 200ms, or
/// the reply grows past 256 bytes.
///
/// Talks to /dev/tty directly so it works even when stdout is redirected.
#[cfg(unix)]
fn query_tty(request: &[u8], done: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    use std::os::unix::io::AsRawFd;

    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let fd = tty.as_raw_fd();

    // Switch to raw mode with a 200ms read timeout
    #[expect(unsafe_code, reason = "std has no termios")]
    // SAFETY: `fd` is open while `tty` lives, and a zeroed `termios` is valid
    // (plain integers), which `tcgetattr` then fills in.
    let saved = unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &raw mut t) != 0 {
            return None;
        }
        let saved = t;
        t.c_lflag &= !(libc::ICANON | libc::ECHO);
        t.c_cc[libc::VMIN] = 0;
        t.c_cc[libc::VTIME] = 2; // 200ms
        libc::tcsetattr(fd, libc::TCSANOW, &raw const t);
        saved
    };

    let result = (|| {
        tty.write_all(request).ok()?;
        tty.flush().ok()?;

        let mut buf = Vec::with_capacity(32);
        let mut byte = [0u8; 1];
        while let Ok(1) = tty.read(&mut byte) {
            buf.push(byte[0]);
            if done(&buf) || buf.len() > 1024 {
                break;
            }
        }
        Some(buf)
    })();

    #[expect(unsafe_code, reason = "std has no termios")]
    // SAFETY: `fd` is still open, and `saved` is what `tcgetattr` returned for it.
    unsafe {
        libc::tcsetattr(fd, libc::TCSANOW, &raw const saved)
    };
    result
}

/// Fall back to TIOCGWINSZ pixel fields (not populated by all terminals).
#[cfg(unix)]
#[expect(unsafe_code, reason = "std has no window size ioctl")]
fn query_cell_width_tiocgwinsz() -> Option<u32> {
    // SAFETY: a zeroed `winsize` is valid (plain integers), and the ioctl writes
    // one through a pointer to it that lives for the call.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_xpixel > 0
            && ws.ws_col > 0
        {
            Some(u32::from(ws.ws_xpixel) / u32::from(ws.ws_col))
        } else {
            None
        }
    }
}

/// How the terminal draws images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageProtocol {
    Kitty,
    ITerm2,
    Sixel,
    Blocks, // Unicode half-block fallback
}

/// Detect the best image protocol the terminal supports: from the environment,
/// and failing that by asking the terminal.
///
/// Asking must not happen while a pager owns the terminal, so this is called
/// once, at startup.
pub fn detect_image_protocol() -> ImageProtocol {
    image_protocol_from_env(|k| std::env::var(k).ok()).unwrap_or_else(|| {
        if query_kitty_support() {
            ImageProtocol::Kitty
        } else {
            // Unicode blocks work everywhere.
            ImageProtocol::Blocks
        }
    })
}

/// The image protocol of a terminal the environment identifies.
fn image_protocol_from_env(env: impl Fn(&str) -> Option<String>) -> Option<ImageProtocol> {
    let term = env("TERM").unwrap_or_default();
    let term_program = env("TERM_PROGRAM").unwrap_or_default();

    // Kitty: $TERM=xterm-kitty
    // Ghostty: $TERM=xterm-ghostty or $TERM_PROGRAM=ghostty (supports Kitty protocol)
    // Rex: $TERM_PROGRAM=rex (supports Kitty protocol, but sets TERM=xterm-256color)
    if term == "xterm-kitty"
        || term == "xterm-ghostty"
        || term_program == "ghostty"
        || term_program == "rex"
    {
        return Some(ImageProtocol::Kitty);
    }

    // iTerm2: $TERM_PROGRAM=iTerm.app or $ITERM_SESSION_ID set
    // WezTerm supports the iTerm2 protocol
    if term_program == "iTerm.app" || term_program == "WezTerm" || env("ITERM_SESSION_ID").is_some() {
        return Some(ImageProtocol::ITerm2);
    }

    None
}

/// Asks for the Primary Device Attributes, which every terminal answers. Sent
/// after a query that not every terminal knows, its reply says that no answer
/// to the first is coming, so there is no timeout to wait out.
#[cfg(unix)]
const DEVICE_ATTRIBUTES_QUERY: &[u8] = b"\x1b[c";

/// Send `query` followed by a device attributes request to the terminal, and
/// read until the reply to the latter. `None` when stdout is not a terminal.
#[cfg(unix)]
fn query_tty_or_skip(query: &[u8]) -> Option<Vec<u8>> {
    use std::io::IsTerminal;

    if !std::io::stdout().is_terminal() {
        return None;
    }
    // The device attributes reply ends the exchange: ESC [ ? ... c
    query_tty(&[query, DEVICE_ATTRIBUTES_QUERY].concat(), |buf| {
        buf.ends_with(b"c") && buf.windows(3).any(|w| w == b"\x1b[?")
    })
}

/// Ask the terminal whether it speaks the Kitty graphics protocol, for
/// terminals the environment doesn't identify (`TERM_PROGRAM` unknown, or
/// lost over ssh or tmux).
///
/// Sends a graphics query (`a=q`, which draws nothing). A terminal with Kitty
/// graphics answers it with `OK`.
#[cfg(unix)]
fn query_kitty_support() -> bool {
    query_tty_or_skip(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\").is_some_and(|reply| supports_kitty_graphics(&reply))
}

#[cfg(not(unix))]
fn query_kitty_support() -> bool {
    false
}

/// Whether `reply` contains the acknowledgement of the graphics query.
fn supports_kitty_graphics(reply: &[u8]) -> bool {
    reply.windows(12).any(|w| w == b"\x1b_Gi=31;OK\x1b\\")
}

/// Whether the terminal draws on a dark or a light background, which decides
/// the colours of Mermaid diagrams and the default syntax highlighting theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Background {
    Dark,
    Light,
}

/// A colour as the terminal reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// The colours of the terminal's theme that SVG diagrams are drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeColors {
    pub foreground: Rgb,
    pub background: Rgb,
    /// ANSI colour 1.
    pub red: Rgb,
    /// ANSI colour 2.
    pub green: Rgb,
    /// ANSI colour 3.
    pub yellow: Rgb,
    /// ANSI colour 4.
    pub blue: Rgb,
}

/// The queries for the foreground, the background and ANSI colours 1 to 4.
#[cfg(unix)]
const THEME_COLORS_QUERY: &[u8] =
    b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]4;1;?\x1b\\\x1b]4;2;?\x1b\\\x1b]4;3;?\x1b\\\x1b]4;4;?\x1b\\";

/// Ask the terminal for its theme's colours (OSC 10, 11 and 4). `None` if it
/// does not report all of them.
#[cfg(unix)]
pub fn query_theme_colors() -> Option<ThemeColors> {
    parse_theme_colors(&query_tty_or_skip(THEME_COLORS_QUERY)?)
}

#[cfg(not(unix))]
pub fn query_theme_colors() -> Option<ThemeColors> {
    None
}

fn parse_theme_colors(reply: &[u8]) -> Option<ThemeColors> {
    Some(ThemeColors {
        foreground: parse_color_reply(reply, "10")?,
        background: parse_color_reply(reply, "11")?,
        red: parse_color_reply(reply, "4;1")?,
        green: parse_color_reply(reply, "4;2")?,
        yellow: parse_color_reply(reply, "4;3")?,
        blue: parse_color_reply(reply, "4;4")?,
    })
}

/// Detect the terminal background: by asking the terminal for its background
/// colour, then from `$COLORFGBG`, and failing both, dark.
pub fn detect_background() -> Background {
    query_background()
        .or_else(|| background_from_colorfgbg(std::env::var("COLORFGBG").ok().as_deref()))
        .unwrap_or(Background::Dark)
}

/// Ask the terminal for its background colour (OSC 11).
#[cfg(unix)]
fn query_background() -> Option<Background> {
    parse_background_reply(&query_tty_or_skip(b"\x1b]11;?\x1b\\")?)
}

#[cfg(not(unix))]
fn query_background() -> Option<Background> {
    None
}

/// Parse the reply to the colour query `code`, `ESC ] code ; rgb:RRRR/GGGG/BBBB`
/// ended by BEL or ST, with one to four hex digits per channel.
fn parse_color_reply(reply: &[u8], code: &str) -> Option<Rgb> {
    let s = String::from_utf8_lossy(reply);
    let prefix = format!("\x1b]{code};rgb:");
    let rest = &s[s.find(&prefix)? + prefix.len()..];
    let end = rest.find(['\x07', '\x1b'])?;
    let channels = rest[..end]
        .split('/')
        .map(|hex| {
            if hex.is_empty() || hex.len() > 4 {
                return None;
            }
            let max = f64::from((1u32 << (4 * hex.len())) - 1);
            u16::from_str_radix(hex, 16).ok().map(|v| (f64::from(v) / max * 255.0).round() as u8)
        })
        .collect::<Option<Vec<u8>>>()?;
    let [r, g, b] = channels[..] else { return None };
    Some(Rgb { r, g, b })
}

/// The background an OSC 11 reply gives: above mid luminance it is light.
fn parse_background_reply(reply: &[u8]) -> Option<Background> {
    let Rgb { r, g, b } = parse_color_reply(reply, "11")?;
    let luminance = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
    Some(if luminance > 127.5 { Background::Light } else { Background::Dark })
}

/// Read the background from `$COLORFGBG` (`fg;bg` or `fg;default;bg`), which
/// rxvt, Konsole and others set. The background is an ANSI colour index:
/// 7 (white) and 9–15 (the bright colours, bar bright black) are light.
fn background_from_colorfgbg(value: Option<&str>) -> Option<Background> {
    let bg: u8 = value?.rsplit(';').next()?.trim().parse().ok()?;
    Some(if bg == 7 || (9..=15).contains(&bg) { Background::Light } else { Background::Dark })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn a_cell_size_has_no_zero_side() {
        assert_eq!(CellSize::new(0, 20), None);
        assert_eq!(CellSize::new(10, 0), None);
        let size = CellSize::new(10, 20).unwrap();
        assert_eq!((size.width(), size.height()), (10, 20));
    }

    #[test]
    fn wide_cells_are_hidpi() {
        assert!(!CellSize::new(7, 14).unwrap().is_hidpi());
        assert!(!CellSize::new(11, 22).unwrap().is_hidpi());
        assert!(CellSize::new(12, 24).unwrap().is_hidpi());
        assert!(CellSize::new(14, 28).unwrap().is_hidpi());
    }

    #[test]
    fn cell_size_in_window_divides_pixels_by_cells() {
        assert_eq!(CellSize::in_window(80, 24, 800, 480), CellSize::new(10, 20));
        assert_eq!(CellSize::in_window(100, 50, 1650, 1700), CellSize::new(16, 34));
    }

    #[test]
    fn cell_size_in_window_is_none_without_pixel_info() {
        assert_eq!(CellSize::in_window(80, 24, 0, 0), None);
        assert_eq!(CellSize::in_window(0, 24, 800, 480), None);
        assert_eq!(CellSize::in_window(80, 24, 79, 480), None);
    }

    #[test]
    fn background_reply_is_parsed() {
        // Four hex digits per channel ended by ST (the usual reply), followed
        // by the device attributes reply…
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?62c"), Some(Background::Light));
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:1c1c/2121/1d1d\x1b\\"), Some(Background::Dark));
        // …or ended by BEL, with two hex digits per channel.
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:f8/fa/f7\x07"), Some(Background::Light));
        // Saturated colours are judged by luminance: green is light, blue dark.
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:00/ff/00\x07"), Some(Background::Light));
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:00/00/ff\x07"), Some(Background::Dark));
    }

    #[test]
    fn unanswered_or_malformed_background_reply_is_ignored() {
        // A terminal without OSC 11 only answers the device attributes request.
        assert_eq!(parse_background_reply(b"\x1b[?62;22c"), None);
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:ffff/ffff\x1b\\"), None);
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:zz/zz/zz\x07"), None);
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:fffff/0/0\x07"), None);
        assert_eq!(parse_background_reply(b"\x1b]11;rgb:ff/ff/ff"), None);
        assert_eq!(parse_background_reply(b""), None);
    }

    #[test]
    fn theme_colors_are_parsed_from_all_replies() {
        let reply = b"\x1b]10;rgb:ebeb/dbdb/b2b2\x1b\\\x1b]11;rgb:2828/2828/2828\x07\x1b]4;1;rgb:fb/49/34\x1b\\\
            \x1b]4;2;rgb:b8/bb/26\x1b\\\x1b]4;3;rgb:fa/bd/2f\x1b\\\x1b]4;4;rgb:83/a5/98\x1b\\\x1b[?62c";
        assert_eq!(
            parse_theme_colors(reply),
            Some(ThemeColors {
                foreground: Rgb { r: 0xeb, g: 0xdb, b: 0xb2 },
                background: Rgb { r: 0x28, g: 0x28, b: 0x28 },
                red: Rgb { r: 0xfb, g: 0x49, b: 0x34 },
                green: Rgb { r: 0xb8, g: 0xbb, b: 0x26 },
                yellow: Rgb { r: 0xfa, g: 0xbd, b: 0x2f },
                blue: Rgb { r: 0x83, g: 0xa5, b: 0x98 },
            })
        );
    }

    #[test]
    fn theme_colors_need_every_reply() {
        let reply = b"\x1b]10;rgb:ff/ff/ff\x07\x1b]11;rgb:00/00/00\x07\x1b[?62c";
        assert_eq!(parse_theme_colors(reply), None);
    }

    #[test]
    fn background_is_read_from_colorfgbg() {
        assert_eq!(background_from_colorfgbg(Some("15;0")), Some(Background::Dark));
        assert_eq!(background_from_colorfgbg(Some("0;15")), Some(Background::Light));
        assert_eq!(background_from_colorfgbg(Some("0;7")), Some(Background::Light));
        assert_eq!(background_from_colorfgbg(Some("7;8")), Some(Background::Dark));
        assert_eq!(background_from_colorfgbg(Some("0;default;15")), Some(Background::Light));
        assert_eq!(background_from_colorfgbg(Some("default;default")), None);
        assert_eq!(background_from_colorfgbg(None), None);
    }

    #[test]
    fn detects_terminals_from_environment() {
        let identified = |env: &[(&str, &str)]| image_protocol_from_env(env_of(env));
        assert_eq!(identified(&[("TERM", "xterm-kitty")]), Some(ImageProtocol::Kitty));
        assert_eq!(identified(&[("TERM", "xterm-ghostty")]), Some(ImageProtocol::Kitty));
        assert_eq!(identified(&[("TERM_PROGRAM", "ghostty")]), Some(ImageProtocol::Kitty));
        assert_eq!(identified(&[("TERM_PROGRAM", "iTerm.app")]), Some(ImageProtocol::ITerm2));
        assert_eq!(identified(&[("ITERM_SESSION_ID", "w0t0p0")]), Some(ImageProtocol::ITerm2));
        assert_eq!(identified(&[("TERM_PROGRAM", "WezTerm")]), Some(ImageProtocol::ITerm2));
        assert_eq!(identified(&[("TERM", "xterm-256color")]), None);
        assert_eq!(identified(&[]), None);
    }

    #[test]
    fn rex_is_detected_from_term_program() {
        let env = [("TERM", "xterm-256color"), ("TERM_PROGRAM", "rex")];
        assert_eq!(image_protocol_from_env(env_of(&env)), Some(ImageProtocol::Kitty));
    }

    #[test]
    fn kitty_graphics_acknowledgement_is_recognised() {
        assert!(supports_kitty_graphics(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c"));
        // A terminal without it only answers the device attributes request.
        assert!(!supports_kitty_graphics(b"\x1b[?62;22c"));
        assert!(!supports_kitty_graphics(b"\x1b_Gi=31;ENOTSUPPORTED:no\x1b\\"));
        assert!(!supports_kitty_graphics(b""));
    }

    #[test]
    fn cell_size_reply_is_parsed() {
        assert_eq!(parse_cell_size(b"\x1b[6;20;10t"), CellSize::new(10, 20));
        assert_eq!(parse_cell_size(b"\x1b[6;0;0t"), None);
        assert_eq!(parse_cell_size(b"garbage"), None);
        assert_eq!(parse_cell_size(b""), None);
    }
}
