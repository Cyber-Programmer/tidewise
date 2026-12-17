//! One confirmed clean, in order (decision 0022): the helper's part first, with its one password, then the app caches,
//! as the person. The caches go only if the helper's part ended well, so a closed password window changes nothing.
//! The system is behind a trait, so the order is tested without a helper or a cache. No Slint, no threads.

use std::ffi::OsString;
use std::path::PathBuf;

use tidewise_core::app_caches::{AppCaches, CacheDeleted, CacheHomeRefusal, CacheProgress};
use tidewise_core::free_space::{FreeSpace, freed};
use tidewise_core::trash::{Emptied, Trash, TrashProgress};
use tidewise_helper_protocol::{Event, Outcome};

use crate::helper_request::HelperRequest;
use crate::helper_run::JobEnd;
use crate::reattach::LockAge;

/// What one confirmed review turns into.
#[derive(Debug, Clone, Default)]
pub struct CleanPlanned {
    /// The package files or journal files, for the helper.
    pub helper: Option<HelperRequest>,
    /// The ticked cache folders, deleted as the person.
    pub caches: Option<(AppCaches, Vec<OsString>)>,
    /// The Trash to empty, deleted as the person.
    pub trash: Option<Trash>,
    /// Folders on the disks whose free space tells what was freed.
    pub measured: Vec<PathBuf>,
}

/// What a running clean says.
#[derive(Debug)]
pub enum CleanNews {
    Helper(Event),
    Cache(CacheProgress),
    Trash(TrashProgress),
    Done(Box<CleanEnd>),
}

/// How it ended. A part that was not asked for, or not reached, is `None`.
#[derive(Debug, Default)]
pub struct CleanEnd {
    pub helper: Option<(JobEnd, LockAge)>,
    pub caches: Option<Result<Vec<CacheDeleted>, CacheHomeRefusal>>,
    pub trash: Option<Emptied>,
    /// Free space gained on the disks, as measured.
    pub freed: u64,
}

/// What a run does to the machine.
pub trait CleanSystem {
    fn helper(
        &mut self,
        request: HelperRequest,
        on_event: &mut dyn FnMut(Event),
    ) -> (JobEnd, LockAge);
    fn delete_caches(
        &mut self,
        caches: &AppCaches,
        names: &[OsString],
        progress: &mut dyn FnMut(CacheProgress),
    ) -> Result<Vec<CacheDeleted>, CacheHomeRefusal>;
    fn empty_trash(&mut self, trash: &Trash, progress: &mut dyn FnMut(TrashProgress)) -> Emptied;
    fn free_space(&mut self, paths: &[PathBuf]) -> FreeSpace;
}

/// Runs what was confirmed and says how it ended.
pub fn run_clean(
    system: &mut dyn CleanSystem,
    planned: CleanPlanned,
    tell: &mut dyn FnMut(CleanNews),
) {
    let CleanPlanned {
        helper,
        caches,
        trash,
        measured,
    } = planned;
    let before = system.free_space(&measured);
    let mut end = CleanEnd {
        helper: helper
            .map(|request| system.helper(request, &mut |event| tell(CleanNews::Helper(event)))),
        ..CleanEnd::default()
    };
    let go_on = match &end.helper {
        None => true,
        Some((end, _)) => *end == JobEnd::Finished(Outcome::Ok),
    };
    if go_on {
        end.caches = caches.map(|(caches, names)| {
            system.delete_caches(&caches, &names, &mut |at| tell(CleanNews::Cache(at)))
        });
        end.trash =
            trash.map(|trash| system.empty_trash(&trash, &mut |at| tell(CleanNews::Trash(at))));
    }
    end.freed = freed(&before, &system.free_space(&measured));
    tell(CleanNews::Done(Box::new(end)));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tidewise_core::free_space::Pool;
    use tidewise_helper_protocol::ErrorKind;

    use super::*;

    #[derive(Default)]
    struct Fake {
        calls: Vec<&'static str>,
        end: Option<JobEnd>,
    }

    impl CleanSystem for Fake {
        fn helper(&mut self, _: HelperRequest, _: &mut dyn FnMut(Event)) -> (JobEnd, LockAge) {
            self.calls.push("helper");
            let end = self.end.clone().unwrap_or(JobEnd::Finished(Outcome::Ok));
            (end, LockAge::Absent)
        }

        fn delete_caches(
            &mut self,
            _: &AppCaches,
            _: &[OsString],
            _: &mut dyn FnMut(CacheProgress),
        ) -> Result<Vec<CacheDeleted>, CacheHomeRefusal> {
            self.calls.push("caches");
            Ok(Vec::new())
        }

        fn empty_trash(&mut self, _: &Trash, _: &mut dyn FnMut(TrashProgress)) -> Emptied {
            self.calls.push("trash");
            Emptied::default()
        }

        /// 100 free before anything, 700 after.
        fn free_space(&mut self, _: &[PathBuf]) -> FreeSpace {
            let now = if self.calls.is_empty() { 100 } else { 700 };
            FreeSpace {
                pools: BTreeMap::from([(Pool::Id(1), now)]),
            }
        }
    }

    fn planned(helper: bool, caches: bool) -> CleanPlanned {
        CleanPlanned {
            helper: helper.then(|| HelperRequest {
                summary: "clean".to_string(),
                json: Vec::new(),
            }),
            caches: caches.then(|| (AppCaches::default(), vec!["app".into()])),
            trash: None,
            measured: vec![PathBuf::from("/x")],
        }
    }

    fn run(fake: &mut Fake, planned: CleanPlanned) -> CleanEnd {
        let mut end = None;
        run_clean(fake, planned, &mut |news| {
            if let CleanNews::Done(done) = news {
                end = Some(*done);
            }
        });
        end.expect("a run always says how it ended")
    }

    #[test]
    fn the_helper_goes_first_and_then_the_caches() {
        let mut fake = Fake::default();
        let end = run(&mut fake, planned(true, true));
        assert_eq!(fake.calls, ["helper", "caches"]);
        assert!(end.helper.is_some() && end.caches.is_some());
        assert_eq!(end.freed, 600);
    }

    #[test]
    fn a_closed_password_window_or_a_refusal_leaves_the_caches() {
        for end in [
            JobEnd::PromptClosed,
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
            JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)),
            JobEnd::HelperMissing,
            // The helper may still be removing package files: the caches wait for a new review.
            JobEnd::NoResult {
                exit: Some(1),
                unreadable: 0,
                stderr: String::new(),
            },
        ] {
            let mut fake = Fake {
                end: Some(end.clone()),
                ..Fake::default()
            };
            let done = run(&mut fake, planned(true, true));
            assert_eq!(fake.calls, ["helper"], "{end:?}");
            assert!(done.caches.is_none(), "{end:?}");
        }
    }

    #[test]
    fn a_clean_of_caches_alone_asks_for_no_password() {
        let mut fake = Fake::default();
        let end = run(&mut fake, planned(false, true));
        assert_eq!(fake.calls, ["caches"]);
        assert!(end.helper.is_none());
    }

    #[test]
    fn emptying_the_trash_is_its_own_run() {
        let mut fake = Fake::default();
        let end = run(
            &mut fake,
            CleanPlanned {
                trash: Some(Trash::default()),
                ..CleanPlanned::default()
            },
        );
        assert_eq!(fake.calls, ["trash"]);
        assert!(end.trash.is_some());
    }
}
