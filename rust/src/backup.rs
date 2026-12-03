//! Backing up the reMarkable Cloud to a local folder.
//!
//! Every document is saved as a .zip of its files (the same as the
//! "reMarkable files" mode), in the same folders as in the cloud.  A list of
//! what was saved (.rmdrive-backup.json) records each document's hash, so
//! only changed documents are downloaded again.  Documents deleted in the
//! cloud are kept in the backup.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use futures::stream::{self, StreamExt};
use serde_json::{json, Map, Value};

use crate::cloud::tree::{Item, Kind, Tree, ROOT_ID};
use crate::{config, paths};

pub const MANIFEST: &str = ".rmdrive-backup.json";
const OLD_MANIFEST: &str = ".rmfuse-backup.json";
const DOWNLOADS_AT_ONCE: usize = 4;

pub fn default_folder() -> PathBuf {
    let folder = config::load().backup_folder;
    paths::expand_user(if folder.is_empty() { "~/reMarkable-backup" } else { &folder })
}

/// Time of the last backup to `dest`, as a Unix timestamp.
pub fn last_backup(dest: Option<&Path>) -> Option<f64> {
    let dest = dest.map(Path::to_path_buf).unwrap_or_else(default_folder);
    [MANIFEST, OLD_MANIFEST].iter().find_map(|n| {
        let m = std::fs::metadata(dest.join(n)).ok()?.modified().ok()?;
        Some(m.duration_since(UNIX_EPOCH).ok()?.as_secs_f64())
    })
}

pub fn safe_name(name: &str) -> String {
    let mut name = if name.is_empty() { "Untitled".to_string() } else { name.replace('/', "\u{2215}").replace('\0', "") };
    if name == "." || name == ".." {
        name = name.replace('.', "\u{ff0e}");
    }
    name.chars().take(200).collect()
}

/// Every document outside the trash with its path, duplicate names
/// numbered like in the rM Drive folder.
pub fn plan(tree: &Tree) -> Vec<(Arc<Item>, PathBuf)> {
    fn walk(tree: &Tree, id: &str, prefix: PathBuf, found: &mut Vec<(Arc<Item>, PathBuf)>) {
        let mut used = HashSet::new();
        let mut unique = |name: String, ext: &str| {
            let mut candidate = format!("{name}{ext}");
            let mut n = 2;
            while used.contains(&candidate.to_lowercase()) {
                candidate = format!("{name} ({n}){ext}");
                n += 1;
            }
            used.insert(candidate.to_lowercase());
            candidate
        };
        let mut children = tree.children(id);
        children.sort_by_key(|c| (python_lower(&c.name()), c.id.clone()));
        for child in children {
            match child.kind {
                Kind::Folder => {
                    let sub = prefix.join(unique(safe_name(&child.name()), ""));
                    walk(tree, &child.id, sub, found);
                }
                Kind::Document => {
                    let path = prefix.join(unique(safe_name(&child.name()), ".zip"));
                    found.push((child, path));
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(tree, ROOT_ID, PathBuf::new(), &mut found);
    found
}

fn python_lower(s: &str) -> String {
    s.to_lowercase()
}

fn read_manifest(dest: &Path) -> Map<String, Value> {
    let old = dest.join(OLD_MANIFEST);
    if old.exists() && !dest.join(MANIFEST).exists() {
        let _ = std::fs::rename(&old, dest.join(MANIFEST));
    }
    std::fs::read(dest.join(MANIFEST))
        .ok()
        .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_manifest(dest: &Path, manifest: &Map<String, Value>) -> std::io::Result<()> {
    use serde::Serialize;
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
    manifest.serialize(&mut ser).map_err(std::io::Error::other)?;
    let tmp = dest.join(format!("{MANIFEST}.tmp"));
    std::fs::write(&tmp, out)?;
    std::fs::rename(tmp, dest.join(MANIFEST))
}

#[derive(Default, Debug)]
pub struct BackupResult {
    pub saved: usize,
    pub moved: usize,
    pub unchanged: usize,
    pub failed: Vec<(String, String)>,
    pub root_hash: Option<String>,
}

impl BackupResult {
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("{} saved", self.saved), format!("{} unchanged", self.unchanged)];
        if self.moved > 0 {
            parts.insert(1, format!("{} moved", self.moved));
        }
        if !self.failed.is_empty() {
            parts.push(format!("{} failed", self.failed.len()));
        }
        parts.join(", ")
    }
}

enum Outcome {
    Saved,
    Moved,
    Unchanged,
}

async fn save(tree: &Tree, dest: &Path, doc: &Item, rel: &Path, old: Option<&Value>) -> anyhow::Result<Outcome> {
    let path = dest.join(rel);
    let old_path = old.and_then(|o| o.get("path")).and_then(Value::as_str).map(|p| dest.join(p));
    let old_hash = old.and_then(|o| o.get("hash")).and_then(Value::as_str);
    if let Some(old_path) = old_path.as_ref().filter(|p| p.exists()) {
        if old_hash.is_some() && old_hash == doc.hash.as_deref() {
            if *old_path != path {
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::rename(old_path, &path)?;
                return Ok(Outcome::Moved);
            }
            return Ok(Outcome::Unchanged);
        }
    }
    let data = tree.raw(doc).await?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_file_name(format!("{}.part", path.file_name().unwrap().to_string_lossy()));
    let p = tmp.clone();
    tokio::task::spawn_blocking(move || std::fs::write(p, data)).await??;
    std::fs::rename(&tmp, &path)?;
    let stamp = UNIX_EPOCH + Duration::from_secs_f64(doc.mtime().max(0.0));
    let f = std::fs::File::options().write(true).open(&path)?;
    f.set_times(std::fs::FileTimes::new().set_accessed(stamp).set_modified(stamp))?;
    if let Some(old_path) = old_path.filter(|p| *p != path && p.exists()) {
        let _ = std::fs::remove_file(old_path);
    }
    Ok(Outcome::Saved)
}

/// Back up every document to `dest`.  `progress(done, total)` is called as
/// it goes.
pub async fn backup(tree: &Tree, dest: Option<PathBuf>, progress: impl Fn(usize, usize)) -> anyhow::Result<BackupResult> {
    let dest = dest.unwrap_or_else(default_folder);
    std::fs::create_dir_all(&dest)?;
    tree.invalidate();
    tree.get_by_id(ROOT_ID).await?; // Fresh file list
    let todo = plan(tree);
    let mut manifest = read_manifest(&dest);
    let mut result = BackupResult { root_hash: tree.root_hash(), ..Default::default() };
    let total = todo.len();
    progress(0, total);
    let jobs: Vec<_> = todo
        .into_iter()
        .map(|(doc, rel)| {
            let old = manifest.get(&doc.id).cloned();
            let dest = dest.clone();
            async move {
                let outcome = save(tree, &dest, &doc, &rel, old.as_ref()).await;
                (doc, rel, outcome)
            }
        })
        .collect();
    let mut results = stream::iter(jobs).buffer_unordered(DOWNLOADS_AT_ONCE);
    let mut done = 0;
    while let Some((doc, rel, outcome)) = results.next().await {
        let rel_s = rel.to_string_lossy().into_owned();
        match outcome {
            Ok(o) => {
                match o {
                    Outcome::Saved => result.saved += 1,
                    Outcome::Moved => result.moved += 1,
                    Outcome::Unchanged => result.unchanged += 1,
                }
                manifest.insert(doc.id.clone(), json!({"hash": doc.hash, "path": rel_s, "name": doc.name()}));
            }
            Err(e) => {
                log::warn!("Could not back up {rel_s}: {e}");
                result.failed.push((rel_s, e.to_string()));
            }
        }
        done += 1;
        progress(done, total);
    }
    write_manifest(&dest, &manifest)?;
    Ok(result)
}

/// `rmdrive --backup [folder]`
pub async fn run_cli(tree: &Tree, folder: Option<String>) -> i32 {
    let dest = folder.filter(|f| !f.is_empty()).map(|f| paths::expand_user(&f)).unwrap_or_else(default_folder);
    println!("Backing up the reMarkable Cloud to {}", dest.display());
    let progress = |done, total| {
        use std::io::Write;
        print!("\r  {done} of {total} documents");
        let _ = std::io::stdout().flush();
    };
    match backup(tree, Some(dest), progress).await {
        Ok(result) => {
            println!("\nDone: {}.", result.summary());
            for (path, error) in &result.failed {
                eprintln!("  Could not save {path}: {error}");
            }
            i32::from(!result.failed.is_empty())
        }
        Err(e) => {
            eprintln!("\nBackup failed: {e}");
            1
        }
    }
}
