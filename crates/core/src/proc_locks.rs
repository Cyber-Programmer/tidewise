//! The `flock` holders in `/proc/locks` (WBS 6.25b, decision 0013): how the app sees that a job lock is held, and by
//! which process, without opening the lock file. The caller reads the file; this only reads its text.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

/// One held `flock`: who holds it, and on which file (device major and minor, inode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlockLine {
    pub pid: u32,
    pub major: u32,
    pub minor: u32,
    pub inode: u64,
}

/// The exclusive `flock` holders. Every other kind of line (POSIX and OFD locks, shared locks, processes only
/// waiting) and every line that is not in the kernel's shape is left out.
pub fn parse_locks(_text: &str) -> Vec<FlockLine> {
    Vec::new()
}

/// The (major, minor) of a device number as `stat` gives it, split the way glibc does.
pub fn dev_numbers(_dev: u64) -> (u32, u32) {
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = include_str!("../../../tests/fixtures/proc-locks/host.txt");
    const JOB: &str = include_str!("../../../tests/fixtures/proc-locks/job.txt");
    const BROKEN: &str = include_str!("../../../tests/fixtures/proc-locks/broken.txt");

    fn flock(pid: u32, major: u32, minor: u32, inode: u64) -> FlockLine {
        FlockLine {
            pid,
            major,
            minor,
            inode,
        }
    }

    #[test]
    fn a_real_hosts_file_gives_its_flock_holders_with_hex_device_numbers() {
        let found = parse_locks(HOST);
        assert!(found.contains(&flock(898, 0x103, 2, 6_034_219)), "{found:?}");
        assert!(found.contains(&flock(2054, 0, 0x48, 105)), "{found:?}");
        let expected = HOST.lines().filter(|line| line.contains("FLOCK")).count();
        assert_eq!(found.len(), expected);
    }

    #[test]
    fn only_the_holder_of_an_exclusive_flock_counts() {
        assert_eq!(parse_locks(JOB), [flock(4321, 0, 0x19, 57)]);
    }

    #[test]
    fn broken_lines_are_left_out() {
        assert_eq!(parse_locks(BROKEN), []);
        assert_eq!(parse_locks(""), []);
    }

    #[test]
    fn a_device_number_splits_as_glibc_does() {
        // /run on a tmpfs, an nvme partition, and numbers above 8 bits of minor and 12 of major.
        assert_eq!(dev_numbers(0x19), (0, 0x19));
        assert_eq!(dev_numbers(0x1_0302), (0x103, 2));
        assert_eq!(dev_numbers(0x0010_0345), (3, 0x145));
        assert_eq!(dev_numbers(0x0000_1000_0000_0000), (0x1000, 0));
    }
}
