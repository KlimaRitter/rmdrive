//! Reporting a document that doesn't open or looks wrong, as a GitHub
//! issue.  rM Drive remembers the last problems and its own recent log
//! lines; a report describes the document's structure (file types, sizes,
//! format versions, templates) and tries to draw it again, but leaves out
//! its contents.  The name is only included when the user says so, and
//! the document's files only go along if the user attaches them to the
//! issue themselves.

// The link and the name are used by the app window only
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cloud::tree::{Item, Tree};
use crate::status::ago;
use crate::{app, config, paths, render, updates};

/// Where reports go
pub const ISSUE_URL: &str = "https://github.com/KlimaRitter/rmdrive/issues/new";
/// Browsers and GitHub refuse longer links
const MAX_URL: usize = 7500;
const MAX_RECENT: usize = 15;
const MAX_LOG_LINES: usize = 400;
/// Shown in a report instead of the document's name
pub const HIDDEN_NAME: &str = "<document>";
/// Prefix of a notification action that reports a document
pub const ACTION_PREFIX: &str = "rmdrive-report:";
const RENDER_TIMEOUT: Duration = Duration::from_secs(120);

// Recently opened documents --------------------------------------------------

/// A document opened lately, and what went wrong the last time, if anything
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Recent {
    pub id: String,
    pub name: String,
    pub error: Option<String>,
    pub when: f64,
}

/// The same as `Recent`, for documents that didn't open
#[derive(Clone, Debug)]
pub struct Problem {
    pub id: String,
    pub name: String,
    pub error: String,
    pub when: f64,
}

fn recent_file() -> PathBuf {
    paths::cache_home().join("rmdrive").join("recent.json")
}

fn recent_list() -> &'static Mutex<Option<VecDeque<Recent>>> {
    static R: OnceLock<Mutex<Option<VecDeque<Recent>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

/// Change the list (read from disk the first time), then save it.
fn with_recent<T>(f: impl FnOnce(&mut VecDeque<Recent>) -> T) -> T {
    let mut guard = recent_list().lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| {
        std::fs::read(recent_file()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    });
    let before = serde_json::to_vec(&*list).unwrap_or_default();
    let result = f(list);
    list.truncate(MAX_RECENT);
    let after = serde_json::to_vec(&*list).unwrap_or_default();
    if before != after && !cfg!(test) {
        let path = recent_file();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, after);
    }
    result
}

/// Move a document to the top of the list, keeping what is known about it.
fn touch(list: &mut VecDeque<Recent>, id: &str, name: &str) -> Recent {
    let pos = list.iter().position(|r| r.id == id);
    let mut entry = pos
        .and_then(|p| list.remove(p))
        .unwrap_or(Recent { id: id.into(), name: name.into(), error: None, when: 0.0 });
    entry.name = name.into();
    entry.when = crate::cloud::api::now_ts();
    entry
}

/// Someone opened a document.
pub fn opened(id: &str, name: &str) {
    with_recent(|list| {
        let entry = touch(list, id, name);
        list.push_front(entry);
    });
}

/// A document is being downloaded or drawn afresh: forget an earlier error.
pub fn trying(id: &str) {
    with_recent(|list| {
        if let Some(r) = list.iter_mut().find(|r| r.id == id) {
            r.error = None;
        }
    });
}

/// Remember that a document could not be opened or drawn.
pub fn problem(id: &str, name: &str, error: &str) {
    with_recent(|list| {
        let mut entry = touch(list, id, name);
        entry.error = Some(error.into());
        list.push_front(entry);
    });
}

pub fn recent() -> Vec<Recent> {
    with_recent(|list| list.iter().cloned().collect())
}

pub fn problems() -> Vec<Problem> {
    recent()
        .into_iter()
        .filter_map(|r| r.error.map(|error| Problem { id: r.id, name: r.name, error, when: r.when }))
        .collect()
}

/// A word or two for what went wrong, for a small label.
pub fn short_error(error: &str) -> &'static str {
    if error.contains("handwriting could not be drawn") {
        "No handwriting"
    } else if error.starts_with("Could not download") || error.contains("Cloud") {
        "Download failed"
    } else {
        "Didn't open"
    }
}

fn entry_json(id: &str, name: &str, error: Option<&str>, when: f64) -> Value {
    json!({
        "id": id,
        "name": name,
        "error": error.unwrap_or(""),
        "label": error.map(short_error).unwrap_or(""),
        "when": ago(when),
    })
}

/// Recently opened documents, newest first, as JSON for the app window;
/// "error" is empty for those that opened fine.
pub fn recent_json() -> Value {
    Value::Array(recent().iter().map(|r| entry_json(&r.id, &r.name, r.error.as_deref(), r.when)).collect())
}

/// Documents whose last open failed, newest first, as JSON.
pub fn problems_json() -> Value {
    Value::Array(problems().iter().map(|p| entry_json(&p.id, &p.name, Some(&p.error), p.when)).collect())
}

// Recent log lines -------------------------------------------------------------

fn log_lines() -> &'static Mutex<VecDeque<String>> {
    static L: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Logs as asked (env_logger), and also keeps rM Drive's own recent
/// messages, from "info" up, for reports.
struct Logger {
    inner: env_logger::Logger,
    started: Instant,
}

fn keep(metadata: &log::Metadata) -> bool {
    metadata.level() <= log::Level::Info && metadata.target().starts_with("rmdrive")
}

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        keep(metadata) || self.inner.enabled(metadata)
    }

    fn log(&self, record: &log::Record) {
        if keep(record.metadata()) {
            let line = format!("[{:>7.1}s {}] {}", self.started.elapsed().as_secs_f64(), record.level(), record.args());
            let mut lines = log_lines().lock().unwrap_or_else(|e| e.into_inner());
            if lines.len() >= MAX_LOG_LINES {
                lines.pop_front();
            }
            lines.push_back(line);
        }
        if self.inner.matches(record) {
            self.inner.log(record);
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Start logging with the given default filter (RUST_LOG wins).
pub fn init_logging(default_filter: &str) {
    let inner = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter)).build();
    let level = inner.filter().max(log::LevelFilter::Info);
    if log::set_boxed_logger(Box::new(Logger { inner, started: Instant::now() })).is_ok() {
        log::set_max_level(level);
    }
}

// Building a report --------------------------------------------------------------

/// Settings and files that say what a document is made of, without what it
/// says.
const CONTENT_KEYS: &[&str] = &[
    "fileType",
    "formatVersion",
    "pageCount",
    "originalPageCount",
    "orientation",
    "sizeInBytes",
    "coverPageNumber",
    "dummyDocument",
    "zoomMode",
    "textScale",
    "lineHeight",
    "margins",
    "textAlignment",
    "fontName",
];

fn os_name() -> String {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_else(|| "Linux".into())
}

fn env(name: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "–".into())
}

/// The format of a page file, from its first line.
fn page_format(data: &[u8]) -> String {
    let head = &data[..data.len().min(64)];
    let text = String::from_utf8_lossy(head);
    match text.find("version=") {
        Some(i) => format!("v{}", text[i + 8..].chars().take_while(char::is_ascii_digit).collect::<String>()),
        None if data.is_empty() => "empty".into(),
        None => "unknown format".into(),
    }
}

fn human_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// Shown in a report instead of the names of other documents and folders
const OTHER_NAME: &str = "<other document>";

/// Replace `needle` with `with` where it is a whole word (or starts or ends
/// with something other than a letter or digit).
fn replace_word(text: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let starts_word = needle.chars().next().is_some_and(char::is_alphanumeric);
    let ends_word = needle.chars().last().is_some_and(char::is_alphanumeric);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(needle) {
        let before = rest[..i].chars().last().or_else(|| out.chars().last());
        let after = rest[i + needle.len()..].chars().next();
        let whole = !(starts_word && before.is_some_and(char::is_alphanumeric))
            && !(ends_word && after.is_some_and(char::is_alphanumeric));
        out.push_str(&rest[..i]);
        out.push_str(if whole { with } else { needle });
        rest = &rest[i + needle.len()..];
    }
    out.push_str(rest);
    out
}

/// What gives away whose computer and documents a report comes from: the
/// document's id and name, the names of other documents and folders, the
/// home folder, the user name and the computer's name.
#[derive(Default)]
struct Redact {
    id: String,
    /// Names to replace, longest first, with what replaces them
    names: Vec<(String, &'static str)>,
    home: Option<String>,
    user: Option<String>,
    host: Option<String>,
}

impl Redact {
    fn new(id: &str, name: Option<&str>, others: impl IntoIterator<Item = String>) -> Redact {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let mut names: Vec<(String, &'static str)> = others
            .into_iter()
            .filter(|o| o.trim().chars().count() >= 3 && Some(o.trim()) != name)
            .map(|o| (o.trim().to_string(), OTHER_NAME))
            .collect();
        if let Some(n) = name {
            names.push((n.to_string(), HIDDEN_NAME));
        }
        names.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        names.dedup_by(|a, b| a.0 == b.0);
        let home = paths::home().display().to_string();
        let user = std::env::var("USER").ok().or_else(|| {
            let home = paths::home();
            home.file_name().map(|n| n.to_string_lossy().into_owned())
        });
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|h| h.trim().to_string());
        Redact {
            id: id.to_string(),
            names,
            home: Some(home).filter(|h| h.len() > 1),
            user: user.filter(|u| u.chars().count() >= 3 && u != "root"),
            host: host.filter(|h| h.chars().count() >= 3 && h != "localhost"),
        }
    }

    fn apply(&self, text: &str) -> String {
        let mut text = text.to_string();
        if let Some(home) = &self.home {
            text = text.replace(home.as_str(), "~");
        }
        if !self.id.is_empty() {
            text = text.replace(&self.id, "<doc>");
        }
        for (name, with) in &self.names {
            text = replace_word(&text, name, with);
        }
        if let Some(user) = &self.user {
            text = replace_word(&text, user, "<user>");
        }
        if let Some(host) = &self.host {
            text = replace_word(&text, host, "<computer>");
        }
        text
    }

    /// Whether a (redacted) line is about the document
    fn is_about(line: &str) -> bool {
        line.contains("<doc>") || line.contains(HIDDEN_NAME)
    }
}

/// The names of every document and folder rM Drive knows of, and of those
/// opened lately.
fn known_names(tree: &Tree) -> Vec<String> {
    let mut names: Vec<String> = recent().into_iter().map(|r| r.name).collect();
    let mut todo = vec![crate::cloud::tree::ROOT_ID.to_string(), crate::cloud::tree::TRASH_ID.to_string()];
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for child in tree.children(&id) {
            names.push(child.name());
            if child.is_folder() {
                todo.push(child.id.clone());
            }
        }
    }
    names
}

/// A report on one document, ready to show and send.
#[derive(Debug, Clone)]
pub struct Report {
    pub id: String,
    pub name: String,
    pub title: String,
    /// Markdown, without the log lines
    pub details: String,
    /// rM Drive's log lines about this document, oldest first
    pub log: Vec<String>,
}

impl Report {
    /// The same report with the document's name put back in.
    pub fn with_name(&self, name: &str) -> Report {
        let put = |t: &str| t.replace(HIDDEN_NAME, name);
        let details = put(&self.details).replacen(
            "### The document\n",
            &format!("### The document\n- Name: {name}\n"),
            1,
        );
        Report {
            id: self.id.clone(),
            name: name.into(),
            title: put(&self.title),
            details,
            log: self.log.iter().map(|l| put(l)).collect(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "title": self.title, "details": self.details, "log": self.log})
    }

    pub fn from_json(v: &Value) -> Report {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Report {
            id: s("id"),
            name: s("name"),
            title: s("title"),
            details: s("details"),
            log: v["log"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect(),
        }
    }
}

/// Gather everything about a document that helps find out why it doesn't
/// open or looks wrong.
/// The name is left out; see `Report::with_name`.
pub async fn build(tree: &Arc<Tree>, item: &Item, mode: config::Mode) -> Report {
    let name = item.name();
    let redact = Redact::new(&item.id, Some(&name), known_names(tree));
    let last_problem = problems().into_iter().find(|p| p.id == item.id);
    let settings = config::load();

    let mut d = String::new();
    // What happened
    d.push_str("### What rM Drive saw\n");
    match &last_problem {
        Some(p) => d.push_str(&format!("{} ({})\n", redact.apply(&p.error), ago(p.when))),
        None => d.push_str("No error so far.\n"),
    }

    // Drawing it again now
    let files = tree.download_files(item).await;
    d.push_str("\n### Drawing it again\n");
    let render_line = match &files {
        Err(e) => format!("Could not download the document: {}", redact.apply(&e.to_string())),
        Ok(files) => {
            let files = files.clone();
            let id = item.id.clone();
            let cloud_templates = tree.template_definitions().await;
            let alpha = settings.template_alpha;
            let started = Instant::now();
            let job = tokio::task::spawn_blocking(move || render::render(&id, &files, None, alpha, &cloud_templates));
            match tokio::time::timeout(RENDER_TIMEOUT, job).await {
                Err(_) => format!("Still not done after {} s.", RENDER_TIMEOUT.as_secs()),
                Ok(Err(e)) => format!("The renderer crashed: {}", redact.apply(&e.to_string())),
                Ok(Ok(Err(e))) => format!("Failed: {}", redact.apply(&e.to_string())),
                Ok(Ok(Ok(pdf))) => {
                    let pages = lopdf::Document::load_mem(&pdf).map(|d| d.get_pages().len()).unwrap_or(0);
                    format!(
                        "OK: {pages} {}, {}, in {:.1} s.",
                        if pages == 1 { "page" } else { "pages" },
                        human_size(pdf.len()),
                        started.elapsed().as_secs_f64()
                    )
                }
            }
        }
    };
    d.push_str(&render_line);
    d.push('\n');

    // The document
    d.push_str("\n### The document\n");
    d.push_str(&format!("- Type: {}\n", item.file_type().ext().trim_start_matches('.')));
    if let Some(t) = item.metadata.get("type").and_then(Value::as_str) {
        d.push_str(&format!("- Kind: {t}\n"));
    }
    if let Ok(files) = &files {
        let content: Value = files
            .get(&format!("{}.content", item.id))
            .and_then(|c| serde_json::from_slice(c).ok())
            .unwrap_or(Value::Null);
        for key in CONTENT_KEYS {
            if let Some(v) = content.get(*key) {
                if !v.is_null() && v != "" {
                    d.push_str(&format!("- {key}: {v}\n"));
                }
            }
        }
        let pages = render::page_order(&content, files.contains_key(&format!("{}.pdf", item.id)));
        d.push_str(&format!("- Pages to draw: {}\n", pages.len()));
        let templates: BTreeSet<String> = render::templates::page_templates(&item.id, files).into_values().collect();
        if !templates.is_empty() {
            d.push_str(&format!("- Templates: {}\n", templates.into_iter().collect::<Vec<_>>().join(", ")));
        }

        // Its files
        d.push_str("\n### Files\n| File | Size | Format |\n|---|---|---|\n");
        let mut names: Vec<&String> = files.keys().collect();
        names.sort();
        let mut formats: HashMap<String, usize> = HashMap::new();
        for n in &names {
            let data = &files[*n];
            let format = if n.ends_with(".rm") {
                let f = page_format(data);
                *formats.entry(f.clone()).or_default() += 1;
                f
            } else if n.ends_with(".pdf") {
                String::from_utf8_lossy(&data[..data.len().min(8)]).trim().to_string()
            } else {
                String::new()
            };
            // Many pages make for a long table: list the first ones
            if n.ends_with(".rm") && formats.values().sum::<usize>() > 12 {
                continue;
            }
            d.push_str(&format!("| {} | {} | {} |\n", redact.apply(n), human_size(data.len()), format));
        }
        let rm_count: usize = formats.values().sum();
        if rm_count > 12 {
            let mut summary: Vec<String> = formats.iter().map(|(f, n)| format!("{n} × {f}")).collect();
            summary.sort();
            d.push_str(&format!("\n{rm_count} page files in all: {}\n", summary.join(", ")));
        }
    }

    // This computer
    let commit = updates::install_info()
        .and_then(|i| i.get("commit").and_then(Value::as_str).map(|c| c.chars().take(10).collect::<String>()));
    d.push_str("\n### rM Drive\n");
    d.push_str(&format!(
        "- Version: {}{}\n",
        app::VERSION,
        commit.map(|c| format!(" ({c})")).unwrap_or_default()
    ));
    d.push_str(&format!("- Showing documents as: {}\n", mode.name()));
    d.push_str(&format!("- Template lines: {}\n", settings.template_alpha));
    d.push_str(&format!("- Renderer: {}\n", render::RENDERER_VERSION));
    d.push_str(&format!(
        "- System: {} ({}), {} on {}\n",
        os_name(),
        std::env::consts::ARCH,
        env("XDG_CURRENT_DESKTOP"),
        env("XDG_SESSION_TYPE")
    ));

    // Log lines about this document
    let log: Vec<String> = {
        let lines = log_lines().lock().unwrap_or_else(|e| e.into_inner());
        lines
            .iter()
            .map(|l| redact.apply(l))
            .filter(|l| Redact::is_about(l))
            .collect()
    };

    let error = last_problem.map(|p| redact.apply(&p.error));
    let title = match error {
        Some(e) => {
            let short: String = e.chars().take(70).collect();
            format!("Document doesn't open: {short}")
        }
        None => "A document looks wrong".to_string(),
    };
    Report { id: item.id.clone(), name: HIDDEN_NAME.into(), title, details: d, log }
}

/// The text of the issue: what the user wrote, then the details, then as
/// many log lines as fit.
pub fn issue_body(description: &str, report: &Report, log_lines: usize) -> String {
    let mut body = String::new();
    body.push_str("### What's wrong?\n");
    let description = description.trim();
    body.push_str(if description.is_empty() { "_(not described)_" } else { description });
    body.push_str("\n\n**Tablet model and software version:** \n\n");
    body.push_str(&report.details);
    let start = report.log.len().saturating_sub(log_lines);
    if start < report.log.len() {
        body.push_str("\n### Log\n```\n");
        for l in &report.log[start..] {
            body.push_str(l);
            body.push('\n');
        }
        body.push_str("```\n");
    }
    body.push_str("\n<sub>Sent with rM Drive's \"Report a broken file\".</sub>\n");
    body
}

/// A link that opens a new issue with the report filled in, cut down to a
/// length browsers accept.
pub fn issue_url(description: &str, report: &Report) -> String {
    let mut lines = report.log.len();
    loop {
        let body = issue_body(description, report, lines);
        let url = reqwest::Url::parse_with_params(ISSUE_URL, &[("title", report.title.as_str()), ("body", body.as_str())])
            .map(|u| u.to_string())
            .unwrap_or_else(|_| ISSUE_URL.to_string());
        if url.len() <= MAX_URL || lines == 0 {
            if url.len() <= MAX_URL {
                return url;
            }
            // Still too long (a very long description): shorten the details
            let mut short = report.clone();
            short.details = "_(Details too long for a link; please paste them.)_\n".into();
            return reqwest::Url::parse_with_params(
                ISSUE_URL,
                &[("title", report.title.as_str()), ("body", issue_body(description, &short, 0).as_str())],
            )
            .map(|u| u.to_string())
            .unwrap_or_else(|_| ISSUE_URL.to_string());
        }
        lines = lines.saturating_sub(5.max(lines / 4));
    }
}

/// Save the document's files where the user can drag them into the issue:
/// the reMarkable .zip and, if it can be drawn, rM Drive's PDF of it, both
/// without the name and other details (see anonymize.rs).  Returns the folder.
pub async fn save_files(tree: &Arc<Tree>, item: &Item) -> Result<PathBuf, String> {
    let folder = report_folder();
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not make {}: {e}", folder.display()))?;
    let files = tree.download_files(item).await.map_err(|e| format!("Could not download the document: {e}"))?;
    let files = crate::anonymize::anonymize(&item.id, &files);
    // In the document's own order
    let mut listed: Vec<(String, Vec<u8>)> =
        item.files.iter().filter_map(|e| files.get(&e.id).map(|d| (e.id.clone(), d.clone()))).collect();
    listed.sort_by_key(|(n, _)| !n.ends_with(".metadata"));
    std::fs::write(folder.join("document.zip"), crate::cloud::zipfile::write_stored(&listed, 0.0))
        .map_err(|e| e.to_string())?;
    let (id, alpha) = (item.id.clone(), config::load().template_alpha);
    let cloud_templates = tree.template_definitions().await;
    let job = tokio::task::spawn_blocking(move || render::render(&id, &files, None, alpha, &cloud_templates));
    match tokio::time::timeout(RENDER_TIMEOUT, job).await {
        Ok(Ok(Ok(pdf))) => std::fs::write(folder.join("rmdrive.pdf"), pdf).map_err(|e| e.to_string())?,
        Ok(Ok(Err(e))) => log::info!("No PDF for the report: {e}"),
        Ok(Err(e)) => log::info!("No PDF for the report: {e}"),
        Err(_) => log::info!("No PDF for the report: drawing took too long"),
    }
    Ok(folder)
}

pub fn report_folder() -> PathBuf {
    paths::home().join("rM Drive report")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(log: usize) -> Report {
        Report {
            id: "abc".into(),
            name: HIDDEN_NAME.into(),
            title: "A document looks wrong".into(),
            details: "### The document\n- Type: pdf\n".into(),
            log: (0..log).map(|i| format!("[ {i}.0s ERROR] something about <doc> went wrong, line {i}")).collect(),
        }
    }

    #[test]
    fn redacts_name_and_id() {
        let r = Redact::new("1234-5678", Some("Diary"), []);
        assert_eq!(r.apply("Failed to render Diary: 1234-5678/x.rm"), "Failed to render <document>: <doc>/x.rm");
        let r = Redact::new("1234-5678", None, []);
        assert_eq!(r.apply("Failed to render Diary"), "Failed to render Diary");
    }

    #[test]
    fn redacts_other_names_paths_and_the_user() {
        let r = Redact {
            home: Some("/home/erika".into()),
            user: Some("erika".into()),
            host: Some("erikas-laptop".into()),
            ..Redact::new("id-1", Some("Notiz"), ["Notiz 2".to_string(), "Tax".to_string(), "ab".to_string()])
        };
        assert_eq!(r.apply("Opening Notiz 2"), "Opening <other document>");
        assert_eq!(r.apply("Opening Notiz"), "Opening <document>");
        assert_eq!(r.apply("Notizen and Taxes"), "Notizen and Taxes");
        assert_eq!(
            r.apply("Could not write /home/erika/rM Drive/Tax: erika@erikas-laptop"),
            "Could not write ~/rM Drive/<other document>: <user>@<computer>"
        );
        assert!(!Redact::is_about(&r.apply("Opening Notiz 2")));
        assert!(Redact::is_about(&r.apply("Moving Notiz to the trash")));
    }

    #[test]
    fn puts_the_name_back() {
        let mut r = report(1);
        r.title = format!("Document doesn't open: Failed to render {HIDDEN_NAME}");
        let n = r.with_name("Diary");
        assert_eq!(n.title, "Document doesn't open: Failed to render Diary");
        assert!(n.details.contains("- Name: Diary\n- Type: pdf"));
        assert_eq!(n.name, "Diary");
    }

    #[test]
    fn reads_page_formats() {
        assert_eq!(page_format(b"reMarkable .lines file, version=6          rest"), "v6");
        assert_eq!(page_format(b"reMarkable .lines file, version=5          "), "v5");
        assert_eq!(page_format(b""), "empty");
        assert_eq!(page_format(b"garbage"), "unknown format");
    }

    #[test]
    fn link_fits_and_keeps_the_newest_log_lines() {
        let r = report(2000);
        let url = issue_url("It shows a blank page", &r);
        assert!(url.len() <= MAX_URL, "{}", url.len());
        assert!(url.starts_with(ISSUE_URL));
        assert!(url.contains("line+1999") || url.contains("line%201999"), "newest line kept");
        let short = issue_url("x", &report(3));
        assert!(short.contains("line+2") || short.contains("line%202"));
    }

    #[test]
    fn link_survives_a_huge_description() {
        let url = issue_url(&"a".repeat(20000), &report(10));
        assert!(url.starts_with(ISSUE_URL));
    }

    #[test]
    fn remembers_recent_documents_and_their_problems() {
        problem("t-1", "One", "broke");
        opened("t-2", "Two");
        problem("t-1", "One", "broke again");
        opened("t-3", "Three");
        let r: Vec<_> = recent().into_iter().filter(|r| r.id.starts_with("t-")).collect();
        let ids: Vec<_> = r.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["t-3", "t-1", "t-2"]);
        assert_eq!(r[1].error.as_deref(), Some("broke again"));
        assert_eq!(r[2].error, None);
        let p: Vec<_> = problems().into_iter().filter(|p| p.id.starts_with("t-")).collect();
        assert_eq!(p.len(), 1);
        // Opening it again keeps the mark until it's drawn afresh
        opened("t-1", "One");
        assert_eq!(recent()[0].error.as_deref(), Some("broke again"));
        trying("t-1");
        assert_eq!(recent()[0].error, None);
    }
}
