//! Move to Trash in the Storage model (WBS 9.6 stage B, decision 0023): which item is selected, the button or the reason
//! that stands in its place, and what the answers of the check and of the move do to the screen.
//!
//! - **On selection only the pure rules run** (`mount_of`), against the mount table the model already holds and the main
//!   folders, which a worker reads once. If they cannot be read the button shows: the full check refuses later.
//! - **The full check runs only on the press.** Its refusal stands where the button was, until the selection changes or
//!   the folder is read again.
//! - **The item is the one selected at the press** (`Item`), kept by the flow whatever the list does later; the model
//!   only asks whether it is still the selected one (`trash_settle`, and the answer of the check).
//! - **After a move** the kept scan is corrected (`trash_report`), the item leaves Largest files, nothing is selected, the
//!   open folder is read again, and Clean up is told its findings are old. There is no new scan.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

use tidewise_core::folder_entries::{Entry, Kind, Size};
use tidewise_core::trash::{ItemKind, home_trash};
use tidewise_core::trash_move::Outcome as Moved;
use tidewise_core::trash_report::{Moved as MovedItem, after_move};
use tidewise_core::trash_rules::{Around, mount_of};
use tidewise_core::user_dirs::main_folders;

use super::*;
use crate::storage_trash::{Act, CheckAnswer, Scene, Selection, Slot, TrashPress};
use crate::storage_trash_words::{Measured, why_not};
use tidewise_core::trash_refusal::Why;

/// What is known of the main folders: read once, on a worker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) enum MainFolders {
    #[default]
    Unasked,
    Reading(u64),
    Known(Vec<PathBuf>),
    /// `user-dirs.dirs` could not be read: the button shows, and the full check refuses.
    Unreadable,
}

/// How often the tasks are looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashPace {
    /// No task is held: no timer.
    Idle,
    /// Every task left is only waited for: once a second, and no repaint unless something changed.
    Slow,
    /// The step on screen waits for a task: ten times a second.
    Fast,
}

/// What is selected, as far as Move to Trash is concerned.
enum Candidate {
    Nothing,
    /// Selected, but the list that holds it is not there at the moment (it is being read again).
    Pending(Selection),
    /// Selected, with no last-changed time to compare later: it cannot be checked.
    Unclear(Selection),
    Item(Box<Item>),
}

impl Candidate {
    fn id(&self) -> Option<&Selection> {
        match self {
            Self::Nothing => None,
            Self::Pending(id) | Self::Unclear(id) => Some(id),
            Self::Item(item) => Some(&item.id),
        }
    }
}

fn kind_of(entry: &Entry) -> ItemKind {
    match entry.kind {
        Kind::Folder => ItemKind::Folder,
        Kind::File => ItemKind::File,
        Kind::Link(_) => ItemKind::Link,
        Kind::Other => ItemKind::Other,
    }
}

fn join(folder: &Path, name: &[u8]) -> Vec<u8> {
    let mut path = folder.as_os_str().as_bytes().to_vec();
    if path != b"/" {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

impl StorageModel {
    /// The session's folders and the person's id, read where the screen is (no disk is touched to read them).
    pub fn with_session(mut self, session: Surroundings) -> Self {
        self.session = session;
        self
    }

    fn trash_scene(&self) -> Option<Scene> {
        if let Some(browse) = &self.browse {
            return Some(Scene::Folder(browse.folder().to_path_buf()));
        }
        (self.tab == 1
            && largest_of(&self.entries, self.selected.as_ref(), &self.waiting).is_some())
        .then_some(Scene::Largest)
    }

    fn trash_candidate(&self) -> Candidate {
        if let Some(browse) = &self.browse {
            let Some(name) = browse.selected_name() else {
                return Candidate::Nothing;
            };
            let id = Selection {
                mounting: browse.mounting.clone(),
                scene: Scene::Folder(browse.folder().to_path_buf()),
                path: join(browse.folder(), name),
            };
            let Some(entry) = browse.selected_entry() else {
                return Candidate::Pending(id);
            };
            let Some(changed) = entry.changed else {
                return Candidate::Unclear(id);
            };
            let kind = kind_of(entry);
            let bytes = match (kind, entry.size) {
                (ItemKind::File, Size::Known { bytes, .. }) => Some(bytes),
                _ => None,
            };
            return Candidate::Item(Box::new(Item {
                id,
                name: entry.name.clone(),
                folder: browse.folder().as_os_str().as_bytes().to_vec(),
                kind,
                changed,
                bytes,
            }));
        }
        let (Some(Selected::Drive(mounting)), true) = (self.selected.as_ref(), self.tab == 1)
        else {
            return Candidate::Nothing;
        };
        let Some((id, source)) = largest_of(&self.entries, self.selected.as_ref(), &self.waiting)
        else {
            return Candidate::Nothing;
        };
        let Some(file) = self.largest.selected_file(&id, source) else {
            return Candidate::Nothing;
        };
        let folder = match file.path.iter().rposition(|byte| *byte == b'/') {
            Some(at) if at > 0 => file.path.get(..at).unwrap_or_default().to_vec(),
            _ => b"/".to_vec(),
        };
        let name = file
            .path
            .get(folder.len().saturating_add(1)..)
            .unwrap_or_default()
            .to_vec();
        Candidate::Item(Box::new(Item {
            id: Selection {
                mounting: mounting.clone(),
                scene: Scene::Largest,
                path: file.path.clone(),
            },
            name,
            folder,
            kind: ItemKind::File,
            changed: file.changed,
            bytes: Some(file.bytes),
        }))
    }

    /// Why the pure rules keep the item where it is, if they do. Without a home or the main folders they say less, and
    /// the full check says the rest.
    fn trash_quick(&self, item: &Item) -> Option<Why> {
        let home = self.home.as_deref()?;
        let trash = home_trash(
            self.session.xdg_data_home.as_deref(),
            Some(home.as_os_str()),
        );
        let folders: &[PathBuf] = match &self.trash_folders {
            MainFolders::Known(found) => found,
            MainFolders::Unasked | MainFolders::Reading(_) | MainFolders::Unreadable => &[],
        };
        let around = Around {
            home,
            main_folders: folders,
            home_trash: trash.as_deref(),
            table: &self.table,
        };
        mount_of(Path::new(OsStr::from_bytes(&item.id.path)), &around).err()
    }

    fn trash_slot(&self, candidate: &Candidate) -> Slot {
        let words = |why: &Why| Slot::Reason(why_not(why, true));
        match candidate {
            Candidate::Nothing | Candidate::Pending(_) => Slot::Hidden,
            Candidate::Unclear(id) => self.trash.refusal_for(id).map_or_else(
                || words(&Why::BadPath),
                |text| Slot::Reason(text.to_string()),
            ),
            Candidate::Item(item) => {
                if let Some(text) = self.trash.refusal_for(&item.id) {
                    return Slot::Reason(text.to_string());
                }
                self.trash_quick(item)
                    .map_or(Slot::Button, |why| words(&why))
            }
        }
    }

    /// Asks for `user-dirs.dirs` once, when home is known.
    pub(super) fn trash_wants_main_folders(&mut self) -> Option<Work> {
        if self.trash_folders != MainFolders::Unasked {
            return None;
        }
        let home = self.home.clone()?;
        let config = self
            .session
            .xdg_config_home
            .as_deref()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .map_or_else(|| home.join(".config"), Path::to_path_buf);
        let number = self.next_number();
        self.trash_folders = MainFolders::Reading(number);
        Some(Work::TrashMainFolders {
            number,
            user_dirs: config.join("user-dirs.dirs"),
        })
    }

    /// What reading `user-dirs.dirs` gave: `Ok(None)` is a missing file.
    pub fn main_folders_read(&mut self, number: u64, text: Result<Option<Vec<u8>>, ()>) {
        if self.trash_folders != MainFolders::Reading(number) {
            return;
        }
        self.trash_folders = match (text, self.home.as_deref()) {
            (Ok(text), Some(home)) => MainFolders::Known(main_folders(text.as_deref(), home)),
            _ => MainFolders::Unreadable,
        };
    }

    pub(super) fn trash_view(&self) -> TrashView {
        let mut view = self.trash.view();
        view.slot = self.trash_slot(&self.trash_candidate());
        view
    }

    /// A button of Move to Trash, at `now` (the time since something fixed).
    pub fn trash_press(&mut self, press: TrashPress, now: Duration) -> Vec<Work> {
        let acts = match press {
            TrashPress::Start => {
                let candidate = self.trash_candidate();
                let Candidate::Item(item) = candidate else {
                    return Vec::new();
                };
                if self.trash_slot(&Candidate::Item(item.clone())) != Slot::Button {
                    return Vec::new();
                }
                let number = self.next_number();
                self.trash.press(*item, number, now)
            }
            TrashPress::Confirm => {
                let number = self.next_number();
                self.trash.confirm(number, now)
            }
            TrashPress::Cancel => self.trash.cancel(),
            TrashPress::Stop => self.trash.stop(),
            TrashPress::Close => self.trash.close(),
            TrashPress::LookAgain => self.trash.look_again(),
            TrashPress::Technical => {
                self.trash.toggle_technical();
                Vec::new()
            }
            TrashPress::OpenCleanUp => {
                self.trash.close();
                return vec![Work::OpenCleanUp];
            }
        };
        self.trash_work(acts)
    }

    /// The check `number` ended.
    pub fn trash_checked(&mut self, number: u64, answer: CheckAnswer, now: Duration) -> Vec<Work> {
        let selected = self
            .trash
            .checking_id(number)
            .is_some_and(|id| self.trash_candidate().id() == Some(id));
        let acts = self.trash.checked(number, answer, selected, now);
        self.trash_work(acts)
    }

    /// The move `number` ended; `None` when its thread ended with no answer.
    pub fn trash_moved(&mut self, number: u64, answer: Option<Moved>, now: Duration) -> Vec<Work> {
        let acts = self.trash.moved(number, answer, now);
        self.trash_work(acts)
    }

    pub fn trash_beat(&mut self, number: u64, count: u64, now: Duration) {
        self.trash.beat(number, count, now);
    }

    pub fn trash_tick(&mut self, now: Duration) {
        self.trash.tick(now);
    }

    /// Looks at what is selected: a check for something else is stopped, a question for something else closes.
    pub fn trash_settle(&mut self) -> Vec<Work> {
        let candidate = self.trash_candidate();
        let scene = self.trash_scene();
        let acts = self.trash.settle(candidate.id(), scene.as_ref());
        self.trash_work(acts)
    }

    /// The close dialog opened: an open question closes; a running move and a result card stay.
    pub fn trash_close_dialog(&mut self) -> Vec<Work> {
        let acts = self.trash.cancel_question();
        self.trash_work(acts)
    }

    /// The card of the question is on screen now (it was made anew): its 400 ms start again.
    pub fn trash_shown(&mut self, now: Duration) {
        self.trash.rearm(now);
    }

    /// The thread of the move `number` never started.
    pub fn trash_not_started(&mut self, number: u64, _now: Duration) -> Vec<Work> {
        let acts = self.trash.not_started(number);
        self.trash_work(acts)
    }

    /// How often the glue should look at the tasks it holds (`running` are their numbers).
    pub fn trash_pace(&self, running: &[u64]) -> TrashPace {
        match (running.is_empty(), self.trash.running()) {
            (true, _) => TrashPace::Idle,
            (false, Some(wanted)) if running.contains(&wanted) => TrashPace::Fast,
            (false, _) => TrashPace::Slow,
        }
    }

    /// Storage was left, or the window is closing.
    pub fn trash_leave(&mut self) -> Vec<Work> {
        let acts = self.trash.leave();
        self.trash_work(acts)
    }

    fn trash_work(&mut self, acts: Vec<Act>) -> Vec<Work> {
        let mut work = Vec::new();
        for act in acts {
            match act {
                Act::Check { number, item } => work.push(Work::TrashCheck { number, item }),
                Act::Move { number, check } => work.push(Work::TrashMove { number, check }),
                Act::Stop { number } => work.push(Work::TrashStop { number }),
                Act::Drop { check } => work.push(Work::TrashDrop { check }),
                Act::Reread => work.extend(self.trash_reread()),
                Act::RereadIn(folder) => {
                    if self.trash_browsing(&folder) {
                        work.extend(self.trash_reread());
                    }
                }
                Act::Moved {
                    item,
                    measured,
                    trash,
                    late,
                } => work.extend(self.trash_corrected(&item, measured, &trash, late)),
            }
        }
        work
    }

    /// The open folder is read again.
    fn trash_reread(&mut self) -> Vec<Work> {
        let number = self.next_number();
        let steps = self
            .browse
            .as_mut()
            .map(|browse| browse.reload(number))
            .unwrap_or_default();
        self.work_of(steps)
    }

    /// Whether the folder being browsed is `folder`.
    fn trash_browsing(&self, folder: &[u8]) -> bool {
        self.browse
            .as_ref()
            .is_some_and(|browse| browse.folder().as_os_str().as_bytes() == folder)
    }

    /// The item is in `trash`: the kept scan is corrected, and Clean up is told. Unless it is `late` (the move was left or
    /// given up on), the item's own selection is cleared. The open folder is read again only if it is the item's.
    fn trash_corrected(
        &mut self,
        item: &Item,
        measured: Measured,
        trash: &Path,
        late: bool,
    ) -> Vec<Work> {
        let home = self.home.as_deref();
        let home_trash = home.and_then(|home| {
            home_trash(
                self.session.xdg_data_home.as_deref(),
                Some(home.as_os_str()),
            )
        });
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.listed.mounting == item.id.mounting)
            && let State::Done(report) = &mut entry.state
        {
            after_move(
                report,
                &MovedItem {
                    item: Path::new(OsStr::from_bytes(&item.id.path)),
                    bytes: measured.bytes,
                    items: measured.items,
                    trash,
                    home,
                    home_trash: home_trash.as_deref(),
                },
            );
        }
        if !late
            && self
                .trash_candidate()
                .id()
                .is_some_and(|id| id.mounting == item.id.mounting && id.path == item.id.path)
        {
            if let Some(browse) = self.browse.as_mut() {
                browse.forget_selection();
            }
            self.largest.forget();
        }
        let mut work = Vec::new();
        if self.trash_browsing(&item.folder) {
            work.extend(self.trash_reread());
        }
        work.push(Work::TrashMoved);
        work
    }
}
