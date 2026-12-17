//! The filesystem: the reMarkable Cloud as a folder, through FUSE.
//!
//! Every request is handled in a task on the tokio runtime and answered when
//! it is done, so a slow download doesn't hold up other requests.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo, OpenFlags, RenameFlags,
    ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite,
    Request, TimeOrNow, WriteFlags,
};
use serde_json::json;
use tokio::sync::OnceCell;

use crate::cloud::api::{now_ts, CloudError};
use crate::cloud::tree::{AnnotatedError, FileType as DocType, ImportError, Item, Kind, Tree, ROOT_ID};
use crate::config::{self, Mode};
use crate::status::status;
use crate::{rendercache, render};

/// Opening a file that takes longer than this shows a notification
const SLOW_OPEN: Duration = Duration::from_secs(3);
/// How long the kernel may trust file details before asking again
const TTL: Duration = Duration::from_secs(15);
/// Closed files are kept this long, and at most this many, for a quick reopen
const RECENT_SECONDS: u64 = 60;
const RECENT_MAX: usize = 4;
/// A document that could not be drawn isn't tried again for this long,
/// since drawing it again gives the same error
const FAILED_SECONDS: u64 = 600;

const MODE_ID: &str = "MODE_ID";
/// Desktop trash folders (freedesktop trash spec).  File managers "move to
/// trash" by making $mount/.Trash-<uid>/{files,info} and renaming the item
/// into files/.  These can't be stored in the cloud, so we keep them in
/// memory, hidden from listings, and turn a move into files/ into a move to
/// the reMarkable trash.
const DESKTOP_TRASH_PREFIX: &str = "DESKTOP_TRASH:";

fn is_desktop_trash_name(name: &[u8]) -> bool {
    let Some(rest) = name.strip_prefix(b".Trash") else { return false };
    rest.is_empty() || (rest.len() > 1 && rest[0] == b'-' && rest[1..].iter().all(u8::is_ascii_digit))
}

#[derive(Clone, Debug)]
enum Virtual {
    Dir { name: String, parent: String, children: Vec<String> },
    File { name: String, parent: String, data: Vec<u8>, mtime: f64 },
}

impl Virtual {
    fn name(&self) -> &str {
        match self {
            Virtual::Dir { name, .. } | Virtual::File { name, .. } => name,
        }
    }
    fn parent(&self) -> &str {
        match self {
            Virtual::Dir { parent, .. } | Virtual::File { parent, .. } => parent,
        }
    }
}

/// Anything that can appear in the folder.
#[derive(Clone, Debug)]
enum Node {
    Cloud(Arc<Item>),
    /// A document being written or uploaded, not yet in the cloud
    Pending(Item),
    Mode,
    Virtual(String, Virtual),
}

impl Node {
    fn id(&self) -> String {
        match self {
            Node::Cloud(i) => i.id.clone(),
            Node::Pending(i) => i.id.clone(),
            Node::Mode => MODE_ID.into(),
            Node::Virtual(id, _) => id.clone(),
        }
    }
    fn parent(&self) -> Option<String> {
        match self {
            Node::Cloud(i) => i.parent(),
            Node::Pending(i) => i.parent(),
            Node::Mode => Some(ROOT_ID.into()),
            Node::Virtual(_, v) => Some(v.parent().to_string()),
        }
    }
    fn is_dir(&self) -> bool {
        match self {
            Node::Cloud(i) => i.is_folder(),
            Node::Virtual(_, Virtual::Dir { .. }) => true,
            _ => false,
        }
    }
    fn in_desktop_trash(&self) -> bool {
        matches!(self, Node::Virtual(..))
    }
}

type CacheKey = (String, Option<String>, Mode);
type Loaded = Result<Arc<Vec<u8>>, Errno>;

struct Inner {
    mode: Mode,
    inodes: HashMap<u64, String>,
    ids: HashMap<String, u64>,
    next_inode: u64,
    write_buffers: HashMap<u64, (Item, Vec<u8>)>,
    uploading: HashMap<u64, Item>,
    virtual_items: HashMap<String, Virtual>,
    read_buffers: HashMap<u64, Arc<Vec<u8>>>,
    read_keys: HashMap<u64, Option<CacheKey>>,
    recent: VecDeque<(CacheKey, Arc<Vec<u8>>, Instant)>,
    loading: HashMap<CacheKey, Arc<OnceCell<Arc<Vec<u8>>>>>,
    fh_count: HashMap<u64, u32>,
    prev_read_fail_count: u32,
    /// Documents that could not be drawn: name, error, when
    failed: HashMap<CacheKey, (String, String, Instant)>,
}

pub struct RmFs {
    pub tree: Arc<Tree>,
    inner: Mutex<Inner>,
    uid: u32,
    gid: u32,
}

impl RmFs {
    pub fn new(tree: Arc<Tree>, mode: Mode) -> Arc<RmFs> {
        let mut inner = Inner {
            mode,
            inodes: HashMap::new(),
            ids: HashMap::new(),
            next_inode: 1,
            write_buffers: HashMap::new(),
            uploading: HashMap::new(),
            virtual_items: HashMap::new(),
            read_buffers: HashMap::new(),
            read_keys: HashMap::new(),
            recent: VecDeque::new(),
            loading: HashMap::new(),
            fh_count: HashMap::new(),
            prev_read_fail_count: 0,
            failed: HashMap::new(),
        };
        for id in [ROOT_ID, MODE_ID] {
            let ino = inner.next_inode;
            inner.next_inode += 1;
            inner.inodes.insert(ino, id.into());
            inner.ids.insert(id.into(), ino);
        }
        status().set_mode(mode);
        // SAFETY: getuid/getgid cannot fail
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        Arc::new(RmFs { tree, inner: Mutex::new(inner), uid, gid })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn mode(&self) -> Mode {
        self.lock().mode
    }

    pub fn set_mode(&self, mode: Mode) {
        self.lock().mode = mode;
        status().set_mode(mode);
    }

    /// Check the cloud for changes now.
    pub async fn refresh(&self) {
        let _busy = status().busy("Syncing with the cloud");
        self.tree.invalidate();
        if self.get_by_id(ROOT_ID).await.is_ok() {
            status().synced();
        }
    }

    fn get_inode(&self, id: &str) -> u64 {
        let mut i = self.lock();
        if let Some(ino) = i.ids.get(id) {
            return *ino;
        }
        let ino = i.next_inode;
        i.next_inode += 1;
        i.inodes.insert(ino, id.into());
        i.ids.insert(id.into(), ino);
        ino
    }

    fn get_id(&self, ino: u64) -> Result<String, Errno> {
        self.lock().inodes.get(&ino).cloned().ok_or(Errno::ENOENT)
    }

    async fn get_by_id(&self, id: &str) -> Result<Node, Errno> {
        if id == MODE_ID {
            return Ok(Node::Mode);
        }
        if let Some(v) = self.lock().virtual_items.get(id) {
            return Ok(Node::Virtual(id.into(), v.clone()));
        }
        match self.tree.get_by_id(id).await {
            Ok(Some(item)) => {
                status().connected();
                Ok(Node::Cloud(item))
            }
            Err(e) => {
                if !e.is_offline() {
                    log::error!("Could not get file list from cloud: {e}");
                }
                status().cloud_error(&e, true);
                Err(Errno::from_i32(libc::EREMOTEIO))
            }
            Ok(None) => {
                // It may be a newly-created file that hasn't been uploaded yet
                let i = self.lock();
                for (item, _) in i.write_buffers.values() {
                    if item.id == id {
                        return Ok(Node::Pending(item.clone()));
                    }
                }
                for item in i.uploading.values() {
                    if item.id == id {
                        return Ok(Node::Pending(item.clone()));
                    }
                }
                log::debug!("Attempt to get non-existent item {id:?}");
                Err(Errno::ENOENT)
            }
        }
    }

    fn base_filename(&self, node: &Node, mode: Mode) -> Vec<u8> {
        let item = match node {
            Node::Cloud(i) => i.as_ref(),
            Node::Pending(i) => i,
            Node::Mode => return b".mode".to_vec(),
            Node::Virtual(_, v) => return v.name().as_bytes().to_vec(),
        };
        // A '/' can't be part of a file name; show a look-alike instead.
        let mut base = item.name().replace('/', "\u{2215}").replace('\0', "");
        if base.is_empty() {
            base = "Untitled".into();
        }
        if item.is_folder() {
            return base.into_bytes();
        }
        let ext = match mode {
            Mode::Raw => "zip",
            Mode::Annot => "pdf",
            Mode::Orig if item.file_type() == DocType::Notes => "pdf",
            Mode::Orig => item.file_type().ext(),
            Mode::Meta => return base.into_bytes(),
        };
        // Don't double up an extension that is already part of the name
        if !base.to_lowercase().ends_with(&format!(".{ext}")) {
            base = format!("{base}.{ext}");
        }
        base.into_bytes()
    }

    fn children(&self, folder: &Node) -> Vec<Node> {
        match folder {
            Node::Cloud(i) => self.tree.children(&i.id).into_iter().map(Node::Cloud).collect(),
            Node::Virtual(_, Virtual::Dir { children, .. }) => {
                let i = self.lock();
                children
                    .iter()
                    .filter_map(|c| i.virtual_items.get(c).map(|v| Node::Virtual(c.clone(), v.clone())))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The children of `folder` with their names, made unique by numbering
    /// duplicates.
    fn child_names(&self, folder: &Node) -> Vec<(Vec<u8>, Node)> {
        let mode = self.mode();
        let is_root = folder.id() == ROOT_ID;
        let mut seen = std::collections::HashSet::new();
        let mut result = Vec::new();
        for child in self.children(folder) {
            let mut name = self.base_filename(&child, mode);
            if is_root && is_desktop_trash_name(&name) {
                continue;
            }
            if seen.contains(&name) {
                let (stem, ext) = match name.iter().rposition(|b| *b == b'.') {
                    Some(p) if !child.is_dir() => (name[..p].to_vec(), name[p + 1..].to_vec()),
                    _ => (name.clone(), Vec::new()),
                };
                let mut n = 2;
                loop {
                    let mut candidate = stem.clone();
                    candidate.extend(format!(" ({n})").as_bytes());
                    if !ext.is_empty() {
                        candidate.push(b'.');
                        candidate.extend(&ext);
                    }
                    if !seen.contains(&candidate) {
                        name = candidate;
                        break;
                    }
                    n += 1;
                }
            }
            seen.insert(name.clone());
            result.push((name, child));
        }
        result
    }

    async fn get_by_name(&self, parent: u64, name: &[u8]) -> Result<Option<Node>, Errno> {
        let folder = self.get_by_id(&self.get_id(parent)?).await?;
        let fid = folder.id();
        if fid == ROOT_ID && name == b".mode" {
            return Ok(Some(Node::Mode));
        }
        if fid == ROOT_ID && is_desktop_trash_name(name) {
            let id = format!("{DESKTOP_TRASH_PREFIX}{}", String::from_utf8_lossy(name));
            return Ok(self.lock().virtual_items.get(&id).map(|v| Node::Virtual(id.clone(), v.clone())));
        }
        if folder.in_desktop_trash() {
            return Ok(self.children(&folder).into_iter().find(|c| self.base_filename(c, Mode::Meta) == name));
        }
        Ok(self.child_names(&folder).into_iter().find(|(n, _)| n == name).map(|(_, c)| c))
    }

    fn attr(&self, ino: u64, kind: FileType, perm: u16, size: u64, mtime: f64) -> FileAttr {
        let t = UNIX_EPOCH + Duration::from_secs_f64(mtime.max(0.0));
        FileAttr {
            ino: INodeNo(ino),
            size,
            blocks: size.div_ceil(512),
            atime: t,
            mtime: t,
            ctime: t,
            crtime: t,
            kind,
            perm,
            nlink: 1,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    async fn getattr(&self, ino: u64) -> Result<FileAttr, Errno> {
        if self.lock().write_buffers.contains_key(&ino) {
            return Ok(self.attr(ino, FileType::RegularFile, 0o644, 0, now_ts()));
        }
        let node = self.get_by_id(&self.get_id(ino)?).await?;
        let mode = self.mode();
        Ok(match &node {
            Node::Cloud(i) if i.is_folder() => self.attr(ino, FileType::Directory, 0o755, 0, i.mtime()),
            Node::Cloud(_) | Node::Pending(_) => {
                let i: &Item = match &node {
                    Node::Cloud(i) => i,
                    Node::Pending(i) => i,
                    _ => unreachable!(),
                };
                let size = match mode {
                    Mode::Raw => i.raw_size(),
                    Mode::Annot => i.annotated_size(),
                    Mode::Orig if i.file_type() == DocType::Notes => i.annotated_size(),
                    Mode::Orig => i.size(),
                    Mode::Meta => serde_json::to_string_pretty(&i.describe()).map(|s| s.len() as u64 + 1).unwrap_or(0),
                };
                self.attr(ino, FileType::RegularFile, 0o444, size, i.mtime())
            }
            Node::Mode => self.attr(ino, FileType::RegularFile, 0o644, mode.name().len() as u64 + 1, now_ts()),
            Node::Virtual(_, Virtual::Dir { .. }) => self.attr(ino, FileType::Directory, 0o755, 0, now_ts()),
            Node::Virtual(_, Virtual::File { data, mtime, .. }) => {
                self.attr(ino, FileType::RegularFile, 0o644, data.len() as u64, *mtime)
            }
        })
    }

    async fn lookup(&self, parent: u64, name: &[u8]) -> Result<FileAttr, Errno> {
        let ino = if name == b"." {
            parent
        } else if name == b".." {
            let folder = self.get_by_id(&self.get_id(parent)?).await?;
            let p = folder.parent().ok_or(Errno::ENOENT)?;
            self.get_inode(&p)
        } else {
            match self.get_by_name(parent, name).await? {
                Some(node) => self.get_inode(&node.id()),
                None => return Err(Errno::ENOENT),
            }
        };
        self.getattr(ino).await
    }

    async fn readdir(&self, ino: u64) -> Result<Vec<(u64, FileType, Vec<u8>)>, Errno> {
        let folder = self.get_by_id(&self.get_id(ino)?).await?;
        let mut out = vec![(ino, FileType::Directory, b".".to_vec())];
        if let Some(p) = folder.parent() {
            out.push((self.get_inode(&p), FileType::Directory, b"..".to_vec()));
        }
        if folder.id() == ROOT_ID {
            out.push((self.get_inode(MODE_ID), FileType::RegularFile, b".mode".to_vec()));
        }
        let named = if folder.in_desktop_trash() {
            self.children(&folder).into_iter().map(|c| (self.base_filename(&c, Mode::Meta), c)).collect()
        } else {
            self.child_names(&folder)
        };
        for (name, child) in named {
            let kind = if child.is_dir() { FileType::Directory } else { FileType::RegularFile };
            out.push((self.get_inode(&child.id()), kind, name));
        }
        Ok(out)
    }

    fn new_handle(&self, ino: u64) -> FileHandle {
        *self.lock().fh_count.entry(ino).or_default() += 1;
        FileHandle(ino)
    }

    /// Open a file; `person` says whether someone opened it, rather than a
    /// thumbnail maker or a search indexer (see requester.rs).  Those only
    /// get contents that are already at hand, so they never start a
    /// download, a render or a notification, and don't count as recent.
    async fn open(&self, ino: u64, flags: i32, person: bool) -> Result<FileHandle, Errno> {
        let id = self.get_id(ino)?;
        let writing = flags & libc::O_ACCMODE != libc::O_RDONLY;
        if writing && id != MODE_ID && !id.starts_with(DESKTOP_TRASH_PREFIX) {
            return Err(Errno::EPERM);
        }
        // Get the contents once, in anticipation of many reads
        if !self.lock().read_buffers.contains_key(&ino) {
            let node = self.get_by_id(&id).await?;
            if let (Node::Cloud(item), true) = (&node, person) {
                if !item.is_folder() {
                    crate::report::opened(&item.id, &item.name());
                }
            }
            let key = self.cache_key(&node);
            let contents = if !person && matches!(node, Node::Cloud(_)) {
                match self.at_hand(&node) {
                    Some(c) => c,
                    None => {
                        log::debug!("Not opening {} for a thumbnail maker or indexer", node.id());
                        return Err(Errno::EACCES);
                    }
                }
            } else {
                self.load_shared(&node).await?
            };
            let mut i = self.lock();
            i.read_buffers.insert(ino, contents);
            i.read_keys.insert(ino, key);
        }
        Ok(self.new_handle(ino))
    }

    fn cache_key(&self, node: &Node) -> Option<CacheKey> {
        match node {
            Node::Cloud(i) => Some((i.id.clone(), i.hash.clone(), self.mode())),
            _ => None, // Contents change; never reuse
        }
    }

    /// The document at a path inside the folder (relative to it), as
    /// named in the current view.
    pub async fn item_at(&self, path: &std::path::Path) -> Option<Arc<Item>> {
        let mut ino = 1u64; // The folder itself
        let mut found = None;
        for part in path.components() {
            use std::os::unix::ffi::OsStrExt;
            let std::path::Component::Normal(name) = part else { continue };
            let node = self.get_by_name(ino, name.as_bytes()).await.ok()??;
            let Node::Cloud(item) = node else { return None };
            ino = self.get_inode(&item.id);
            found = Some(item);
        }
        found.filter(|i| !i.is_folder())
    }

    /// Key for keeping this item's contents on disk, or None.
    fn disk_key(&self, item: &Item, mode: Mode) -> Option<String> {
        let settings = match mode {
            Mode::Meta => return None,
            Mode::Raw => json!({}),
            Mode::Annot | Mode::Orig => json!({
                "template_alpha": config::load().template_alpha,
                "renderer": render::RENDERER_VERSION,
                "templates": render::templates::local_fingerprint(),
                "cloud_templates": self.tree.templates_fingerprint(),
            }),
        };
        rendercache::make_key(item.hash.as_deref(), mode.name(), &settings)
    }

    /// Contents that need no download or render: a file that was just
    /// closed, or a saved copy on disk.
    fn at_hand(&self, node: &Node) -> Option<Arc<Vec<u8>>> {
        let Node::Cloud(item) = node else { return None };
        let key = self.cache_key(node)?;
        {
            let i = self.lock();
            if let Some((_, contents, _)) = i.recent.iter().find(|(k, _, _)| *k == key) {
                return Some(contents.clone());
            }
        }
        rendercache::get(self.disk_key(item, key.2).as_deref()).map(Arc::new)
    }

    /// Load contents, reusing a file that was just closed, or one that is
    /// already being loaded for another open.
    async fn load_shared(&self, node: &Node) -> Loaded {
        let Node::Cloud(item) = node else {
            return self.load(node).await;
        };
        let key = self.cache_key(node).unwrap();
        let cell = {
            let mut i = self.lock();
            i.failed.retain(|_, (_, _, when)| when.elapsed().as_secs() <= FAILED_SECONDS);
            if let Some((name, error, _)) = i.failed.get(&key).cloned() {
                drop(i);
                log::debug!("Not drawing {name} again, it failed a moment ago");
                // Only shown once in a while, like the first time
                status().notify_report(&format!("Could not show {name}"), &error, &format!("render {}", item.id), &item.id);
                return Err(Errno::EIO);
            }
            i.recent.retain(|(_, _, closed)| closed.elapsed().as_secs() <= RECENT_SECONDS);
            if let Some(pos) = i.recent.iter().position(|(k, _, _)| *k == key) {
                let (_, contents, _) = i.recent.remove(pos).unwrap();
                log::debug!("Reusing recently closed {}", item.name());
                return Ok(contents);
            }
            i.loading.entry(key.clone()).or_insert_with(|| Arc::new(OnceCell::new())).clone()
        };
        let mode = key.2;
        let result = cell
            .get_or_try_init(|| async {
                let disk_key = self.disk_key(item, mode);
                if let Some(cached) = rendercache::get(disk_key.as_deref()) {
                    log::debug!("Using saved copy of {}", item.name());
                    return Ok(Arc::new(cached));
                }
                let contents = self.load_with_notice(node).await?;
                let limit = (config::load().documents_mb.max(0) as u64) * 1024 * 1024;
                let data = contents.clone();
                let _ = tokio::task::spawn_blocking(move || rendercache::put(disk_key.as_deref(), &data, limit)).await;
                Ok(contents)
            })
            .await
            .cloned();
        self.lock().loading.remove(&key);
        result
    }

    /// Load a file's contents.  If that takes a while, say so in a
    /// notification, and say again when it is ready.
    async fn load_with_notice(&self, node: &Node) -> Loaded {
        let name = match node {
            Node::Cloud(i) => i.name(),
            _ => return self.load(node).await,
        };
        let started = Instant::now();
        let load = self.load(node);
        tokio::pin!(load);
        let mut slow = false;
        let result = tokio::select! {
            r = &mut load => r,
            _ = tokio::time::sleep(SLOW_OPEN) => {
                slow = true;
                status().notify(&format!("Opening \"{name}\"…"), "This can take a moment.");
                load.await
            }
        };
        if slow && result.is_ok() {
            status().notify_keyed(
                &format!("\"{name}\" is ready"),
                &format!("Took {:.0} s.", started.elapsed().as_secs_f64()),
                false,
                Some("complete"),
                None,
            );
        }
        result
    }

    async fn load(&self, node: &Node) -> Loaded {
        let item = match node {
            Node::Mode => return Ok(Arc::new(format!("{}\n", self.mode()).into_bytes())),
            Node::Virtual(_, Virtual::File { data, .. }) => return Ok(Arc::new(data.clone())),
            Node::Virtual(..) => return Err(Errno::EISDIR),
            Node::Pending(_) => return Ok(Arc::new(Vec::new())),
            Node::Cloud(i) => i.clone(),
        };
        let name = item.name();
        crate::report::trying(&item.id);
        let busy = status().busy(&format!("Opening {name}"));
        let mode = self.mode();
        let cloud_err = |e: CloudError| {
            if e.is_offline() {
                // Not a broken document: nothing to report
                status().offline();
                status().notify_keyed(&format!("Can't open {name}"), "rM Drive is offline.", false, None, Some(&format!("offline {}", item.id)));
                return Errno::from_i32(libc::EREMOTEIO);
            }
            log::error!("Could not download {name}: {e}");
            crate::report::problem(&item.id, &name, &format!("Could not download it: {e}"));
            status().notify_report(&format!("Could not download {name}"), &e.to_string(), &format!("download {}", item.id), &item.id);
            Errno::from_i32(libc::EREMOTEIO)
        };
        let data = match mode {
            Mode::Meta => {
                let mut s = serde_json::to_string_pretty(&item.describe()).unwrap_or_default();
                s.push('\n');
                s.into_bytes()
            }
            Mode::Raw => self.tree.raw(&item).await.map_err(cloud_err)?,
            Mode::Annot | Mode::Orig if mode == Mode::Annot || item.file_type() == DocType::Notes => {
                let alpha = config::load().template_alpha;
                let busy = Arc::new(busy);
                let progress_busy = busy.clone();
                let n = name.clone();
                let progress: Box<dyn Fn(f64) + Send> =
                    Box::new(move |pct| progress_busy.set(&format!("Opening {n} · {pct:.0}%")));
                let result = self.tree.annotated(&item, alpha, Some(progress)).await;
                drop(busy);
                match result {
                    Ok(d) => d,
                    Err(AnnotatedError::Cloud(e)) => return Err(cloud_err(e)),
                    Err(AnnotatedError::Render(e)) => {
                        log::error!("{e}");
                        crate::report::problem(&item.id, &name, &e);
                        if let Some(key) = self.cache_key(node) {
                            self.lock().failed.insert(key, (name.clone(), e.clone(), Instant::now()));
                        }
                        status().notify_report(&format!("Could not show {name}"), &e, &format!("render {}", item.id), &item.id);
                        return Err(Errno::EIO);
                    }
                }
            }
            _ => self.tree.contents(&item).await.map_err(cloud_err)?,
        };
        Ok(Arc::new(data))
    }

    fn read(&self, fh: u64, offset: u64, size: u32) -> Result<Vec<u8>, Errno> {
        let mut i = self.lock();
        let Some(contents) = i.read_buffers.get(&fh).cloned() else {
            log::error!("Trying to read from {fh}, but no buffer available");
            return Err(Errno::ENODATA);
        };
        let start = (offset as usize).min(contents.len());
        let end = start.saturating_add(size as usize).min(contents.len());
        // Due to inaccurate size estimates, some programs keep reading past
        // the end of the file.  An error after the first empty read tells
        // them to stop.
        if start == end {
            i.prev_read_fail_count += 1;
            if i.prev_read_fail_count > 1 {
                return Err(Errno::ENODATA);
            }
        } else {
            i.prev_read_fail_count = 0;
        }
        Ok(contents[start..end].to_vec())
    }

    async fn create(&self, parent: u64, name: &[u8]) -> Result<(FileHandle, FileAttr), Errno> {
        if self.get_by_name(parent, name).await?.is_some() {
            return Err(Errno::EEXIST);
        }
        let parent_id = self.get_id(parent)?;
        let display = String::from_utf8_lossy(name).into_owned();
        if parent_id.starts_with(DESKTOP_TRASH_PREFIX) {
            let id = format!("{DESKTOP_TRASH_PREFIX}file:{}", uuid::Uuid::new_v4());
            {
                let mut i = self.lock();
                i.virtual_items.insert(
                    id.clone(),
                    Virtual::File { name: display, parent: parent_id.clone(), data: Vec::new(), mtime: now_ts() },
                );
                if let Some(Virtual::Dir { children, .. }) = i.virtual_items.get_mut(&parent_id) {
                    children.push(id.clone());
                }
            }
            let ino = self.get_inode(&id);
            let fh = self.new_handle(ino);
            return Ok((fh, self.getattr(ino).await?));
        }
        let full = display.replace('\u{2215}', "/");
        let (mut basename, mut ext) = match full.rfind('.') {
            Some(p) => (full[..p].to_string(), full[p + 1..].to_string()),
            None => (String::new(), full.clone()),
        };
        if basename.is_empty() {
            basename = ext;
            ext = String::new();
        }
        if !ext.is_empty() && !["pdf", "epub", "zip", "rmdoc", "docx"].contains(&ext.to_lowercase().as_str()) {
            // Refuse straight away, so the copy fails visibly
            log::warn!("Refusing to create {display}: only PDF, EPUB and DOCX files can be uploaded");
            if !name.starts_with(b".") {
                status().notify_keyed(
                    &format!("Cannot upload {display}"),
                    "Only PDF, EPUB, DOCX (with LibreOffice) and reMarkable document (.rmdoc or raw .zip) files can be uploaded.",
                    false,
                    None,
                    Some(&format!("refuse {display}")),
                );
            }
            return Err(Errno::EPERM);
        }
        if ext.is_empty() {
            log::warn!("Trying to create file {display}.  If this is not a PDF or EPUB file, it will fail.");
        }
        let doc = Item::new(&basename, &parent_id, Kind::Document);
        let ino = self.get_inode(&doc.id);
        log::debug!("Created {basename} for {display}, with inode {ino} and ID {}", doc.id);
        self.lock().write_buffers.insert(ino, (doc, Vec::new()));
        let fh = self.new_handle(ino);
        Ok((fh, self.getattr(ino).await?))
    }

    async fn write(&self, fh: u64, offset: u64, data: &[u8]) -> Result<u32, Errno> {
        let id = self.get_id(fh)?;
        if id == MODE_ID {
            let command = String::from_utf8_lossy(data).trim().to_lowercase();
            if command == "refresh" {
                self.tree.invalidate();
                return Ok(data.len() as u32);
            }
            let mode = Mode::parse(&command).ok_or(Errno::EINVAL)?;
            self.set_mode(mode);
            return Ok(data.len() as u32);
        }
        let mut i = self.lock();
        if let Some(Virtual::File { data: buf, mtime, .. }) = i.virtual_items.get_mut(&id) {
            splice(buf, offset as usize, data);
            *mtime = now_ts();
            return Ok(data.len() as u32);
        }
        if let Some((_, buf)) = i.write_buffers.get_mut(&fh) {
            splice(buf, offset as usize, data);
            return Ok(data.len() as u32);
        }
        Err(Errno::EPERM)
    }

    /// Whether files written to the folder are still being uploaded.
    pub fn uploading(&self) -> bool {
        !self.lock().uploading.is_empty()
    }

    async fn release(&self, fh: u64) -> Result<(), Errno> {
        let pending = {
            let mut i = self.lock();
            let count = i.fh_count.entry(fh).or_default();
            *count = count.saturating_sub(1);
            if *count > 0 {
                log::debug!("Decremented count on inode {fh}");
                return Ok(());
            }
            if let Some(contents) = i.read_buffers.remove(&fh) {
                if let Some(Some(key)) = i.read_keys.remove(&fh) {
                    i.recent.push_back((key, contents, Instant::now()));
                    while i.recent.len() > RECENT_MAX {
                        i.recent.pop_front();
                    }
                }
            }
            let pending = i.write_buffers.remove(&fh);
            if let Some((doc, _)) = &pending {
                i.uploading.insert(fh, doc.clone());
            }
            pending
        };
        let Some((doc, data)) = pending else { return Ok(()) };
        let result = self.upload(&doc, data).await;
        self.lock().uploading.remove(&fh);
        result
    }

    async fn upload(&self, doc: &Item, data: Vec<u8>) -> Result<(), Errno> {
        let name = doc.name();
        let kind = if data.starts_with(b"%PDF") {
            DocType::Pdf
        } else if data.len() >= 38 && data[..100.min(data.len())].windows(28).any(|w| w == b"mimetypeapplication/epub+zip") {
            DocType::Epub
        } else if data.starts_with(b"PK") {
            if crate::convert::looks_like_docx(&data) {
                let _busy = status().busy(&format!("Converting {name}"));
                return match crate::convert::to_pdf("docx", &data).await {
                    // Boxed, because an async function cannot call itself
                    // recursively otherwise.
                    Ok(pdf) => Box::pin(self.upload(doc, pdf)).await,
                    Err(e) => {
                        log::error!("Cannot convert {name}: {e}");
                        if e.is_not_installed() {
                            status().notify_keyed(&format!("Upload failed: {name}"), "Uploading DOCX files needs LibreOffice (soffice) installed.", true, None, None);
                        } else {
                            status().notify_keyed(&format!("Upload failed: {name}"), &e.to_string(), true, None, None);
                        }
                        Err(Errno::EIO)
                    }
                };
            }
            let _busy = status().busy(&format!("Uploading {name}"));
            return match self.tree.import_raw(doc, &data).await {
                Ok(()) => {
                    status().notify_keyed(&format!("Uploaded {name}"), "With handwriting.  Appears after the next sync.", false, Some("complete"), None);
                    Ok(())
                }
                Err(ImportError::Invalid(e)) => {
                    log::error!("Cannot import {name}: {e}");
                    status().notify_keyed(&format!("Upload failed: {name}"), &format!("This zip is not a reMarkable document ({e})."), true, None, None);
                    Err(Errno::EIO)
                }
                Err(ImportError::Cloud(e)) => {
                    log::error!("API Error: {e}");
                    if e.is_offline() {
                        status().offline();
                    }
                    status().notify_keyed(&format!("Upload failed: {name}"), &e.to_string(), true, None, None);
                    Err(Errno::from_i32(libc::EREMOTEIO))
                }
            };
        } else {
            log::error!("Error: Not a PDF or EPUB file (file was {name})");
            status().notify_keyed(&format!("Upload failed: {name}"), "Only PDF, EPUB and DOCX files can be uploaded to the reMarkable.", true, None, None);
            return Err(Errno::EIO);
        };
        let _busy = status().busy(&format!("Uploading {name}"));
        match self.tree.upload_document(doc, data, kind).await {
            Ok(()) => {
                status().notify_keyed(&format!("Uploaded {name}"), "Appears on your reMarkable after the next sync.", false, Some("complete"), None);
                Ok(())
            }
            Err(e) => {
                log::error!("API Error: {e}");
                if e.is_offline() {
                    status().offline();
                }
                status().notify_keyed(&format!("Upload failed: {name}"), &e.to_string(), true, None, None);
                Err(Errno::from_i32(libc::EREMOTEIO))
            }
        }
    }

    async fn rename(&self, parent: u64, name: &[u8], new_parent: u64, new_name: &[u8]) -> Result<(), Errno> {
        log::debug!("Renaming {:?} to {:?}", String::from_utf8_lossy(name), String::from_utf8_lossy(new_name));
        let node = self.get_by_name(parent, name).await?.ok_or(Errno::ENOENT)?;
        let target = self.get_by_id(&self.get_id(new_parent)?).await?;
        if node.in_desktop_trash() || target.in_desktop_trash() {
            return self.rename_desktop_trash(&node, &target, new_name).await;
        }
        let Node::Cloud(item) = &node else { return Err(Errno::EPERM) };
        if item.is_virtual() {
            return Err(Errno::EPERM);
        }
        let mut basename = String::from_utf8_lossy(new_name).replace('\u{2215}', "/");
        if !item.is_folder() {
            if let Some(p) = basename.rfind('.') {
                basename.truncate(p);
            }
        }
        if parent != new_parent && self.get_by_name(new_parent, new_name).await?.is_some() {
            return Err(Errno::EEXIST);
        }
        let _busy = status().busy(&format!("Renaming {}", item.name()));
        self.tree.rename(item, &basename, &target.id()).await.map_err(|_| Errno::from_i32(libc::EREMOTEIO))
    }

    async fn rename_desktop_trash(&self, node: &Node, target: &Node, new_name: &[u8]) -> Result<(), Errno> {
        let name = String::from_utf8_lossy(new_name).into_owned();
        let target_id = target.id();
        if let (Node::Virtual(id, Virtual::File { .. }), true) = (node, target.in_desktop_trash()) {
            // Bookkeeping files moving around inside the desktop trash
            let mut i = self.lock();
            let old_parent = node.parent().unwrap_or_default();
            if let Some(Virtual::Dir { children, .. }) = i.virtual_items.get_mut(&old_parent) {
                children.retain(|c| c != id);
            }
            let others: Vec<String> = match i.virtual_items.get(&target_id) {
                Some(Virtual::Dir { children, .. }) => children
                    .iter()
                    .filter(|c| i.virtual_items.get(*c).is_some_and(|v| v.name() == name))
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            for o in &others {
                i.virtual_items.remove(o);
            }
            if let Some(Virtual::Dir { children, .. }) = i.virtual_items.get_mut(&target_id) {
                children.retain(|c| !others.contains(c));
                children.push(id.clone());
            }
            if let Some(Virtual::File { name: n, parent, .. }) = i.virtual_items.get_mut(id) {
                *n = name;
                *parent = target_id;
            }
            return Ok(());
        }
        if let (Node::Cloud(item), true) = (node, target_id.ends_with("/files")) {
            if !item.is_virtual() {
                // "Move to trash": put it in the reMarkable trash instead
                log::info!("Moving {} to the reMarkable trash", item.name());
                let _busy = status().busy(&format!("Moving {} to the trash", item.name()));
                return self.tree.delete(item).await.map_err(|e| {
                    status().notify_keyed(&format!("Could not delete {}", item.name()), &e.to_string(), true, None, None);
                    Errno::from_i32(libc::EREMOTEIO)
                });
            }
        }
        Err(Errno::EPERM)
    }

    async fn unlink(&self, parent: u64, name: &[u8]) -> Result<(), Errno> {
        let node = self.get_by_name(parent, name).await?.ok_or(Errno::ENOENT)?;
        match node {
            Node::Virtual(id, Virtual::File { parent, .. }) => {
                let mut i = self.lock();
                if let Some(Virtual::Dir { children, .. }) = i.virtual_items.get_mut(&parent) {
                    children.retain(|c| *c != id);
                }
                i.virtual_items.remove(&id);
                Ok(())
            }
            n if n.is_dir() => Err(Errno::EISDIR),
            Node::Cloud(item) if !item.is_virtual() => {
                let _busy = status().busy(&format!("Deleting {}", item.name()));
                self.tree.delete(&item).await.map_err(|_| Errno::from_i32(libc::EREMOTEIO))
            }
            _ => Err(Errno::EPERM),
        }
    }

    async fn rmdir(&self, parent: u64, name: &[u8]) -> Result<(), Errno> {
        let node = self.get_by_name(parent, name).await?.ok_or(Errno::ENOENT)?;
        if !node.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        if !self.children(&node).is_empty() {
            return Err(Errno::ENOTEMPTY);
        }
        match node {
            Node::Cloud(item) if !item.is_virtual() => {
                self.tree.delete(&item).await.map_err(|_| Errno::from_i32(libc::EREMOTEIO))
            }
            _ => Err(Errno::EPERM),
        }
    }

    async fn mkdir(&self, parent: u64, name: &[u8]) -> Result<FileAttr, Errno> {
        let folder = self.get_by_id(&self.get_id(parent)?).await?;
        let is_trash = folder.id() == ROOT_ID && is_desktop_trash_name(name);
        if is_trash || folder.in_desktop_trash() {
            if self.get_by_name(parent, name).await?.is_some() {
                return Err(Errno::EEXIST);
            }
            if folder.in_desktop_trash() {
                return Err(Errno::EPERM);
            }
            let id = self.make_desktop_trash(&String::from_utf8_lossy(name));
            return self.getattr(self.get_inode(&id)).await;
        }
        if self.get_by_name(parent, name).await?.is_some() {
            return Err(Errno::EEXIST);
        }
        let new = Item::new(&String::from_utf8_lossy(name), &folder.id(), Kind::Folder);
        {
            let _busy = status().busy(&format!("Creating {}", new.name()));
            self.tree.create_folder(&new).await.map_err(|_| Errno::from_i32(libc::EREMOTEIO))?;
        }
        self.getattr(self.get_inode(&new.id)).await
    }

    fn make_desktop_trash(&self, name: &str) -> String {
        let id = format!("{DESKTOP_TRASH_PREFIX}{name}");
        let mut i = self.lock();
        let mut children = Vec::new();
        for sub in ["files", "info"] {
            let cid = format!("{id}/{sub}");
            i.virtual_items.insert(cid.clone(), Virtual::Dir { name: sub.into(), parent: id.clone(), children: Vec::new() });
            children.push(cid);
        }
        i.virtual_items.insert(id.clone(), Virtual::Dir { name: name.into(), parent: ROOT_ID.into(), children });
        id
    }
}

fn splice(buf: &mut Vec<u8>, offset: usize, data: &[u8]) {
    if buf.len() < offset + data.len() {
        buf.resize(offset + data.len(), 0);
    }
    buf[offset..offset + data.len()].copy_from_slice(data);
}

/// The FUSE side: hands each request to a task on the runtime.
pub struct FuseHandler {
    pub fs: Arc<RmFs>,
    pub rt: tokio::runtime::Handle,
}

macro_rules! spawn {
    ($self:ident, $fs:ident, $body:expr) => {{
        let $fs = $self.fs.clone();
        $self.rt.spawn(async move { $body });
    }};
}

impl Filesystem for FuseHandler {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let name = name.as_bytes().to_vec();
        spawn!(self, fs, match fs.lookup(parent.0, &name).await {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(e),
        });
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        spawn!(self, fs, match fs.getattr(ino.0).await {
            Ok(a) => reply.attr(&TTL, &a),
            Err(e) => reply.error(e),
        });
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        _size: Option<u64>,
        _atime: Option<TimeOrNow>,
        _mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        _fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill: bool,
        reply: ReplyAttr,
    ) {
        // Called to truncate a file before writing to it.  Accepted, but
        // nothing changes.
        spawn!(self, fs, match fs.getattr(ino.0).await {
            Ok(a) => reply.attr(&TTL, &a),
            Err(e) => reply.error(e),
        });
    }

    fn mkdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, _mode: u32, _umask: u32, _o: fuser::Owner, reply: ReplyEntry) {
        let name = name.as_bytes().to_vec();
        spawn!(self, fs, match fs.mkdir(parent.0, &name).await {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(e),
        });
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let name = name.as_bytes().to_vec();
        spawn!(self, fs, match fs.unlink(parent.0, &name).await {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        });
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let name = name.as_bytes().to_vec();
        spawn!(self, fs, match fs.rmdir(parent.0, &name).await {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        });
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        _flags: RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        let name = name.as_bytes().to_vec();
        let newname = newname.as_bytes().to_vec();
        spawn!(self, fs, match fs.rename(parent.0, &name, newparent.0, &newname).await {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        });
    }

    fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        let person = !crate::requester::is_background(req.pid());
        spawn!(self, fs, match fs.open(ino.0, flags.0, person).await {
            // direct_io: the size we gave doesn't have to be right
            Ok(fh) => reply.opened(fh, FopenFlags::FOPEN_DIRECT_IO),
            Err(e) => reply.error(e),
        });
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock: Option<fuser::LockOwner>,
        reply: ReplyData,
    ) {
        match self.fs.read(fh.0, offset, size) {
            Ok(d) => reply.data(&d),
            Err(e) => reply.error(e),
        }
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _wf: WriteFlags,
        _flags: OpenFlags,
        _lock: Option<fuser::LockOwner>,
        reply: ReplyWrite,
    ) {
        let data = data.to_vec();
        spawn!(self, fs, match fs.write(fh.0, offset, &data).await {
            Ok(n) => reply.written(n),
            Err(e) => reply.error(e),
        });
    }

    fn flush(&self, _req: &Request, _ino: INodeNo, _fh: FileHandle, _lock: fuser::LockOwner, reply: ReplyEmpty) {
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock: Option<fuser::LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        spawn!(self, fs, match fs.release(fh.0).await {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(e),
        });
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        reply.opened(FileHandle(ino.0), FopenFlags::empty());
    }

    fn readdir(&self, _req: &Request, ino: INodeNo, _fh: FileHandle, offset: u64, mut reply: ReplyDirectory) {
        spawn!(self, fs, match fs.readdir(ino.0).await {
            Ok(entries) => {
                for (i, (ino, kind, name)) in entries.into_iter().enumerate().skip(offset as usize) {
                    if reply.add(INodeNo(ino), (i + 1) as u64, kind, OsStr::from_bytes(&name)) {
                        break;
                    }
                }
                reply.ok();
            }
            Err(e) => reply.error(e),
        });
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        // Longest allowed name: file managers refuse every name if this is 0.
        let blocks = (1u64 << 32) / 4096;
        reply.statfs(blocks, blocks, blocks, 10000, 10000, 4096, 255, 4096);
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        _flags: i32,
        _kill: bool,
        _owner: fuser::Owner,
        reply: ReplyCreate,
    ) {
        let name = name.as_bytes().to_vec();
        spawn!(self, fs, match fs.create(parent.0, &name).await {
            Ok((fh, attr)) => reply.created(&TTL, &attr, Generation(0), fh, FopenFlags::FOPEN_DIRECT_IO),
            Err(e) => reply.error(e),
        });
    }
}