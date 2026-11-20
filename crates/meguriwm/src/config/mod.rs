//! The Lua state lives on its own thread, so nothing waits for it: the key tap decides
//! from the [`keymap::Tap`] alone and hands Lua functions to this thread, and the core
//! gets the settings as a message.

mod anim;
pub mod keymap;
pub mod keys;
mod lua;
#[rustfmt::skip]
mod options;
mod runtime;
mod settings;
mod value;
mod watch;

pub use runtime::{Msg, start};
pub use settings::{Opacity, Overrides, Settings, Shadows};

use crate::run::warn;
use keymap::Keymap;
use lua::{Config, Dry, Notices, Source};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

pub const DEFAULT: &str = include_str!("default.lua");

/// Where the config is: `explicit` (`--config`), else `MEGURIWM_CONFIG`, else
/// `meguriwm/meguriwm.lua` in `$XDG_CONFIG_HOME` or `~/.config`. `Ok(None)` when the
/// usual place has no file: the built-in config is used then. A file named
/// explicitly must exist.
pub fn locate(explicit: Option<PathBuf>) -> Result<(Option<PathBuf>, PathBuf), String> {
    let named = explicit.or_else(|| std::env::var_os("MEGURIWM_CONFIG").map(PathBuf::from));
    if let Some(path) = named {
        if !path.is_file() {
            return Err(format!("no config file at {}", path.display()));
        }
        let path = path.canonicalize().unwrap_or(path);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        return Ok((Some(path), dir));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_default();
    let dir = base.join("meguriwm");
    let path = dir.join("meguriwm.lua");
    Ok((path.is_file().then_some(path), dir))
}

fn read(path: Option<&Path>, dir: &Path) -> Result<Source, String> {
    let text = match path {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        None => DEFAULT.to_owned(),
    };
    Ok(Source {
        path: path.map(Path::to_path_buf),
        dir: dir.to_path_buf(),
        text,
    })
}

fn report(errors: &[String], notices: &Notices, deprecated: &[&str]) {
    for e in errors {
        for (i, line) in e.lines().enumerate() {
            if i == 0 {
                warn(format_args!("config: {line}"));
            } else {
                warn(format_args!("config:   {line}"));
            }
        }
    }
    for (kind, items) in notices {
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        warn(format_args!("config: {kind}: {}", items.join(", ")));
    }
    if !deprecated.is_empty() {
        warn(format_args!(
            "config: deprecated: {}",
            deprecated.join(", ")
        ));
    }
}

/// Loads the config without running anything it asks for. `Ok(false)` if it has
/// errors.
pub fn check(explicit: Option<PathBuf>) -> Result<bool, String> {
    let (path, dir) = locate(explicit)?;
    let source = read(path.as_deref(), &dir)?;
    let config = Config::load(&source, Rc::new(Dry))?;
    let errors = config.errors();
    let (settings, notices) = settings::resolve(&config, Overrides::default());
    report(&errors, &notices, &config.deprecated());
    let keymap: Keymap = config.keymap(1, settings.sup);
    println!(
        "{}: {} error{}, {} binding{}",
        path.as_ref()
            .map_or("built-in config".to_owned(), |p| p.display().to_string()),
        errors.len(),
        if errors.len() == 1 { "" } else { "s" },
        keymap.binds.len(),
        if keymap.binds.len() == 1 { "" } else { "s" },
    );
    Ok(errors.is_empty())
}
