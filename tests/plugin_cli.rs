use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const RESPONSE: &str = r#"{"actions":[{"name":"rex_monitor_open"},{"name":"rex_monitor_tab"},{"name":"rex_monitor_pick"}],"bindings":[],"diagnostics":[]}"#;

#[cfg(unix)]
fn fake_rex(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let rex = dir.join("rex");
    fs::write(&rex, format!("#!/bin/sh\necho '{RESPONSE}'\n")).unwrap();
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(windows)]
fn fake_rex(dir: &Path) {
    // A real executable also exercises lookup when PATH contains spaces.
    let src = dir.join("fake_rex.rs");
    fs::write(
        &src,
        format!(r#"fn main() {{ print!("{{}}", {RESPONSE:?}); }}"#),
    )
    .unwrap();
    let status = Command::new("rustc")
        .arg(src)
        .arg("-o")
        .arg(dir.join("rex.exe"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn sync_only_updates_an_existing_managed_installation() {
    let dir = tempfile::Builder::new()
        .prefix("rex plugin ")
        .tempdir()
        .unwrap();
    fake_rex(dir.path());
    let config = if cfg!(windows) {
        dir.path().join("rex/init.lua")
    } else {
        dir.path().join("custom config.lua")
    };
    let plugin = config
        .parent()
        .unwrap()
        .join("plugins/rex-monitor/init.lua");
    let original = "-- keep this user configuration\r\n";
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, original).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rex-monitor"));
        if cfg!(windows) {
            cmd.env_remove("REX_CONFIG").env("APPDATA", dir.path());
        } else {
            cmd.env("REX_CONFIG", &config);
        }
        let output = cmd.args(args).env("PATH", dir.path()).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["sync-plugin"]);
    assert!(!plugin.exists());
    run(&["rex", "install"]);
    let installed = fs::read_to_string(&config).unwrap();
    assert!(installed.contains("\r\n-- >>> rex-monitor >>>\r\n"));
    if cfg!(windows) {
        assert!(installed.contains("rex.exe"));
        assert!(installed.contains("rex-monitor.exe"));
    }
    let current = fs::read_to_string(&plugin).unwrap();
    assert!(current.ends_with(include_str!("../lua/resource_monitor.lua")));
    let old = "-- previous embedded module\n";
    fs::write(
        &plugin,
        format!("-- rex-monitor 0.0.1 {:x}\n{old}", Sha256::digest(old)),
    )
    .unwrap();
    run(&["sync-plugin"]);
    assert_eq!(fs::read_to_string(&plugin).unwrap(), current);
    run(&["rex", "status"]);
    run(&["rex", "uninstall"]);
    run(&["sync-plugin"]);
    assert!(!plugin.exists());
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
}
