//! What a journal file's name says (decision 0022). journalctl judges an archived file by the time in its name.

/// Whose journal a file is part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    System,
    User(u32),
}

/// A journal file's name, with the time it holds in microseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalName {
    /// Being written to: never removed.
    Active(Owner),
    /// `<owner>@<file id>-<sequence>-<first entry's time>.journal`
    Archived { owner: Owner, head_us: u64 },
    /// `<owner>@<time>-<random>.journal~`: set aside by journald as damaged.
    Damaged { owner: Owner, time_us: u64 },
}

/// `None` for any other name.
pub fn parse_journal_name(_name: &str) -> Option<JournalName> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const VACUUM: &str = include_str!("../../../tests/fixtures/cleaner/journal-vacuum.txt");

    const ID: &str = "11111111111111111111111111111111";

    #[test]
    fn the_names_of_the_vacuum_fixture_are_read() {
        let names: Vec<_> = VACUUM
            .lines()
            .skip_while(|line| !line.starts_with("--- before"))
            .skip(1)
            .take_while(|line| *line != "]")
            .map(|line| {
                parse_journal_name(line.trim().trim_end_matches(',').trim_matches('"')).unwrap()
            })
            .collect();
        assert_eq!(
            names,
            [
                JournalName::Active(Owner::System),
                JournalName::Archived {
                    owner: Owner::System,
                    head_us: 0x0006_5f64_7dab_16e4
                },
                JournalName::Archived {
                    owner: Owner::System,
                    head_us: 0x0006_60f6_d27e_96e4
                },
            ]
        );
    }

    #[test]
    fn user_files_and_damaged_files_are_told_apart() {
        assert_eq!(
            parse_journal_name("user-1000.journal"),
            Some(JournalName::Active(Owner::User(1000)))
        );
        assert_eq!(
            parse_journal_name(&format!(
                "user-1000@{ID}-0000000000000001-00000000000000ff.journal"
            )),
            Some(JournalName::Archived {
                owner: Owner::User(1000),
                head_us: 255
            })
        );
        assert_eq!(
            parse_journal_name("system@00000000000000ff-0123456789abcdef.journal~"),
            Some(JournalName::Damaged {
                owner: Owner::System,
                time_us: 255
            })
        );
    }

    #[test]
    fn any_other_name_is_no_journal_file() {
        let hex = "0000000000000001";
        for name in [
            String::new(),
            "system".to_string(),
            "system.journal.bak".to_string(),
            "other.journal".to_string(),
            "user-.journal".to_string(),
            "user-+1.journal".to_string(),
            "user-x.journal".to_string(),
            "user-99999999999.journal".to_string(),
            "system@.journal".to_string(),
            format!("system@{ID}-{hex}.journal"),
            format!("system@{ID}-{hex}-{hex}-{hex}.journal"),
            format!("system@{ID}-{hex}-000000000000000.journal"),
            format!("system@{ID}-{hex}-000000000000000g.journal"),
            format!("system@{ID}-{hex}-000000000000000A.journal"),
            format!("system@{ID}-{hex}-+00000000000001.journal"),
            format!("system@{hex}-{hex}.journal"),
            format!("system@{ID}-{hex}-{hex}.journal~"),
            format!("fss@{ID}-{hex}-{hex}.journal"),
            format!("*@{ID}-{hex}-{hex}.journal"),
            format!("../system@{ID}-{hex}-{hex}.journal"),
        ] {
            assert_eq!(parse_journal_name(&name), None, "{name:?}");
        }
    }
}
