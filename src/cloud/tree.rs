//! Documents and folders in the reMarkable Cloud, as last read from it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures::stream::{self, StreamExt};
use serde_json::{json, Map, Value};

use super::api::{now_ts, Client, CloudError, Result, ROOT_INDEX_NAMES};
use super::index::{
    blob_hash, doc_entry, file_entry, format_index, index_hash, parse_index, Entry, DOC_ENTRY_TYPE,
};
use super::{cache, zipfile};

pub const ROOT_ID: &str = "";
pub const TRASH_ID: &str = "trash";
const DOCUMENT: &str = "DocumentType";
const FOLDER: &str = "CollectionType";
const TEMPLATE: &str = "TemplateType";
const FILE_LIST_VALIDITY: Duration = Duration::from_secs(60);
const REFRESH_RETRY_DELAY: Duration = Duration::from_secs(15);
const MAX_COMMIT_ATTEMPTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Document,
    Folder,
    Template,
    /// The root and the trash, which only exist in our tree
    VirtualFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    Pdf,
    Epub,
    Notes,
}

impl FileType {
    pub fn ext(self) -> &'static str {
        match self {
            FileType::Pdf => "pdf",
            FileType::Epub => "epub",
            FileType::Notes => "notes",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub hash: Option<String>,
    pub files: Vec<Entry>,
    pub metadata: Map<String, Value>,
    pub kind: Kind,
    virtual_name: Option<String>,
}

pub fn ms_now() -> String {
    format!("{}", (now_ts() * 1000.0) as i64)
}

impl Item {
    fn virtual_folder(name: &str, id: &str) -> Item {
        Item {
            id: id.into(),
            hash: None,
            files: Vec::new(),
            metadata: Map::new(),
            kind: Kind::VirtualFolder,
            virtual_name: Some(name.into()),
        }
    }

    /// A new document or folder, not yet in the cloud.
    pub fn new(name: &str, parent: &str, kind: Kind) -> Item {
        let stamp = ms_now();
        let type_ = if kind == Kind::Document { DOCUMENT } else { FOLDER };
        let metadata = json!({
            "createdTime": stamp,
            "deleted": false,
            "lastModified": stamp,
            "lastOpened": "0",
            "lastOpenedPage": 0,
            "metadatamodified": false,
            "modified": false,
            "parent": parent,
            "pinned": false,
            "synced": true,
            "type": type_,
            "version": 0,
            "visibleName": name,
        });
        Item {
            id: uuid::Uuid::new_v4().to_string(),
            hash: None,
            files: Vec::new(),
            metadata: metadata.as_object().unwrap().clone(),
            kind,
            virtual_name: None,
        }
    }

    pub fn name(&self) -> String {
        if let Some(n) = &self.virtual_name {
            return n.clone();
        }
        self.metadata.get("visibleName").and_then(Value::as_str).unwrap_or("").to_string()
    }

    /// The parent folder, or None for the root.
    pub fn parent(&self) -> Option<String> {
        match self.kind {
            Kind::VirtualFolder => {
                if self.id == ROOT_ID {
                    None
                } else {
                    Some(ROOT_ID.into())
                }
            }
            _ => Some(self.metadata.get("parent").and_then(Value::as_str).unwrap_or(ROOT_ID).to_string()),
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder | Kind::VirtualFolder)
    }

    pub fn is_virtual(&self) -> bool {
        self.kind == Kind::VirtualFolder
    }

    /// Last modification, as a Unix timestamp.
    pub fn mtime(&self) -> f64 {
        if self.is_virtual() {
            return now_ts();
        }
        let v = self.metadata.get("lastModified");
        let ms = match v {
            Some(Value::String(s)) => s.parse::<f64>().unwrap_or(0.0),
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            _ => 0.0,
        };
        ms / 1000.0
    }

    pub fn file(&self, name: &str) -> Option<&Entry> {
        self.files.iter().find(|f| f.id == name)
    }

    pub fn source_file(&self) -> (FileType, Option<&Entry>) {
        if let Some(e) = self.file(&format!("{}.epub", self.id)) {
            return (FileType::Epub, Some(e));
        }
        if let Some(e) = self.file(&format!("{}.pdf", self.id)) {
            return (FileType::Pdf, Some(e));
        }
        (FileType::Notes, None)
    }

    pub fn file_type(&self) -> FileType {
        self.source_file().0
    }

    /// Size of the original file (or of the raw zip, for notebooks).
    pub fn size(&self) -> u64 {
        match self.source_file() {
            (_, Some(e)) => e.size,
            _ => self.raw_size(),
        }
    }

    pub fn raw_size(&self) -> u64 {
        zipfile::stored_size(self.files.iter().map(|f| (f.id.as_str(), f.size)))
    }

    /// Size of the PDF with handwriting, if it has been made before;
    /// otherwise an estimate.
    pub fn annotated_size(&self) -> u64 {
        if let Some(h) = &self.hash {
            if let Some(size) = cache::get_property_int(h, "annotated_size") {
                return size as u64;
            }
        }
        self.size()
    }

    pub fn describe(&self) -> Value {
        json!({
            "id": self.id,
            "hash": self.hash,
            "metadata": self.metadata,
            "files": self.files.iter().map(|f| json!({"name": f.id, "hash": f.hash, "size": f.size})).collect::<Vec<_>>(),
        })
    }

    pub fn metadata_bytes(&self) -> Vec<u8> {
        python_json_indent4(&Value::Object(self.metadata.clone()))
    }
}

/// JSON with an indent of four, like Python's json.dumps(indent=4).
pub fn python_json_indent4(value: &Value) -> Vec<u8> {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    serde::Serialize::serialize(value, &mut ser).expect("JSON");
    buf
}

/// What a file in an upload is: new data, or a file already in the cloud.
#[derive(Clone)]
pub enum FileSource {
    Data(Vec<u8>),
    Existing(Entry),
}

#[derive(Default)]
struct State {
    by_id: HashMap<String, Arc<Item>>,
    children: HashMap<String, Vec<String>>,
    entries: Vec<Entry>,
    templates: Vec<Arc<Item>>,
    root_hash: Option<String>,
    generation: i64,
    schema: u32,
    refresh_deadline: Option<Instant>,
    failed_until: Option<Instant>,
    last_error: Option<String>,
}

pub struct Tree {
    pub client: Arc<Client>,
    state: RwLock<State>,
    refresh_lock: tokio::sync::Mutex<()>,
    commit_lock: tokio::sync::Mutex<()>,
    template_cache: Mutex<HashMap<String, Value>>,
}

impl Tree {
    pub fn new(client: Arc<Client>) -> Tree {
        let mut state = State { schema: 3, ..Default::default() };
        let root = Item::virtual_folder("", ROOT_ID);
        let trash = Item::virtual_folder(".trash", TRASH_ID);
        state.by_id.insert(ROOT_ID.into(), Arc::new(root));
        state.by_id.insert(TRASH_ID.into(), Arc::new(trash));
        state.children.insert(ROOT_ID.into(), vec![TRASH_ID.into()]);
        Tree {
            client,
            state: RwLock::new(state),
            refresh_lock: tokio::sync::Mutex::new(()),
            commit_lock: tokio::sync::Mutex::new(()),
            template_cache: Mutex::new(HashMap::new()),
        }
    }

    fn st(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn st_mut(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn root_hash(&self) -> Option<String> {
        self.st().root_hash.clone()
    }

    pub fn cached(&self, id: &str) -> Option<Arc<Item>> {
        self.st().by_id.get(id).cloned()
    }

    pub fn children(&self, id: &str) -> Vec<Arc<Item>> {
        let st = self.st();
        st.children
            .get(id)
            .map(|ids| ids.iter().filter_map(|c| st.by_id.get(c).cloned()).collect())
            .unwrap_or_default()
    }

    /// Forget when the file list was last checked, so the next look checks.
    pub fn invalidate(&self) {
        self.st_mut().refresh_deadline = None;
    }

    // Reading ------------------------------------------------------------------

    /// Ensure the file list is fresh enough.  Returns an error only if
    /// there is no file list at all.
    pub async fn ensure_fresh(&self) -> Result<()> {
        let _guard = self.refresh_lock.lock().await;
        let (stale, failed_recently, have_list) = {
            let st = self.st();
            let stale = st.refresh_deadline.is_none_or(|d| Instant::now() > d);
            let failed = st.failed_until.is_some_and(|f| Instant::now() < f);
            (stale, failed, st.root_hash.is_some())
        };
        if !stale {
            return Ok(());
        }
        if failed_recently {
            // A refresh just failed; don't hammer the cloud.  Use what we have.
            if !have_list {
                let msg = self.st().last_error.clone().unwrap_or_default();
                return Err(CloudError::api(msg));
            }
            return Ok(());
        }
        match self.refresh_locked().await {
            Ok(()) => {
                self.st_mut().failed_until = None;
                Ok(())
            }
            Err(e) => {
                {
                    let mut st = self.st_mut();
                    st.last_error = Some(e.to_string());
                    st.failed_until = Some(Instant::now() + REFRESH_RETRY_DELAY);
                }
                if !have_list {
                    return Err(e);
                }
                log::warn!("Could not refresh file list; using old one: {e}");
                Ok(())
            }
        }
    }

    pub async fn get_by_id(&self, id: &str) -> Result<Option<Arc<Item>>> {
        self.ensure_fresh().await?;
        Ok(self.cached(id))
    }

    pub async fn refresh(&self) -> Result<()> {
        let _guard = self.refresh_lock.lock().await;
        self.refresh_locked().await
    }

    async fn refresh_locked(&self) -> Result<()> {
        let (hash, generation, schema) = self.client.get_root().await?;
        self.st_mut().generation = generation;
        if Some(&hash) != self.st().root_hash.as_ref() {
            log::info!("Loading file list from the cloud");
            let (file_schema, entries) = if !hash.is_empty() {
                let current = self.client.root_filename();
                let mut names = vec![current.as_str()];
                names.extend(ROOT_INDEX_NAMES.iter().copied().filter(|n| *n != current));
                let data = self.client.get_blob(&hash, &names, true).await?;
                parse_index(&data).map_err(|e| CloudError::Format(e.0))?
            } else {
                (schema.unwrap_or(3), Vec::new()) // A brand-new, empty account
            };
            self.st_mut().schema = schema.unwrap_or(file_schema);
            self.load_items(entries).await;
            self.st_mut().root_hash = Some(hash);
        }
        self.st_mut().refresh_deadline = Some(Instant::now() + FILE_LIST_VALIDITY);
        Ok(())
    }

    async fn load_items(&self, entries: Vec<Entry>) {
        let old: HashMap<String, Arc<Item>> = self.st().by_id.clone();
        let docs: Vec<Entry> = entries
            .into_iter()
            .filter(|e| {
                if e.kind != DOC_ENTRY_TYPE {
                    log::debug!("Skipping unexpected root entry {}", e.line());
                }
                e.kind == DOC_ENTRY_TYPE
            })
            .collect();
        let mut futures = Vec::new();
        for (i, entry) in docs.iter().cloned().enumerate() {
            let existing = old.get(&entry.id).filter(|e| e.hash.as_deref() == Some(entry.hash.as_str())).cloned();
            let fut: futures::future::BoxFuture<'_, (usize, Option<Arc<Item>>)> = Box::pin(async move {
                if let Some(existing) = existing {
                    return (i, Some(existing));
                }
                match self.load_item(&entry).await {
                    Ok(item) => (i, item.map(Arc::new)),
                    Err(e) => {
                        log::error!("Could not load item {}: {e}", entry.id);
                        (i, None)
                    }
                }
            });
            futures.push(fut);
        }
        let loaded: Vec<(usize, Option<Arc<Item>>)> = stream::iter(futures)
            .buffer_unordered(16)
            .collect()
            .await;
        let mut loaded = loaded;
        loaded.sort_by_key(|(i, _)| *i);

        let mut by_id: HashMap<String, Arc<Item>> = HashMap::new();
        by_id.insert(ROOT_ID.into(), old[ROOT_ID].clone());
        by_id.insert(TRASH_ID.into(), old[TRASH_ID].clone());
        let mut templates = Vec::new();
        let mut order = vec![TRASH_ID.to_string()];
        for item in loaded.into_iter().filter_map(|(_, i)| i) {
            if item.kind == Kind::Template {
                // Page templates are kept for drawing pages, not shown as files.
                templates.push(item);
                continue;
            }
            order.push(item.id.clone());
            by_id.insert(item.id.clone(), item);
        }
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for id in &order {
            let item = &by_id[id];
            let parent_id = item.parent().unwrap_or_default();
            // reMarkable treats items with missing parents as in the root
            let parent_ok = by_id.get(&parent_id).is_some_and(|p| p.is_folder()) && parent_id != *id;
            let parent_id = if parent_ok { parent_id } else { ROOT_ID.to_string() };
            children.entry(parent_id).or_default().push(id.clone());
        }
        let mut st = self.st_mut();
        st.by_id = by_id;
        st.children = children;
        st.entries = docs;
        st.templates = templates;
    }

    async fn load_item(&self, entry: &Entry) -> Result<Option<Item>> {
        let data = self.client.get_blob(&entry.hash, &[&format!("{}.docSchema", entry.id)], true).await?;
        let (_, files) = parse_index(&data).map_err(|e| CloudError::Format(e.0))?;
        let meta_name = format!("{}.metadata", entry.id);
        let Some(meta_entry) = files.iter().find(|f| f.id == meta_name) else {
            log::warn!("Item {} has no metadata; skipping", entry.id);
            return Ok(None);
        };
        let meta = self.client.get_blob(&meta_entry.hash, &[&meta_name], true).await?;
        let metadata: Map<String, Value> = match serde_json::from_slice(&meta) {
            Ok(Value::Object(m)) => m,
            _ => return Err(CloudError::Format(format!("Bad metadata in {}", entry.id))),
        };
        if metadata.get("deleted").and_then(Value::as_bool).unwrap_or(false) {
            return Ok(None);
        }
        let kind = match metadata.get("type").and_then(Value::as_str) {
            Some(DOCUMENT) => Kind::Document,
            Some(FOLDER) => Kind::Folder,
            Some(TEMPLATE) => Kind::Template,
            other => {
                log::warn!("Skipping {} of unknown type {other:?}", entry.id);
                return Ok(None);
            }
        };
        Ok(Some(Item {
            id: entry.id.clone(),
            hash: Some(entry.hash.clone()),
            files,
            metadata,
            kind,
            virtual_name: None,
        }))
    }

    // Page templates -----------------------------------------------------------

    /// Changes whenever a template in the cloud changes.
    pub fn templates_fingerprint(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self
            .st()
            .templates
            .iter()
            .map(|t| (t.id.clone(), t.hash.clone().unwrap_or_default()))
            .collect();
        v.sort();
        v
    }

    /// {name: parsed template} for the templates in the cloud, under every
    /// name a page might use for them.
    pub async fn template_definitions(&self) -> HashMap<String, Value> {
        let templates = self.st().templates.clone();
        let mut result = HashMap::new();
        for item in templates {
            let key = item.hash.clone().unwrap_or_default();
            let cached = self.template_cache.lock().unwrap().get(&key).cloned();
            let parsed = match cached {
                Some(p) => p,
                None => match self.template_definition(&item).await {
                    Ok(p) => {
                        self.template_cache.lock().unwrap().insert(key, p.clone());
                        p
                    }
                    Err(e) => {
                        log::warn!("Could not load template {:?}: {e}", item.name());
                        continue;
                    }
                },
            };
            let inner = parsed.get("name").and_then(Value::as_str).map(str::to_string);
            for k in [Some(item.id.clone()), Some(item.name()), inner].into_iter().flatten() {
                if !k.is_empty() {
                    result.entry(k).or_insert_with(|| parsed.clone());
                }
            }
        }
        result
    }

    async fn template_definition(&self, item: &Item) -> Result<Value> {
        let entry = item
            .files
            .iter()
            .find(|f| f.id.ends_with(".template"))
            .ok_or_else(|| CloudError::Format("no .template file".into()))?;
        let data = self.client.get_blob(&entry.hash, &[&entry.id], true).await?;
        let v: Value = serde_json::from_slice(&data).map_err(|e| CloudError::Format(e.to_string()))?;
        if !v.get("items").is_some_and(Value::is_array) {
            return Err(CloudError::Format("not a template".into()));
        }
        Ok(v)
    }

    // Writing ------------------------------------------------------------------

    /// Upload an index of `entries`, returning its hash.
    async fn upload_index(&self, entries: &[Entry], filename: &str, index_id: &str) -> Result<String> {
        let schema = self.st().schema;
        let data = format_index(entries, schema, index_id);
        let hash = index_hash(entries);
        match self.client.put_blob(&hash, data.clone(), filename).await {
            Ok(()) => Ok(hash),
            Err(e) if e.status() == Some(400) => {
                // Should the server want indices addressed by the hash of
                // their text, rather than of their entries, try that instead.
                log::debug!("Index upload rejected; retrying with content hash");
                let hash = blob_hash(&data);
                self.client.put_blob(&hash, data, filename).await?;
                Ok(hash)
            }
            Err(e) => Err(e),
        }
    }

    /// Upload `files` as the contents of `item_id`.  Returns the root index
    /// entry for the item.
    pub async fn upload_item(&self, item_id: &str, files: Vec<(String, FileSource)>) -> Result<Entry> {
        let mut entries = Vec::new();
        let mut uploads = Vec::new();
        for (name, source) in files {
            match source {
                FileSource::Data(data) => {
                    let entry = file_entry(&name, &data);
                    entries.push(entry.clone());
                    uploads.push((entry.hash, data, name));
                }
                FileSource::Existing(entry) => entries.push(entry),
            }
        }
        let results: Vec<Result<()>> = stream::iter(uploads)
            .map(|(hash, data, name)| async move { self.client.put_blob(&hash, data, &name).await })
            .buffer_unordered(8)
            .collect()
            .await;
        for r in results {
            r?;
        }
        let hash = self.upload_index(&entries, &format!("{item_id}.docSchema"), item_id).await?;
        let schema = self.st().schema;
        Ok(doc_entry(item_id, &hash, &entries, schema))
    }

    /// Update the root index.  `make_changes` returns item ID -> new root
    /// entry (or None, to remove the item).  It is called with the tree
    /// freshly loaded, and again if another client changes the cloud first.
    pub async fn commit<F, Fut>(&self, mut make_changes: F) -> Result<()>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<Vec<(String, Option<Entry>)>>>,
    {
        let _guard = self.commit_lock.lock().await;
        for _ in 0..MAX_COMMIT_ATTEMPTS {
            self.refresh().await?;
            let changes = make_changes().await?;
            let (mut entries, generation) = {
                let st = self.st();
                (st.entries.clone(), st.generation)
            };
            for (id, entry) in changes {
                entries.retain(|e| e.id != id);
                if let Some(e) = entry {
                    entries.push(e);
                }
            }
            let root_hash = self.upload_index(&entries, &self.client.root_filename(), ".").await?;
            match self.client.put_root(&root_hash, generation).await {
                Ok(_) => {}
                Err(CloudError::Conflict) => {
                    log::info!("Cloud changed while updating; trying again");
                    continue;
                }
                Err(e) => return Err(e),
            }
            self.refresh().await?;
            return Ok(());
        }
        Err(CloudError::api("Could not update the cloud; it keeps changing underneath us"))
    }

    /// Replace files of an item and update the root.  Other files are kept.
    pub async fn commit_files(&self, item: &Item, new_files: Vec<(String, Vec<u8>)>) -> Result<()> {
        let id = item.id.clone();
        let fallback = item.files.clone();
        self.commit(|| {
            let id = id.clone();
            let fallback = fallback.clone();
            let new_files = new_files.clone();
            async move {
                let current = self.cached(&id).map(|i| i.files.clone()).unwrap_or(fallback);
                let mut files: Vec<(String, FileSource)> =
                    current.into_iter().map(|e| (e.id.clone(), FileSource::Existing(e))).collect();
                for (name, data) in new_files {
                    files.retain(|(n, _)| *n != name);
                    files.push((name, FileSource::Data(data)));
                }
                let entry = self.upload_item(&id, files).await?;
                Ok(vec![(id, Some(entry))])
            }
        })
        .await
    }

    /// Save changed metadata (name, folder, ...) of an item.
    pub async fn update_metadata(&self, item: &Item, metadata: Map<String, Value>) -> Result<()> {
        if item.is_virtual() {
            return Err(CloudError::api("Cannot update virtual items"));
        }
        let mut updated = item.clone();
        updated.metadata = metadata;
        updated.metadata.insert("lastModified".into(), Value::String(ms_now()));
        updated.metadata.insert("metadatamodified".into(), Value::Bool(true));
        let result = self
            .commit_files(item, vec![(format!("{}.metadata", item.id), updated.metadata_bytes())])
            .await;
        if result.is_err() {
            // Our view may no longer match the cloud; reload it next time.
            let mut st = self.st_mut();
            st.root_hash = None;
            st.refresh_deadline = None;
        }
        result
    }

    pub async fn rename(&self, item: &Item, name: &str, parent: &str) -> Result<()> {
        let mut m = item.metadata.clone();
        m.insert("visibleName".into(), Value::String(name.into()));
        m.insert("parent".into(), Value::String(parent.into()));
        self.update_metadata(item, m).await
    }

    /// Move to the trash, or remove for good if already in the trash.
    pub async fn delete(&self, item: &Item) -> Result<()> {
        if item.is_virtual() {
            return Err(CloudError::api("Cannot delete virtual items"));
        }
        let mut folder = item.parent();
        while let Some(p) = folder {
            if p == ROOT_ID {
                break;
            }
            if p == TRASH_ID {
                let id = item.id.clone();
                return self.commit(|| {
                    let id = id.clone();
                    async move { Ok(vec![(id, None)]) }
                })
                .await;
            }
            folder = self.cached(&p).and_then(|f| f.parent());
        }
        let mut m = item.metadata.clone();
        m.insert("parent".into(), Value::String(TRASH_ID.into()));
        self.update_metadata(item, m).await
    }

    pub async fn create_folder(&self, folder: &Item) -> Result<()> {
        self.commit_files(
            folder,
            vec![
                (format!("{}.metadata", folder.id), folder.metadata_bytes()),
                (format!("{}.content", folder.id), b"{}".to_vec()),
            ],
        )
        .await
    }

    pub async fn upload_document(&self, doc: &Item, data: Vec<u8>, kind: FileType) -> Result<()> {
        let content = json!({
            "coverPageNumber": 0,
            "extraMetadata": {},
            "fileType": kind.ext(),
            "lastOpenedPage": 0,
            "lineHeight": -1,
            "margins": 125,
            "orientation": "portrait",
            "pageCount": 0,
            "textScale": 1,
            "transform": {},
        });
        let mut doc = doc.clone();
        doc.metadata.insert("lastModified".into(), Value::String(ms_now()));
        self.commit_files(
            &doc,
            vec![
                (format!("{}.metadata", doc.id), doc.metadata_bytes()),
                (format!("{}.content", doc.id), python_json_indent4(&content)),
                (format!("{}.pagedata", doc.id), Vec::new()),
                (format!("{}.{}", doc.id, kind.ext()), data),
            ],
        )
        .await
    }

    /// Upload a whole document from a zip of its files (raw mode, or an
    /// .rmdoc exported by reMarkable's apps), handwriting and all.  The
    /// files are renamed to this document's ID; name and folder are kept.
    pub async fn import_raw(&self, doc: &Item, data: &[u8]) -> std::result::Result<(), ImportError> {
        let (old_id, files) = read_raw_document(data).map_err(ImportError::Invalid)?;
        let mut renamed: Vec<(String, Vec<u8>)> = files
            .into_iter()
            .map(|(name, contents)| (format!("{}{}", doc.id, &name[old_id.len()..]), contents))
            .collect();
        let meta_name = format!("{}.metadata", doc.id);
        let mut metadata: Map<String, Value> = renamed
            .iter()
            .find(|(n, _)| *n == meta_name)
            .and_then(|(_, d)| serde_json::from_slice::<Value>(d).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if metadata.get("type").and_then(Value::as_str).unwrap_or(DOCUMENT) != DOCUMENT {
            return Err(ImportError::Invalid("only documents can be imported, not folders".into()));
        }
        for k in ["deleted", "metadatamodified", "modified"] {
            metadata.remove(k);
        }
        let last = metadata
            .get("lastModified")
            .filter(|v| !v.is_null() && v.as_str() != Some(""))
            .cloned()
            .unwrap_or(Value::String(ms_now()));
        let mut merged = doc.metadata.clone();
        for (k, v) in metadata {
            merged.insert(k, v);
        }
        merged.insert("visibleName".into(), Value::String(doc.name()));
        merged.insert("parent".into(), Value::String(doc.parent().unwrap_or_default()));
        merged.insert("type".into(), Value::String(DOCUMENT.into()));
        merged.insert("lastModified".into(), last);
        let mut doc = doc.clone();
        doc.metadata = merged;
        renamed.retain(|(n, _)| *n != meta_name);
        renamed.push((meta_name, doc.metadata_bytes()));
        self.commit_files(&doc, renamed).await.map_err(ImportError::Cloud)
    }

    // Downloading --------------------------------------------------------------

    pub async fn download_files(&self, item: &Item) -> Result<HashMap<String, Vec<u8>>> {
        let futures: Vec<futures::future::BoxFuture<'_, Result<(String, Vec<u8>)>>> = item
            .files
            .iter()
            .cloned()
            .map(|e| -> futures::future::BoxFuture<'_, _> {
                Box::pin(async move { Ok((e.id.clone(), self.client.get_file(&e.hash, &e.id).await?)) })
            })
            .collect();
        let results: Vec<Result<(String, Vec<u8>)>> = stream::iter(futures)
            .buffer_unordered(8)
            .collect()
            .await;
        results.into_iter().collect()
    }

    /// The document as a zip of its files.
    pub async fn raw(&self, item: &Item) -> Result<Vec<u8>> {
        let contents = self.download_files(item).await?;
        let files: Vec<(String, Vec<u8>)> = item
            .files
            .iter()
            .map(|e| (e.id.clone(), contents.get(&e.id).cloned().unwrap_or_default()))
            .collect();
        Ok(zipfile::write_stored(&files, item.mtime()))
    }

    /// The original PDF or EPUB, or the raw zip of a notebook.
    pub async fn contents(&self, item: &Item) -> Result<Vec<u8>> {
        match item.source_file() {
            (_, Some(e)) => self.client.get_file(&e.hash, &e.id).await,
            _ => self.raw(item).await,
        }
    }

    /// The document as a PDF with handwriting drawn in.
    pub async fn annotated(
        &self,
        item: &Item,
        template_alpha: f64,
        progress: Option<Box<dyn Fn(f64) + Send>>,
    ) -> std::result::Result<Vec<u8>, AnnotatedError> {
        let contents = self.download_files(item).await.map_err(AnnotatedError::Cloud)?;
        let cloud_templates = self.template_definitions().await;
        let id = item.id.clone();
        let base_name = format!("{id}.pdf");
        let base = contents.get(&base_name).cloned();
        let name = item.name();
        let result = tokio::task::spawn_blocking(move || {
            crate::render::render(&id, &contents, progress, template_alpha, &cloud_templates)
        })
        .await
        .unwrap_or_else(|e| Err(crate::render::RenderError(format!("renderer crashed: {e}"))));
        let output = match result {
            Ok(o) => o,
            Err(e) => {
                if let Some(b) = base {
                    log::error!("Failed to render annotations of {name} ({e}); showing it without them");
                    crate::report::problem(&item.id, &name, &format!("The handwriting could not be drawn, so it opened without it: {e}"));
                    crate::status::status().notify_report(
                        &format!("\"{name}\" opened without its handwriting"),
                        "The handwriting could not be drawn.",
                        &format!("annotations {}", item.id),
                        &item.id,
                    );
                    return Ok(b);
                }
                return Err(AnnotatedError::Render(format!("Failed to render {name}: {e}")));
            }
        };
        if let Some(h) = &item.hash {
            cache::set_property_int(h, "annotated_size", output.len() as i64);
        }
        Ok(output)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AnnotatedError {
    #[error("{0}")]
    Cloud(CloudError),
    #[error("{0}")]
    Render(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Cloud(CloudError),
}

/// Read a zip of a document's files.  Returns the document's ID and
/// {file name: contents}.
pub fn read_raw_document(data: &[u8]) -> std::result::Result<(String, Vec<(String, Vec<u8>)>), String> {
    let all = zipfile::read_all(data)?;
    let contents: Vec<&String> = all
        .iter()
        .map(|(n, _)| n)
        .filter(|n| n.ends_with(".content") && !n.contains('/'))
        .collect();
    if contents.len() != 1 {
        return Err("not a reMarkable document (no .content file)".into());
    }
    let doc_id = contents[0].trim_end_matches(".content").to_string();
    let mut files = Vec::new();
    for (name, contents) in all {
        if !(name.starts_with(&format!("{doc_id}.")) || name.starts_with(&format!("{doc_id}/"))) {
            log::debug!("Skipping {name} in imported document");
            continue;
        }
        if name.split('/').any(|p| p == "..") {
            return Err(format!("unsafe file name {name:?}"));
        }
        files.push((name, contents));
    }
    Ok((doc_id, files))
}
