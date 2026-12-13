//! Turns the `AppsModel` into the exact words and flags the Apps screen shows.
//! No Slint types here, so every string the window displays is unit-tested.

use crate::apps_model::{AppsModel, Details, EmptyState, Facts, ListState, Row, SortOrder, Tab};
use crate::error_words::{ErrorView, error_view};
use crate::remove_view::shield_words;
use crate::size_text::{format_size, split_size};

/// The most packages one removal request takes (the helper's limit).
pub const MAX_AT_ONCE: usize = tidewise_helper_protocol::MAX_REMOVE_TARGETS;
const FACTS_UNREADABLE: &str =
    "Tidewise couldn't work out which packages are protected, so it can't uninstall anything.";
const GROUP_NAMED: &str =
    "Also the name of a group, so Tidewise won't remove it. You can remove it in a terminal.";

/// Shown while the list is loading, and as the "number" when there is none yet.
const NO_NUMBER: &str = "–";

/// The words above the list, and the numbers (shown in Plex Mono) when they are known.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubtitleView {
    /// Non-empty while loading or after an error: show this instead of the numbers.
    pub message: String,
    /// Non-empty when loading has taken more than 10 seconds.
    pub slow_note: String,
    /// All packages on the system.
    pub all: String,
    /// Packages the user installed.
    pub explicit: String,
}

/// One row of the list, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    /// The letter in the tile: first character of the name, upper-case.
    pub letter: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub size: String,
    pub selected: bool,
    /// What a screen reader says for the row.
    pub accessible: String,
}

/// What a button in an empty state does when pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyAction {
    /// No button.
    None,
    ShowTab(Tab),
    ClearSearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyView {
    pub title: String,
    pub body: String,
    /// Empty when there is no button.
    pub button: String,
    pub action: EmptyAction,
}

/// What fills the list panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Body {
    /// Grey skeleton rows.
    #[default]
    Loading,
    List,
    /// The "Not needed" tab's rows, with checkboxes.
    Orphans,
    Empty(EmptyView),
    Error(ErrorView),
}

/// The details panel for the selected package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsView {
    pub name: String,
    pub description: String,
    /// The whole size text, e.g. "1.67 GB".
    pub size: String,
    /// The number part of `size`, e.g. "1.67" (drawn big, in Plex Mono).
    pub size_number: String,
    /// The unit part of `size`, e.g. "GB".
    pub size_unit: String,
    pub version: String,
    pub why_here: String,
    /// Chips: up to five package names.
    pub needed_by: Vec<String>,
    /// "and 2 more", or empty.
    pub more: String,
    /// "Nothing else on this system needs it.", or empty when something does.
    pub nothing_needs_it: String,
    /// Show the "Uninstall…" button.
    pub uninstall: bool,
    /// Why there is no button: the words beside the shield. Empty when there is one.
    pub kept: String,
    /// Behind the "Technical details" toggle: "source: pacman -Qi <name>".
    pub technical_source: String,
    /// Behind the toggle: "7 340 032 bytes".
    pub technical_bytes: String,
}

/// One row of the "Not needed" tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrphanView {
    pub name: String,
    pub version: String,
    pub description: String,
    pub size: String,
    pub ticked: bool,
    /// Why it has no checkbox. Empty when it has one.
    pub kept: String,
    /// The command to remove it by hand, if one is shown.
    pub command: String,
}

/// The "Not needed" tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrphansView {
    pub rows: Vec<OrphanView>,
    /// "K of N selected · about X MB".
    pub footer: String,
    /// "Review K packages…".
    pub button: String,
    pub can_review: bool,
    /// Two lines shown when more are ticked than one request takes.
    pub limit: String,
    pub untick: String,
}

/// Everything the Apps screen shows right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppsView {
    pub subtitle: SubtitleView,
    /// Count texts for the tabs in order: Installed by you, Dependencies, All. "–" until loaded.
    pub tab_counts: [String; 4],
    /// Position of the current tab in the tab bar: 0 Installed by you, 1 Dependencies, 2 All.
    pub current_tab: i32,
    /// Position of the current sort in the sort bar: 0 Size, 1 Name.
    pub current_sort: i32,
    pub body: Body,
    pub rows: Vec<RowView>,
    /// What a screen reader calls the list.
    pub list_label: &'static str,
    /// Position of the selected row in `rows` (so the window can scroll it into view).
    pub selected_index: Option<usize>,
    /// "Showing N of M", or empty when there is no list.
    pub footer: String,
    pub details: Option<DetailsView>,
    pub orphans: OrphansView,
}

/// How to bring the list on screen up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowUpdate {
    /// Different rows: replace the whole list.
    Replace,
    /// Same rows in the same order: only these indexes changed (e.g. the selection moved).
    Patch(Vec<usize>),
}

/// The display name of a tab.
pub fn tab_name(tab: Tab) -> &'static str {
    match tab {
        Tab::Explicit => "Installed by you",
        Tab::Dependencies => "Dependencies",
        Tab::All => "All",
        Tab::Orphans => "Not needed",
    }
}

/// The tab at this position in the tab bar, or `None` if there is no such tab.
pub fn tab_from_index(index: i32) -> Option<Tab> {
    match index {
        0 => Some(Tab::Explicit),
        1 => Some(Tab::Dependencies),
        2 => Some(Tab::All),
        3 => Some(Tab::Orphans),
        _ => None,
    }
}

/// The sort at this position in the sort bar, or `None` if there is no such sort.
pub fn sort_from_index(index: i32) -> Option<SortOrder> {
    match index {
        0 => Some(SortOrder::SizeLargestFirst),
        1 => Some(SortOrder::NameAToZ),
        _ => None,
    }
}

/// Builds the whole screen from the model. `typed_search` is the text exactly as typed (used in messages).
pub fn apps_view(model: &AppsModel, typed_search: &str) -> AppsView {
    let rows: Vec<RowView> = model.rows().iter().map(row_view).collect();
    AppsView {
        selected_index: rows.iter().position(|row| row.selected),
        rows,
        list_label: match model.tab() {
            Tab::Explicit => "Packages installed by you",
            Tab::Dependencies => "Dependencies",
            Tab::All => "All installed packages",
            Tab::Orphans => "Packages that aren't needed",
        },
        subtitle: subtitle(model),
        tab_counts: tab_counts(model),
        current_tab: match model.tab() {
            Tab::Explicit => 0,
            Tab::Dependencies => 1,
            Tab::All => 2,
            Tab::Orphans => 3,
        },
        current_sort: match model.sort() {
            SortOrder::SizeLargestFirst => 0,
            SortOrder::NameAToZ => 1,
        },
        body: body(model, typed_search),
        footer: footer(model),
        // The orphan rows carry everything; there is no side panel on that tab.
        details: model
            .details()
            .filter(|_| model.tab() != Tab::Orphans)
            .map(|d| details_view(model, &d)),
        orphans: orphans_view(model),
    }
}

fn subtitle(model: &AppsModel) -> SubtitleView {
    match model.state() {
        ListState::Loaded => {
            let totals = model.totals();
            SubtitleView {
                all: totals.all.to_string(),
                explicit: totals.explicit.to_string(),
                ..SubtitleView::default()
            }
        }
        ListState::Loading => SubtitleView {
            message: "Asking pacman for the list of installed packages…".to_string(),
            slow_note: if model.is_slow() {
                "This is taking longer than usual.".to_string()
            } else {
                String::new()
            },
            all: NO_NUMBER.to_string(),
            explicit: NO_NUMBER.to_string(),
        },
        ListState::Error(_) => SubtitleView {
            message: "Couldn't read the list of installed packages.".to_string(),
            slow_note: String::new(),
            all: NO_NUMBER.to_string(),
            explicit: NO_NUMBER.to_string(),
        },
    }
}

fn tab_counts(model: &AppsModel) -> [String; 4] {
    if *model.state() != ListState::Loaded {
        return [NO_NUMBER; 4].map(str::to_string);
    }
    let counts = model.tab_counts();
    let orphans = match model.facts() {
        Facts::Known(_) => counts.orphans.to_string(),
        _ => NO_NUMBER.to_string(),
    };
    [
        counts.explicit.to_string(),
        counts.dependencies.to_string(),
        counts.all.to_string(),
        orphans,
    ]
}

/// The "Not needed" tab: the rows that match the search, and the footer and button for every ticked orphan.
fn orphans_view(model: &AppsModel) -> OrphansView {
    let Facts::Known(facts) = model.facts() else {
        return OrphansView::default();
    };
    if model.tab() != Tab::Orphans {
        return OrphansView::default();
    }
    let rows: Vec<OrphanView> = model
        .rows()
        .into_iter()
        .filter_map(|row| {
            let orphan = model.orphan(&row.name)?;
            let (kept, command) = match (orphan.protected, orphan.group_named) {
                (Some(family), _) => (shield_words(family, &orphan.name, false), String::new()),
                (None, true) => (
                    GROUP_NAMED.to_string(),
                    format!("sudo pacman -Rs {}", orphan.name),
                ),
                (None, false) => (String::new(), String::new()),
            };
            Some(OrphanView {
                ticked: model.is_ticked(orphan),
                name: row.name,
                version: row.version,
                description: row.description,
                size: row.size_text,
                kept,
                command,
            })
        })
        .collect();

    let ticked = model.ticked_orphans();
    let count = ticked.len();
    let sizes = model.installed_sizes();
    let total: u64 = ticked.iter().filter_map(|name| sizes.get(name)).sum();
    let mut footer = format!("{count} of {} selected", facts.orphans.len());
    if count > 0 {
        footer.push_str(&format!(" \u{b7} about {}", format_size(total)));
    }
    let noun = if count == 1 { "package" } else { "packages" };
    let over = count.saturating_sub(MAX_AT_ONCE);
    let (limit, untick) = if over > 0 {
        (
            format!("Tidewise removes up to {MAX_AT_ONCE} packages at once."),
            format!("Untick at least {over} to continue."),
        )
    } else {
        (String::new(), String::new())
    };
    OrphansView {
        rows,
        footer,
        button: format!("Review {count} {noun}\u{2026}"),
        can_review: count > 0 && over == 0,
        limit,
        untick,
    }
}

fn row_view(row: &Row) -> RowView {
    RowView {
        letter: row
            .name
            .chars()
            .next()
            .map_or("?".to_string(), |first| first.to_uppercase().collect()),
        name: row.name.clone(),
        version: row.version.clone(),
        description: row.description.clone(),
        size: row.size_text.clone(),
        selected: row.selected,
        accessible: format!(
            "{}, {}, {}",
            row.name,
            row.size_text,
            if row.explicit {
                "installed by you"
            } else {
                "needed by another package"
            }
        ),
    }
}

fn footer(model: &AppsModel) -> String {
    if *model.state() != ListState::Loaded {
        return String::new();
    }
    let totals = model.totals();
    let of_this_tab = match model.tab() {
        Tab::Explicit => totals.explicit,
        Tab::Dependencies => totals.dependencies,
        Tab::All => totals.all,
        // That tab has its own footer.
        Tab::Orphans => return String::new(),
    };
    format!("Showing {} of {}", model.rows().len(), of_this_tab)
}

fn body(model: &AppsModel, typed_search: &str) -> Body {
    match model.state() {
        ListState::Loading => Body::Loading,
        ListState::Error(text) => Body::Error(error_view(text)),
        ListState::Loaded if model.tab() == Tab::Orphans => orphans_body(model, typed_search),
        ListState::Loaded => match model.empty_state() {
            EmptyState::NotEmpty => Body::List,
            EmptyState::OtherTabHas { tab, count, named } => Body::Empty(other_tab_view(
                model.tab(),
                tab,
                count,
                named,
                typed_search.trim(),
            )),
            EmptyState::NothingMatches => Body::Empty(nothing_matches_view(typed_search.trim())),
        },
    }
}

fn orphans_body(model: &AppsModel, typed_search: &str) -> Body {
    let message = |title: &str, body: &str| {
        Body::Empty(EmptyView {
            title: title.to_string(),
            body: body.to_string(),
            button: String::new(),
            action: EmptyAction::None,
        })
    };
    match model.facts() {
        Facts::Waiting => Body::Loading,
        Facts::Unreadable => message(FACTS_UNREADABLE, ""),
        Facts::Known(facts) if facts.orphans.is_empty() => message(
            "Nothing to tidy up",
            "Every package installed as a dependency is still used by something.",
        ),
        Facts::Known(_) if model.empty_state() == EmptyState::NothingMatches => {
            Body::Empty(nothing_matches_view(typed_search.trim()))
        }
        Facts::Known(_) => Body::Orphans,
    }
}

/// This tab is empty, but `other` has `count` packages that fit. `named`: the package searched for is one of them.
fn other_tab_view(this: Tab, other: Tab, count: usize, named: bool, search: &str) -> EmptyView {
    let title = if search.is_empty() {
        format!("Nothing in {}", tab_name(this))
    } else {
        format!("No match in {} for “{search}”", tab_name(this))
    };
    let noun = match (search.is_empty(), count == 1) {
        (true, true) => "package",
        (true, false) => "packages",
        (false, true) => "match",
        (false, false) => "matches",
    };
    let matches = format!("{count} {noun} in {}.", tab_name(other));
    EmptyView {
        title,
        // A match that only has the letters in it is not the thing searched for: don't say that one is installed.
        body: if named {
            format!("It is installed, just not in this tab: {matches}")
        } else {
            matches
        },
        button: format!("Show {}", tab_name(other)),
        action: EmptyAction::ShowTab(other),
    }
}

/// No tab has a match (or, with no search, there are no packages at all).
fn nothing_matches_view(search: &str) -> EmptyView {
    if search.is_empty() {
        return EmptyView {
            title: "No installed packages found".to_string(),
            body: String::new(),
            button: String::new(),
            action: EmptyAction::None,
        };
    }
    EmptyView {
        title: format!("No installed package matches “{search}”"),
        body: String::new(),
        button: "Clear search".to_string(),
        action: EmptyAction::ClearSearch,
    }
}

fn details_view(model: &AppsModel, details: &Details) -> DetailsView {
    let nobody = details.needed_by.is_empty();
    let (size_number, size_unit) = split_size(&details.size_text);
    let (uninstall, kept) = match model.facts() {
        Facts::Waiting => (false, String::new()),
        Facts::Unreadable => (false, FACTS_UNREADABLE.to_string()),
        Facts::Known(facts) => match facts.protected.iter().find(|p| p.name == details.name) {
            Some(p) => (false, shield_words(p.family, &p.name, p.sign_in_screen)),
            None => (true, String::new()),
        },
    };
    DetailsView {
        name: details.name.clone(),
        description: details.description.clone(),
        size: details.size_text.clone(),
        size_number,
        size_unit,
        version: details.version.clone(),
        why_here: details.why_here.clone(),
        needed_by: details.needed_by.clone(),
        more: if details.needed_by_more > 0 {
            format!("and {} more", details.needed_by_more)
        } else {
            String::new()
        },
        nothing_needs_it: if nobody {
            "Nothing else on this system needs it.".to_string()
        } else {
            String::new()
        },
        uninstall,
        kept,
        technical_source: format!("source: pacman -Qi {}", details.name),
        technical_bytes: exact_bytes(details.size_bytes),
    }
}

/// "7 340 032 bytes": digits grouped in thousands with spaces.
fn exact_bytes(bytes: u64) -> String {
    if bytes == 1 {
        return "1 byte".to_string();
    }
    let digits = bytes.to_string();
    let mut grouped = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(' ');
        }
        grouped.push(digit);
    }
    format!("{grouped} bytes")
}

/// Compares the rows on screen with the rows that should be on screen.
pub fn row_update(old: &[RowView], new: &[RowView]) -> RowUpdate {
    let same_rows = old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(before, after)| before.name == after.name);
    if !same_rows {
        return RowUpdate::Replace;
    }
    let changed = old
        .iter()
        .zip(new)
        .enumerate()
        .filter(|(_, (before, after))| before != after)
        .map(|(index, _)| index)
        .collect();
    RowUpdate::Patch(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps_model::RemovalFacts;
    use tidewise_pacman::{InstallReason, InstalledPackage, PacmanError};
    use tidewise_pacman::{Orphan, ProtectedFamily, ProtectedInstall, RemovalError};

    fn pkg(
        name: &str,
        description: &str,
        size: u64,
        reason: InstallReason,
        required_by: &[&str],
    ) -> InstalledPackage {
        InstalledPackage {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            description: description.to_string(),
            installed_size: size,
            reason,
            required_by: required_by.iter().map(|n| n.to_string()).collect(),
        }
    }

    /// 3 explicit (firefox, git, vim) and 2 dependencies (glibc, zlib).
    fn sample() -> Vec<InstalledPackage> {
        use InstallReason::{Dependency, Explicit};
        vec![
            pkg("firefox", "Web browser", 250_000_000, Explicit, &[]),
            pkg("git", "Version control", 40_000_000, Explicit, &[]),
            pkg(
                "glibc",
                "The C library",
                50_000_000,
                Dependency,
                &["firefox", "git"],
            ),
            pkg("vim", "Text editor", 40_000_000, Explicit, &[]),
            pkg("zlib", "Compression library", 300_000, Dependency, &["git"]),
        ]
    }

    fn loaded() -> AppsModel {
        let mut model = AppsModel::new();
        model.set_result(Ok(sample()));
        model
    }

    fn failed() -> AppsModel {
        let mut model = AppsModel::new();
        model.set_result(Err(PacmanError::Failed {
            code: Some(1),
            stderr: "error: unable to lock database".to_string(),
        }));
        model
    }

    #[test]
    fn the_subtitle_has_the_two_totals_once_loaded() {
        let view = apps_view(&loaded(), "");
        assert_eq!(view.subtitle.all, "5");
        assert_eq!(view.subtitle.explicit, "3");
        assert_eq!(view.subtitle.message, "");
        assert_eq!(view.subtitle.slow_note, "");
    }

    #[test]
    fn the_subtitle_totals_do_not_shrink_while_searching() {
        let mut model = loaded();
        model.set_search("library");
        let view = apps_view(&model, "library");
        assert_eq!(view.subtitle.all, "5");
        assert_eq!(view.subtitle.explicit, "3");
    }

    #[test]
    fn while_loading_the_subtitle_asks_pacman_and_shows_dashes() {
        let view = apps_view(&AppsModel::new(), "");
        assert_eq!(
            view.subtitle.message,
            "Asking pacman for the list of installed packages…"
        );
        assert_eq!(view.subtitle.slow_note, "");
        assert_eq!(view.subtitle.all, "–");
        assert_eq!(view.subtitle.explicit, "–");
        assert_eq!(view.tab_counts, ["–", "–", "–", "–"]);
        assert_eq!(view.body, Body::Loading);
        assert!(view.rows.is_empty());
        assert_eq!(view.footer, "");
        assert_eq!(view.details, None);
    }

    #[test]
    fn a_slow_load_adds_the_longer_than_usual_note() {
        let mut model = AppsModel::new();
        assert!(model.begin_reload());
        model.mark_slow();
        let view = apps_view(&model, "");
        assert_eq!(view.subtitle.slow_note, "This is taking longer than usual.");
        assert_eq!(
            view.subtitle.message,
            "Asking pacman for the list of installed packages…"
        );
    }

    #[test]
    fn after_an_error_the_numbers_are_dashes_and_the_message_says_so() {
        let view = apps_view(&failed(), "");
        assert_eq!(
            view.subtitle.message,
            "Couldn't read the list of installed packages."
        );
        assert_eq!(view.subtitle.all, "–");
        assert_eq!(view.tab_counts, ["–", "–", "–", "–"]);
        assert!(view.rows.is_empty());
        assert_eq!(view.footer, "");
    }

    #[test]
    fn the_tab_counts_follow_the_search() {
        let mut model = loaded();
        assert_eq!(apps_view(&model, "").tab_counts, ["3", "2", "5", "–"]);
        model.set_search("library");
        assert_eq!(
            apps_view(&model, "library").tab_counts,
            ["0", "2", "2", "–"]
        );
    }

    #[test]
    fn tabs_have_their_display_names() {
        assert_eq!(tab_name(Tab::Explicit), "Installed by you");
        assert_eq!(tab_name(Tab::Dependencies), "Dependencies");
        assert_eq!(tab_name(Tab::All), "All");
    }

    #[test]
    fn rows_carry_a_letter_and_the_texts() {
        let view = apps_view(&loaded(), "");
        assert_eq!(view.body, Body::List);
        let first = &view.rows[0];
        assert_eq!(first.letter, "F");
        assert_eq!(first.name, "firefox");
        assert_eq!(first.version, "1.0-1");
        assert_eq!(first.description, "Web browser");
        assert_eq!(first.size, "250.0 MB");
        assert!(first.selected);
        assert!(!view.rows[1].selected);
    }

    /// VM 3.5 (WBS 6.30): a row is heard with its name, the size it shows and why it is installed.
    #[test]
    fn a_row_is_read_with_the_size_it_shows_and_why_it_is_here() {
        let row = |explicit: bool| Row {
            name: "go".to_string(),
            version: "2:1.25-1".to_string(),
            description: "A language".to_string(),
            size_text: "44.5 MB".to_string(),
            explicit,
            selected: false,
        };
        let shown = row_view(&row(true));
        assert!(
            shown.accessible.contains(&shown.size),
            "{}",
            shown.accessible
        );
        assert_eq!(shown.accessible, "go, 44.5 MB, installed by you");
        assert_eq!(
            row_view(&row(false)).accessible,
            "go, 44.5 MB, needed by another package"
        );
    }

    #[test]
    fn the_list_is_named_by_its_tab() {
        let mut model = AppsModel::new();
        for (tab, label) in [
            (Tab::Explicit, "Packages installed by you"),
            (Tab::Dependencies, "Dependencies"),
            (Tab::All, "All installed packages"),
        ] {
            model.set_tab(tab);
            assert_eq!(apps_view(&model, "").list_label, label);
        }
    }

    #[test]
    fn the_tile_letter_is_the_first_character_upper_cased() {
        let row = |name: &str| Row {
            name: name.to_string(),
            version: String::new(),
            description: String::new(),
            size_text: String::new(),
            explicit: true,
            selected: false,
        };
        assert_eq!(row_view(&row("qt6-base")).letter, "Q");
        assert_eq!(row_view(&row("7zip")).letter, "7");
        assert_eq!(row_view(&row("épiphany")).letter, "É");
        assert_eq!(row_view(&row("")).letter, "?");
    }

    #[test]
    fn the_footer_says_how_many_of_the_tab_are_shown() {
        let mut model = loaded();
        assert_eq!(apps_view(&model, "").footer, "Showing 3 of 3");
        model.set_search("vim");
        assert_eq!(apps_view(&model, "vim").footer, "Showing 1 of 3");
        model.set_tab(Tab::All);
        assert_eq!(apps_view(&model, "vim").footer, "Showing 1 of 5");
    }

    #[test]
    fn an_empty_tab_with_matches_elsewhere_points_to_that_tab() {
        let mut model = loaded();
        model.set_search("library"); // only dependencies match; the tab is "Installed by you"
        let view = apps_view(&model, "library");
        assert_eq!(
            view.body,
            Body::Empty(EmptyView {
                title: "No match in Installed by you for “library”".to_string(),
                body: "2 matches in Dependencies.".to_string(),
                button: "Show Dependencies".to_string(),
                action: EmptyAction::ShowTab(Tab::Dependencies),
            })
        );
        assert!(view.rows.is_empty());
    }

    #[test]
    fn one_match_elsewhere_is_singular_and_the_other_direction_works() {
        let mut model = loaded();
        model.set_tab(Tab::Dependencies);
        model.set_search("firefox");
        let view = apps_view(&model, "firefox");
        assert_eq!(
            view.body,
            Body::Empty(EmptyView {
                title: "No match in Dependencies for “firefox”".to_string(),
                body: "It is installed, just not in this tab: 1 match in Installed by you."
                    .to_string(),
                button: "Show Installed by you".to_string(),
                action: EmptyAction::ShowTab(Tab::Explicit),
            })
        );
    }

    #[test]
    fn the_message_quotes_the_search_trimmed_with_its_own_case() {
        let mut model = loaded();
        model.set_search("  Library ");
        let view = apps_view(&model, "  Library ");
        let Body::Empty(empty) = view.body else {
            panic!("expected an empty state");
        };
        assert_eq!(empty.title, "No match in Installed by you for “Library”");
    }

    #[test]
    fn when_nothing_matches_anywhere_the_screen_offers_clear_search() {
        let mut model = loaded();
        model.set_search("no such app");
        let view = apps_view(&model, "no such app");
        assert_eq!(
            view.body,
            Body::Empty(EmptyView {
                title: "No installed package matches “no such app”".to_string(),
                body: String::new(),
                button: "Clear search".to_string(),
                action: EmptyAction::ClearSearch,
            })
        );
        assert_eq!(view.footer, "Showing 0 of 3");
    }

    #[test]
    fn an_empty_tab_without_a_search_does_not_quote_an_empty_search() {
        use InstallReason::Dependency;
        let mut model = AppsModel::new();
        model.set_result(Ok(vec![pkg("glibc", "The C library", 1, Dependency, &[])]));
        let view = apps_view(&model, "");
        assert_eq!(
            view.body,
            Body::Empty(EmptyView {
                title: "Nothing in Installed by you".to_string(),
                body: "1 package in Dependencies.".to_string(),
                button: "Show Dependencies".to_string(),
                action: EmptyAction::ShowTab(Tab::Dependencies),
            })
        );
    }

    // WBS 7.11 (7.9 finding 4): after `sl` was removed, other packages with "sl" in them still matched.
    #[test]
    fn matches_that_only_contain_the_search_do_not_say_it_is_installed() {
        use InstallReason::Dependency;
        let mut model = AppsModel::new();
        model.set_result(Ok(vec![
            pkg("libslirp", "User-mode networking", 1, Dependency, &[]),
            pkg("slang", "A language library", 1, Dependency, &[]),
        ]));
        model.set_search("sl");
        let Body::Empty(empty) = apps_view(&model, "sl").body else {
            panic!("expected an empty state");
        };
        assert_eq!(empty.body, "2 matches in Dependencies.");
        assert_eq!(empty.button, "Show Dependencies");
    }

    #[test]
    fn the_package_searched_for_in_another_tab_is_said_to_be_installed() {
        use InstallReason::Dependency;
        let mut model = AppsModel::new();
        model.set_result(Ok(vec![
            pkg("slang", "A language library", 1, Dependency, &[]),
            pkg("sl", "A steam locomotive", 1, Dependency, &[]),
        ]));
        model.set_search(" SL ");
        let Body::Empty(empty) = apps_view(&model, " SL ").body else {
            panic!("expected an empty state");
        };
        assert_eq!(
            empty.body,
            "It is installed, just not in this tab: 2 matches in Dependencies."
        );
    }

    #[test]
    fn a_system_with_no_packages_at_all_has_no_button() {
        let mut model = AppsModel::new();
        model.set_result(Ok(Vec::new()));
        let view = apps_view(&model, "");
        assert_eq!(
            view.body,
            Body::Empty(EmptyView {
                title: "No installed packages found".to_string(),
                body: String::new(),
                button: String::new(),
                action: EmptyAction::None,
            })
        );
    }

    #[test]
    fn an_error_shows_the_error_text_and_the_reassurance() {
        let view = apps_view(&failed(), "");
        assert_eq!(
            view.body,
            Body::Error(ErrorView {
                title: "pacman couldn't list your packages".to_string(),
                body: "pacman stopped with an error before it finished. \
                       This is usually temporary; trying again often works."
                    .to_string(),
                technical: "exit code 1: error: unable to lock database".to_string(),
                unchanged: "Nothing on your system was changed.".to_string(),
                report: "Report problems at github.com/Cyber-Programmer/tidewise/issues"
                    .to_string(),
            })
        );
    }

    #[test]
    fn details_show_the_texts() {
        let mut model = loaded();
        model.set_tab(Tab::All);
        model.select("glibc");
        let details = apps_view(&model, "").details.unwrap();
        assert_eq!(details.name, "glibc");
        assert_eq!(details.description, "The C library");
        assert_eq!(details.size, "50.0 MB");
        assert_eq!(details.version, "1.0-1");
        assert_eq!(details.why_here, "Another package needs it");
        assert_eq!(details.needed_by, ["firefox", "git"]);
        assert_eq!(details.more, "");
        assert_eq!(details.nothing_needs_it, "");
        assert_eq!(details.technical_source, "source: pacman -Qi glibc");
        assert_eq!(details.technical_bytes, "50 000 000 bytes");
    }

    #[test]
    fn a_package_nothing_needs_says_so() {
        let details = apps_view(&loaded(), "").details.unwrap();
        assert_eq!(details.name, "firefox");
        assert!(details.needed_by.is_empty());
        assert_eq!(
            details.nothing_needs_it,
            "Nothing else on this system needs it."
        );
        assert_eq!(details.more, "");
    }

    #[test]
    fn more_than_five_needers_end_with_and_n_more() {
        use InstallReason::Explicit;
        let seven = ["a", "b", "c", "d", "e", "f", "g"];
        let mut model = AppsModel::new();
        model.set_result(Ok(vec![pkg("seven", "", 1, Explicit, &seven)]));
        let details = apps_view(&model, "").details.unwrap();
        assert_eq!(details.needed_by.len(), 5);
        assert_eq!(details.more, "and 2 more");
        assert_eq!(details.nothing_needs_it, "");
        assert_eq!(details.technical_bytes, "1 byte");
    }

    #[test]
    fn exact_bytes_are_grouped_in_thousands() {
        use InstallReason::Explicit;
        let bytes = |n: u64| {
            let mut model = AppsModel::new();
            model.set_result(Ok(vec![pkg("p", "", n, Explicit, &[])]));
            apps_view(&model, "").details.unwrap().technical_bytes
        };
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(999), "999 bytes");
        assert_eq!(bytes(1_000), "1 000 bytes");
        assert_eq!(bytes(7_340_032), "7 340 032 bytes");
        assert_eq!(bytes(u64::MAX), "18 446 744 073 709 551 615 bytes");
    }

    fn row(name: &str, selected: bool) -> RowView {
        RowView {
            letter: "X".to_string(),
            name: name.to_string(),
            version: "1".to_string(),
            description: String::new(),
            size: "1 B".to_string(),
            selected,
            accessible: String::new(),
        }
    }

    #[test]
    fn identical_rows_need_no_update() {
        let rows = [row("a", true), row("b", false)];
        assert_eq!(row_update(&rows, &rows), RowUpdate::Patch(vec![]));
    }

    #[test]
    fn moving_the_selection_patches_only_the_two_rows() {
        let old = [row("a", true), row("b", false), row("c", false)];
        let new = [row("a", false), row("b", false), row("c", true)];
        assert_eq!(row_update(&old, &new), RowUpdate::Patch(vec![0, 2]));
    }

    #[test]
    fn different_names_length_or_order_replace_the_list() {
        let old = [row("a", true), row("b", false)];
        assert_eq!(row_update(&old, &[row("a", true)]), RowUpdate::Replace);
        assert_eq!(
            row_update(&old, &[row("b", true), row("a", false)]),
            RowUpdate::Replace
        );
        assert_eq!(row_update(&[], &old), RowUpdate::Replace);
        assert_eq!(row_update(&old, &[]), RowUpdate::Replace);
    }

    #[test]
    fn the_bars_show_the_current_tab_and_sort() {
        let mut model = loaded();
        let view = apps_view(&model, "");
        assert_eq!((view.current_tab, view.current_sort), (0, 0));
        model.set_tab(Tab::All);
        model.set_sort(SortOrder::NameAToZ);
        let view = apps_view(&model, "");
        assert_eq!((view.current_tab, view.current_sort), (2, 1));
        model.set_tab(Tab::Dependencies);
        assert_eq!(apps_view(&model, "").current_tab, 1);
    }

    #[test]
    fn positions_in_the_bars_map_back_to_tabs_and_sorts() {
        assert_eq!(tab_from_index(0), Some(Tab::Explicit));
        assert_eq!(tab_from_index(1), Some(Tab::Dependencies));
        assert_eq!(tab_from_index(2), Some(Tab::All));
        assert_eq!(tab_from_index(4), None);
        assert_eq!(tab_from_index(-1), None);
        assert_eq!(sort_from_index(0), Some(SortOrder::SizeLargestFirst));
        assert_eq!(sort_from_index(1), Some(SortOrder::NameAToZ));
        assert_eq!(sort_from_index(2), None);
        assert_eq!(sort_from_index(-1), None);
    }

    #[test]
    fn the_view_says_where_the_selected_row_is() {
        let mut model = loaded();
        model.set_tab(Tab::All); // firefox, glibc, git, vim, zlib
        assert_eq!(apps_view(&model, "").selected_index, Some(0));
        model.select("vim");
        assert_eq!(apps_view(&model, "").selected_index, Some(3));
        model.select_last();
        assert_eq!(apps_view(&model, "").selected_index, Some(4));
    }

    #[test]
    fn the_view_has_no_selected_index_without_rows() {
        assert_eq!(apps_view(&AppsModel::new(), "").selected_index, None);
        assert_eq!(apps_view(&failed(), "").selected_index, None);
        let mut model = loaded();
        model.set_search("no such app");
        assert_eq!(apps_view(&model, "no such app").selected_index, None);
    }

    #[test]
    fn the_big_size_is_split_into_number_and_unit() {
        let split = |bytes: u64| {
            use InstallReason::Explicit;
            let mut model = AppsModel::new();
            model.set_result(Ok(vec![pkg("p", "", bytes, Explicit, &[])]));
            let details = apps_view(&model, "").details.unwrap();
            (details.size_number, details.size_unit, details.size)
        };
        assert_eq!(split(0), ("0".into(), "B".into(), "0 B".into()));
        assert_eq!(split(999_499), ("999".into(), "kB".into(), "999 kB".into()));
        assert_eq!(
            split(7_340_032),
            ("7.3".into(), "MB".into(), "7.3 MB".into())
        );
        assert_eq!(
            split(1_670_000_000),
            ("1.67".into(), "GB".into(), "1.67 GB".into())
        );
    }

    // --- Removing (WBS 7.2, 7.3) ---

    fn kept(name: &str, family: ProtectedFamily) -> ProtectedInstall {
        ProtectedInstall {
            name: name.to_string(),
            family,
            sign_in_screen: false,
        }
    }

    fn orphan(name: &str) -> Orphan {
        Orphan {
            name: name.to_string(),
            protected: None,
            group_named: false,
        }
    }

    /// The sample list (glibc and zlib are dependencies) with these facts.
    fn with_facts(protected: Vec<ProtectedInstall>, orphans: Vec<Orphan>) -> AppsModel {
        let mut model = loaded();
        model.set_facts(Ok(RemovalFacts { protected, orphans }));
        model
    }

    fn on_orphans(orphans: Vec<Orphan>) -> AppsModel {
        let mut model = with_facts(Vec::new(), orphans);
        model.set_tab(Tab::Orphans);
        model
    }

    fn details_of(model: &mut AppsModel, name: &str) -> DetailsView {
        model.set_tab(Tab::All);
        model.select(name);
        apps_view(model, "").details.unwrap()
    }

    #[test]
    fn a_normal_package_has_the_uninstall_button_even_as_a_dependency() {
        let mut model = with_facts(vec![kept("glibc", ProtectedFamily::Core)], Vec::new());
        for name in ["firefox", "zlib"] {
            let details = details_of(&mut model, name);
            assert!(details.uninstall, "{name}");
            assert_eq!(details.kept, "", "{name}");
        }
    }

    #[test]
    fn a_protected_package_has_the_shield_words_and_no_button() {
        let mut model = with_facts(vec![kept("glibc", ProtectedFamily::Kernel)], Vec::new());
        let details = details_of(&mut model, "glibc");
        assert!(!details.uninstall);
        assert_eq!(details.kept, "A kernel. Tidewise keeps it.");
    }

    #[test]
    fn without_the_facts_there_is_no_button() {
        let mut model = loaded();
        let details = details_of(&mut model, "firefox");
        assert!(!details.uninstall);
        assert_eq!(details.kept, "");

        model.set_facts(Err(RemovalError::UnknownOwner {
            path: "/x".into(),
            words: "two".to_string(),
        }));
        let details = details_of(&mut model, "firefox");
        assert!(!details.uninstall);
        assert_eq!(
            details.kept,
            "Tidewise couldn't work out which packages are protected, so it can't uninstall anything."
        );
        assert_eq!(apps_view(&model, "").tab_counts[3], "–");
        model.set_tab(Tab::Orphans);
        let Body::Empty(empty) = apps_view(&model, "").body else {
            panic!("an empty panel");
        };
        assert_eq!(
            empty.title,
            "Tidewise couldn't work out which packages are protected, so it can't uninstall anything."
        );
    }

    #[test]
    fn the_fourth_tab_counts_the_orphans() {
        assert_eq!(tab_from_index(3), Some(Tab::Orphans));
        let model = with_facts(Vec::new(), vec![orphan("zlib")]);
        assert_eq!(apps_view(&model, "").tab_counts, ["3", "2", "5", "1"]);
        assert_eq!(apps_view(&model, "").current_tab, 0);
    }

    #[test]
    fn orphans_are_all_ticked_at_first_with_their_size() {
        let model = on_orphans(vec![orphan("glibc"), orphan("zlib")]);
        let view = apps_view(&model, "");
        assert_eq!(view.current_tab, 3);
        assert_eq!(view.body, Body::Orphans);
        assert!(view.details.is_none());
        let names: Vec<&str> = view.orphans.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["glibc", "zlib"]);
        assert!(
            view.orphans
                .rows
                .iter()
                .all(|r| r.ticked && r.kept.is_empty())
        );
        assert_eq!(view.orphans.rows[0].size, "50.0 MB");
        assert!(view.orphans.footer.starts_with("2 of 2 selected · about "));
        assert_eq!(view.orphans.button, "Review 2 packages…");
        assert!(view.orphans.can_review);
        assert_eq!(model.ticked_orphans(), ["glibc", "zlib"]);
        assert_eq!(model.installed_sizes().get("glibc"), Some(&50_000_000));
    }

    #[test]
    fn unticking_changes_what_is_reviewed() {
        let mut model = on_orphans(vec![orphan("glibc"), orphan("zlib")]);
        model.toggle_orphan("glibc");
        let view = apps_view(&model, "");
        assert!(!view.orphans.rows[0].ticked);
        assert!(view.orphans.footer.starts_with("1 of 2 selected · about "));
        assert_eq!(view.orphans.button, "Review 1 package…");
        model.toggle_orphan("zlib");
        let view = apps_view(&model, "");
        assert_eq!(view.orphans.footer, "0 of 2 selected");
        assert!(!view.orphans.can_review);
        model.toggle_orphan("zlib");
        assert_eq!(model.ticked_orphans(), ["zlib"]);
    }

    #[test]
    fn a_protected_or_group_named_orphan_has_no_checkbox_and_is_never_sent() {
        let mut model = on_orphans(vec![
            Orphan {
                protected: Some(ProtectedFamily::Audio),
                ..orphan("glibc")
            },
            Orphan {
                group_named: true,
                ..orphan("zlib")
            },
        ]);
        model.toggle_orphan("glibc");
        model.toggle_orphan("zlib");
        assert!(model.ticked_orphans().is_empty());
        let view = apps_view(&model, "").orphans;
        assert!(view.rows.iter().all(|r| !r.ticked));
        assert_eq!(view.rows[0].kept, "Sound. Tidewise keeps it.");
        assert_eq!(view.rows[0].command, "");
        assert_eq!(
            view.rows[1].kept,
            "Also the name of a group, so Tidewise won't remove it. You can remove it in a terminal."
        );
        assert_eq!(view.rows[1].command, "sudo pacman -Rs zlib");
    }

    #[test]
    fn search_hides_rows_but_keeps_the_ticks() {
        let mut model = on_orphans(vec![orphan("glibc"), orphan("zlib")]);
        model.set_search("zlib");
        let view = apps_view(&model, "zlib");
        assert_eq!(view.orphans.rows.len(), 1);
        assert!(view.orphans.footer.starts_with("2 of 2 selected"));
        assert_eq!(model.ticked_orphans(), ["glibc", "zlib"]);
        model.set_search("nothing like this");
        assert!(matches!(
            apps_view(&model, "nothing like this").body,
            Body::Empty(_)
        ));
    }

    #[test]
    fn a_new_load_ticks_everything_again() {
        let mut model = on_orphans(vec![orphan("zlib")]);
        model.toggle_orphan("zlib");
        model.begin_reload();
        model.set_result(Ok(sample()));
        model.set_facts(Ok(RemovalFacts {
            protected: Vec::new(),
            orphans: vec![orphan("zlib")],
        }));
        assert_eq!(model.ticked_orphans(), ["zlib"]);
    }

    #[test]
    fn more_than_a_hundred_ticked_says_how_many_to_untick() {
        let names: Vec<String> = (0..103).map(|i| format!("lib{i:03}")).collect();
        let mut model = AppsModel::new();
        model.set_result(Ok(names
            .iter()
            .map(|name| pkg(name, "", 1, InstallReason::Dependency, &[]))
            .collect()));
        model.set_facts(Ok(RemovalFacts {
            protected: Vec::new(),
            orphans: names.iter().map(|name| orphan(name)).collect(),
        }));
        model.set_tab(Tab::Orphans);
        let view = apps_view(&model, "").orphans;
        assert!(!view.can_review);
        assert_eq!(view.limit, "Tidewise removes up to 100 packages at once.");
        assert_eq!(view.untick, "Untick at least 3 to continue.");
        for name in &names[..3] {
            model.toggle_orphan(name);
        }
        let view = apps_view(&model, "").orphans;
        assert!(view.can_review);
        assert_eq!((view.limit.as_str(), view.untick.as_str()), ("", ""));
    }

    #[test]
    fn no_orphans_says_there_is_nothing_to_tidy() {
        let model = on_orphans(Vec::new());
        let view = apps_view(&model, "");
        assert_eq!(view.tab_counts[3], "0");
        assert_eq!(
            view.body,
            Body::Empty(EmptyView {
                title: "Nothing to tidy up".to_string(),
                body: "Every package installed as a dependency is still used by something."
                    .to_string(),
                button: String::new(),
                action: EmptyAction::None,
            })
        );
    }
}
