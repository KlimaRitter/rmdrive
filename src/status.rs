//! What rM Drive is doing, for the tray icon and desktop notifications.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use tokio::sync::{mpsc, watch};

use crate::config::Mode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Ok,
    Busy,
    /// No network: nothing is wrong, we'll reconnect when it's back
    Offline,
    Error,
}

pub const OFFLINE_MESSAGE: &str = "Offline · will reconnect automatically";

/// Don't repeat the same keyed notification more often than this
const ERROR_REPEAT_SECONDS: u64 = 300;

#[derive(Clone, Debug)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub urgent: bool,
    pub sound: Option<String>,
    /// (action key, button label), for a button on the notification
    pub action: Option<(String, String)>,
}

struct Inner {
    state: State,
    message: String,
    tasks: BTreeMap<u64, String>,
    next_task: u64,
    mode: Option<Mode>,
    last_sync: Option<f64>,
    /// (commit, number of changes) when an update is available
    update: Option<(String, Option<u64>)>,
    last_keyed: HashMap<String, Instant>,
    notifier: Option<mpsc::UnboundedSender<Notification>>,
}

pub struct Status {
    inner: Mutex<Inner>,
    changed: watch::Sender<u64>,
}

static STATUS: OnceLock<Status> = OnceLock::new();

pub fn status() -> &'static Status {
    STATUS.get_or_init(|| Status {
        inner: Mutex::new(Inner {
            state: State::Starting,
            message: "Connecting to the reMarkable Cloud".into(),
            tasks: BTreeMap::new(),
            next_task: 0,
            mode: None,
            last_sync: None,
            update: None,
            last_keyed: HashMap::new(),
            notifier: None,
        }),
        changed: watch::channel(0).0,
    })
}

/// Work under way, shown while this guard lives.
pub struct Busy {
    key: u64,
}

impl Busy {
    pub fn set(&self, description: &str) {
        let s = status();
        let changed = {
            let mut i = s.lock();
            match i.tasks.get_mut(&self.key) {
                Some(d) if d != description => {
                    *d = description.to_string();
                    true
                }
                _ => false,
            }
        };
        if changed {
            s.bump();
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let s = status();
        s.lock().tasks.remove(&self.key);
        s.bump();
    }
}

impl Status {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bump(&self) {
        self.changed.send_modify(|v| *v += 1);
    }

    /// Tell listeners that something they show may have changed.
    pub fn changed(&self) {
        self.bump();
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn set_notifier(&self, sender: Option<mpsc::UnboundedSender<Notification>>) {
        self.lock().notifier = sender;
    }

    pub fn connected(&self) {
        let changed = {
            let mut i = self.lock();
            if matches!(i.state, State::Starting | State::Error | State::Offline) {
                i.state = State::Ok;
                i.message = "Connected".into();
                true
            } else {
                false
            }
        };
        if changed {
            self.bump();
        }
    }

    /// The file list was just checked against the cloud.
    pub fn synced(&self) {
        self.lock().last_sync = Some(crate::cloud::api::now_ts());
        self.connected();
        self.bump();
    }

    pub fn set_update(&self, update: Option<(String, Option<u64>)>) {
        let changed = {
            let mut i = self.lock();
            if i.update != update {
                i.update = update;
                true
            } else {
                false
            }
        };
        if changed {
            self.bump();
        }
    }

    pub fn update(&self) -> Option<(String, Option<u64>)> {
        self.lock().update.clone()
    }

    pub fn last_sync(&self) -> Option<f64> {
        self.lock().last_sync
    }

    /// Something went wrong talking to the cloud.
    pub fn error(&self, message: &str, notify: bool) {
        {
            let mut i = self.lock();
            i.state = State::Error;
            i.message = message.into();
        }
        self.bump();
        if notify {
            self.notify_keyed("rM Drive problem", message, true, None, Some(message));
        }
    }

    /// The cloud can't be reached because there's no network.  Shown calmly,
    /// and announced once when it happens rather than at every attempt.
    pub fn offline(&self) {
        let was = {
            let mut i = self.lock();
            let was = i.state;
            i.state = State::Offline;
            i.message = OFFLINE_MESSAGE.into();
            was
        };
        if was == State::Offline {
            return;
        }
        log::info!("Offline");
        self.bump();
        // Not at startup: there's nothing to interrupt yet, and the tray says it
        if was != State::Starting {
            self.notify_keyed("rM Drive is offline", "It will reconnect automatically.", false, None, Some("offline"));
        }
    }

    pub fn is_offline(&self) -> bool {
        self.lock().state == State::Offline
    }

    /// A failed cloud request: offline, or a real problem.
    pub fn cloud_error(&self, e: &crate::cloud::api::CloudError, notify: bool) {
        if e.is_offline() {
            self.offline();
        } else {
            self.error(&format!("Problem with the reMarkable Cloud: {e}"), notify);
        }
    }

    pub fn busy(&self, description: &str) -> Busy {
        let key = {
            let mut i = self.lock();
            let key = i.next_task;
            i.next_task += 1;
            i.tasks.insert(key, description.into());
            key
        };
        self.bump();
        Busy { key }
    }

    pub fn set_mode(&self, mode: Mode) {
        self.lock().mode = Some(mode);
        self.bump();
    }

    #[allow(dead_code)]
    pub fn mode(&self) -> Option<Mode> {
        self.lock().mode
    }

    pub fn notify(&self, title: &str, body: &str) {
        self.notify_keyed(title, body, false, None, None)
    }

    /// Show a desktop notification.  With a `key`, identical notifications
    /// are not repeated for a while.  `sound` names a sound from the
    /// desktop's sound theme; urgent ones get a warning sound.
    pub fn notify_keyed(&self, title: &str, body: &str, urgent: bool, sound: Option<&str>, key: Option<&str>) {
        self.notify_with_action(title, body, urgent, sound, key, None)
    }

    /// A notification about a document that didn't open, with a button to
    /// report it.
    pub fn notify_report(&self, title: &str, body: &str, key: &str, doc_id: &str) {
        let action = (format!("{}{doc_id}", crate::report::ACTION_PREFIX), "Report broken file…".to_string());
        self.notify_with_action(title, body, false, None, Some(key), Some(action))
    }

    fn notify_with_action(
        &self,
        title: &str,
        body: &str,
        urgent: bool,
        sound: Option<&str>,
        key: Option<&str>,
        action: Option<(String, String)>,
    ) {
        let sender = {
            let mut i = self.lock();
            if let Some(k) = key {
                if let Some(last) = i.last_keyed.get(k) {
                    if last.elapsed().as_secs() < ERROR_REPEAT_SECONDS {
                        return;
                    }
                }
                i.last_keyed.insert(k.into(), Instant::now());
            }
            i.notifier.clone()
        };
        log::info!("{title}: {body}");
        let sound = sound.map(str::to_string).or_else(|| urgent.then(|| "dialog-warning".to_string()));
        if let Some(s) = sender {
            let _ = s.send(Notification { title: title.into(), body: body.into(), urgent, sound, action });
        }
    }

    /// (state, one-line description) as shown in the tray.
    pub fn summary(&self) -> (State, String) {
        let i = self.lock();
        if matches!(i.state, State::Error | State::Offline) {
            return (i.state, i.message.clone());
        }
        if let Some(t) = i.tasks.values().next() {
            return (State::Busy, t.clone());
        }
        (i.state, i.message.clone())
    }

    /// Descriptions of all work under way, oldest first.
    pub fn activities(&self) -> Vec<String> {
        self.lock().tasks.values().cloned().collect()
    }
}

/// "just now", "5 min ago", ... for a Unix time in the past.
pub fn ago(stamp: f64) -> String {
    let minutes = ((crate::cloud::api::now_ts() - stamp) / 60.0).floor() as i64;
    if minutes < 1 {
        return "just now".into();
    }
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    if minutes < 48 * 60 {
        return format!("{} h ago", minutes / 60);
    }
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let dt = time::OffsetDateTime::from_unix_timestamp(stamp as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
        .to_offset(offset);
    dt.format(time::macros::format_description!("[day] [month repr:short] [year]"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_is_calm_and_announced_once() {
        let s = status();
        let (tx, mut rx) = mpsc::unbounded_channel();
        s.set_notifier(Some(tx));
        s.connected();
        s.offline();
        s.offline();
        s.offline();
        assert_eq!(s.summary(), (State::Offline, OFFLINE_MESSAGE.to_string()));
        let n = rx.try_recv().expect("one notification");
        assert!(!n.urgent);
        assert!(!n.body.contains("http"));
        assert!(rx.try_recv().is_err(), "repeated offline polls must not notify again");
        s.connected();
        assert_eq!(s.summary().0, State::Ok);
        s.set_notifier(None);
    }
}
