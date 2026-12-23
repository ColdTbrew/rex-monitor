use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Command,
};

const START: &str = "-- >>> rex-monitor >>>";
const END: &str = "-- <<< rex-monitor <<<";
const LUA: &str = include_str!("../lua/resource_monitor.lua");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const ACTIONS: [&str; 3] = ["rex_monitor_open", "rex_monitor_tab", "rex_monitor_pick"];

#[derive(Debug, Clone, clap::Subcommand)]
pub enum Action {
    /// Register dashboard actions and shortcuts in Rex
    Install,
    /// Check local integration and the running Rex keymap
    Status,
    /// Remove only files and configuration managed by rex-monitor
    Uninstall,
}

fn config_path() -> Result<PathBuf> {
    let from_env = |key| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let path = if let Some(path) = from_env("REX_CONFIG") {
        path
    } else {
        let root = if cfg!(windows) {
            from_env("APPDATA").or_else(dirs::config_dir)
        } else {
            from_env("XDG_CONFIG_HOME").or_else(|| dirs::home_dir().map(|h| h.join(".config")))
        };
        root.context("cannot locate Rex config directory")?
            .join("rex/init.lua")
    };
    Ok(std::path::absolute(path)?)
}

fn read(path: &Path) -> Result<Option<String>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(m) => {
            ensure!(m.is_file(), "expected regular file: {}", path.display());
            Ok(Some(fs::read_to_string(path)?))
        }
    }
}

fn replace(path: &Path, text: Option<&str>) -> Result<()> {
    if let Some(text) = text {
        let dir = path.parent().context("invalid file path")?;
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        if let Ok(meta) = path.metadata() {
            tmp.as_file().set_permissions(meta.permissions())?;
        }
        tmp.write_all(text.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
    } else if path.try_exists()? {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn rex(args: &[&str]) -> Result<Value> {
    let output = Command::new("rex")
        .args(args)
        .arg("--json")
        .output()
        .context("cannot run rex; check PATH")?;
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    ensure!(
        output.status.success(),
        "rex {} failed: {} {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim(),
        value["diagnostics"]
    );
    ensure!(
        value.is_object(),
        "invalid response from rex {}",
        args.join(" ")
    );
    Ok(value)
}

fn check_keys(map: &Value) -> Result<()> {
    for binding in map["bindings"].as_array().into_iter().flatten() {
        let Some(keys) = binding["keys"].as_array() else {
            continue;
        };
        let seq = keys
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(">")
            .to_ascii_lowercase();
        let owner = binding["action"].as_str().unwrap_or_default();
        for (key, action) in [("ctrl+b>m", ACTIONS[0]), ("ctrl+b>shift+m", ACTIONS[2])] {
            if (seq == key && owner != action)
                || seq == "ctrl+b"
                || seq.starts_with(&format!("{key}>"))
            {
                bail!(
                    "Rex shortcut conflict: {seq} ({owner} at {})",
                    binding["source"]
                );
            }
        }
    }
    Ok(())
}

fn check_actions(map: &Value) -> Result<()> {
    for name in ACTIONS {
        ensure!(
            map["actions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|a| a["name"] == name),
            "missing Rex action {name}; check that Rex uses the same config"
        );
    }
    Ok(())
}

fn quote(path: &Path) -> Result<String> {
    let path = path.to_str().context("Rex paths must be UTF-8")?;
    ensure!(
        !path.chars().any(char::is_control),
        "invalid control character in Rex path"
    );
    Ok(serde_json::to_string(path)?)
}

fn split_config(text: &str) -> Result<(String, Option<&str>)> {
    if !text.contains(START) && !text.contains(END) {
        return Ok((text.into(), None));
    }
    ensure!(
        text.matches(START).count() == 1 && text.matches(END).count() == 1,
        "ambiguous rex-monitor markers"
    );
    let (before, rest) = text.split_once(START).unwrap();
    let (body, after) = rest
        .split_once(END)
        .context("reversed rex-monitor markers")?;
    // The leading and trailing newlines belong to the installer.
    let eol = if body.starts_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let before = before
        .strip_suffix(eol)
        .context("modified rex-monitor start")?;
    let after = after
        .strip_prefix(eol)
        .context("modified rex-monitor end")?;
    ensure!(
        body.lines()
            .nth(1)
            .is_some_and(|s| s.starts_with("-- Managed by rex-monitor"))
            && body.starts_with(eol)
            && body.lines().count() == 3,
        "modified rex-monitor config block"
    );
    Ok((format!("{before}{after}"), Some(body)))
}

fn script() -> String {
    format!("-- rex-monitor {VERSION} {:x}\n{LUA}", Sha256::digest(LUA))
}

fn owned(script: &str) -> bool {
    let Some((header, body)) = script.split_once('\n') else {
        return false;
    };
    header.starts_with("-- rex-monitor ")
        && header.ends_with(&format!(" {:x}", Sha256::digest(body)))
}

fn manage(
    config: &Path,
    exe: &Path,
    action: Action,
    sync: bool,
    call: impl Fn(&[&str]) -> Result<Value>,
) -> Result<()> {
    let dir = config.parent().context("invalid config path")?;
    let plugin = dir.join("plugins/rex-monitor/init.lua");
    let old = read(config)?;
    let (base, block) = split_config(old.as_deref().unwrap_or_default())?;
    if block.is_none() && (sync || !matches!(action, Action::Install)) {
        if !sync {
            println!("Rex integration not installed ({})", config.display());
        }
        return Ok(());
    }
    let prefix = format!(
        "dofile({}).setup({{ bin = {},",
        quote(&plugin)?,
        quote(exe)?
    );
    let same_bin = block
        .and_then(|b| b.lines().last())
        .is_some_and(|s| s.starts_with(&prefix));
    if sync && !same_bin {
        return Ok(());
    }
    let old_plugin = read(&plugin)?;
    let lua = script();
    if sync && old_plugin.as_ref() == Some(&lua) {
        return Ok(());
    }
    let remove = matches!(action, Action::Uninstall);
    if matches!(action, Action::Status) {
        println!("Config: {}\nPlugin: {}", config.display(), plugin.display());
        ensure!(
            old_plugin.as_ref() == Some(&lua),
            "missing or outdated plugin; run rex-monitor rex install"
        );
        ensure!(same_bin, "plugin points to another binary");
        check_actions(&call(&["config", "check"])?)?;
        let map = call(&["keymap"])?;
        check_actions(&map)?;
        check_keys(&map)?;
        println!("Rex integration v{VERSION} active (3 actions)");
        return Ok(());
    }
    ensure!(
        old_plugin.as_deref().is_none_or(owned),
        "refusing to overwrite modified file {}",
        plugin.display()
    );
    let created =
        old.is_none() || block.is_some_and(|b| b.contains("-- Managed by rex-monitor (new file)"));
    let new = if remove {
        (!created || !base.is_empty()).then_some(base)
    } else {
        check_keys(&call(&["keymap"])?)?;
        let rex_path = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(if cfg!(windows) { "rex.exe" } else { "rex" }))
            .find(|path| path.is_file());
        let rex_bin = match rex_path {
            Some(path) => quote(&std::path::absolute(path)?)?,
            None => "\"rex\"".into(),
        };
        let line = format!("{prefix} rex = {rex_bin} }})");
        let marker = if created { " (new file)" } else { "" };
        let eol = if base.contains("\r\n") || (cfg!(windows) && !base.contains('\n')) {
            "\r\n"
        } else {
            "\n"
        };
        Some(format!(
            "{base}{eol}{START}{eol}-- Managed by rex-monitor{marker}{eol}{line}{eol}{END}{eol}"
        ))
    };
    let apply = || -> Result<()> {
        if !remove {
            replace(&plugin, Some(&lua))?;
        }
        ensure!(old == read(config)?, "config changed during installation");
        replace(config, new.as_deref())?;
        let check = call(&["config", "check"])?;
        if !remove {
            check_actions(&check)?;
        }
        call(&["config", "reload"])?;
        if remove {
            replace(&plugin, None)?;
            let _ = fs::remove_dir(plugin.parent().unwrap());
        } else {
            let map = call(&["keymap"])?;
            check_keys(&map)?;
            check_actions(&map)?;
        }
        Ok(())
    };
    if let Err(e) = apply() {
        if read(config)? == new {
            replace(config, old.as_deref())?;
        }
        if read(&plugin)?.as_ref() == Some(&lua) {
            replace(&plugin, old_plugin.as_deref())?;
        }
        let _ = call(&["config", "reload"]);
        return Err(e.context("Rex integration change rolled back"));
    }
    if !sync {
        println!(
            "Rex integration {} ({})",
            if remove { "removed" } else { "installed" },
            config.display()
        );
    }
    Ok(())
}

pub fn run(action: Action) -> Result<()> {
    manage(&config_path()?, &env::current_exe()?, action, false, rex)
}

pub fn sync_if_installed() -> Result<()> {
    manage(
        &config_path()?,
        &env::current_exe()?,
        Action::Install,
        true,
        rex,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(_: &[&str]) -> Result<Value> {
        Ok(json!({"actions": ACTIONS.map(|name| json!({"name":name})), "bindings":[]}))
    }

    #[test]
    fn install_twice_then_remove_preserves_user_bytes() {
        for original in [None, Some(""), Some("-- hello"), Some("-- hello\r\n")] {
            let d = tempfile::tempdir().unwrap();
            let cfg = d.path().join("init.lua");
            let exe = Path::new("/tmp/rex monitor");
            replace(&cfg, original).unwrap();
            for action in [Action::Install, Action::Install, Action::Status] {
                manage(&cfg, exe, action, false, ok).unwrap();
            }
            assert_eq!(read(&cfg).unwrap().unwrap().matches(START).count(), 1);
            manage(&cfg, exe, Action::Uninstall, false, ok).unwrap();
            assert_eq!(read(&cfg).unwrap().as_deref(), original);
            assert!(!d.path().join("plugins/rex-monitor/init.lua").exists());
        }
    }

    #[test]
    fn rollback_on_check_or_reload_error() {
        for stage in ["check", "reload"] {
            let d = tempfile::tempdir().unwrap();
            let cfg = d.path().join("init.lua");
            fs::write(&cfg, "-- existing").unwrap();
            let result = manage(
                &cfg,
                Path::new("/bin/rm-test"),
                Action::Install,
                false,
                |args| {
                    ensure!(args != ["config", stage], "simulated {stage} failure");
                    ok(args)
                },
            );
            assert!(result.is_err());
            assert_eq!(fs::read_to_string(&cfg).unwrap(), "-- existing");
            assert!(!d.path().join("plugins/rex-monitor/init.lua").exists());
        }
    }

    #[test]
    fn conflicts_and_unmanaged_files_are_preserved() {
        assert!(
            check_keys(&json!({"bindings":[{"keys":["ctrl+b","shift+m"], "action":"other"}]}))
                .is_err()
        );
        assert!(split_config(&format!("a\n{START}\n")).is_err());
        let d = tempfile::tempdir().unwrap();
        let cfg = d.path().join("init.lua");
        let script = d.path().join("plugins/rex-monitor/init.lua");
        replace(&script, Some("-- unrelated")).unwrap();
        assert!(manage(&cfg, Path::new("/bin/test"), Action::Install, false, ok).is_err());
        assert_eq!(fs::read_to_string(&script).unwrap(), "-- unrelated");
        assert!(!cfg.exists());
    }
}
