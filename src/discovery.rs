use anyhow::{Context, Result};
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
struct List {
    #[serde(default)]
    hosts: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    host: Record,
}

#[derive(Deserialize)]
struct Record {
    label: String,
}

pub fn parse_hosts(json: &str) -> Result<Vec<String>> {
    let list: List = serde_json::from_str(json).context("parsing `rex hosts list --json`")?;
    let mut out: Vec<String> = Vec::new();
    for e in list.hosts {
        let label = e.host.label.trim().to_string();
        if !label.is_empty() && !out.contains(&label) {
            out.push(label);
        }
    }
    Ok(out)
}

pub async fn discover() -> Result<Vec<String>> {
    let run = tokio::process::Command::new("rex")
        .args(["hosts", "list", "--json"])
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .context("`rex hosts list --json` timed out")?
        .context("running `rex hosts list --json` (is rex on PATH?)")?;
    anyhow::ensure!(
        out.status.success(),
        "`rex hosts list --json` failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    parse_hosts(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_labels_in_order() {
        let j = r#"{"home":"mac","hosts":[
            {"host":{"id":"h1","label":"s15","endpoints":["s15-rex.example.ts.net"],"added_from":"cli","updated_at":"2026-12-10"},"from":"config","held":false},
            {"host":{"id":"h2","label":"s2","endpoints":[]},"from":"config","held":true},
            {"host":{"id":"h3","label":"s6","endpoints":[]},"from":"config"},
            {"host":{"id":"h4","label":"s2","endpoints":[]},"from":"runtime"}
        ]}"#;
        assert_eq!(parse_hosts(j).unwrap(), vec!["s15", "s2", "s6"]);
    }

    #[test]
    fn empty_list() {
        assert!(
            parse_hosts(r#"{"home":"mac","hosts":[]}"#)
                .unwrap()
                .is_empty()
        );
        assert!(parse_hosts(r#"{"home":"mac"}"#).unwrap().is_empty());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_hosts("not json").is_err());
    }
}
