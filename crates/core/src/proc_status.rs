//! The `Uid:` line of `/proc/<pid>/status`. Pure: the caller reads the file.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

/// The real and effective user ids of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uids {
    pub real: u32,
    pub effective: u32,
}

impl Uids {
    /// A process is `uid`'s only if both are: a setuid program is not.
    pub fn are_only(self, uid: u32) -> bool {
        self.real == uid && self.effective == uid
    }
}

/// `None` unless there is a `Uid:` line with its four numbers.
pub fn parse_uids(status: &str) -> Option<Uids> {
    let line = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
    let numbers: Vec<u32> = line
        .split_ascii_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    // Real, effective, saved, file system.
    match numbers[..] {
        [real, effective, _, _] => Some(Uids { real, effective }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "Name:\tbash\nUmask:\t0022\nState:\tS (sleeping)\nPid:\t4242\nUid:\t1000\t1001\t1002\t1003\nGid:\t100\t100\t100\t100\n";

    #[test]
    fn the_first_two_numbers_are_real_and_effective() {
        assert_eq!(
            parse_uids(STATUS),
            Some(Uids {
                real: 1000,
                effective: 1001
            })
        );
    }

    #[test]
    fn a_line_that_is_not_there_or_is_broken_gives_nothing() {
        for status in [
            "",
            "Name:\tbash\n",
            "Uid:\n",
            "Uid:\t1000\t1000\t1000\n",
            "Uid:\t1000\t1000\t1000\t1000\t1000\n",
            "Uid:\t1000\tx\t1000\t1000\n",
            "Uid:\t-1\t1000\t1000\t1000\n",
            "Uid:\t99999999999\t1\t1\t1\n",
            "uid:\t1\t1\t1\t1\n",
        ] {
            assert_eq!(parse_uids(status), None, "{status:?}");
        }
    }

    #[test]
    fn only_a_process_with_both_ids_mine_is_mine() {
        let uids = |real, effective| Uids { real, effective };
        assert!(uids(1000, 1000).are_only(1000));
        // A setuid program I started, and one of another user running as me.
        assert!(!uids(1000, 0).are_only(1000));
        assert!(!uids(0, 1000).are_only(1000));
        assert!(!uids(0, 0).are_only(1000));
    }
}
