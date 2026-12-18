//! The entries of a browsed folder: what one is, how big, and which of them the screen gets (decision 0023,
//! amendment 9.2b). Pure. The reader (`folder_read`) lists the whole folder; `choose` keeps what the screen shows:
//! largest first, then by name, at most [`SHOWN_MOST`] and the selected one.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use crate::folder_places::Place;

/// The most entries the screen gets from one folder.
pub const SHOWN_MOST: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    /// A link, with where it points (as the bytes the file system gave). Never followed.
    Link(Vec<u8>),
    /// A socket, a pipe, a device file.
    Other,
}

/// Who can open a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Open,
    /// Owned by root and not open to the person.
    Administrator,
    /// Owned by someone else (or by the person, with the rights taken away) and not open to the person.
    Owner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Known {
        bytes: u64,
        at_least: bool,
    },
    /// A folder whose size is being worked out.
    Measuring,
    /// Not sized: a link, a special place, a folder the person may not open.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// As the bytes the file system gave.
    pub name: Vec<u8>,
    pub kind: Kind,
    pub size: Size,
    /// Entries inside a folder, when known.
    pub items: Option<u64>,
    /// Seconds since 1970.
    pub changed: Option<i64>,
    pub place: Place,
    pub access: Access,
    /// The size comes from the finished scan of the drive, not from a look made now.
    pub from_scan: bool,
}

/// What did not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct More {
    pub count: usize,
    /// The known sizes of those entries added up.
    pub bytes: u64,
    /// Every size was known when the choice was made: the hidden ones are smaller than the last one shown.
    pub smaller: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub entries: Vec<Entry>,
    pub more: Option<More>,
}

/// What an entry is sorted by: sized ones first, the larger first, then by name as bytes.
fn order_key(entry: &Entry) -> (u8, std::cmp::Reverse<u64>, &[u8]) {
    match entry.size {
        Size::Known { bytes, .. } => (0, std::cmp::Reverse(bytes), &entry.name),
        Size::Measuring | Size::Unknown => (1, std::cmp::Reverse(0), &entry.name),
    }
}

/// Largest first, then by name. An entry with no size comes after every sized one.
///
/// With more than [`SHOWN_MOST`] entries: while some folders are still being measured, those folders are chosen first
/// (so none is hidden before its size is known) and the rest is "more", not "smaller"; once every size is known the
/// largest are chosen. The pinned name (the selected entry) is always kept, as one more.
pub fn choose(all: &[Entry], pinned: Option<&[u8]>) -> Chosen {
    // Work on positions, so that only what is shown is copied.
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by(|&a, &b| match (all.get(a), all.get(b)) {
        (Some(a), Some(b)) => order_key(a).cmp(&order_key(b)),
        _ => std::cmp::Ordering::Equal,
    });
    let sorted: Vec<&Entry> = order.iter().filter_map(|&place| all.get(place)).collect();
    if sorted.len() <= SHOWN_MOST {
        return Chosen {
            entries: sorted.into_iter().cloned().collect(),
            more: None,
        };
    }
    let unsettled = sorted.iter().any(|entry| entry.size == Size::Measuring);
    let mut keep = vec![false; sorted.len()];
    let mut taken = 0;
    if unsettled {
        for (place, entry) in sorted.iter().enumerate() {
            if taken < SHOWN_MOST && entry.size == Size::Measuring {
                if let Some(flag) = keep.get_mut(place) {
                    *flag = true;
                }
                taken += 1;
            }
        }
    }
    for flag in &mut keep {
        if taken >= SHOWN_MOST {
            break;
        }
        if !*flag {
            *flag = true;
            taken += 1;
        }
    }
    if let Some(name) = pinned
        && let Some(place) = sorted.iter().position(|entry| entry.name == name)
        && let Some(flag) = keep.get_mut(place)
    {
        *flag = true;
    }
    let (mut count, mut bytes) = (0, 0_u64);
    let mut entries = Vec::with_capacity(taken + 1);
    for (entry, kept) in sorted.into_iter().zip(keep) {
        if kept {
            entries.push(entry.clone());
        } else {
            count += 1;
            if let Size::Known { bytes: own, .. } = entry.size {
                bytes = bytes.saturating_add(own);
            }
        }
    }
    Chosen {
        entries,
        more: Some(More {
            count,
            bytes,
            smaller: !unsettled,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: Kind, size: Size) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind,
            size,
            items: None,
            changed: None,
            place: Place::Plain,
            access: Access::Open,
            from_scan: false,
        }
    }

    fn file(name: &str, bytes: u64) -> Entry {
        entry(
            name,
            Kind::File,
            Size::Known {
                bytes,
                at_least: false,
            },
        )
    }

    fn folder(name: &str, size: Size) -> Entry {
        entry(name, Kind::Folder, size)
    }

    fn names(chosen: &Chosen) -> Vec<String> {
        chosen
            .entries
            .iter()
            .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
            .collect()
    }

    #[test]
    fn largest_first_then_by_name_and_unsized_last() {
        let chosen = choose(
            &[
                file("b", 10),
                folder("measuring", Size::Measuring),
                file("a", 10),
                entry("link", Kind::Link(b"/x".to_vec()), Size::Unknown),
                file("big", 500),
                file("empty", 0),
            ],
            None,
        );
        assert_eq!(
            names(&chosen),
            ["big", "a", "b", "empty", "link", "measuring"]
        );
        assert_eq!(chosen.more, None);
    }

    #[test]
    fn names_are_compared_as_bytes() {
        let chosen = choose(&[file("é", 1), file("z", 1), file("A", 1)], None);
        assert_eq!(names(&chosen), ["A", "z", "é"]);
    }

    #[test]
    fn more_than_the_most_keeps_the_largest_and_counts_the_rest_as_smaller() {
        let all: Vec<Entry> = (0..2_500)
            .map(|number| file(&format!("f{number:05}"), 10_000 - number))
            .collect();
        let chosen = choose(&all, None);
        assert_eq!(chosen.entries.len(), SHOWN_MOST);
        assert_eq!(names(&chosen)[0], "f00000");
        let hidden: u64 = (2_000..2_500).map(|number| 10_000 - number).sum();
        assert_eq!(
            chosen.more,
            Some(More {
                count: 500,
                bytes: hidden,
                smaller: true
            })
        );
    }

    #[test]
    fn while_folders_are_measured_the_folders_are_chosen_first_and_the_rest_is_not_called_smaller()
    {
        let mut all: Vec<Entry> = (0..2_100)
            .map(|number| file(&format!("f{number:05}"), 1_000_000 + number))
            .collect();
        all.push(folder("unmeasured-a", Size::Measuring));
        all.push(folder("unmeasured-b", Size::Measuring));
        let chosen = choose(&all, None);
        assert_eq!(chosen.entries.len(), SHOWN_MOST);
        let shown = names(&chosen);
        assert!(shown.contains(&"unmeasured-a".to_string()));
        assert!(shown.contains(&"unmeasured-b".to_string()));
        let more = chosen.more.unwrap();
        assert_eq!(more.count, 102);
        assert!(!more.smaller);
    }

    #[test]
    fn the_selected_one_stays_even_when_it_falls_outside() {
        let mut all: Vec<Entry> = (0..2_300)
            .map(|number| file(&format!("f{number:05}"), 10_000 - number))
            .collect();
        all.push(file("tiny", 1));
        let chosen = choose(&all, Some(b"tiny"));
        assert_eq!(chosen.entries.len(), SHOWN_MOST + 1);
        assert_eq!(names(&chosen).last().map(String::as_str), Some("tiny"));
        let more = chosen.more.unwrap();
        assert_eq!(more.count, 300);
    }

    #[test]
    fn a_selected_name_that_is_not_in_the_list_changes_nothing() {
        let chosen = choose(&[file("a", 1)], Some(b"gone"));
        assert_eq!(names(&chosen), ["a"]);
    }
}
