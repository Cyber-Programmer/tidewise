//! What is counted where, so no file is counted twice (decision 0023, item 2, with the amendments of 18 Dec 2026).
//! Pure: the mounts of one drive and the whole mount table come in, a plan goes out. Nothing here touches the disk.
//!
//! The rules:
//! - `/` and the mount that holds the person's home folder are always counted at their own paths. Only when the two
//!   have the very same root does `/` win and the home mount become "Same files as /".
//! - Any other mount whose files another kept mount of the drive already shows is not scanned: "Same files as <path>".
//!   That is said only when that path really shows them: the deepest mount holding it must be the kept one, else
//!   something covers it and the mount is scanned.
//! - A mount that is scanned leaves out, inside itself, the folders that an earlier kept mount counts (the btrfs top
//!   level skips `@` and `@home`). Again only where it really shows them.
//! - The order is `/`, then the home mount, then the shorter path, then byte order.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::path::{Path, PathBuf};

use crate::drives::Drive;
use crate::mountinfo::MountDetails;

/// A folder inside a scanned mount that is left out because another mount counts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip {
    /// Where the folder is, seen through this mount.
    pub path: PathBuf,
    /// Where the same files are counted.
    pub same_as: PathBuf,
}

/// A mount that is scanned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMount {
    pub mount: MountDetails,
    pub skips: Vec<Skip>,
}

/// A mount that is not scanned, because its files are counted elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SameFiles {
    pub at: PathBuf,
    pub same_as: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanPlan {
    pub scans: Vec<PlannedMount>,
    pub same: Vec<SameFiles>,
}

/// `base` with `inside` below it; `base` itself when `inside` is empty (`join` would add a slash).
fn under(base: &Path, inside: &Path) -> PathBuf {
    if inside.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(inside)
    }
}

/// The plan for one drive. `table` is every reachable mount of the machine (what hides what); `home` is the person's
/// home folder.
pub fn plan_scan(drive: &Drive, table: &[MountDetails], home: Option<&Path>) -> ScanPlan {
    // The deepest mount that holds a path: what a person sees there.
    let holder = |path: &Path| {
        table
            .iter()
            .filter(|mount| path.starts_with(&mount.mount.point))
            .max_by_key(|mount| mount.mount.point.as_os_str().len())
    };
    let shows =
        |path: &Path, mount: &MountDetails| holder(path).is_some_and(|found| found.id == mount.id);
    let home_id = home.and_then(holder).map(|mount| mount.id);

    let is_root = |mount: &MountDetails| mount.mount.point == Path::new("/");
    let is_home = |mount: &MountDetails| !is_root(mount) && home_id == Some(mount.id);
    let mut order: Vec<&MountDetails> = drive.mounts.iter().collect();
    order.sort_by_key(|mount| {
        let rank = if is_root(mount) {
            0
        } else if is_home(mount) {
            1
        } else {
            2
        };
        (
            rank,
            mount.mount.point.as_os_str().len(),
            mount.mount.point.clone(),
        )
    });

    let mut plan = ScanPlan::default();
    let mut kept: Vec<&MountDetails> = Vec::new();
    for mount in order {
        // Where an earlier kept mount already shows this mount's files, if it really does.
        let counted_at = kept.iter().find_map(|earlier| {
            let inside = mount.root.strip_prefix(&earlier.root).ok()?;
            // Home is kept at its own path unless it is the very same root.
            if is_home(mount) && !inside.as_os_str().is_empty() {
                return None;
            }
            let path = under(&earlier.mount.point, inside);
            shows(&path, earlier).then_some(path)
        });
        if let Some(same_as) = counted_at {
            plan.same.push(SameFiles {
                at: mount.mount.point.clone(),
                same_as,
            });
            continue;
        }
        // An earlier kept mount whose root lies strictly inside this one is left out here, where this mount shows it.
        let mut skips = Vec::new();
        for earlier in &kept {
            let Ok(inside) = earlier.root.strip_prefix(&mount.root) else {
                continue;
            };
            if inside.as_os_str().is_empty() {
                continue;
            }
            let path = under(&mount.mount.point, inside);
            if shows(&path, mount) {
                skips.push(Skip {
                    path,
                    same_as: earlier.mount.point.clone(),
                });
            }
        }
        // The folder of an earlier mount, seen through this one, also tells the earlier one what to leave out: a home
        // that is a bind mount of /data/home is counted at /home and /data/home is left out inside /.
        for earlier in plan.scans.iter_mut() {
            let Ok(inside) = mount.root.strip_prefix(&earlier.mount.root) else {
                continue;
            };
            if inside.as_os_str().is_empty() || !is_home(mount) {
                continue;
            }
            let path = under(&earlier.mount.mount.point, inside);
            if shows(&path, &earlier.mount) {
                earlier.skips.push(Skip {
                    path,
                    same_as: mount.mount.point.clone(),
                });
            }
        }
        kept.push(mount);
        plan.scans.push(PlannedMount {
            mount: mount.clone(),
            skips,
        });
    }
    plan
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::drives::{DriveKey, Role, plan_drives};
    use crate::mountinfo::{parse_mount_details, reachable};

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/storage/mountinfo")
            .join(name);
        fs::read(path).unwrap()
    }

    /// The plan of the drive holding `/`, or else of the first drive.
    fn plan_of(text: &[u8], home: &str, pick: impl Fn(&Drive) -> bool) -> ScanPlan {
        let table = reachable(parse_mount_details(text));
        let listing = plan_drives(
            table.clone(),
            &|mount| {
                (mount.device.0 != 0)
                    .then_some(mount.device)
                    .or(Some((8, 2)))
            },
            Some(Path::new(home)),
        );
        let drive = listing.drives.iter().find(|d| pick(d)).unwrap();
        plan_scan(drive, &table, Some(Path::new(home)))
    }

    fn system(text: &[u8], home: &str) -> ScanPlan {
        plan_of(text, home, |drive| drive.role == Role::System)
    }

    fn scanned(plan: &ScanPlan) -> Vec<String> {
        plan.scans
            .iter()
            .map(|p| p.mount.mount.point.display().to_string())
            .collect()
    }

    fn skips(plan: &ScanPlan, point: &str) -> Vec<(String, String)> {
        plan.scans
            .iter()
            .find(|p| p.mount.mount.point == Path::new(point))
            .unwrap()
            .skips
            .iter()
            .map(|s| {
                (
                    s.path.display().to_string(),
                    s.same_as.display().to_string(),
                )
            })
            .collect()
    }

    fn same(plan: &ScanPlan) -> Vec<(String, String)> {
        plan.same
            .iter()
            .map(|s| (s.at.display().to_string(), s.same_as.display().to_string()))
            .collect()
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_string(), b.to_string())
    }

    #[test]
    fn a_plain_drive_is_one_scan_with_nothing_left_out() {
        let plan = system(&fixture("host.txt"), "/home/u");
        assert_eq!(scanned(&plan), ["/"]);
        assert_eq!(skips(&plan, "/"), []);
        assert_eq!(same(&plan), []);
    }

    #[test]
    fn btrfs_at_and_home_are_counted_where_they_are_and_the_top_level_leaves_them_out() {
        let plan = system(&fixture("btrfs.txt"), "/home/u");
        assert_eq!(scanned(&plan), ["/", "/home", "/mnt/top"]);
        assert_eq!(skips(&plan, "/"), []);
        assert_eq!(skips(&plan, "/home"), []);
        assert_eq!(
            skips(&plan, "/mnt/top"),
            [pair("/mnt/top/@", "/"), pair("/mnt/top/@home", "/home")]
        );
        // Snapshots are counted under the top level, and the everyday mount of them says so.
        assert_eq!(same(&plan), [pair("/.snapshots", "/mnt/top/@snapshots")]);
    }

    #[test]
    fn a_bind_mount_of_a_subfolder_is_the_same_files_as_the_original() {
        let plan = system(&fixture("bind.txt"), "/home/u");
        assert_eq!(scanned(&plan), ["/"]);
        assert_eq!(
            same(&plan),
            [
                pair("/mnt/data", "/srv/data"),
                pair("/home/u/folder-view", "/home/u/folder-src/sub"),
            ]
        );
    }

    #[test]
    fn a_bind_mount_whose_original_folder_is_covered_by_another_mount_is_scanned() {
        let plan = plan_of(&fixture("bind-covered.txt"), "/home/u", |d| {
            d.role == Role::System
        });
        assert_eq!(scanned(&plan), ["/", "/mnt/view"]);
        assert_eq!(same(&plan), []);
        // The covering drive is another drive's business, and the root leaves nothing out of the bind mount.
        assert_eq!(skips(&plan, "/mnt/view"), []);
    }

    #[test]
    fn a_home_that_is_a_bind_mount_inside_root_is_counted_at_home_and_left_out_inside_root() {
        let plan = system(&fixture("home-bind.txt"), "/home/u");
        assert_eq!(scanned(&plan), ["/", "/home"]);
        assert_eq!(skips(&plan, "/"), [pair("/data/home", "/home")]);
        assert_eq!(skips(&plan, "/home"), []);
        assert_eq!(same(&plan), []);
    }

    #[test]
    fn a_home_with_the_very_same_root_as_root_is_the_same_files() {
        let text = b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n2 1 8:2 / /home rw - ext4 /dev/sda2 rw\n";
        let plan = system(text, "/home/u");
        assert_eq!(scanned(&plan), ["/"]);
        assert_eq!(same(&plan), [pair("/home", "/")]);
    }

    #[test]
    fn the_same_root_twice_keeps_root_then_the_shorter_path_then_byte_order() {
        let plan = system(&fixture("same-root-twice.txt"), "/home/u");
        assert_eq!(scanned(&plan), ["/"]);
        assert_eq!(
            same(&plan),
            [pair("/mnt/again", "/"), pair("/mnt/a-copy", "/")]
        );

        let text = b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n\
            2 1 8:9 / /mnt/bb rw - ext4 /dev/sdb rw\n\
            3 1 8:9 / /mnt/b rw - ext4 /dev/sdb rw\n\
            4 1 8:9 / /mnt/a rw - ext4 /dev/sdb rw\n";
        let plan = plan_of(text, "/home/u", |d| d.key == DriveKey::Device((8, 9)));
        assert_eq!(scanned(&plan), ["/mnt/a"]);
        assert_eq!(
            same(&plan),
            [pair("/mnt/b", "/mnt/a"), pair("/mnt/bb", "/mnt/a")]
        );
    }

    #[test]
    fn a_folder_is_left_out_only_where_the_mount_really_shows_it() {
        // Something else is mounted on /mnt/top/@home, so the top level cannot reach those files there.
        let text = b"1 0 0:50 /@ / rw - btrfs /dev/sda2 rw\n\
            2 1 0:50 /@home /home rw - btrfs /dev/sda2 rw\n\
            3 1 0:50 / /mnt/top rw - btrfs /dev/sda2 rw\n\
            4 3 8:16 / /mnt/top/@home rw - ext4 /dev/sdb rw\n";
        let plan = system(text, "/home/u");
        assert_eq!(skips(&plan, "/mnt/top"), [pair("/mnt/top/@", "/")]);
    }

    #[test]
    fn the_second_drives_plan_has_only_its_own_mounts() {
        let plan = plan_of(&fixture("home-separate.txt"), "/home/u", |d| {
            d.role == Role::Home
        });
        assert_eq!(scanned(&plan), ["/home"]);
    }
}
