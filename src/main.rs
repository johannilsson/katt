//! `katt`, a terminal markdown renderer: markdown in, ANSI text and inline
//! images out, to stdout or a pager.

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

mod input;
mod kitty_pager;
mod pager;
mod render;
mod terminal;
mod watch;

#[derive(Parser)]
#[command(
    name = "katt",
    about = "Cat for markdown - render formatted markdown in the terminal",
    version,
    after_help = "Examples:\n  katt README.md\n  katt --pager README.md\n  cat README.md | katt"
)]
#[expect(clippy::struct_excessive_bools, reason = "each is a command line switch, on or off on its own")]
struct Cli {
    /// Files to render (reads from stdin if omitted)
    files: Vec<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,

    /// Enable pager mode (like less)
    #[arg(long)]
    pager: bool,

    /// Terminal width override (defaults to $COLUMNS, then detected width, then 80)
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    width: Option<u16>,

    /// Disable inline image rendering
    #[arg(long)]
    no_images: bool,

    /// Disable Mermaid diagram rendering
    #[arg(long)]
    no_mermaid: bool,

    /// Render Mermaid with this mmdc binary (mermaid-cli) instead of the built-in renderer
    #[arg(long, value_name = "PATH", env = "MMDC_PATH")]
    mermaid_binary: Option<String>,

    /// Disable PlantUML diagram rendering
    #[arg(long)]
    no_plantuml: bool,

    /// Path to plantuml binary
    #[arg(long, default_value = "plantuml", env = "PLANTUML_PATH")]
    plantuml_binary: String,

    // `help` rather than a doc comment, where a bare URL would need `<>` that `--help` then shows.
    #[arg(
        long,
        value_name = "URL",
        env = "PLANTUML_SERVER",
        help = "Render PlantUML via a server, e.g. http://localhost:8080 (falls back to plantuml if unreachable)"
    )]
    plantuml_server: Option<String>,

    /// Syntax highlighting theme [default: base16-ocean.dark, or base16-ocean.light on a light background]
    #[arg(long, value_parser = render::parse_theme)]
    theme: Option<String>,

    /// Terminal background, for diagram and code colours (auto asks the terminal)
    #[arg(long, value_name = "BACKGROUND", value_parser = ["auto", "dark", "light"])]
    background: Option<String>,

    /// Image rendering protocol override
    #[arg(long, value_name = "PROTOCOL", value_parser = ["auto", "kitty", "iterm2", "sixel", "blocks"])]
    image_protocol: Option<String>,
}

#[derive(Subcommand)]
enum Commands {
    /// Render markdown files (default behavior)
    Render {
        files: Vec<PathBuf>,
    },
    /// Generate shell completions
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let background = terminal::detect_background(cli.background.as_deref());

    let config = render::Config {
        width: resolve_width(
            cli.width,
            std::env::var("COLUMNS").ok().as_deref(),
            terminal::width,
        ),
        images: !cli.no_images,
        mermaid: !cli.no_mermaid,
        mermaid_binary: cli.mermaid_binary.clone(),
        plantuml: !cli.no_plantuml,
        plantuml_binary: cli.plantuml_binary.clone(),
        plantuml_server: cli.plantuml_server.clone().filter(|s| !s.is_empty()),
        theme: cli.theme.clone().unwrap_or_else(|| default_theme(background).to_string()),
        background,
        image_protocol: cli.image_protocol.clone(),
        kitty_store: None,
        diagram_cache: render::DiagramCache::default(),
    };

    let pager_forced = cli.pager;
    // An explicit --width pins the layout; otherwise the pager follows the
    // terminal as it is resized.
    let width_pinned = cli.width.is_some();

    match &cli.command {
        Some(Commands::Completions { shell }) => {
            completions::write(*shell, &mut std::io::stdout())
        }
        Some(Commands::Render { files }) => {
            run(files, config, pager_forced, width_pinned)
        }
        None => {
            run(&cli.files, config, pager_forced, width_pinned)
        }
    }
}

/// The syntax highlighting theme used when `--theme` isn't given: one whose
/// colours read on the terminal's background.
fn default_theme(background: terminal::Background) -> &'static str {
    match background {
        terminal::Background::Dark => "base16-ocean.dark",
        terminal::Background::Light => "base16-ocean.light",
    }
}

/// Pick the render width: an explicit `--width` wins, then a usable `$COLUMNS`,
/// then the detected terminal width.
///
/// `$COLUMNS` is often set by shells and scripts without being validated, so an
/// empty, non-numeric or zero value is ignored instead of aborting the program.
fn resolve_width(flag: Option<u16>, columns_env: Option<&str>, detect: impl FnOnce() -> u16) -> u16 {
    flag.or_else(|| {
        columns_env
            .and_then(|v| v.trim().parse::<u16>().ok())
            .filter(|&w| w > 0)
    })
    .unwrap_or_else(detect)
}

/// Width to re-render the paged view at, or `None` when what is on screen is
/// still current: nothing changed on disk and the terminal width (ignored when
/// the width is pinned) matches the width last rendered.
fn rerender_width(pinned: bool, rendered: u16, terminal: u16, file_changed: bool) -> Option<u16> {
    let width = if pinned { rendered } else { terminal.max(1) };
    (file_changed || width != rendered).then_some(width)
}

fn run(files: &[PathBuf], config: render::Config, use_pager: bool, width_pinned: bool) -> Result<()> {
    let mut sources = input::collect(files)?;

    // In the pager, keep the view in step with its files.
    let mut watcher = use_pager.then(|| watch::Watcher::for_sources(&sources)).flatten();

    let protocol = terminal::detect_image_protocol(config.image_protocol.as_deref());

    // Use the Kitty pager when pager mode is requested, images are enabled,
    // and the terminal speaks the Kitty graphics protocol (Kitty or Ghostty).
    // This path preserves images across pagination by capturing them in a store
    // and re-placing them with cheap APC sequences on each frame.
    let use_kitty_pager = use_pager
        && config.images
        && matches!(protocol, terminal::ImageProtocol::Kitty);

    if use_kitty_pager {
        let store = Rc::new(RefCell::new(render::KittyImageStore::new()));
        let render_config = render::Config {
            kitty_store: Some(Rc::clone(&store)),
            ..config
        };
        let rendered = render::render_all(&sources, &render_config)?;
        let doc = render::build_kitty_document(&rendered, &store.borrow());
        // Re-render when a file changes or the terminal is resized. Each
        // refresh renders into a fresh store, as image ids restart at 1.
        let mut rendered_width = render_config.width;
        let mut refresh = |term_cols: u16| {
            let file_changed = watcher.as_mut().is_some_and(watch::Watcher::changed);
            let width = rerender_width(width_pinned, rendered_width, term_cols, file_changed)?;
            if file_changed {
                input::reload(&mut sources).ok()?;
            }
            let store = Rc::new(RefCell::new(render::KittyImageStore::new()));
            let config = render::Config {
                width,
                kitty_store: Some(Rc::clone(&store)),
                ..render_config.clone()
            };
            let rendered = render::render_all(&sources, &config).ok()?;
            rendered_width = width;
            let doc = render::build_kitty_document(&rendered, &store.borrow());
            Some(doc)
        };
        let opts = kitty_pager::PagerOptions {
            term_width: terminal::width(),
            term_height: terminal::height(),
            cell_pixel_width: terminal::cell_pixel_width(),
            cell_pixel_height: terminal::cell_pixel_height(),
        };
        return kitty_pager::page_with_refresh(doc, &opts, &mut refresh);
    }

    // The minus pager only handles CSI sequences; Kitty APC and iTerm2 OSC
    // sequences would be stripped or printed as garbage. Disable images and
    // mermaid/PlantUML diagrams when using the pager so alt text / code blocks are
    // shown instead.
    let graphics_protocol_active = config.images && matches!(
        protocol,
        terminal::ImageProtocol::Kitty | terminal::ImageProtocol::ITerm2
    );

    let render_config = if use_pager && graphics_protocol_active {
        render::Config {
            images: false,
            mermaid: false,
            plantuml: false,
            ..config
        }
    } else {
        config
    };

    let rendered = render::render_all(&sources, &render_config)?;

    if use_pager {
        // Re-render when a file changes or the terminal is resized, so text,
        // tables and rules are reflowed to the new width.
        let mut rendered_width = render_config.width;
        pager::show_live(rendered, || {
            let file_changed = watcher.as_mut().is_some_and(watch::Watcher::changed);
            let width =
                rerender_width(width_pinned, rendered_width, terminal::width(), file_changed)?;
            if file_changed {
                input::reload(&mut sources).ok()?;
            }
            let config = render::Config { width, ..render_config.clone() };
            let rendered = render::render_all(&sources, &config).ok()?;
            rendered_width = width;
            Some(rendered)
        })
    } else {
        print!("{rendered}");
        Ok(())
    }
}

mod completions {
    use clap::CommandFactory;
    use std::io::Write;

    /// Write the completion script for `shell` to `out`.
    pub fn write(shell: clap_complete::Shell, out: &mut impl Write) -> anyhow::Result<()> {
        let mut script = Vec::new();
        clap_complete::generate(shell, &mut super::Cli::command(), "katt", &mut script);
        out.write_all(&script)?;
        out.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completion_script(shell: clap_complete::Shell) -> String {
        let mut out = Vec::new();
        completions::write(shell, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn completions_are_generated_for_every_shell() {
        use clap::ValueEnum;
        for shell in clap_complete::Shell::value_variants() {
            let script = completion_script(*shell);
            assert!(script.contains("katt"), "{shell}: {script}");
            assert!(script.contains("no-mermaid"), "{shell} script lacks --no-mermaid");
        }
    }

    #[test]
    fn bash_completions_offer_flags_and_choices() {
        let script = completion_script(clap_complete::Shell::Bash);
        assert!(script.contains("complete -F _katt"), "{script}");
        for word in ["--pager", "--width", "--image-protocol", "completions", "kitty"] {
            assert!(script.contains(word), "missing {word}");
        }
    }

    #[test]
    fn completions_subcommand_parses_known_shells_and_rejects_others() {
        let cli = Cli::try_parse_from(["katt", "completions", "zsh"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Completions { shell: clap_complete::Shell::Zsh })
        ));
        assert!(Cli::try_parse_from(["katt", "completions", "tcsh"]).is_err());
    }

    #[test]
    fn width_flag_takes_precedence_over_columns() {
        assert_eq!(resolve_width(Some(50), Some("120"), || 80), 50);
    }

    #[test]
    fn valid_columns_is_used_when_no_flag() {
        assert_eq!(resolve_width(None, Some("120"), || 80), 120);
        assert_eq!(resolve_width(None, Some(" 100 "), || 80), 100);
    }

    #[test]
    fn invalid_columns_falls_back_to_detected_width() {
        for bad in ["", "abc", "0", "-5", "99999999"] {
            assert_eq!(resolve_width(None, Some(bad), || 77), 77, "COLUMNS={bad:?}");
        }
    }

    #[test]
    fn missing_columns_uses_detected_width() {
        assert_eq!(resolve_width(None, None, || 77), 77);
    }

    #[test]
    fn rerender_follows_terminal_width() {
        assert_eq!(rerender_width(false, 80, 120, false), Some(120));
        assert_eq!(rerender_width(false, 80, 60, false), Some(60));
    }

    #[test]
    fn no_rerender_when_nothing_changed() {
        assert_eq!(rerender_width(false, 80, 80, false), None);
        assert_eq!(rerender_width(true, 80, 80, false), None);
    }

    #[test]
    fn pinned_width_ignores_resize() {
        assert_eq!(rerender_width(true, 50, 120, false), None);
        assert_eq!(rerender_width(true, 50, 120, true), Some(50));
    }

    #[test]
    fn file_change_rerenders_at_current_width() {
        assert_eq!(rerender_width(false, 80, 80, true), Some(80));
        assert_eq!(rerender_width(false, 80, 100, true), Some(100));
    }

    #[test]
    fn zero_terminal_width_is_clamped() {
        assert_eq!(rerender_width(false, 80, 0, false), Some(1));
    }

    #[test]
    fn width_flag_rejects_zero_and_garbage() {
        assert!(Cli::try_parse_from(["katt", "--width", "0"]).is_err());
        assert!(Cli::try_parse_from(["katt", "--width", "abc"]).is_err());
        let cli = Cli::try_parse_from(["katt", "--width", "40"]).unwrap();
        assert_eq!(cli.width, Some(40));
    }

    #[test]
    fn theme_flag_defaults_and_validates() {
        let cli = Cli::try_parse_from(["katt"]).unwrap();
        assert_eq!(cli.theme, None);
        let cli = Cli::try_parse_from(["katt", "--theme", "Solarized (dark)"]).unwrap();
        assert_eq!(cli.theme.as_deref(), Some("Solarized (dark)"));
        let err = Cli::try_parse_from(["katt", "--theme", "solarized"]).err().unwrap();
        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
        assert!(err.to_string().contains("available themes"));
    }

    #[test]
    fn default_theme_follows_background() {
        assert_eq!(default_theme(terminal::Background::Dark), "base16-ocean.dark");
        assert_eq!(default_theme(terminal::Background::Light), "base16-ocean.light");
        assert!(render::parse_theme(default_theme(terminal::Background::Light)).is_ok());
    }

    #[test]
    fn background_flag_accepts_auto_dark_and_light() {
        assert_eq!(Cli::try_parse_from(["katt"]).unwrap().background, None);
        for value in ["auto", "dark", "light"] {
            let cli = Cli::try_parse_from(["katt", "--background", value]).unwrap();
            assert_eq!(cli.background.as_deref(), Some(value));
        }
        assert!(Cli::try_parse_from(["katt", "--background", "grey"]).is_err());
    }

    #[test]
    fn help_shows_the_plantuml_server_url_as_typed() {
        use clap::CommandFactory;
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("e.g. http://localhost:8080 (falls back"), "{help}");
    }

    #[test]
    fn plantuml_flags() {
        let cli = Cli::try_parse_from(["katt"]).unwrap();
        assert!(!cli.no_plantuml);
        let cli = Cli::try_parse_from(["katt", "--no-plantuml", "--plantuml-binary", "/opt/puml"]).unwrap();
        assert!(cli.no_plantuml);
        assert_eq!(cli.plantuml_binary, "/opt/puml");
        assert_eq!(cli.plantuml_server, None);
        let cli = Cli::try_parse_from(["katt", "--plantuml-server", "http://localhost:8080"]).unwrap();
        assert_eq!(cli.plantuml_server.as_deref(), Some("http://localhost:8080"));
    }
}
