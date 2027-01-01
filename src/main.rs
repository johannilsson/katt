//! `katt`, a terminal markdown renderer: markdown in, ANSI text and inline
//! images out, to stdout or a pager.

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;

mod ansi;
mod input;
mod kitty_graphics;
mod kitty_pager;
mod pager;
mod render;
mod terminal;
mod watch;

use render::ImageOutput;
use terminal::ImageProtocol;
use watch::{LiveView, WidthMode};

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

    /// Render Mermaid with this mmdc binary (mermaid-cli) only [default: mmdc on PATH, else built-in]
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
    #[arg(long, value_name = "BACKGROUND", value_enum, default_value_t = BackgroundArg::Auto)]
    background: BackgroundArg,

    /// Image rendering protocol override
    #[arg(long, value_name = "PROTOCOL", value_enum, default_value_t = ImageProtocolArg::Auto)]
    image_protocol: ImageProtocolArg,
}

/// The values of `--background`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum BackgroundArg {
    Auto,
    Dark,
    Light,
}

impl BackgroundArg {
    fn resolve(self) -> terminal::Background {
        match self {
            BackgroundArg::Auto => terminal::detect_background(),
            BackgroundArg::Dark => terminal::Background::Dark,
            BackgroundArg::Light => terminal::Background::Light,
        }
    }
}

/// The values of `--image-protocol`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ImageProtocolArg {
    Auto,
    Kitty,
    Iterm2,
    Sixel,
    Blocks,
}

impl ImageProtocolArg {
    fn resolve(self) -> terminal::ImageProtocol {
        match self {
            ImageProtocolArg::Auto => terminal::detect_image_protocol(),
            ImageProtocolArg::Kitty => terminal::ImageProtocol::Kitty,
            ImageProtocolArg::Iterm2 => terminal::ImageProtocol::ITerm2,
            ImageProtocolArg::Sixel => terminal::ImageProtocol::Sixel,
            ImageProtocolArg::Blocks => terminal::ImageProtocol::Blocks,
        }
    }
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
    match &cli.command {
        Some(Commands::Completions { shell }) => completions::write(*shell, &mut std::io::stdout()),
        Some(Commands::Render { files }) => run(files, &cli),
        None => run(&cli.files, &cli),
    }
}

/// The rendering configuration the command line asks for.
fn render_config(cli: &Cli) -> render::Config {
    let background = cli.background.resolve();
    render::Config {
        width: resolve_width(cli.width, std::env::var("COLUMNS").ok().as_deref(), terminal::width),
        images: !cli.no_images,
        mermaid: (!cli.no_mermaid).then(|| match &cli.mermaid_binary {
            Some(mmdc) => render::MermaidRenderer::Mmdc(mmdc.clone()),
            None => render::MermaidRenderer::Auto,
        }),
        plantuml: (!cli.no_plantuml).then(|| render::PlantUml {
            binary: cli.plantuml_binary.clone(),
            server: cli.plantuml_server.clone().filter(|s| !s.is_empty()),
        }),
        theme: cli.theme.clone().unwrap_or_else(|| default_theme(background).to_string()),
        background,
        // An explicit --background says not to go by what the terminal reports.
        theme_colors: matches!(cli.background, BackgroundArg::Auto).then(terminal::query_theme_colors).flatten(),
        image_output: render::ImageOutput::Terminal(cli.image_protocol.resolve()),
        diagram_cache: render::DiagramCache::default(),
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

fn run(files: &[PathBuf], cli: &Cli) -> Result<()> {
    let config = render_config(cli);
    let sources = input::collect(files)?;

    if !cli.pager {
        return write_output(&mut std::io::stdout().lock(), &render::render_all(&sources, &config));
    }

    // An explicit --width pins the layout; otherwise the pager follows the
    // terminal as it is resized.
    let width_mode = if cli.width.is_some() { WidthMode::Pinned } else { WidthMode::FollowsTerminal };
    let view = LiveView::new(sources, config.width, width_mode);
    match config.image_output {
        ImageOutput::Terminal(ImageProtocol::Kitty) if config.images => page_with_images(view, &config),
        // The minus pager only handles CSI sequences; iTerm2 OSC sequences would
        // be stripped or printed as garbage. Disable images and diagrams, so
        // alt text and code blocks are shown instead.
        ImageOutput::Terminal(ImageProtocol::ITerm2) if config.images => {
            page_text(view, &render::Config { images: false, mermaid: None, plantuml: None, ..config })
        }
        _ => page_text(view, &config),
    }
}

/// Page in katt's own pager for terminals that speak the Kitty graphics
/// protocol (Kitty or Ghostty). It keeps images across pagination by capturing
/// them in a store and re-placing them with cheap APC sequences on each frame.
fn page_with_images(mut view: LiveView, config: &render::Config) -> Result<()> {
    // Each render gets a fresh store, as image ids restart at 1.
    let render = |sources: &[input::Source], width: u16| {
        let store = Rc::new(RefCell::new(render::KittyImageStore::new()));
        let config = render::Config { width, image_output: ImageOutput::Store(Rc::clone(&store)), ..config.clone() };
        let rendered = render::render_all(sources, &config);
        let doc = render::build_kitty_document(&rendered, &store.borrow());
        doc
    };
    let doc = view.render(render);
    let opts = kitty_pager::PagerOptions {
        term_width: terminal::width(),
        term_height: terminal::height(),
        cell: terminal::cell_size(),
    };
    kitty_pager::page_with_refresh(doc, &opts, &mut |term_cols| view.refresh(term_cols, render))
}

/// Page in the embedded `minus` pager.
fn page_text(mut view: LiveView, config: &render::Config) -> Result<()> {
    let render = |sources: &[input::Source], width: u16| {
        render::render_all(sources, &render::Config { width, ..config.clone() })
    };
    pager::show_live(view.render(render), || view.refresh(terminal::width(), render))
}

/// Write the rendered document to `out`.
///
/// A reader that stops early (`katt README.md | head`) closes the pipe; that is
/// a normal end of output, not an error, so `BrokenPipe` is treated as success
/// instead of panicking like `print!` would.
fn write_output(out: &mut impl Write, rendered: &str) -> Result<()> {
    match out.write_all(rendered.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(anyhow::Error::new(e).context("failed to write output"))
        }
        _ => Ok(()),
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

    /// A writer that fails every write with the given error kind.
    struct FailingWriter(std::io::ErrorKind);

    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(self.0.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(self.0.into())
        }
    }

    #[test]
    fn write_output_writes_the_document() {
        let mut out = Vec::new();
        write_output(&mut out, "# hi\n").unwrap();
        assert_eq!(out, b"# hi\n");
    }

    #[test]
    fn write_output_treats_closed_pipe_as_success() {
        let mut out = FailingWriter(std::io::ErrorKind::BrokenPipe);
        assert!(write_output(&mut out, "text").is_ok());
    }

    #[test]
    fn write_output_reports_other_write_errors() {
        let mut out = FailingWriter(std::io::ErrorKind::StorageFull);
        let err = write_output(&mut out, "text").unwrap_err();
        assert!(err.to_string().contains("failed to write output"));
    }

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
        use terminal::Background;
        assert_eq!(Cli::try_parse_from(["katt"]).unwrap().background, BackgroundArg::Auto);
        let resolved = |value| Cli::try_parse_from(["katt", "--background", value]).map(|cli| cli.background.resolve());
        assert_eq!(resolved("dark").unwrap(), Background::Dark);
        assert_eq!(resolved("light").unwrap(), Background::Light);
        assert!(resolved("auto").is_ok());
        assert!(resolved("grey").is_err());
    }

    #[test]
    fn image_protocol_flag_names_every_protocol() {
        assert_eq!(Cli::try_parse_from(["katt"]).unwrap().image_protocol, ImageProtocolArg::Auto);
        let resolved = |value| Cli::try_parse_from(["katt", "--image-protocol", value]).map(|cli| cli.image_protocol.resolve());
        assert_eq!(resolved("kitty").unwrap(), ImageProtocol::Kitty);
        assert_eq!(resolved("iterm2").unwrap(), ImageProtocol::ITerm2);
        assert_eq!(resolved("sixel").unwrap(), ImageProtocol::Sixel);
        assert_eq!(resolved("blocks").unwrap(), ImageProtocol::Blocks);
        assert!(resolved("png").is_err());
    }

    #[test]
    fn diagram_flags_decide_the_renderers() {
        use render::{MermaidRenderer, PlantUml};
        let config = |args: &[&str]| {
            render_config(&Cli::try_parse_from([&["katt", "--background", "dark", "--image-protocol", "blocks"], args].concat()).unwrap())
        };
        // `MMDC_PATH` may be set where the tests run.
        if std::env::var_os("MMDC_PATH").is_none() {
            assert_eq!(config(&[]).mermaid, Some(MermaidRenderer::Auto));
        }
        let mmdc = config(&["--mermaid-binary", "/opt/mmdc"]);
        assert_eq!(mmdc.mermaid, Some(MermaidRenderer::Mmdc("/opt/mmdc".into())));
        assert_eq!(config(&["--no-mermaid", "--mermaid-binary", "/opt/mmdc"]).mermaid, None);

        // An empty server, as from `PLANTUML_SERVER=`, is none.
        let local = config(&["--plantuml-binary", "puml", "--plantuml-server", ""]);
        assert_eq!(local.plantuml, Some(PlantUml { binary: "puml".into(), server: None }));
        assert_eq!(config(&["--no-plantuml"]).plantuml, None);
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
