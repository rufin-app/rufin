use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::{
    Event, EventKind, RecursiveMode, Watcher,
    event::{ModifyKind, RenameMode},
};
use tracing::warn;

use crate::source::LIVE_CHANGE_LIMIT;
use crate::{LocalLiveChange, SourceError, SourceResult};

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const DEBOUNCE: Duration = Duration::from_secs(2);
const FAILED_ROOT_RETRY: Duration = Duration::from_secs(60);
const ROOT_CHECK: Duration = Duration::from_secs(5);
const ROOT_REMOVED: &str = "A Local music folder was removed.";
const FEED_RETRY_MIN: Duration = Duration::from_secs(5);
const FEED_RETRY_MAX: Duration = Duration::from_secs(60);

pub struct LocalChangeFeed {
    roots: Vec<PathBuf>,
    links: Arc<super::Links>,
    /// The folders the system's file watch limit keeps from being watched.
    unwatched: tokio::sync::watch::Sender<BTreeSet<PathBuf>>,
}

impl LocalChangeFeed {
    pub fn new(
        roots: Vec<PathBuf>,
        links: Arc<super::Links>,
        unwatched: tokio::sync::watch::Sender<BTreeSet<PathBuf>>,
    ) -> Self {
        Self {
            roots,
            links,
            unwatched,
        }
    }

    /// Notes whether the watch limit kept the folders a watch on `target` serves from being
    /// watched: a folder, or the files the watch on their folder serves.
    fn limited(&self, target: &std::path::Path, error: Option<&notify::Error>) {
        let limited =
            error.is_some_and(|error| matches!(error.kind, notify::ErrorKind::MaxFilesWatch));
        let served = self.roots.iter().filter(|root| {
            root.as_path() == target || root.parent() == Some(target) && root.is_file()
        });
        self.unwatched.send_if_modified(|unwatched| {
            served.fold(false, |changed, root| {
                changed
                    | if limited {
                        unwatched.insert(root.clone())
                    } else {
                        unwatched.remove(root)
                    }
            })
        });
    }

    pub fn listen_forever(
        &self,
        on_ready: &mut dyn FnMut(bool) -> bool,
        on_change: &mut dyn FnMut(LocalLiveChange) -> bool,
        should_stop: &dyn Fn() -> bool,
    ) -> SourceResult<()> {
        let mut delay = FEED_RETRY_MIN;
        let mut reconnecting = false;
        while !should_stop() {
            let mut ready = false;
            let result = self.listen(
                reconnecting,
                &mut |recovered| {
                    ready = true;
                    on_ready(recovered)
                },
                on_change,
                should_stop,
            );
            if should_stop() {
                return Ok(());
            }
            if let Err(error) = result {
                warn!(%error, "Local library change feed disconnected");
                // What ended a running feed may have taken a folder away, which reading the
                // folders again finds.
                if ready && !on_change(LocalLiveChange::Rescan) {
                    return Ok(());
                }
            }
            reconnecting = true;
            if !wait_before_retry(delay, should_stop) {
                return Ok(());
            }
            delay = delay.saturating_mul(2).min(FEED_RETRY_MAX);
        }
        Ok(())
    }

    /// Run the one blocking filesystem feed.
    ///
    /// Rufin owns the source-session cancellation token and sends each result
    /// through Local's automatic/exact inventory operation.
    pub fn listen(
        &self,
        reconnecting: bool,
        on_ready: &mut dyn FnMut(bool) -> bool,
        on_change: &mut dyn FnMut(LocalLiveChange) -> bool,
        should_stop: &dyn Fn() -> bool,
    ) -> SourceResult<()> {
        let (messages, receiver) = mpsc::sync_channel(LIVE_CHANGE_LIMIT);
        let overflow = Arc::new(AtomicBool::new(false));
        let callback_overflow = Arc::clone(&overflow);
        let roots = self.roots.iter().cloned().collect::<HashSet<_>>();
        let links = Arc::clone(&self.links);
        let listener = std::thread::current();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let message = match event {
                // A deleted or moved root takes its watch along; the feed reconnects to watch
                // what returns at its path.
                Ok(event)
                    if matches!(
                        event.kind,
                        EventKind::Remove(_)
                            | EventKind::Modify(ModifyKind::Name(RenameMode::From))
                    ) && event.paths.iter().any(|path| roots.contains(path)) =>
                {
                    FeedMessage::Failed(ROOT_REMOVED.to_string())
                }
                Ok(mut event) if !matches!(event.kind, EventKind::Access(_)) => {
                    if !event.paths.is_empty() {
                        event.paths.retain(|path| {
                            path.ancestors().any(|ancestor| roots.contains(ancestor))
                                || links.listed(path).is_some()
                        });
                        if event.paths.is_empty() {
                            return;
                        }
                    }
                    let Some(change) = event_evidence(event) else {
                        return;
                    };
                    FeedMessage::Change(change)
                }
                Ok(_) => return,
                Err(error) => FeedMessage::Failed(error.to_string()),
            };
            if admit_feed_message(&messages, &callback_overflow, message) {
                listener.unpark();
            }
        })
        .map_err(feed_error)?;

        // What each watch was set on, to see when something else is at its path.
        let mut watched = Vec::new();
        let mut failed_roots = Vec::new();
        for (root, mode) in watch_targets(&self.roots) {
            match watcher.watch(&root, mode) {
                Ok(()) => {
                    self.limited(&root, None);
                    let identity = watched_identity(&root);
                    watched.push((root, identity));
                }
                Err(error) => {
                    warn!(%error, root = %root.display(), "failed to watch Local music folder");
                    self.limited(&root, Some(&error));
                    failed_roots.push((root, mode));
                }
            }
        }
        if watched.is_empty() {
            return Err(SourceError::Other(
                "No Local music folder could be watched.".to_string(),
            ));
        }
        if !on_ready(reconnecting) {
            return Ok(());
        }

        let mut retry_failed_roots_at = Instant::now() + FAILED_ROOT_RETRY;
        let mut check_roots_at = Instant::now() + ROOT_CHECK;
        // The folders that followed links lead to, each watched as a root is.
        let mut followed = std::collections::BTreeSet::new();
        let mut generation = None;
        while !should_stop() {
            if generation != Some(self.links.generation()) {
                generation = Some(self.links.generation());
                let folders = self.links.folders();
                for folder in followed.difference(&folders) {
                    let _ = watcher.unwatch(folder);
                }
                for folder in folders.difference(&followed) {
                    if let Err(error) = watcher.watch(folder, RecursiveMode::Recursive) {
                        warn!(%error, folder = %folder.display(), "failed to watch a linked Local music folder");
                    }
                }
                followed = folders;
            }
            match wait_for_message(&receiver, &overflow, POLL_INTERVAL, should_stop) {
                FeedWait::Message(FeedMessage::Change(mut evidence)) => {
                    loop {
                        match wait_for_message(&receiver, &overflow, DEBOUNCE, should_stop) {
                            FeedWait::Message(FeedMessage::Change(incoming)) => {
                                evidence = evidence.merge(incoming);
                            }
                            FeedWait::Message(FeedMessage::Failed(error)) => {
                                return Err(SourceError::Other(error));
                            }
                            FeedWait::TimedOut => break,
                            FeedWait::Stopped => return Ok(()),
                            FeedWait::Disconnected => {
                                return Err(SourceError::Other(
                                    "Local music watcher disconnected.".to_string(),
                                ));
                            }
                        }
                    }
                    if !on_change(evidence) {
                        return Ok(());
                    }
                }
                FeedWait::Message(FeedMessage::Failed(error)) => {
                    return Err(SourceError::Other(error));
                }
                FeedWait::TimedOut => {}
                FeedWait::Stopped => return Ok(()),
                FeedWait::Disconnected => {
                    return Err(SourceError::Other(
                        "Local music watcher disconnected.".to_string(),
                    ));
                }
            }

            // A renamed parent or a new mount leaves the watch on a folder that is no longer at
            // the root's path, and no event says so.
            if Instant::now() >= check_roots_at {
                if watched
                    .iter()
                    .any(|(root, identity)| watched_identity(root) != *identity)
                {
                    return Err(SourceError::Other(ROOT_REMOVED.to_string()));
                }
                check_roots_at = Instant::now() + ROOT_CHECK;
            }

            if !failed_roots.is_empty() && Instant::now() >= retry_failed_roots_at {
                let mut still_failed = Vec::new();
                let mut recovered = false;
                for (root, mode) in failed_roots.drain(..) {
                    if should_stop() {
                        return Ok(());
                    }
                    match watcher.watch(&root, mode) {
                        Ok(()) => {
                            recovered = true;
                            self.limited(&root, None);
                            let identity = watched_identity(&root);
                            watched.push((root, identity));
                        }
                        Err(error) => {
                            warn!(%error, root = %root.display(), "failed to retry Local music folder");
                            self.limited(&root, Some(&error));
                            still_failed.push((root, mode));
                        }
                    }
                }
                failed_roots = still_failed;
                retry_failed_roots_at = Instant::now() + FAILED_ROOT_RETRY;
                if recovered && !on_change(LocalLiveChange::Rescan) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

fn wait_before_retry(delay: Duration, should_stop: &dyn Fn() -> bool) -> bool {
    let deadline = Instant::now() + delay;
    while !should_stop() {
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::park_timeout(POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
    }
    false
}

enum FeedMessage {
    Change(LocalLiveChange),
    Failed(String),
}

enum FeedWait {
    Message(FeedMessage),
    TimedOut,
    Stopped,
    Disconnected,
}

fn admit_feed_message(
    messages: &mpsc::SyncSender<FeedMessage>,
    overflow: &AtomicBool,
    message: FeedMessage,
) -> bool {
    match messages.try_send(message) {
        Ok(()) => true,
        Err(mpsc::TrySendError::Full(_)) => {
            overflow.store(true, Ordering::Release);
            true
        }
        Err(mpsc::TrySendError::Disconnected(_)) => false,
    }
}

fn wait_for_message(
    receiver: &mpsc::Receiver<FeedMessage>,
    overflow: &AtomicBool,
    timeout: Duration,
    should_stop: &dyn Fn() -> bool,
) -> FeedWait {
    let deadline = Instant::now() + timeout;
    loop {
        if should_stop() {
            return FeedWait::Stopped;
        }
        if overflow.swap(false, Ordering::AcqRel) {
            return FeedWait::Message(FeedMessage::Change(LocalLiveChange::Rescan));
        }
        match receiver.try_recv() {
            Ok(message) => return FeedWait::Message(message),
            Err(mpsc::TryRecvError::Disconnected) => return FeedWait::Disconnected,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let now = Instant::now();
        if now >= deadline {
            return FeedWait::TimedOut;
        }
        std::thread::park_timeout(deadline.saturating_duration_since(now));
    }
}

/// What is at a watched path: nothing, or on Unix which folder or file.
fn watched_identity(path: &std::path::Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        Some((0, 0))
    }
}

fn watch_targets(roots: &[PathBuf]) -> std::collections::BTreeMap<PathBuf, RecursiveMode> {
    let mut targets = std::collections::BTreeMap::new();
    for root in roots {
        let (path, mode) = if root.is_file() {
            (root.parent().unwrap_or(root), RecursiveMode::NonRecursive)
        } else {
            (root.as_path(), RecursiveMode::Recursive)
        };
        targets
            .entry(path.to_path_buf())
            .and_modify(|existing| {
                if mode == RecursiveMode::Recursive {
                    *existing = mode;
                }
            })
            .or_insert(mode);
    }
    targets
}

fn feed_error(error: notify::Error) -> SourceError {
    SourceError::Other(error.to_string())
}

fn event_evidence(mut event: Event) -> Option<LocalLiveChange> {
    if !event.need_rescan()
        && event
            .paths
            .iter()
            .any(|path| super::super::metadata::is_working_copy(path))
    {
        event
            .paths
            .retain(|path| !super::super::metadata::is_working_copy(path));
        if event.paths.is_empty() {
            return None;
        }
        // Replacing a tag-edit copy changes the original file, not its media URI.
        event.kind = EventKind::Modify(ModifyKind::Any);
    }
    let complete_required = event.need_rescan()
        || event.paths.is_empty()
        || event.paths.len() > LIVE_CHANGE_LIMIT
        || matches!(event.kind, EventKind::Other);
    if complete_required {
        return Some(LocalLiveChange::Rescan);
    }
    let rename = matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both))
    ) && event.paths.len() == 2;
    let renames = rename
        .then(|| (event.paths[0].clone(), event.paths[1].clone()))
        .into_iter()
        .collect();
    Some(LocalLiveChange::Paths {
        paths: event.paths,
        renames,
    })
}

#[cfg(test)]
mod tests {
    use notify::event::{CreateKind, Flag};

    use super::*;

    #[test]
    fn ordinary_paths_are_exact() {
        let evidence = event_evidence(
            Event::new(EventKind::Create(CreateKind::File))
                .add_path(PathBuf::from("/music/one.flac")),
        )
        .unwrap();
        assert_eq!(
            evidence,
            LocalLiveChange::Paths {
                paths: vec![PathBuf::from("/music/one.flac")],
                renames: Vec::new(),
            }
        );
    }

    #[test]
    fn partial_rename_keeps_its_path_and_rescan_requires_complete_inventory() {
        let rename = event_evidence(
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                .add_path(PathBuf::from("/music/old.flac")),
        )
        .unwrap();
        let rescan = event_evidence(Event::new(EventKind::Any).set_flag(Flag::Rescan)).unwrap();
        assert_eq!(
            rename,
            LocalLiveChange::Paths {
                paths: vec![PathBuf::from("/music/old.flac")],
                renames: Vec::new(),
            }
        );
        assert_eq!(rescan, LocalLiveChange::Rescan);
    }

    #[test]
    fn complete_rename_keeps_explicit_old_and_new_evidence() {
        let old = PathBuf::from("/music/old.flac");
        let new = PathBuf::from("/music/new.flac");
        let rename = event_evidence(
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                .add_path(old.clone())
                .add_path(new.clone()),
        )
        .unwrap();
        assert_eq!(
            rename,
            LocalLiveChange::Paths {
                paths: vec![old.clone(), new.clone()],
                renames: vec![(old, new)],
            }
        );
    }

    #[test]
    fn debounce_evidence_is_bounded_by_one_rescan() {
        let current = LocalLiveChange::Paths {
            paths: (0..LIVE_CHANGE_LIMIT)
                .map(|index| PathBuf::from(format!("/music/{index}.flac")))
                .collect(),
            renames: Vec::new(),
        };
        let merged = current.merge(LocalLiveChange::Paths {
            paths: vec![PathBuf::from("/music/overflow.flac")],
            renames: Vec::new(),
        });
        assert_eq!(merged, LocalLiveChange::Rescan);
    }

    #[test]
    fn one_notify_event_cannot_exceed_the_exact_path_bound() {
        let mut event = Event::new(EventKind::Create(CreateKind::File));
        for index in 0..=LIVE_CHANGE_LIMIT {
            event = event.add_path(PathBuf::from(format!("/music/{index}.flac")));
        }
        assert_eq!(event_evidence(event).unwrap(), LocalLiveChange::Rescan);
    }

    #[test]
    fn full_ingress_keeps_one_message_and_one_rescan_flag() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let overflow = AtomicBool::new(false);
        assert!(admit_feed_message(
            &sender,
            &overflow,
            FeedMessage::Change(LocalLiveChange::Paths {
                paths: vec![PathBuf::from("/music/one.flac")],
                renames: Vec::new(),
            })
        ));
        assert!(admit_feed_message(
            &sender,
            &overflow,
            FeedMessage::Change(LocalLiveChange::Paths {
                paths: vec![PathBuf::from("/music/two.flac")],
                renames: Vec::new(),
            })
        ));
        assert!(overflow.load(Ordering::Acquire));
        assert!(matches!(receiver.try_recv(), Ok(FeedMessage::Change(_))));
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }
}
