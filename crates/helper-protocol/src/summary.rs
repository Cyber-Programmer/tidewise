//! `summary`: the one-line text pkexec shows in the password dialog (decision 0005, threat T-02).
//!
//! The app puts this text in argv; the helper recomputes it from the request it validated and refuses on any
//! difference. So the function is deterministic, ASCII only, and capped in length. It describes the request;
//! it is not a hash: it lists the targets (of a removal too), then the chosen providers (named when they all fit, otherwise only
//! counted, never dropped silently), counts the confirmed list, and never shows versions. Package names only: argv is visible to every user in `ps`.

use crate::{
    Action, CleanPackageCache, Install, JournalAge, PackageRef, Remove, Request, TrimJournal,
};

/// Longest summary, in bytes. Longer lists are cut with "and N more".
pub const MAX_SUMMARY_BYTES: usize = 200;

/// The text for `request`. Works on any request, validated or not: whatever it holds, the result is printable
/// ASCII (anything else becomes `?`) and at most `MAX_SUMMARY_BYTES` long.
///
/// A clean of the cache names no file: `clean package cache of ...`, counts and the number kept (`clean_text`). Nor does
/// a journal trim: a count and the age (`trim_text`).
///
/// Shapes: `install a b with c (N packages)`, `update system (N packages)`,
/// `update system and install a b with c (N packages)`, `remove a b (N packages)`. `N` is the length of the confirmed list. Targets are
/// listed in request order while they fit; the rest become `and K more`. The chosen providers are named
/// (`with c d`) only when every target and every provider fits; otherwise they are counted
/// (`with 2 providers`, `with 1 provider`), so a request that has providers always says so.
pub fn summary(request: &Request) -> String {
    match &request.action {
        Action::Install(install) => install_text("install", install),
        Action::UpdateSystemAndInstall(install) => {
            install_text("update system and install", install)
        }
        Action::UpdateSystem(update) => {
            format!("update system{}", total(update.transaction.len()))
        }
        Action::Remove(remove) => remove_text(remove),
        Action::CleanPackageCache(clean) => clean_text(clean),
        Action::TrimJournal(trim) => trim_text(trim),
    }
}

fn install_text(verb: &str, install: &Install) -> String {
    let total = total(install.transaction.len());
    let count = install.targets.len();
    // What says "providers exist" when their names do not fit. Its room is kept back while targets are added,
    // so it is never the part that gets cut.
    let counted = counted_providers(install.providers.len());

    let mut text = String::from(verb);
    let words = install.targets.iter().map(word);
    if list_words(&mut text, words, count, counted.len() + total.len()) < count {
        text.push_str(&counted);
        text.push_str(&total);
        return text;
    }

    // Every target is listed. Name the providers if they all fit too, otherwise count them.
    let mut with = String::new();
    if !install.providers.is_empty() {
        with.push_str(" with");
        for answer in &install.providers {
            let word = word(&answer.chosen);
            if text.len() + with.len() + 1 + word.len() + total.len() > MAX_SUMMARY_BYTES {
                with = counted.clone();
                break;
            }
            with.push(' ');
            with.push_str(&word);
        }
    }
    text.push_str(&with);
    text.push_str(&total);
    text
}

/// `remove a b (N packages)`: installed names only, `N` the length of the confirmed list.
fn remove_text(remove: &Remove) -> String {
    let total = total(remove.transaction.len());
    let count = remove.targets.len();
    let mut text = String::from("remove");
    let words = remove.targets.iter().map(|name| ascii(name));
    list_words(&mut text, words, count, total.len());
    text.push_str(&total);
    text
}

/// `clean package cache of N old version files and M removed app files (keep K)`: numbers only, a group left out when it
/// is empty.
fn clean_text(clean: &CleanPackageCache) -> String {
    let groups = [
        (clean.old_versions.len(), "old version file"),
        (clean.removed_apps.len(), "removed app file"),
    ];
    let parts: Vec<String> = groups
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| {
            let plural = if count == 1 { "" } else { "s" };
            format!("{count} {what}{plural}")
        })
        .collect();
    format!(
        "clean package cache of {} (keep {})",
        parts.join(" and "),
        clean.keep
    )
}

/// `trim journal of N files older than 2 weeks`: a number and the age, never a file name.
fn trim_text(trim: &TrimJournal) -> String {
    let count = trim.files.len();
    let plural = if count == 1 { "" } else { "s" };
    let age = match trim.age {
        JournalAge::OneWeek => "1 week",
        JournalAge::TwoWeeks => "2 weeks",
        JournalAge::OneMonth => "1 month",
    };
    format!("trim journal of {count} file{plural} older than {age}")
}

/// Appends as many of `words` as fit beside `reserved` bytes that must still follow, in order, and `and K more` (after
/// `...` if none fit) for the rest. Returns how many were listed.
fn list_words(
    text: &mut String,
    words: impl Iterator<Item = String>,
    count: usize,
    reserved: usize,
) -> usize {
    let mut shown = 0;
    for (index, word) in words.enumerate() {
        let ending = more(count - index - 1).len() + reserved;
        if text.len() + 1 + word.len() + ending > MAX_SUMMARY_BYTES {
            break;
        }
        text.push(' ');
        text.push_str(&word);
        shown += 1;
    }
    if shown < count {
        if shown == 0 {
            text.push_str(" ...");
        }
        text.push_str(&more(count - shown));
    }
    shown
}

/// ` (N packages)`, or ` (1 package)`.
fn total(count: usize) -> String {
    if count == 1 {
        " (1 package)".to_string()
    } else {
        format!(" ({count} packages)")
    }
}

/// ` and K more` when `remaining` targets are not listed, nothing otherwise.
fn more(remaining: usize) -> String {
    if remaining == 0 {
        String::new()
    } else {
        format!(" and {remaining} more")
    }
}

/// ` with N providers` (or ` with 1 provider`), nothing when there are none.
fn counted_providers(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => " with 1 provider".to_string(),
        _ => format!(" with {count} providers"),
    }
}

/// `repo/name`, as ASCII.
fn word(package: &PackageRef) -> String {
    format!("{}/{}", ascii(&package.repo), ascii(&package.name))
}

/// Printable ASCII only: every other character becomes `?`. Only the first `MAX_SUMMARY_BYTES` characters are
/// looked at, so a 1 MB name costs no more than a short one.
fn ascii(text: &str) -> String {
    text.chars()
        .take(MAX_SUMMARY_BYTES)
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action, Install, InstalledItem, PROTOCOL_VERSION, PackageRef, ProviderChoice, Remove,
        TransactionItem, UpdateSystem,
    };

    const INSTALL: &str = include_str!("../../../tests/fixtures/helper-protocol/install.json");
    const UPDATE: &str = include_str!("../../../tests/fixtures/helper-protocol/update-system.json");
    const BOTH: &str =
        include_str!("../../../tests/fixtures/helper-protocol/update-system-and-install.json");

    /// A number for each action. No `_` arm on purpose (review 5.8 R-07): a new `Action` does not compile here until it
    /// is given a number, and `LAST_ACTION` must grow with it, which makes the test below fail until there is a fixture
    /// (and so a summary sample) of the new kind.
    fn action_kind(action: &Action) -> usize {
        match action {
            Action::Install(_) => 0,
            Action::UpdateSystem(_) => 1,
            Action::UpdateSystemAndInstall(_) => 2,
            Action::Remove(_) => 3,
            Action::CleanPackageCache(_) => 4,
            Action::TrimJournal(_) => 5,
        }
    }
    const LAST_ACTION: usize = 5;
    const CLEAN: &str =
        include_str!("../../../tests/fixtures/helper-protocol/clean-package-cache.json");
    const REMOVE: &str = include_str!("../../../tests/fixtures/helper-protocol/remove.json");

    const TRIM: &str = include_str!("../../../tests/fixtures/helper-protocol/trim-journal.json");

    #[test]
    fn a_trim_says_how_many_files_and_how_old() {
        assert_eq!(
            summary(&from_json(TRIM)),
            "trim journal of 2 files older than 2 weeks"
        );
        let one = |age| Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::TrimJournal(crate::TrimJournal {
                age,
                files: vec!["x".to_string()],
            }),
        };
        assert_eq!(
            summary(&one(crate::JournalAge::OneWeek)),
            "trim journal of 1 file older than 1 week"
        );
        assert_eq!(
            summary(&one(crate::JournalAge::OneMonth)),
            "trim journal of 1 file older than 1 month"
        );
    }

    #[test]
    fn every_action_kind_has_a_fixture_and_so_a_summary_sample() {
        let seen: std::collections::BTreeSet<usize> = [INSTALL, UPDATE, BOTH, REMOVE, CLEAN, TRIM]
            .iter()
            .map(|text| action_kind(&from_json(text).action))
            .collect();
        let every_kind: std::collections::BTreeSet<usize> = (0..=LAST_ACTION).collect();
        assert_eq!(seen, every_kind, "an action has no fixture");
    }

    fn from_json(text: &str) -> Request {
        serde_json::from_str(text).unwrap()
    }

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    fn choice(dependency: &str, repo: &str, name: &str) -> ProviderChoice {
        ProviderChoice {
            dependency: dependency.to_string(),
            chosen: pkg(repo, name),
        }
    }

    /// `count` confirmed lines (their content does not matter to the summary, only how many).
    fn lines(count: usize) -> Vec<TransactionItem> {
        (0..count)
            .map(|n| TransactionItem {
                repo: "extra".to_string(),
                name: format!("p{n}"),
                version: "1-1".to_string(),
            })
            .collect()
    }

    fn install(targets: Vec<PackageRef>, providers: Vec<ProviderChoice>, count: usize) -> Request {
        Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::Install(Install {
                targets,
                providers,
                transaction: lines(count),
            }),
        }
    }

    fn update(count: usize) -> Request {
        Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::UpdateSystem(UpdateSystem {
                transaction: lines(count),
            }),
        }
    }

    fn total(count: usize) -> String {
        if count == 1 {
            " (1 package)".to_string()
        } else {
            format!(" ({count} packages)")
        }
    }

    fn is_printable_ascii(text: &str) -> bool {
        text.bytes().all(|b| (0x20..=0x7e).contains(&b))
    }

    #[test]
    fn the_sample_requests_read_like_this() {
        assert_eq!(
            summary(&from_json(INSTALL)),
            "install extra/dbeaver with extra/jre-openjdk (5 packages)"
        );
        assert_eq!(summary(&from_json(UPDATE)), "update system (3 packages)");
        assert_eq!(
            summary(&from_json(BOTH)),
            "update system and install extra/vlc (2 packages)"
        );
    }

    fn removal(targets: &[&str], lines: usize) -> Request {
        Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::Remove(Remove {
                targets: targets.iter().map(|name| name.to_string()).collect(),
                transaction: (0..lines)
                    .map(|n| InstalledItem {
                        name: format!("p{n}"),
                        version: "9-9".to_string(),
                    })
                    .collect(),
            }),
        }
    }

    #[test]
    fn a_removal_reads_like_this() {
        assert_eq!(summary(&from_json(REMOVE)), "remove firefox (3 packages)");
        assert_eq!(summary(&removal(&["a", "b"], 2)), "remove a b (2 packages)");
        assert_eq!(summary(&removal(&["a"], 1)), "remove a (1 package)");
    }

    #[test]
    fn a_long_removal_is_cut_like_an_install() {
        let long: Vec<String> = (0..100)
            .map(|n| format!("package-with-a-long-name-{n:03}"))
            .collect();
        let names: Vec<&str> = long.iter().map(String::as_str).collect();
        let text = summary(&removal(&names, 120));
        assert!(text.len() <= MAX_SUMMARY_BYTES, "{text}");
        assert!(
            text.starts_with("remove package-with-a-long-name-000 "),
            "{text}"
        );
        assert!(text.ends_with(" more (120 packages)"), "{text}");

        let huge = "a".repeat(300);
        assert_eq!(
            summary(&removal(&[&huge], 2)),
            "remove ... and 1 more (2 packages)"
        );
    }

    #[test]
    fn a_hostile_name_in_a_removal_comes_out_as_printable_ascii() {
        let text = summary(&removal(&["caf\u{e9}\u{202e}"], 1));
        assert_eq!(text, "remove caf?? (1 package)");
    }

    #[test]
    fn exact_text_for_each_shape() {
        assert_eq!(summary(&update(143)), "update system (143 packages)");
        assert_eq!(summary(&update(1)), "update system (1 package)");
        assert_eq!(
            summary(&install(
                vec![pkg("extra", "dbeaver"), pkg("extra", "gimp")],
                vec![],
                14
            )),
            "install extra/dbeaver extra/gimp (14 packages)"
        );
        assert_eq!(
            summary(&install(
                vec![pkg("extra", "a")],
                vec![choice("x", "extra", "b"), choice("y", "core", "c")],
                3
            )),
            "install extra/a with extra/b core/c (3 packages)"
        );
    }

    #[test]
    fn the_same_request_gives_the_same_text() {
        for text in [INSTALL, UPDATE, BOTH] {
            let request = from_json(text);
            assert_eq!(summary(&request), summary(&request.clone()));
        }
    }

    #[test]
    fn versions_and_confirmed_names_are_not_in_the_text_only_their_count() {
        let mut changed = from_json(INSTALL);
        if let Action::Install(install) = &mut changed.action {
            for line in &mut install.transaction {
                line.version = "9.9.9-9".to_string();
            }
        }
        assert_eq!(summary(&changed), summary(&from_json(INSTALL)));
    }

    #[test]
    fn requests_that_differ_in_what_the_user_sees_read_differently() {
        let base = install(vec![pkg("extra", "a"), pkg("extra", "b")], vec![], 4);
        let other_repo = install(vec![pkg("multilib", "a"), pkg("extra", "b")], vec![], 4);
        let other_order = install(vec![pkg("extra", "b"), pkg("extra", "a")], vec![], 4);
        let other_count = install(vec![pkg("extra", "a"), pkg("extra", "b")], vec![], 5);
        let one_provider = install(
            vec![pkg("extra", "a"), pkg("extra", "b")],
            vec![choice("x", "extra", "c")],
            4,
        );
        let other_provider = install(
            vec![pkg("extra", "a"), pkg("extra", "b")],
            vec![choice("x", "extra", "d")],
            4,
        );
        let both = Request {
            protocol_version: PROTOCOL_VERSION,
            action: match base.action.clone() {
                Action::Install(i) => Action::UpdateSystemAndInstall(i),
                other => other,
            },
        };
        let all = [
            &base,
            &other_repo,
            &other_order,
            &other_count,
            &one_provider,
            &other_provider,
            &both,
        ];
        for (i, a) in all.iter().enumerate() {
            for b in all.iter().skip(i + 1) {
                assert_ne!(summary(a), summary(b));
            }
        }
    }

    #[test]
    fn a_single_target_is_cut_exactly_at_the_cap() {
        // Walk the name length across the 200-byte line: up to 200 the full text is used, past it the
        // target is replaced by "..." and counted in "and 1 more".
        for len in 1..=300 {
            let name = "a".repeat(len);
            let full = format!("install extra/{name} (2 packages)");
            let text = summary(&install(vec![pkg("extra", &name)], vec![], 2));
            assert!(text.len() <= MAX_SUMMARY_BYTES, "len {len}: {}", text.len());
            if full.len() <= MAX_SUMMARY_BYTES {
                assert_eq!(text, full, "len {len}");
            } else {
                assert_eq!(text, "install ... and 1 more (2 packages)", "len {len}");
            }
        }
    }

    #[test]
    fn and_n_more_counts_the_targets_that_did_not_fit() {
        for count in 1..=100 {
            let targets: Vec<PackageRef> = (0..count)
                .map(|n| pkg("extra", &format!("package-with-a-long-name-{n:03}")))
                .collect();
            let expected = |shown: usize| {
                let mut text = String::from("install");
                if shown == 0 && count > 0 {
                    text.push_str(" ...");
                }
                for target in targets.iter().take(shown) {
                    text.push_str(&format!(" {}/{}", target.repo, target.name));
                }
                if shown < count {
                    text.push_str(&format!(" and {} more", count - shown));
                }
                text.push_str(&total(count));
                text
            };
            let most_that_fit = (0..=count)
                .rev()
                .find(|&shown| expected(shown).len() <= MAX_SUMMARY_BYTES)
                .unwrap();
            let text = summary(&install(targets.clone(), vec![], count));
            assert_eq!(text, expected(most_that_fit), "count {count}");
            assert!(text.len() <= MAX_SUMMARY_BYTES);
            if most_that_fit < count {
                assert!(expected(most_that_fit + 1).len() > MAX_SUMMARY_BYTES);
            }
        }
    }

    #[test]
    fn chosen_providers_are_listed_when_all_of_them_fit_and_counted_when_not() {
        // Walk the provider name length across the cap. When the names do not fit, the summary still says
        // that providers exist (5.2 follow-up: never drop them silently).
        for len in 1..=300 {
            let name = "b".repeat(len);
            let with = format!("install extra/a with extra/{name} (2 packages)");
            let counted = "install extra/a with 1 provider (2 packages)";
            let text = summary(&install(
                vec![pkg("extra", "a")],
                vec![choice("x", "extra", &name)],
                2,
            ));
            if with.len() <= MAX_SUMMARY_BYTES {
                assert_eq!(text, with, "len {len}");
            } else {
                assert_eq!(text, counted, "len {len}");
            }
        }
    }

    #[test]
    fn providers_are_all_or_nothing_and_the_count_says_how_many() {
        let providers: Vec<ProviderChoice> = (0..30)
            .map(|n| choice(&format!("d{n}"), "extra", &format!("provider-{n}")))
            .collect();
        let text = summary(&install(vec![pkg("extra", "a")], providers, 31));
        assert_eq!(text, "install extra/a with 30 providers (31 packages)");
    }

    #[test]
    fn providers_are_counted_when_the_targets_were_cut() {
        let targets: Vec<PackageRef> = (0..50)
            .map(|n| pkg("extra", &format!("package-with-a-long-name-{n:03}")))
            .collect();
        let text = summary(&install(targets, vec![choice("x", "extra", "p")], 60));
        assert!(
            text.ends_with(" more with 1 provider (60 packages)"),
            "{text}"
        );
        assert!(!text.contains("extra/p "), "{text}");
    }

    #[test]
    fn with_providers_the_text_is_still_cut_to_the_cap_and_keeps_the_provider_count() {
        // The room for " with N providers" is kept back while targets are added, so the cap holds and the
        // count is never the part that gets cut.
        for count in 1..=100 {
            let targets: Vec<PackageRef> = (0..count)
                .map(|n| pkg("extra", &format!("package-with-a-long-name-{n:03}")))
                .collect();
            let providers = vec![
                choice("a", "extra", "p1"),
                choice("b", "extra", "p2"),
                choice("c", "extra", "p3"),
            ];
            let text = summary(&install(targets, providers, count + 3));
            assert!(text.len() <= MAX_SUMMARY_BYTES, "count {count}: {text}");
            assert!(
                text.contains(" with extra/p1 extra/p2 extra/p3 (")
                    || text.contains(" with 3 providers ("),
                "count {count}: {text}"
            );
            if text.contains(" more") {
                assert!(
                    text.ends_with(&format!(" with 3 providers ({} packages)", count + 3)),
                    "count {count}: {text}"
                );
            }
        }
    }

    #[test]
    fn a_huge_provider_list_is_counted_in_a_short_text() {
        let providers: Vec<ProviderChoice> = (0..100_000)
            .map(|n| choice("d", "extra", &format!("p{n}")))
            .collect();
        let text = summary(&install(vec![pkg("extra", "a")], providers, 5));
        assert_eq!(text, "install extra/a with 100000 providers (5 packages)");
    }

    #[test]
    fn two_cut_provider_lists_of_different_size_read_differently() {
        let long = "q".repeat(120);
        let one = install(
            vec![pkg("extra", "a")],
            vec![choice("x", "extra", &long)],
            3,
        );
        let two = install(
            vec![pkg("extra", "a")],
            vec![choice("x", "extra", &long), choice("y", "extra", &long)],
            3,
        );
        assert_ne!(summary(&one), summary(&two));
    }

    #[test]
    fn update_system_and_install_lists_providers_the_same_way() {
        let request = Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::UpdateSystemAndInstall(Install {
                targets: vec![pkg("extra", "dbeaver")],
                providers: vec![choice("java-runtime", "extra", "jre-openjdk")],
                transaction: lines(150),
            }),
        };
        assert_eq!(
            summary(&request),
            "update system and install extra/dbeaver with extra/jre-openjdk (150 packages)"
        );
    }

    #[test]
    fn whatever_the_request_holds_the_text_is_printable_ascii_and_capped() {
        let hostile = [
            "a\0b",
            "a\nb",
            "a\rb",
            "\u{1b}[31mred",
            "\u{202e}rtl",
            "\u{430}pp",
            "\u{ff41}\u{ff50}\u{ff50}",
            "caf\u{e9}",
            "\u{1f600}",
            "tab\there",
            "\u{7f}",
            "",
        ];
        let big = "x".repeat(1_000_000);
        for name in hostile.iter().copied().chain(std::iter::once(big.as_str())) {
            let requests = [
                install(vec![pkg(name, name)], vec![choice(name, name, name)], 1),
                install(vec![pkg("extra", name), pkg(name, "b")], vec![], 0),
                Request {
                    protocol_version: PROTOCOL_VERSION,
                    action: Action::UpdateSystemAndInstall(Install {
                        targets: vec![pkg(name, name)],
                        providers: vec![],
                        transaction: vec![],
                    }),
                },
                update(0),
            ];
            for request in &requests {
                let text = summary(request);
                assert!(is_printable_ascii(&text), "{name:?} gave {text:?}");
                assert!(text.len() <= MAX_SUMMARY_BYTES, "{name:?}");
                assert!(!text.is_empty());
            }
        }
    }

    #[test]
    fn non_ascii_becomes_a_question_mark_one_per_character() {
        let text = summary(&install(vec![pkg("extra", "caf\u{e9}\u{430}")], vec![], 2));
        assert_eq!(text, "install extra/caf?? (2 packages)");
    }

    #[test]
    fn empty_lists_and_huge_lists_do_not_break_it() {
        assert_eq!(summary(&install(vec![], vec![], 0)), "install (0 packages)");
        let many: Vec<PackageRef> = (0..100_000)
            .map(|n| pkg("extra", &format!("p{n}")))
            .collect();
        let text = summary(&install(many, vec![], 100_000));
        assert!(text.len() <= MAX_SUMMARY_BYTES);
        assert!(text.ends_with(" (100000 packages)"));
        assert!(text.contains(" more"));
    }

    // ---- the package cache (decision 0022) -------------------------------------------------------------

    fn clean_of(keep: u8, old: usize, removed: usize) -> Request {
        let names = |count: usize, tag: &str| {
            (0..count)
                .map(|i| format!("{tag}{i}-1-1-any.pkg.tar.zst"))
                .collect()
        };
        Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::CleanPackageCache(crate::CleanPackageCache {
                keep,
                old_versions: names(old, "o"),
                removed_apps: names(removed, "r"),
            }),
        }
    }

    #[test]
    fn a_clean_says_how_many_files_of_each_group_and_how_many_are_kept() {
        assert_eq!(
            summary(&from_json(CLEAN)),
            "clean package cache of 2 old version files and 1 removed app file (keep 3)"
        );
        for (request, text) in [
            (
                clean_of(1, 1, 0),
                "clean package cache of 1 old version file (keep 1)",
            ),
            (
                clean_of(3, 0, 7),
                "clean package cache of 7 removed app files (keep 3)",
            ),
            (
                clean_of(2, 12, 1),
                "clean package cache of 12 old version files and 1 removed app file (keep 2)",
            ),
        ] {
            assert_eq!(summary(&request), text);
        }
    }

    /// The dialog's text never names a file (argv shows in `ps`), is printable ASCII and stays under the cap however
    /// large or odd the request is.
    #[test]
    fn a_clean_summary_holds_numbers_only() {
        for request in [clean_of(3, 5_000, 5_000), clean_of(255, 1, 1)] {
            let text = summary(&request);
            assert!(text.len() <= MAX_SUMMARY_BYTES, "{text}");
            assert!(text.chars().all(|c| (' '..='~').contains(&c)), "{text}");
            assert!(!text.contains("pkg.tar"), "{text}");
        }
    }
}
