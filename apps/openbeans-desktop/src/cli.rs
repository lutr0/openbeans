use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, ensure};
use clap::{Parser, ValueEnum};

use crate::{
    benchmark,
    dataset::{Dataset, demo_path},
    native_app,
    scenes::SCENES,
    state::Beans,
};

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum Theme {
    #[default]
    Dark,
    Light,
}

impl Theme {
    fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    about = "Open a Beancount ledger in the native OpenBeans desktop",
    version
)]
struct Cli {
    /// A main .beancount or .bean file; includes are loaded automatically.
    #[arg(value_name = "LEDGER", conflicts_with_all = ["file", "demo"])]
    ledger: Option<PathBuf>,
    /// Open a specific ledger instead of the demo.
    #[arg(long, value_name = "LEDGER", conflicts_with = "demo")]
    file: Option<PathBuf>,
    /// Open the bundled fictional US household ledger (default).
    #[arg(long)]
    demo: bool,
    /// Benchmark the loaded books and exit without opening a window.
    #[arg(long)]
    bench: bool,
    /// Named workspace or inspector/palette preset for native or headless use.
    #[arg(long, value_name = "NAME")]
    scene: Option<String>,
    /// Dark Espresso or light Archival Paper.
    #[arg(long, value_enum, default_value_t)]
    theme: Theme,
    /// Window or capture size, e.g. 1440x900.
    #[arg(long, value_name = "WIDTHxHEIGHT")]
    size: Option<String>,
    /// Headless render scale.
    #[arg(long)]
    scale: Option<String>,
    /// Render a headless GPU PNG and exit.
    #[arg(long, value_name = "PNG")]
    snap: Option<PathBuf>,
    /// Write the headless element tree and exit.
    #[arg(long, value_name = "JSON")]
    tree: Option<PathBuf>,
    /// Run a Rune input script before a headless capture.
    #[arg(long, value_name = "JSON")]
    script: Option<PathBuf>,
    /// Capture at the given number of seconds or script mark.
    #[arg(long)]
    at: Option<String>,
    /// Settle queued layout work before capture.
    #[arg(long)]
    settle: bool,
    /// Run headless with a realtime clock, including the file watcher.
    #[arg(long)]
    realtime: bool,
}

impl Cli {
    fn rune_args(&self) -> Result<Vec<String>> {
        if let Some(scene) = &self.scene {
            ensure!(
                SCENES.iter().any(|(name, _)| name == scene),
                "Unknown scene {scene:?}; use {}",
                SCENES
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let mut args = vec!["--theme".to_owned(), self.theme.name().to_owned()];
        for (flag, value) in [
            ("--size", &self.size),
            ("--scene", &self.scene),
            ("--scale", &self.scale),
            ("--at", &self.at),
        ] {
            if let Some(value) = value {
                args.extend([flag.to_owned(), value.clone()]);
            }
        }
        for (flag, path) in [
            ("--snap", &self.snap),
            ("--tree", &self.tree),
            ("--script", &self.script),
        ] {
            if let Some(path) = path {
                let value = path
                    .to_str()
                    .ok_or_else(|| anyhow!("{flag} requires a UTF-8 path"))?;
                args.extend([flag.to_owned(), value.to_owned()]);
            }
        }
        if self.settle {
            args.push("--settle".into());
        }
        if self.realtime {
            args.push("--realtime".into());
        }
        Ok(args)
    }

    fn ledger_path(&self) -> Result<std::borrow::Cow<'_, Path>> {
        match self.file.as_deref().or(self.ledger.as_deref()) {
            Some(path) => Ok(path.into()),
            None => Ok(demo_path()?.into()),
        }
    }
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    let args = cli.rune_args()?;
    let mut data = Dataset::load(&cli.ledger_path()?)?;
    if cli.bench {
        return benchmark::print(&mut data);
    }
    let headless = cli.snap.is_some() || cli.tree.is_some() || cli.script.is_some();
    let app = native_app(
        Beans::new(
            data,
            matches!(cli.theme, Theme::Dark),
            !headless || cli.realtime,
        ),
        args,
    );
    #[cfg(target_os = "macos")]
    let app = app.gpu_backend(rune::GpuBackend::Metal);
    app.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_flags_do_not_consume_rune_scene_or_snapshot_options() {
        let parsed = Cli::try_parse_from([
            "openbeans",
            "--snap=out.png",
            "--file",
            "a b.bean",
            "--scene",
            "journal-all",
            "--theme",
            "light",
            "--size",
            "1024x768",
            "--scale",
            "2",
            "--tree",
            "tree.json",
            "--settle",
        ])
        .unwrap();
        assert_eq!(parsed.ledger_path().unwrap(), Path::new("a b.bean"));
        assert_eq!(
            parsed.rune_args().unwrap(),
            [
                "--theme",
                "light",
                "--size",
                "1024x768",
                "--scene",
                "journal-all",
                "--scale",
                "2",
                "--snap",
                "out.png",
                "--tree",
                "tree.json",
                "--settle"
            ]
        );
        assert!(Cli::try_parse_from(["openbeans", "some.bean", "--file", "other.bean"]).is_err());
        assert!(Cli::try_parse_from(["openbeans", "--file", "other.bean", "--demo"]).is_err());
    }
}
