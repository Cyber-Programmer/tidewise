//! Reading the list of drives for Storage (WBS 9.2a), with the rule that a drive that does not answer is looked at
//! again only when the person asks (Scan again), and never while its earlier look is still stuck.
//!
//! `look_at_drives` gives each drive's look a thread and a time limit, and leaves the thread of a drive that did not
//! answer to itself. This file remembers which looks have not returned yet, so a second look is never started
//! beside a first one that is stuck in the kernel.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tidewise_core::drives::{Drive, DriveKey, Listing, LookFn, look_at_drives};

/// The looks that have started and not returned.
#[derive(Debug, Default)]
pub struct Looks {
    running: Mutex<BTreeSet<DriveKey>>,
}

impl Looks {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The drives whose earlier look has not returned.
    pub fn stuck(&self) -> Vec<DriveKey> {
        self.running
            .lock()
            .map(|running| running.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// `look`, remembered as running for as long as a call to it has not returned.
    pub fn guarded(self: &Arc<Self>, look: Arc<LookFn>) -> Arc<LookFn> {
        let looks = Arc::clone(self);
        Arc::new(move |drive: &Drive| {
            looks.start(&drive.key);
            let _done = Done {
                looks: &looks,
                key: &drive.key,
            };
            look(drive)
        })
    }

    fn start(&self, key: &DriveKey) {
        if let Ok(mut running) = self.running.lock() {
            running.insert(key.clone());
        }
    }

    fn finish(&self, key: &DriveKey) {
        if let Ok(mut running) = self.running.lock() {
            running.remove(key);
        }
    }
}

/// Marks a look as returned, however it ends.
struct Done<'a> {
    looks: &'a Looks,
    key: &'a DriveKey,
}

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.looks.finish(self.key);
    }
}

/// The listing with each drive looked at once, in parallel and within `limit`, except the drives named in `skip` and
/// the ones whose earlier look is still stuck: those stay as they are (not answering) and are not looked at.
pub fn read_drives(
    listing: Listing,
    skip: &[DriveKey],
    looks: &Arc<Looks>,
    look: Arc<LookFn>,
    limit: Duration,
) -> Listing {
    let stuck = looks.stuck();
    let Listing { drives, left_out } = listing;
    let order: Vec<DriveKey> = drives.iter().map(|drive| drive.key.clone()).collect();
    let (held, to_look): (Vec<Drive>, Vec<Drive>) = drives
        .into_iter()
        .partition(|drive| skip.contains(&drive.key) || stuck.contains(&drive.key));
    let looked = look_at_drives(
        Listing {
            drives: to_look,
            left_out: Vec::new(),
        },
        look,
        limit,
    )
    .drives;
    let mut drives: Vec<Drive> = held.into_iter().chain(looked).collect();
    drives.sort_by_key(|drive| order.iter().position(|key| *key == drive.key));
    Listing { drives, left_out }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use tidewise_core::drives::{Look, Role, Space};
    use tidewise_core::mountinfo::{Mount, MountDetails};

    use super::*;

    fn drive(n: u32, role: Role) -> Drive {
        Drive {
            key: DriveKey::Device((8, n)),
            role,
            name: "Drive".to_string(),
            usb: false,
            btrfs: false,
            unverified: false,
            device: None,
            mounts: vec![MountDetails {
                mount: Mount {
                    point: PathBuf::from("/"),
                    fstype: "ext4".to_string(),
                    source: "/dev/sdx".into(),
                },
                id: 1,
                parent_id: 0,
                device: (8, 0),
                root: PathBuf::from("/"),
            }],
            space: None,
            answered: false,
        }
    }

    fn listing() -> Listing {
        Listing {
            drives: vec![drive(1, Role::System), drive(2, Role::Other)],
            left_out: Vec::new(),
        }
    }

    fn answering(calls: &Arc<AtomicUsize>) -> Arc<LookFn> {
        let calls = Arc::clone(calls);
        Arc::new(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Look {
                space: Some(Space {
                    used: 1,
                    available: 2,
                    reserved: 0,
                }),
                ..Look::default()
            }
        })
    }

    #[test]
    fn every_drive_is_looked_at_and_answers() {
        let calls = Arc::new(AtomicUsize::new(0));
        let looks = Looks::new();
        let read = read_drives(
            listing(),
            &[],
            &looks,
            looks.guarded(answering(&calls)),
            Duration::from_secs(5),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(read.drives.iter().all(|drive| drive.answered));
        assert!(looks.stuck().is_empty());
    }

    #[test]
    fn a_drive_in_the_skip_set_is_not_looked_at_and_keeps_its_place() {
        let calls = Arc::new(AtomicUsize::new(0));
        let looks = Looks::new();
        let read = read_drives(
            listing(),
            &[DriveKey::Device((8, 1))],
            &looks,
            looks.guarded(answering(&calls)),
            Duration::from_secs(5),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let answered: Vec<bool> = read.drives.iter().map(|drive| drive.answered).collect();
        assert_eq!(answered, [false, true]);
        assert_eq!(read.drives[0].key, DriveKey::Device((8, 1)));
    }

    #[test]
    fn a_look_that_is_still_stuck_is_never_started_again() {
        let calls = Arc::new(AtomicUsize::new(0));
        let looks = Looks::new();
        let (release, wait) = mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let stuck: Arc<LookFn> = {
            let (calls, wait) = (Arc::clone(&calls), Arc::clone(&wait));
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                let _ = wait.lock().map(|wait| wait.recv());
                Look::default()
            })
        };
        let first = read_drives(
            Listing {
                drives: vec![drive(2, Role::Other)],
                left_out: Vec::new(),
            },
            &[],
            &looks,
            looks.guarded(stuck.clone()),
            Duration::from_millis(50),
        );
        assert!(!first.drives[0].answered);
        assert_eq!(looks.stuck(), [DriveKey::Device((8, 2))]);
        // Asked again (Scan again) while the first look is still stuck: no second look.
        let second = read_drives(
            Listing {
                drives: vec![drive(2, Role::Other)],
                left_out: Vec::new(),
            },
            &[],
            &looks,
            looks.guarded(stuck.clone()),
            Duration::from_millis(50),
        );
        assert!(!second.drives[0].answered);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // The look returns at last: the drive is looked at again the next time.
        release.send(()).expect("the look is waiting");
        for _ in 0..200 {
            if looks.stuck().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(looks.stuck().is_empty());
        let (release, wait2) = mpsc::channel::<()>();
        drop(release);
        let _ = wait2;
        let third = read_drives(
            Listing {
                drives: vec![drive(2, Role::Other)],
                left_out: Vec::new(),
            },
            &[],
            &looks,
            looks.guarded(answering(&calls)),
            Duration::from_secs(5),
        );
        assert!(third.drives[0].answered);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
