//! Largest files of a drive (WBS 9.5, decision 0023): where the lists come from, and the one list the report keeps.
//! No clock and no file system in here: the planning and the merging are pure.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use tidewise_scan::BigFile;

use crate::drives::Role;
use crate::mountinfo::MountDetails;
use crate::scan_plan::PlannedMount;

/// Where the list of a drive comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LargestPlace {
    /// The home folder, on the drive that holds it.
    Home,
    /// The whole drive: it does not hold the home folder.
    #[default]
    Drive,
    /// The drive should list the home folder, and it could not be found or opened. The list is empty.
    HomeUnavailable,
}

/// The one list of a drive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriveLargest {
    /// At most 50 per type group and age group; absolute paths as bytes.
    pub files: Vec<BigFile>,
    pub place: LargestPlace,
    /// The scan did not finish, so a file may be missing.
    pub cut: bool,
}

/// What one scanned mount adds to the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountPart {
    /// Nothing: it is not in the place the list is from.
    None,
    /// Every file of the mount.
    Whole,
    /// Only the files below the home folder.
    Home,
}

/// Where the list comes from and what each planned mount adds to it.
///
/// - The drive that holds the home folder lists **home only**: the home mount adds the files below home, a mount of the
///   same drive that lies below home adds all its files, any other mount adds none.
/// - Any other drive lists every mount.
/// - The system disk or a drive of its own that should hold home, when no home is known, lists nothing and says why.
pub fn plan_largest(
    role: Role,
    home: Option<&Path>,
    table: &[MountDetails],
    scans: &[PlannedMount],
) -> (LargestPlace, Vec<MountPart>) {
    let home_mount = home
        .and_then(|home| crate::drive_scan::holder(table, home))
        .map(|found| found.mount.point.as_path());
    let holds_home = home_mount.is_some_and(|point| {
        scans
            .iter()
            .any(|one| one.mount.mount.point.as_path() == point)
    });
    if let (true, Some(home_mount), Some(home)) = (holds_home, home_mount, home) {
        let parts = scans
            .iter()
            .map(|one| {
                if one.mount.mount.point.as_path() == home_mount {
                    MountPart::Home
                } else if one.mount.mount.point.as_path().starts_with(home) {
                    MountPart::Whole
                } else {
                    MountPart::None
                }
            })
            .collect();
        return (LargestPlace::Home, parts);
    }
    if home.is_none() && matches!(role, Role::System | Role::Home) {
        return (
            LargestPlace::HomeUnavailable,
            scans.iter().map(|_| MountPart::None).collect(),
        );
    }
    (
        LargestPlace::Drive,
        scans.iter().map(|_| MountPart::Whole).collect(),
    )
}

/// `relative` (from the mount's own folder, as the scanner gives it) as an absolute path.
pub fn absolute(point: &Path, relative: &[u8]) -> Vec<u8> {
    let mut path = point.as_os_str().as_bytes().to_vec();
    if relative.is_empty() {
        return path;
    }
    if path.last() != Some(&b'/') {
        path.push(b'/');
    }
    path.extend_from_slice(relative);
    path
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::mountinfo::Mount;

    fn mount(point: &str) -> PlannedMount {
        PlannedMount {
            mount: MountDetails {
                mount: Mount {
                    point: PathBuf::from(point),
                    fstype: "ext4".into(),
                    source: "/dev/sdz1".into(),
                },
                id: 1,
                parent_id: 0,
                device: (8, 1),
                root: "/".into(),
            },
            skips: Vec::new(),
        }
    }

    fn table(planned: &[PlannedMount]) -> Vec<MountDetails> {
        planned.iter().map(|one| one.mount.clone()).collect()
    }

    #[test]
    fn the_drive_that_holds_home_lists_home_only() {
        let planned = [mount("/")];
        let (place, parts) = plan_largest(
            Role::System,
            Some(Path::new("/home/you")),
            &table(&planned),
            &planned,
        );
        assert_eq!(place, LargestPlace::Home);
        assert_eq!(parts, [MountPart::Home]);
    }

    #[test]
    fn a_mount_below_home_is_home_and_one_beside_it_is_not() {
        let planned = [mount("/"), mount("/home/you/Games"), mount("/data")];
        let (place, parts) = plan_largest(
            Role::System,
            Some(Path::new("/home/you")),
            &table(&planned),
            &planned,
        );
        assert_eq!(place, LargestPlace::Home);
        assert_eq!(parts, [MountPart::Home, MountPart::Whole, MountPart::None]);
    }

    #[test]
    fn a_drive_that_does_not_hold_home_lists_every_mount() {
        let system = [mount("/")];
        let other = [mount("/mnt/usb"), mount("/mnt/usb/more")];
        let mut all = table(&system);
        all.extend(table(&other));
        let (place, parts) = plan_largest(Role::Other, Some(Path::new("/home/you")), &all, &other);
        assert_eq!(place, LargestPlace::Drive);
        assert_eq!(parts, [MountPart::Whole, MountPart::Whole]);
    }

    #[test]
    fn with_no_home_the_system_disk_says_so_and_lists_nothing() {
        let planned = [mount("/")];
        let (place, parts) = plan_largest(Role::System, None, &table(&planned), &planned);
        assert_eq!(place, LargestPlace::HomeUnavailable);
        assert_eq!(parts, [MountPart::None]);
        let (place, _) = plan_largest(Role::Other, None, &table(&planned), &planned);
        assert_eq!(place, LargestPlace::Drive);
    }

    #[test]
    fn a_path_is_the_mount_point_and_the_relative_path() {
        assert_eq!(absolute(Path::new("/"), b"a/b.mp4"), b"/a/b.mp4");
        assert_eq!(
            absolute(Path::new("/mnt/usb"), b"a\xff/b"),
            b"/mnt/usb/a\xff/b"
        );
        assert_eq!(absolute(Path::new("/mnt/usb"), b""), b"/mnt/usb");
    }
}
