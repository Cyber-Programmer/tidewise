//! The boot time in `/proc/stat` (WBS 6.22): how the app tells a `db.lck` made before this boot (nothing survives a
//! boot, so it was left behind) from one that may be in use. The caller reads the file; this only reads its text.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

/// `btime`, the Unix time of the boot, from the text of `/proc/stat`. Stub: not written yet.
pub fn parse_boot_time(_text: &str) -> Option<u64> {
    Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = include_str!("../../../tests/fixtures/proc-stat/host.txt");
    const NO_BTIME: &str = include_str!("../../../tests/fixtures/proc-stat/no-btime.txt");
    const TWO_BTIME: &str = include_str!("../../../tests/fixtures/proc-stat/two-btime.txt");
    const BROKEN: &str = include_str!("../../../tests/fixtures/proc-stat/broken.txt");

    #[test]
    fn a_real_hosts_file_gives_its_boot_time() {
        assert_eq!(parse_boot_time(HOST), Some(1_796_117_496));
    }

    #[test]
    fn the_line_may_be_anywhere_in_the_file() {
        assert_eq!(parse_boot_time("btime 5\n"), Some(5));
        assert_eq!(
            parse_boot_time("cpu 1 2 3\nbtime 17\nprocs_running 1\n"),
            Some(17)
        );
        assert_eq!(
            parse_boot_time("btime 18446744073709551615\n"),
            Some(u64::MAX)
        );
    }

    #[test]
    fn no_boot_time_line_is_none() {
        assert_eq!(parse_boot_time(NO_BTIME), None);
        assert_eq!(parse_boot_time(""), None);
        assert_eq!(parse_boot_time("\n\n"), None);
        // Another word that only starts or contains it is not the line.
        assert_eq!(parse_boot_time("btimes 5\ncpu btime 6\n xbtime 7\n"), None);
    }

    /// Two answers are no answer: which one is the boot?
    #[test]
    fn two_boot_time_lines_are_none() {
        assert_eq!(parse_boot_time(TWO_BTIME), None);
        assert_eq!(parse_boot_time("btime 5\nbtime 5\n"), None);
        // Even when one of them is not a number.
        assert_eq!(parse_boot_time("btime 5\nbtime x\n"), None);
    }

    #[test]
    fn a_line_that_is_not_exactly_btime_and_digits_is_none() {
        assert_eq!(parse_boot_time(BROKEN), None);
        for text in [
            "btime\n",
            "btime \n",
            "btime  5\n",
            "btime\t5\n",
            "btime 5 6\n",
            "btime 5 \n",
            "btime +5\n",
            "btime -5\n",
            "btime 0x10\n",
            "btime 5e3\n",
            "btime 5.0\n",
            "btime five\n",
            "btime ٥\n",
            "btime 5\r\n",
            "btime 18446744073709551616\n",
            "btime 99999999999999999999999\n",
        ] {
            assert_eq!(parse_boot_time(text), None, "{text:?}");
        }
    }

    /// A read that stopped half way must not give a shorter number: the line has to end.
    #[test]
    fn a_line_that_was_cut_short_is_none() {
        assert_eq!(parse_boot_time("btime 17961"), None);
        assert_eq!(parse_boot_time("cpu 1\nbtime 1796117496"), None);
        assert_eq!(parse_boot_time("btime 1796117496\n"), Some(1_796_117_496));
    }
}
