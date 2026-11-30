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
pub fn parse_locks(text: &str) -> Vec<FlockLine> {
    text.lines().filter_map(holder).collect()
}

/// One line: `1: FLOCK  ADVISORY  WRITE 898 103:02:6034219 0 EOF`. A waiting process has `->` after the number, so
/// its second word is not `FLOCK`.
fn holder(line: &str) -> Option<FlockLine> {
    let mut words = line.split_ascii_whitespace();
    words.next()?.strip_suffix(':')?;
    if words.next()? != "FLOCK" || words.next()? != "ADVISORY" || words.next()? != "WRITE" {
        return None;
    }
    let pid = words.next()?.parse().ok()?;
    let mut file = words.next()?.split(':');
    let major = u32::from_str_radix(file.next()?, 16).ok()?;
    let minor = u32::from_str_radix(file.next()?, 16).ok()?;
    let inode = file.next()?.parse().ok()?;
    // The range, then nothing: a line cut short must not give a shorter inode.
    let rest = (words.next(), words.next(), words.next(), file.next());
    if !matches!(rest, (Some("0"), Some("EOF"), None, None)) {
        return None;
    }
    Some(FlockLine {
        pid,
        major,
        minor,
        inode,
    })
}

/// The (major, minor) of a device number as `stat` gives it, split the way glibc does.
pub fn dev_numbers(dev: u64) -> (u32, u32) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    // Each part is 32 bits in glibc: the casts keep exactly those.
    (major as u32, minor as u32)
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
        assert!(
            found.contains(&flock(898, 0x103, 2, 6_034_219)),
            "{found:?}"
        );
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
