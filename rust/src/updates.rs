//! Noticing and installing updates.
//!
//! The installer records where rM Drive came from (repository, branch and
//! commit) in rmdrive-install.json, next to the program.  rM Drive asks
//! GitHub which commit the newest published binaries were built from, and
//! offers an update if it differs.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::{paths, service};

pub const CHECK_EVERY_SECONDS: u64 = 24 * 60 * 60;
pub const FIRST_CHECK_SECONDS: u64 = 5;

/// Where the installer writes its record: next to the program, or one folder
/// up (bin/../rmdrive-install.json, like a Python environment).
fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        for dir in exe.ancestors().skip(1).take(2) {
            for name in ["rmdrive-install.json", "rmfuse-install.json"] {
                out.push(dir.join(name));
            }
        }
    }
    out
}

/// What the installer recorded, or None if it didn't install this copy.
pub fn install_info() -> Option<Value> {
    let info: Value = candidates()
        .into_iter()
        .find_map(|p| std::fs::read(p).ok().and_then(|d| serde_json::from_slice(&d).ok()))?;
    let ok = info.get("commit").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        && info.get("dir").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    ok.then_some(info)
}

pub fn github_repo(url: &str) -> Option<(String, String)> {
    let i = url.find("github.com")?;
    let rest = url[i + "github.com".len()..].trim_start_matches([':', '/']);
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, name) = rest.split_once('/')?;
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return None;
    }
    Some((owner.into(), name.into()))
}

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).user_agent("rmdrive").build()
}

/// The commit the newest published binaries were built from.
async fn released_commit(client: &reqwest::Client, owner: &str, name: &str) -> anyhow::Result<Option<String>> {
    let resp = client.get(format!("https://github.com/{owner}/{name}/releases/download/latest/version.json")).send().await?;
    if resp.status() != 200 {
        log::debug!("Update check failed with status {}", resp.status());
        return Ok(None);
    }
    Ok(resp.json::<Value>().await?.get("commit").and_then(Value::as_str).map(str::to_string))
}

/// (newest commit, number of new commits), or None if nothing is newer.
pub async fn latest(info: &Value) -> anyhow::Result<Option<(String, Option<u64>)>> {
    let Some((owner, name)) = github_repo(info.get("repo").and_then(Value::as_str).unwrap_or("")) else {
        return Ok(None);
    };
    let installed = info["commit"].as_str().unwrap_or_default();
    let client = client()?;
    let api = |url: String| client.get(url).header("accept", "application/vnd.github+json").send();
    let Some(newest) = released_commit(&client, &owner, &name).await?.filter(|n| n != installed) else {
        return Ok(None);
    };
    let mut count = None;
    let resp = api(format!("https://api.github.com/repos/{owner}/{name}/compare/{installed}...{newest}")).await?;
    if resp.status() == 200 {
        let data: Value = resp.json().await?;
        if data.get("status").and_then(Value::as_str) == Some("behind") || data.get("ahead_by").and_then(Value::as_u64) == Some(0) {
            return Ok(None); // The installed version is newer
        }
        count = data.get("ahead_by").and_then(Value::as_u64);
    }
    Ok(Some((newest, count)))
}

/// Start updating, with the newest installer from GitHub.  Under the
/// service, the update runs as its own unit so it survives the restart.
/// Returns the child process, or None when systemd runs it.
pub fn start_update() -> anyhow::Result<Option<std::process::Child>> {
    let info = install_info().ok_or_else(|| anyhow::anyhow!("rM Drive was not installed with the installer"))?;
    let s = |k: &str, d: &str| info.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
    let (owner, name) = github_repo(&s("repo", "")).ok_or_else(|| anyhow::anyhow!("Unknown repository"))?;
    let branch = s("branch", "master");
    let script = format!(
        "set -o pipefail; curl -fsSL https://raw.githubusercontent.com/{owner}/{name}/{branch}/install.sh | bash -s -- --update --restart"
    );
    let vars = [("RMDRIVE_DIR", s("dir", "")), ("RMDRIVE_BRANCH", branch.clone()), ("RMDRIVE_REPO", s("repo", ""))];
    let command = ["bash".to_string(), "-c".into(), script];
    if service::running_under_systemd() && service::which("systemd-run").is_some() {
        let mut args: Vec<String> = vec!["--user".into(), "--collect".into(), "--quiet".into(), "--unit=rmdrive-update".into()];
        args.extend(vars.iter().map(|(k, v)| format!("--setenv={k}={v}")));
        args.extend(command.iter().cloned());
        let st = Command::new("systemd-run").args(&args).status()?;
        anyhow::ensure!(st.success(), "systemd-run failed");
        return Ok(None);
    }
    use std::os::unix::process::CommandExt;
    let child = Command::new(&command[0])
        .args(&command[1..])
        .envs(vars.iter().map(|(k, v)| (k.to_string(), v.clone())))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    Ok(Some(child))
}

/// True if the installed commit differs from the last run (and remember it).
pub fn updated_since_last_run() -> bool {
    let Some(info) = install_info() else { return false };
    let commit = info["commit"].as_str().unwrap_or_default().to_string();
    let path = paths::cache_home().join("rmdrive/last-version");
    let before = std::fs::read_to_string(&path).ok().map(|s| s.trim().to_string());
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(&path, &commit);
    before.is_some_and(|b| b != commit)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_repo_urls() {
        assert_eq!(github_repo("https://github.com/KlimaRitter/rmdrive.git"), Some(("KlimaRitter".into(), "rmdrive".into())));
        assert_eq!(github_repo("git@github.com:a/b"), Some(("a".into(), "b".into())));
        assert_eq!(github_repo("https://example.com/a/b"), None);
    }
}
