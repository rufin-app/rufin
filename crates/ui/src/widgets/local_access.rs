//! The Local File Access editor: a server's folder pairs, each a local folder and the server
//! folder whose files it holds, edited as a draft and saved with Reload.

use adw::prelude::*;
use gtk::glib;
use localization::tr;
use rufin_core::runtime::source::{LocalAccessStatus, LocalFolderPair, SourceHandle};
use sources::SourceId;
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

/// How long typing in a server folder settles before its counts are asked again.
const TYPING_SETTLES: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum Operation {
    #[default]
    Editing,
    Pending,
    Failed(String),
}

struct PairWidgets {
    row: glib::WeakRef<adw::ExpanderRow>,
    sample: glib::WeakRef<adw::ActionRow>,
    preview: glib::WeakRef<adw::ActionRow>,
    remove: glib::WeakRef<gtk::Button>,
    choose: glib::WeakRef<gtk::Button>,
    server: glib::WeakRef<adw::EntryRow>,
}

pub struct LocalAccessEditor {
    source: SourceHandle,
    source_id: SourceId,
    window: glib::WeakRef<gtk::Window>,
    /// The track that asked for its file, which the saved pairs must find.
    required: Option<String>,
    saved: Vec<LocalFolderPair>,
    draft: RefCell<Vec<LocalFolderPair>>,
    status: RefCell<Option<LocalAccessStatus>>,
    operation: RefCell<Operation>,
    /// Counts status requests: an answer for an older draft is dropped.
    request: Cell<u64>,
    settling: RefCell<Option<glib::SourceId>>,
    rows: RefCell<Vec<PairWidgets>>,
    group: glib::WeakRef<adw::PreferencesGroup>,
    add: glib::WeakRef<adw::ButtonRow>,
    status_label: glib::WeakRef<gtk::Label>,
    actions: glib::WeakRef<gtk::Box>,
    save: glib::WeakRef<gtk::Button>,
    on_saved: Rc<dyn Fn()>,
}

impl LocalAccessEditor {
    /// Appends the editor to `content`, starting from `saved`. `required` is a track that asked
    /// for its file; `on_saved` runs once the pairs are saved.
    pub fn mount(
        source: &SourceHandle,
        window: &impl IsA<gtk::Window>,
        source_id: SourceId,
        saved: Vec<LocalFolderPair>,
        required: Option<String>,
        content: &gtk::Box,
        on_saved: Rc<dyn Fn()>,
    ) {
        let resource = "preferences/source/local_access.ui";
        let builder = crate::ui_resource::builder(resource);
        crate::objects!(builder, resource, {
            group: adw::PreferencesGroup,
            sample_row: adw::ActionRow,
            add: adw::ButtonRow,
            status: gtk::Label,
            actions: gtk::Box,
            save: gtk::Button,
        });
        if let Some(path) = &required {
            sample_row.set_subtitle(path);
            sample_row.set_visible(true);
        }
        content.append(&group);
        content.append(&status);
        content.append(&actions);
        let editor = Rc::new(Self {
            source: source.clone(),
            source_id,
            window: window.upcast_ref::<gtk::Window>().downgrade(),
            required,
            draft: RefCell::new(saved.clone()),
            saved,
            status: RefCell::default(),
            operation: RefCell::default(),
            request: Cell::new(0),
            settling: RefCell::default(),
            rows: RefCell::default(),
            group: group.downgrade(),
            add: add.downgrade(),
            status_label: status.downgrade(),
            actions: actions.downgrade(),
            save: save.downgrade(),
            on_saved,
        });
        add.connect_activated({
            let editor = Rc::clone(&editor);
            move |_| editor.add_folder()
        });
        save.connect_clicked({
            let editor = Rc::clone(&editor);
            move |_| editor.save()
        });
        // Nothing is asked of the source once the editor is gone.
        group.connect_destroy({
            let editor = Rc::downgrade(&editor);
            move |_| {
                if let Some(editor) = editor.upgrade() {
                    editor.request.set(editor.request.get() + 1);
                    if let Some(settling) = editor.settling.take() {
                        settling.remove();
                    }
                }
            }
        });
        let expanded = vec![editor.required.is_some(); editor.saved.len()];
        editor.rebuild(&expanded);
        editor.refresh();
    }

    /// Builds one row per draft pair, before Add Folder; `expanded` says which rows open.
    fn rebuild(self: &Rc<Self>, expanded: &[bool]) {
        let (Some(group), Some(add)) = (self.group.upgrade(), self.add.upgrade()) else {
            return;
        };
        for widgets in self.rows.take() {
            if let Some(row) = widgets.row.upgrade() {
                group.remove(&row);
            }
        }
        group.remove(&add);
        let draft = self.draft.borrow().clone();
        let mut rows = Vec::with_capacity(draft.len());
        for (index, pair) in draft.iter().enumerate() {
            let resource = "preferences/source/local_access_pair.ui";
            let builder = crate::ui_resource::builder(resource);
            crate::objects!(builder, resource, {
                row: adw::ExpanderRow,
                remove: gtk::Button,
                folder: adw::ActionRow,
                choose: gtk::Button,
                server: adw::EntryRow,
                sample: adw::ActionRow,
                preview: adw::ActionRow,
            });
            let folder_text = folder_display(pair);
            row.set_title(&folder_text);
            row.set_expanded(expanded.get(index).copied().unwrap_or(false));
            folder.set_subtitle(&folder_text);
            server.set_text(&pair.server_folder);
            server.connect_changed({
                let editor = Rc::downgrade(self);
                move |server| {
                    let Some(editor) = editor.upgrade() else {
                        return;
                    };
                    let text = server.text().trim().to_owned();
                    if let Some(pair) = editor.draft.borrow_mut().get_mut(index) {
                        pair.server_folder = text;
                    }
                    editor.edited();
                    editor.settle();
                }
            });
            super::forms::attach_suggestions(
                &server,
                {
                    let editor = Rc::downgrade(self);
                    move |text, show| {
                        let Some(editor) = editor.upgrade() else {
                            return;
                        };
                        show(editor.suggestions(text));
                    }
                },
                || {},
            );
            choose.connect_clicked({
                let editor = Rc::downgrade(self);
                move |_| {
                    if let Some(editor) = editor.upgrade() {
                        editor.choose_folder(index);
                    }
                }
            });
            remove.connect_clicked({
                let editor = Rc::downgrade(self);
                move |_| {
                    let Some(editor) = editor.upgrade() else {
                        return;
                    };
                    let mut expanded = editor.expanded();
                    if index < expanded.len() {
                        expanded.remove(index);
                    }
                    editor.draft.borrow_mut().remove(index);
                    editor.edited();
                    editor.rebuild(&expanded);
                    editor.refresh();
                }
            });
            group.add(&row);
            rows.push(PairWidgets {
                row: row.downgrade(),
                sample: sample.downgrade(),
                preview: preview.downgrade(),
                remove: remove.downgrade(),
                choose: choose.downgrade(),
                server: server.downgrade(),
            });
        }
        group.add(&add);
        self.rows.replace(rows);
        self.show_status();
    }

    fn expanded(&self) -> Vec<bool> {
        self.rows
            .borrow()
            .iter()
            .map(|widgets| widgets.row.upgrade().is_some_and(|row| row.is_expanded()))
            .collect()
    }

    /// The server folders to offer under an entry holding `text`, those it starts.
    fn suggestions(&self, text: &str) -> Vec<super::forms::Suggestion> {
        let text = text.trim();
        self.status
            .borrow()
            .iter()
            .flat_map(|status| &status.server_folders)
            .filter(|folder| !folder.path.is_empty() && folder.path != text)
            .filter(|folder| folder.path.starts_with(text))
            .map(|folder| super::forms::Suggestion {
                text: folder.path.clone(),
                detail: Some(localization::track_count_text(folder.track_count as u64)),
            })
            .collect()
    }

    fn edited(&self) {
        if !matches!(*self.operation.borrow(), Operation::Pending) {
            self.operation.replace(Operation::Editing);
        }
        self.show_status();
    }

    /// Asks the counts again once typing settles.
    fn settle(self: &Rc<Self>) {
        if let Some(settling) = self.settling.take() {
            settling.remove();
        }
        let editor = Rc::downgrade(self);
        let settling = glib::timeout_add_local_once(TYPING_SETTLES, move || {
            if let Some(editor) = editor.upgrade() {
                editor.settling.take();
                editor.refresh();
            }
        });
        self.settling.replace(Some(settling));
    }

    /// Asks what the draft holds, and shows it unless the draft changed meanwhile.
    fn refresh(self: &Rc<Self>) {
        if let Some(settling) = self.settling.take() {
            settling.remove();
        }
        let current = self.request.get() + 1;
        self.request.set(current);
        let draft = self.draft.borrow().clone();
        let (source, source_id) = (self.source.clone(), self.source_id.clone());
        let editor = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let status = source.local_access_status(source_id, Some(draft)).await;
            let Some(editor) = editor.upgrade() else {
                return;
            };
            if editor.request.get() != current {
                return;
            }
            match status {
                Ok(status) => {
                    editor.status.replace(Some(status));
                    editor.show_pairs();
                }
                Err(error) => tracing::warn!(%error, "could not read local mapping status"),
            }
        });
    }

    /// Each row's folder state, track count and sample from the last status.
    fn show_pairs(&self) {
        let status = self.status.borrow();
        let draft = self.draft.borrow();
        for (index, widgets) in self.rows.borrow().iter().enumerate() {
            let (Some(row), Some(sample), Some(preview), Some(pair)) = (
                widgets.row.upgrade(),
                widgets.sample.upgrade(),
                widgets.preview.upgrade(),
                draft.get(index),
            ) else {
                continue;
            };
            let pair_status = status.as_ref().and_then(|status| status.pairs.get(index));
            let server = if pair.server_folder.is_empty() {
                tr("Paths as the server reports them")
            } else {
                pair.server_folder.clone()
            };
            row.set_subtitle(&match pair_status {
                Some(pair_status) if !pair_status.reachable => tr("Folder not found"),
                Some(pair_status) => format!(
                    "{server}\n{}",
                    localization::track_count_text(pair_status.track_count as u64)
                ),
                None => server,
            });
            let no_sample = tr("No server path is under this folder");
            sample.set_subtitle(
                pair_status
                    .and_then(|pair_status| pair_status.sample_source_path.as_deref())
                    .unwrap_or(&no_sample),
            );
            preview.set_subtitle(
                &pair_status
                    .and_then(|pair_status| pair_status.sample_local_path.as_deref())
                    .map_or_else(|| no_sample.clone(), local_path_display),
            );
        }
        drop((status, draft));
        self.show_status();
    }

    /// The status line, Reload, and which controls take input.
    fn show_status(&self) {
        let (Some(status_label), Some(actions), Some(save), Some(add)) = (
            self.status_label.upgrade(),
            self.actions.upgrade(),
            self.save.upgrade(),
            self.add.upgrade(),
        ) else {
            return;
        };
        let operation = self.operation.borrow().clone();
        let pending = operation == Operation::Pending;
        let changed = *self.draft.borrow() != self.saved;
        let text = match &operation {
            Operation::Failed(error) => error.clone(),
            _ => status_text(
                self.draft.borrow().is_empty(),
                self.saved.is_empty(),
                changed,
                self.status.borrow().as_ref(),
            ),
        };
        status_label.set_text(&text);
        status_label.set_visible(!text.is_empty());
        actions.set_visible(changed || operation != Operation::Editing);
        save.set_sensitive(!pending);
        add.set_sensitive(!pending);
        for widgets in self.rows.borrow().iter() {
            for control in [
                widgets
                    .remove
                    .upgrade()
                    .map(|widget| widget.upcast::<gtk::Widget>()),
                widgets.choose.upgrade().map(|widget| widget.upcast()),
                widgets.server.upgrade().map(|widget| widget.upcast()),
            ]
            .into_iter()
            .flatten()
            {
                control.set_sensitive(!pending);
            }
        }
    }

    /// Picks a folder, guesses the server folder it holds, and adds the pair opened.
    fn add_folder(self: &Rc<Self>) {
        let editor = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(editor) = editor.upgrade() else {
                return;
            };
            let Some(folder) = editor.pick_folder(None).await else {
                return;
            };
            let local_folder = folder.to_string_lossy().into_owned();
            editor.operation.replace(Operation::Pending);
            editor.show_status();
            let draft = editor.draft.borrow().clone();
            let guess = editor
                .source
                .guess_server_folder(
                    editor.source_id.clone(),
                    local_folder.clone(),
                    draft,
                    editor.required.clone(),
                )
                .await;
            editor.operation.replace(Operation::Editing);
            let server_folder = match guess {
                Ok(guess) => guess.unwrap_or_default(),
                Err(error) => {
                    tracing::warn!(%error, "could not guess the server folder");
                    String::new()
                }
            };
            let mut expanded = editor.expanded();
            expanded.push(true);
            editor.draft.borrow_mut().push(LocalFolderPair {
                server_folder,
                local_folder,
                subfolder: String::new(),
            });
            editor.rebuild(&expanded);
            editor.refresh();
        });
    }

    /// Picks another local folder for the pair at `index`.
    fn choose_folder(self: &Rc<Self>, index: usize) {
        let initial = self
            .draft
            .borrow()
            .get(index)
            .map(|pair| PathBuf::from(&pair.local_folder));
        let editor = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(editor) = editor.upgrade() else {
                return;
            };
            let Some(folder) = editor.pick_folder(initial).await else {
                return;
            };
            let expanded = editor.expanded();
            if let Some(pair) = editor.draft.borrow_mut().get_mut(index) {
                pair.local_folder = folder.to_string_lossy().into_owned();
                pair.subfolder.clear();
            }
            editor.edited();
            editor.rebuild(&expanded);
            editor.refresh();
        });
    }

    async fn pick_folder(&self, initial: Option<PathBuf>) -> Option<PathBuf> {
        let window = self.window.upgrade()?;
        let dialog = gtk::FileDialog::builder()
            .title(tr("Select Music Folder"))
            .build();
        if let Some(folder) = initial.filter(|folder| folder.is_absolute()) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(folder)));
        }
        dialog
            .select_folder_future(Some(&window))
            .await
            .ok()?
            .path()
    }

    fn save(self: &Rc<Self>) {
        self.operation.replace(Operation::Pending);
        self.show_status();
        let pairs = self.draft.borrow().clone();
        let (source, source_id, required) = (
            self.source.clone(),
            self.source_id.clone(),
            self.required.clone(),
        );
        let editor = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let saved = source.save_local_access(source_id, pairs, required).await;
            let Some(editor) = editor.upgrade() else {
                return;
            };
            match saved {
                Ok(()) => {
                    editor.operation.replace(Operation::Editing);
                    (editor.on_saved)();
                }
                Err(error) => {
                    editor
                        .operation
                        .replace(Operation::Failed(error.to_string()));
                    editor.show_status();
                }
            }
        });
    }
}

/// The local folder as a row names it: a path, or under a document tree the folder inside it.
fn folder_display(pair: &LocalFolderPair) -> String {
    if pair.local_folder.starts_with("content:") {
        return [pair.local_folder.as_str(), pair.subfolder.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("/");
    }
    desktop_integration::display_path(Path::new(&pair.local_folder))
}

fn local_path_display(path: &str) -> String {
    if Path::new(path).is_absolute() {
        desktop_integration::display_path(Path::new(path))
    } else {
        path.to_owned()
    }
}

/// The line under the pairs: unsaved changes, what the saved pairs match, or nothing when
/// there are none.
fn status_text(
    draft_empty: bool,
    saved_empty: bool,
    changed: bool,
    status: Option<&LocalAccessStatus>,
) -> String {
    if draft_empty && saved_empty {
        return String::new();
    }
    if changed {
        return tr("Reload to apply changes");
    }
    status.cloned().map_or_else(
        || tr("Saved"),
        rufin_core::settings::presentation::local_access_saved_text,
    )
}
