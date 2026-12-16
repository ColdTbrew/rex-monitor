use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn sync_only_updates_an_existing_managed_installation() {
    let dir = tempfile::tempdir().unwrap();
    let rex = dir.path().join("rex");
    let config = dir.path().join("custom config.lua");
    let plugin = dir.path().join("plugins/rex-monitor/init.lua");
    let original = "-- keep this user configuration";
    fs::write(&config, original).unwrap();
    fs::write(&rex, r#"#!/bin/sh
echo '{"actions":[{"name":"rex_monitor_open"},{"name":"rex_monitor_tab"},{"name":"rex_monitor_pick"}],"bindings":[],"diagnostics":[]}'
"#).unwrap();
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_rex-monitor"))
            .args(args)
            .env("REX_CONFIG", &config)
            .env("PATH", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["sync-plugin"]);
    assert!(!plugin.exists());
    run(&["rex", "install"]);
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
