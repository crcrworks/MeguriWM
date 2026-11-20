//! `require` relative to the config directory, with globs.

use super::*;

/// A path `require` takes relative to the main config file's directory, as
/// Hyprland's `isExplicitRequirePath`.
fn explicit(name: &str) -> bool {
    ["/", "./", "../", "~/"].iter().any(|p| name.starts_with(p))
}

fn has_glob(name: &str) -> bool {
    name.contains(['*', '?', '['])
}

fn absolute(name: &str, dir: &Path) -> PathBuf {
    if let Some(rest) = name.strip_prefix("~/") {
        let home = std::env::var_os("HOME").unwrap_or_default();
        return PathBuf::from(home).join(rest);
    }
    if name.starts_with('/') {
        return PathBuf::from(name);
    }
    dir.join(name)
}

fn track(lua: &Lua, path: PathBuf) {
    let mut s = st(lua);
    if !s.paths.contains(&path) {
        s.paths.push(path);
    }
}

pub(super) fn install_require(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let package: Table = globals.get("package")?;
    let dir = st(lua).dir.clone();
    let original: String = package.get("path")?;
    let d = dir.display();
    package.set(
        "path",
        if original.is_empty() {
            format!("{d}/?.lua;{d}/?/init.lua")
        } else {
            format!("{d}/?.lua;{d}/?/init.lua;{original}")
        },
    )?;
    let searchers: Table = package.get("searchers")?;
    let lua_searcher: Function = searchers.get(2)?;
    let searcher_dir = dir.clone();
    searchers.set(
        2,
        lua.create_function(move |lua, name: String| -> mlua::Result<MultiValue> {
            if explicit(&name) && !has_glob(&name) {
                let base = absolute(&name, &searcher_dir);
                let mut candidates = vec![base.clone()];
                if !name.ends_with(".lua") {
                    candidates.push(PathBuf::from(format!("{}.lua", base.display())));
                }
                candidates.push(base.join("init.lua"));
                if let Some(file) = candidates.into_iter().find(|c| c.is_file()) {
                    track(lua, file.clone());
                    let text = std::fs::read(&file).map_err(mlua::Error::external)?;
                    let chunk = lua
                        .load(text)
                        .set_name(format!("@{}", file.display()))
                        .into_function()
                        .map_err(|e| {
                            mlua::Error::runtime(format!(
                                "error loading module '{name}' from file '{}':\n\t{}",
                                file.display(),
                                message(&e)
                            ))
                        })?;
                    return Ok(MultiValue::from_vec(vec![
                        Value::Function(chunk),
                        Value::String(lua.create_string(file.display().to_string())?),
                    ]));
                }
            }
            let found: MultiValue = lua_searcher.call(name)?;
            if let (Some(Value::Function(_)), Some(Value::String(p))) =
                (found.front(), found.get(1))
            {
                track(lua, PathBuf::from(p.to_string_lossy()));
            }
            Ok(found)
        })?,
    )?;
    let original: Function = globals.get("require")?;
    globals.set("__require", original.clone())?;
    globals.set(
        "require",
        lua.create_function(move |lua, name: Value| -> mlua::Result<Value> {
            let Some(name) = string_of(&name) else {
                return original.call(name);
            };
            if explicit(&name) && has_glob(&name) {
                return wildcard(lua, &name, &original);
            }
            match original.call::<Value>(name.clone()) {
                Ok(v) => Ok(v),
                Err(e) => {
                    let msg = message(&e);
                    if msg.starts_with(&format!("module '{name}' not found")) {
                        return Err(mlua::Error::runtime(msg));
                    }
                    let package: Table = lua.globals().get("package")?;
                    if !explicit(&name) {
                        let path: String = package.get("path")?;
                        let search: Function = package.get("searchpath")?;
                        if let Ok(Value::String(p)) = search.call::<Value>((name.clone(), path)) {
                            track(lua, PathBuf::from(p.to_string_lossy()));
                        }
                    }
                    error(lua, format!("require(\"{name}\"): {msg}"));
                    let empty = lua.create_table()?;
                    let loaded: Table = package.get("loaded")?;
                    loaded.set(name, &empty)?;
                    Ok(Value::Table(empty))
                }
            }
        })?,
    )?;
    Ok(())
}

/// `require` of a pattern: every regular file it matches, in order, as Hyprland's
/// `requireWildcard`.
fn wildcard(lua: &Lua, name: &str, require: &Function) -> mlua::Result<Value> {
    let package: Table = lua.globals().get("package")?;
    let loaded: Table = package.get("loaded")?;
    if let v @ Value::Table(_) = loaded.get::<Value>(name)? {
        return Ok(v);
    }
    let dir = st(lua).dir.clone();
    let pattern = absolute(name, &dir);
    let files = glob(&pattern.display().to_string()).map_err(|why| {
        mlua::Error::runtime(format!("module '{name}' not found: wildcard {why}"))
    })?;
    // New files in the directory reload the config too.
    let prefix = &name[..name.find(['*', '?', '[']).unwrap_or(name.len())];
    if let Some(slash) = prefix.rfind('/') {
        track(lua, absolute(&prefix[..=slash], &dir));
    }
    let out = lua.create_table()?;
    for (i, file) in files.iter().enumerate() {
        track(lua, file.clone());
        let path = file.display().to_string();
        let value = match require.call::<Value>(path.clone()) {
            Ok(Value::Nil) => Value::Boolean(true),
            Ok(v) => v,
            Err(e) => {
                error(lua, format!("require(\"{path}\"): {}", message(&e)));
                Value::Table(lua.create_table()?)
            }
        };
        out.raw_set(i + 1, value)?;
    }
    loaded.set(name, &out)?;
    Ok(Value::Table(out))
}

/// The regular files matching a `glob(3)` pattern, sorted and without repeats.
fn glob(pattern: &str) -> Result<Vec<PathBuf>, &'static str> {
    let c = CString::new(pattern).map_err(|_| "found no match")?;
    // SAFETY: `g` is zeroed as glob(3) expects and freed once read.
    let paths = unsafe {
        let mut g: libc::glob_t = std::mem::zeroed();
        let rc = libc::glob(c.as_ptr(), 0, None, &mut g);
        let result = match rc {
            0 => Ok((0..g.gl_pathc as usize)
                .map(|i| {
                    let p = CStr::from_ptr(*g.gl_pathv.add(i));
                    PathBuf::from(p.to_string_lossy().into_owned())
                })
                .collect::<Vec<_>>()),
            libc::GLOB_NOMATCH => Err("found no match"),
            libc::GLOB_ABORTED => Err("read error"),
            _ => Err("out of memory"),
        };
        libc::globfree(&mut g);
        result?
    };
    let mut files: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| p.canonicalize().unwrap_or(p))
        .collect();
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err("found no regular file matches");
    }
    Ok(files)
}
