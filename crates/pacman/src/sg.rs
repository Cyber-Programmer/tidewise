//! Parsers for `pacman -Sg`: the members of package groups (WBS 6.1) and the names of all groups (WBS 6.12).

use std::collections::{HashMap, HashSet};

use crate::ParseError;
use tidewise_names::is_valid_package_name;

/// One line of `-Sg`: a package that belongs to a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMember {
    pub group: String,
    pub name: String,
}

/// A package group with its members, in pacman's order (WBS 6.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageGroup {
    pub name: String,
    pub members: Vec<String>,
}

/// Puts the members of `pacman -Sg <names>` under their groups, in the order of `names`.
///
/// A name with no member lines (the group vanished between the two pacman calls) and members of a group that was
/// not asked for are left out: a group row with nothing to install would be worse than no row.
pub fn group_up(names: &[String], members: Vec<GroupMember>) -> Vec<PackageGroup> {
    let mut by_group: HashMap<String, Vec<String>> = HashMap::new();
    for member in members {
        by_group.entry(member.group).or_default().push(member.name);
    }
    names
        .iter()
        .filter_map(|name| {
            let members = by_group.remove(name)?;
            Some(PackageGroup {
                name: name.clone(),
                members,
            })
        })
        .collect()
}

/// Parses the output of `LC_ALL=C pacman -Sg <group> ...`: one `group member` line per member, in pacman's order.
///
/// Empty text means no members. The first bad line (counted from 1) is an error. A package may be in several
/// groups, and the same group in two repositories (extra and extra-testing) prints the same line twice: an exact
/// repeat is dropped and the first one keeps its place. Which repository a member comes from is not in `-Sg`.
pub fn parse_sg(text: &str) -> Result<Vec<GroupMember>, ParseError> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut members: Vec<GroupMember> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for (index, line) in body.split('\n').enumerate() {
        let member = parse_line(line).ok_or_else(|| ParseError::BadGroupLine {
            line_number: index + 1,
            line: line.to_string(),
        })?;
        if seen.insert((member.group.clone(), member.name.clone())) {
            members.push(member);
        }
    }
    Ok(members)
}

/// Parses the output of `LC_ALL=C pacman -Sg` with no group: one group name per line, in pacman's order (WBS 6.12).
///
/// Empty text means no groups. The first bad line (counted from 1) is an error. A name listed twice (the same
/// group in two repositories) is kept once.
pub fn parse_group_names(text: &str) -> Result<Vec<String>, ParseError> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut names: Vec<String> = Vec::new();
    for (index, line) in body.split('\n').enumerate() {
        if !is_valid_package_name(line) {
            return Err(ParseError::BadGroupLine {
                line_number: index + 1,
                line: line.to_string(),
            });
        }
        if !names.iter().any(|name| name == line) {
            names.push(line.to_string());
        }
    }
    Ok(names)
}

/// One line, or `None` if it is not exactly `group member` with one space.
fn parse_line(line: &str) -> Option<GroupMember> {
    let (group, name) = line.split_once(' ')?;
    // Group names follow the package-name rule in practice (`kf6`, `xorg-drivers`, `base-devel`).
    if !is_valid_package_name(group) || !is_valid_package_name(name) {
        return None;
    }
    Some(GroupMember {
        group: group.to_string(),
        name: name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLASMA: &str = include_str!("../../../tests/fixtures/pacman/sg-plasma.txt");
    const BROKEN: &str = include_str!("../../../tests/fixtures/pacman/sg-broken.txt");
    const NAMES: &str = include_str!("../../../tests/fixtures/pacman/sg-names.txt");
    // Six real lines of `pacman -Sg <every group>`: three members are in two groups.
    const TWO_GROUPS: &str = include_str!("../../../tests/fixtures/pacman/sg-two-groups.txt");
    // Real output of `pacman -Sg tidewise-grp` with the same package in two repositories (test container).
    const TWO_REPOS: &str = include_str!("../../../tests/fixtures/pacman/sg-two-repos.txt");

    fn member(group: &str, name: &str) -> GroupMember {
        GroupMember {
            group: group.to_string(),
            name: name.to_string(),
        }
    }

    fn bad_line(text: &str) -> (usize, String) {
        match parse_sg(text) {
            Err(ParseError::BadGroupLine { line_number, line }) => (line_number, line),
            other => panic!("expected BadGroupLine, got {other:?}"),
        }
    }

    #[test]
    fn the_plasma_group_has_68_members_in_pacmans_order() {
        let members = parse_sg(PLASMA).unwrap();
        assert_eq!(members.len(), 68);
        assert_eq!(members[0], member("plasma", "aurorae"));
        assert_eq!(members[1], member("plasma", "bluedevil"));
        assert!(members.iter().all(|m| m.group == "plasma"));
    }

    #[test]
    fn empty_output_is_no_members() {
        assert_eq!(parse_sg("").unwrap(), Vec::new());
    }

    #[test]
    fn the_final_newline_is_optional() {
        assert_eq!(
            parse_sg("plasma breeze").unwrap(),
            parse_sg("plasma breeze\n").unwrap()
        );
        assert_eq!(parse_sg("plasma breeze").unwrap().len(), 1);
    }

    #[test]
    fn the_broken_fixture_is_an_error_on_its_first_bad_line() {
        assert_eq!(bad_line(BROKEN), (3, "plasma-no-member-name".to_string()));
    }

    #[test]
    fn two_spaces_extra_words_blank_lines_and_carriage_returns_are_errors() {
        assert_eq!(bad_line("plasma  breeze\n").0, 1);
        assert_eq!(bad_line("plasma breeze extra\n").0, 1);
        assert_eq!(bad_line("plasma\n").0, 1);
        assert_eq!(bad_line("plasma breeze\n\nplasma bc\n").0, 2);
        assert_eq!(bad_line("plasma breeze\r\n").0, 1);
        assert_eq!(bad_line(" plasma breeze\n").0, 1);
        assert_eq!(bad_line("plasma breeze \n").0, 1);
        assert_eq!(bad_line("plasma\tbreeze\n").0, 1);
    }

    #[test]
    fn bad_group_or_member_names_are_errors() {
        assert_eq!(bad_line("--force breeze\n").0, 1);
        assert_eq!(bad_line("plasma --force\n").0, 1);
        assert_eq!(bad_line("plasma a/b\n").0, 1);
        assert_eq!(bad_line("pla/sma breeze\n").0, 1);
        assert_eq!(bad_line("plasma .hidden\n").0, 1);
    }

    #[test]
    fn a_member_listed_twice_is_kept_once() {
        // The same group in two repositories (extra and extra-testing) prints the same line twice; the member
        // picker must show it once. Which repository it comes from is the dry run's business, not `-Sg`'s.
        assert_eq!(
            parse_sg("plasma breeze\nplasma breeze\n"),
            Ok(vec![member("plasma", "breeze")])
        );
    }

    #[test]
    fn pacmans_real_output_for_a_group_in_two_repositories_is_read_once() {
        assert_eq!(
            parse_sg(TWO_REPOS),
            Ok(vec![member("tidewise-grp", "tidewise-dummy-upd-grp")])
        );
    }

    #[test]
    fn the_group_list_has_107_names_in_pacmans_order() {
        let names = parse_group_names(NAMES).unwrap();
        assert_eq!(names.len(), 107);
        assert_eq!(names[0], "pro-audio");
        assert_eq!(names[106], "xorg-fonts");
    }

    #[test]
    fn empty_output_is_no_groups() {
        assert_eq!(parse_group_names("").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn the_group_list_final_newline_is_optional() {
        assert_eq!(
            parse_group_names("plasma\ngnome").unwrap(),
            vec!["plasma", "gnome"]
        );
        assert_eq!(parse_group_names("plasma\n").unwrap(), vec!["plasma"]);
    }

    fn bad_name_line(text: &str) -> (usize, String) {
        match parse_group_names(text) {
            Err(ParseError::BadGroupLine { line_number, line }) => (line_number, line),
            other => panic!("expected BadGroupLine, got {other:?}"),
        }
    }

    #[test]
    fn a_bad_group_name_line_is_an_error_with_its_number() {
        assert_eq!(
            bad_name_line("plasma\n--force\n"),
            (2, "--force".to_string())
        );
        assert_eq!(bad_name_line("plasma\n\ngnome\n").0, 2);
        assert_eq!(bad_name_line("plasma\r\n").0, 1);
        assert_eq!(bad_name_line("plasma gnome\n").0, 1);
        assert_eq!(bad_name_line(" plasma\n").0, 1);
        assert_eq!(bad_name_line("a/b\n").0, 1);
        assert_eq!(bad_name_line(".hidden\n").0, 1);
    }

    #[test]
    fn a_group_name_listed_twice_is_kept_once() {
        // The same name from two repositories would otherwise be a second row.
        assert_eq!(
            parse_group_names("plasma\ngnome\nplasma\n").unwrap(),
            vec!["plasma", "gnome"]
        );
    }

    #[test]
    fn a_member_in_two_groups_is_read_in_both() {
        // `pacman -Sg a b` prints each group's members; the same package may be in several groups.
        let members = parse_sg(TWO_GROUPS).unwrap();
        assert_eq!(members.len(), 6);
        assert_eq!(members[0], member("pro-audio", "adlplug-lv2"));
        assert_eq!(members[3], member("lv2-plugins", "adlplug-lv2"));
        assert_eq!(members[5], member("vst-plugins", "adlplug-vst"));
    }

    #[test]
    fn a_repeat_keeps_the_first_place_and_the_order_of_the_rest() {
        let text = "pro-audio adlplug-lv2\nlv2-plugins adlplug-lv2\npro-audio adlplug-lv2\npro-audio bluedevil\n";
        assert_eq!(
            parse_sg(text),
            Ok(vec![
                member("pro-audio", "adlplug-lv2"),
                member("lv2-plugins", "adlplug-lv2"),
                member("pro-audio", "bluedevil"),
            ])
        );
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    fn group(name: &str, members: &[&str]) -> PackageGroup {
        PackageGroup {
            name: name.to_string(),
            members: names(members),
        }
    }

    #[test]
    fn members_go_under_their_groups_in_the_order_of_the_names() {
        let members = parse_sg(TWO_GROUPS).unwrap();
        // The names come in a different order than the members: the names win.
        let grouped = group_up(
            &names(&["vst-plugins", "pro-audio", "lv2-plugins"]),
            members,
        );
        assert_eq!(
            grouped,
            vec![
                group("vst-plugins", &["adlplug-vst"]),
                group("pro-audio", &["adlplug-lv2", "adlplug-vst", "aida-x-lv2"]),
                group("lv2-plugins", &["adlplug-lv2", "aida-x-lv2"]),
            ]
        );
    }

    #[test]
    fn a_name_without_members_and_members_without_a_name_are_left_out() {
        let members = parse_sg(TWO_GROUPS).unwrap();
        // `gone` vanished between the two pacman calls; `vst-plugins` was not asked for.
        let grouped = group_up(&names(&["gone", "lv2-plugins"]), members);
        assert_eq!(
            grouped,
            vec![group("lv2-plugins", &["adlplug-lv2", "aida-x-lv2"])]
        );
    }

    #[test]
    fn no_names_is_no_groups() {
        assert_eq!(group_up(&[], parse_sg(TWO_GROUPS).unwrap()), Vec::new());
        assert_eq!(group_up(&names(&["plasma"]), Vec::new()), Vec::new());
    }
}
