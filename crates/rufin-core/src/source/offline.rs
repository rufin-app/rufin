//! Offline: what the selected library shows when nothing may leave the device, or when the
//! selected server doesn't answer and the settings say pages then show only what plays here.
//!
//! The manual switch is the stored `offline`. Automatic decides only at a few moments, with
//! one probe of the selected server each time: when a source is selected (the app's start
//! too), when the device joins a network or stays off one for a while, and when the person
//! comes back to the app. Mapped folders are looked at then too, since a share often goes
//! with its server. Between them nothing polls, and pages change only then.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use sources::SourceId;

use super::{SourceOwner, feed};
use crate::runtime::source::{OfflineCause, OfflineState};

/// How long the device stays off every network before that counts: a hand-over from Wi-Fi to
/// mobile data, or Android holding the network back from an app a car just started, doesn't.
const NETWORK_LOSS_SETTLES: Duration = Duration::from_secs(5);

/// A return to the app counts once a minute at most.
const RESUME_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Memo {
    /// Servers that didn't answer at the last moment that asked them.
    down: HashSet<SourceId>,
    /// Servers the person shows whole while they don't answer, until one answers again.
    show_all: HashSet<SourceId>,
    /// The server being asked since the manual switch went off; pages keep to what plays here
    /// until it answers or not.
    checking: Option<SourceId>,
    resumed: Option<Instant>,
    network_loss: Option<tokio::task::AbortHandle>,
}

impl SourceOwner {
    /// Whether pages of `source_id` show only what plays on this device now. A source whose
    /// tracks all play here shows them all.
    pub fn here_only(&self, source_id: &SourceId) -> bool {
        self.offline_cause(source_id).on() && !self.plays_here(source_id)
    }

    fn offline_cause(&self, source_id: &SourceId) -> OfflineCause {
        let stored = self.shared.settings.load();
        let application = &stored.ui.application;
        if application.offline {
            return OfflineCause::Manual;
        }
        // Its server answering or not changes nothing there.
        if self.plays_here(source_id) {
            return OfflineCause::None;
        }
        let memo = self.shared.offline.lock();
        if memo.checking.as_ref() == Some(source_id) {
            OfflineCause::Checking
        } else if !application.offline_when_unreachable || !memo.down.contains(source_id) {
            OfflineCause::None
        } else if memo.show_all.contains(source_id) {
            OfflineCause::ShowingAll
        } else {
            OfflineCause::Unreachable
        }
    }

    /// Whether every track of `source_id` plays on this device: a Local source, or a server
    /// whose mapped folders the last check found here.
    fn plays_here(&self, source_id: &SourceId) -> bool {
        self.shared.catalog.mapping_reachable(source_id.as_str())
            || super::configured_source(&self.shared.settings.load().sources, source_id).is_ok_and(
                |configured| {
                    configured.configuration.source_kind() == Some(library::SourceKind::Local)
                },
            )
    }

    /// What the offline row shows for the selected source.
    pub(crate) fn offline_state(&self, selected: Option<&SourceId>) -> OfflineState {
        let stored = self.shared.settings.load();
        let automatic = stored.ui.application.offline_when_unreachable;
        let cause = selected.map_or(
            if stored.ui.application.offline {
                OfflineCause::Manual
            } else {
                OfflineCause::None
            },
            |source_id| self.offline_cause(source_id),
        );
        let server = selected
            .and_then(|source_id| self.configuration(source_id))
            .map(|configuration| configuration.name)
            .unwrap_or_default();
        let (subtitle, label) =
            crate::settings::presentation::offline_texts(cause, &server, automatic);
        let narrowed = selected.is_some_and(|source_id| self.here_only(source_id));
        OfflineState {
            on: cause.on(),
            cause,
            subtitle,
            label,
            empty: if narrowed {
                crate::settings::presentation::offline_empty(&server)
            } else {
                String::new()
            },
        }
    }

    fn selected_source_id(&self) -> Option<SourceId> {
        self.shared
            .selected
            .lock()
            .as_ref()
            .map(|selected| selected.source_id.clone())
    }

    /// Asks the selected server whether it answers, when automatic would act on the answer.
    pub(super) fn ask_selected(&self) {
        let stored = self.shared.settings.load();
        if stored.ui.application.offline || !stored.ui.application.offline_when_unreachable {
            return;
        }
        let Some(source_id) = self.selected_source_id() else {
            return;
        };
        if self.plays_here(&source_id) {
            return;
        }
        let owner = self.clone();
        self.shared.runtime.spawn(async move {
            let Ok(source) = owner.open_client(source_id.clone()).await else {
                return;
            };
            let answers = source.probe().await;
            owner.answered(&source_id, answers);
        });
    }

    /// A moment found whether `source_id`'s server answers.
    fn answered(&self, source_id: &SourceId, answers: bool) {
        {
            let mut memo = self.shared.offline.lock();
            if memo.checking.as_ref() == Some(source_id) {
                memo.checking = None;
            }
            if answers {
                memo.down.remove(source_id);
                memo.show_all.remove(source_id);
            } else {
                memo.down.insert(source_id.clone());
            }
        }
        self.offline_changed();
    }

    /// The device joined a network, where each open server was just asked again, or left its
    /// last one, which counts once it lasts.
    pub(super) fn offline_network_changed(&self, available: bool, asked: Vec<(SourceId, bool)>) {
        let previous = self.shared.offline.lock().network_loss.take();
        if let Some(previous) = previous {
            previous.abort();
        }
        if available {
            if let Some(selected) = self.selected_source_id()
                && let Some((source_id, answers)) = asked
                    .into_iter()
                    .find(|(source_id, _)| *source_id == selected)
            {
                self.answered(&source_id, answers);
            }
            return;
        }
        let owner = self.clone();
        let loss = self.shared.runtime.spawn(async move {
            tokio::time::sleep(NETWORK_LOSS_SETTLES).await;
            if let Some(source_id) = owner.selected_source_id()
                && !owner.plays_here(&source_id)
            {
                owner.answered(&source_id, false);
            }
        });
        self.shared.offline.lock().network_loss = Some(loss.abort_handle());
    }

    /// The stored switches changed. Turning the manual switch off asks the selected server
    /// first, with pages kept to what plays here until it answers or not.
    pub(super) fn offline_settings_changed(
        &self,
        previous: &crate::settings::ApplicationPreferences,
        current: &crate::settings::ApplicationPreferences,
    ) {
        if previous.offline != current.offline {
            sources::offline::set_offline(current.offline);
            self.shared.downloads.set_offline(current.offline);
            if !current.offline
                && let Some(source_id) = self.selected_source_id()
                && !self.plays_here(&source_id)
            {
                self.shared.offline.lock().checking = Some(source_id.clone());
                let owner = self.clone();
                self.shared.runtime.spawn(async move {
                    let answers = match owner.open_client(source_id.clone()).await {
                        Ok(source) => source.probe().await,
                        Err(_) => false,
                    };
                    owner.answered(&source_id, answers);
                });
            }
            self.offline_changed();
        }
        if previous.offline_when_unreachable != current.offline_when_unreachable {
            if current.offline_when_unreachable {
                self.ask_selected();
            } else {
                let mut memo = self.shared.offline.lock();
                memo.down.clear();
                memo.show_all.clear();
            }
            self.offline_changed();
        }
    }

    /// Something the offline state reads changed: the selected library takes it, pages read
    /// again when what they show changed, and the sources show it.
    pub(super) fn offline_changed(&self) {
        let changed = {
            let mut selected = self.shared.selected.lock();
            match selected.as_mut() {
                Some(selected) => {
                    let here_only = self.here_only(&selected.source_id);
                    std::mem::replace(&mut selected.here_only, here_only) != here_only
                }
                None => false,
            }
        };
        if changed {
            self.notice(feed::Notice::Scope);
        }
        self.shared.configured();
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SourceOwner {
    /// The offline row was switched. On is the manual switch. Off ends it, or, while the
    /// server doesn't answer, shows the library whole until it does.
    pub fn set_offline_shown(&self, on: bool) -> sources::SourceResult<()> {
        if on || self.shared.settings.load().ui.application.offline {
            return self
                .shared
                .settings
                .update(|stored| {
                    stored.ui.application.offline = on;
                    Ok(())
                })
                .map_err(|error| sources::SourceError::Other(error.to_string()));
        }
        if let Some(source_id) = self.selected_source_id() {
            self.shared.offline.lock().show_all.insert(source_id);
            self.offline_changed();
        }
        Ok(())
    }

    /// The person came back to the app: the mapped folders are looked at and automatic asks the
    /// selected server again, once a minute at most.
    pub fn app_resumed(&self) {
        {
            let mut memo = self.shared.offline.lock();
            if memo
                .resumed
                .is_some_and(|resumed| resumed.elapsed() < RESUME_INTERVAL)
            {
                return;
            }
            memo.resumed = Some(Instant::now());
        }
        let owner = self.clone();
        self.shared.runtime.spawn(async move {
            owner.check_mapped_folders().await;
            owner.ask_selected();
        });
    }
}

impl OfflineCause {
    /// Whether the offline switch shows on.
    pub fn on(self) -> bool {
        matches!(self, Self::Manual | Self::Checking | Self::Unreachable)
    }
}
