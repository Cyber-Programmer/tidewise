//! Turns the `SearchModel` into the exact words and flags the Search screen shows.
//! No Slint types here, so every string the window displays is unit-tested.

use std::time::SystemTime;

use crate::apps_view::RowUpdate;
use crate::error_words::{ErrorView, error_view};
use crate::search_model::{
    DetailsState, ListsState, MatchKind, RankedResult, RepoKind, SearchModel, SearchState,
    provides_match,
};
use crate::size_text::{format_size, split_size};
use tidewise_core::age::{utc_timestamp, whole_days};
use tidewise_pacman::{Comparison, Dependency, PackageDetails, PackageGroup};

/// The example searches on the start card, in order.
pub const EXAMPLES: [&str; 4] = ["java", "video", "vlc", "spotfy"];

/// What fills the area under the search box.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Body {
    /// Nothing typed: the start card.
    #[default]
    Start,
    /// pacman has no package lists: the explanation card.
    NoLists,
    /// Grey skeleton rows.
    Loading,
    /// The results list and the details.
    Results,
    /// The search found nothing.
    NoResults,
    /// The amber error panel.
    Error(ErrorView),
    /// The search text was refused: only the note under the search box (`inline_note`) shows.
    BadQuery,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartView {
    pub title: String,
    pub body: String,
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoListsView {
    pub title: String,
    pub body: String,
    /// One line instead of a button: Tidewise can't get the lists yet.
    pub next_step: String,
    /// Behind the "Technical details" toggle: one line per repository without a list.
    pub technical: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoResultsView {
    pub title: String,
    pub body: String,
    pub button: String,
}

/// One row of the results list, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultRowView {
    /// The letter in the tile: first character of the name, upper-case.
    pub letter: String,
    pub name: String,
    pub version: String,
    pub repo: String,
    /// "", "testing" or "third-party".
    pub tag: String,
    pub installed: bool,
    pub description: String,
    pub selected: bool,
    /// A package group row (WBS 6.12): its mark instead of the letter, "group" instead of a repository.
    pub group: bool,
    /// What a screen reader says for the row.
    pub accessible: String,
    /// The selected row's details, said after it; empty on the other rows.
    pub accessible_description: String,
}

/// What the details panel is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailsKind {
    Loading,
    Found,
    NotFound,
    Failed,
}

/// The details panel for the selected package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsView {
    pub kind: DetailsKind,
    pub letter: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub repo: String,
    /// "", "testing" or "third-party".
    pub repo_tag: String,
    /// "Already installed ...", or empty.
    pub installed_note: String,
    /// "Matched because it provides <x>", or empty.
    pub matched_note: String,
    /// Shown instead of the numbers: "Loading the details…" or the not-found note. Empty when found.
    pub message: String,
    pub download_number: String,
    pub download_unit: String,
    pub installed_number: String,
    pub installed_unit: String,
    /// "3 packages", or empty when it needs nothing.
    pub needs_count: String,
    /// Up to five names.
    pub needs: Vec<String>,
    /// "and 2 more", or empty.
    pub needs_more: String,
    /// "Needs nothing else.", or empty.
    pub needs_nothing: String,
    /// Up to five things it also counts as, like `java-runtime=25`.
    pub provides: Vec<String>,
    /// "and 2 more", or empty.
    pub provides_more: String,
    /// Under the Install button (or where it will be): what happens next. Empty when no button is coming.
    pub note: String,
    /// "Install vlc" for a found package that is not installed; empty otherwise (no button).
    pub install_label: String,
    /// The amber error words when `kind` is `Failed`.
    pub error: Option<ErrorView>,
    /// Behind the "Technical details" toggle, one line each.
    pub technical: Vec<String>,
    /// A package group (WBS 6.12), not a package: `kind` is `Found` and only these fields below are used besides
    /// `name`, `description`, `installed_note`, `note`, `install_label` and `technical`.
    pub group: bool,
    /// The number of packages in the group, and how many of them are installed.
    pub group_packages: String,
    pub group_installed: String,
    /// The first eight member names, and "and 40 more", or empty.
    pub members: Vec<String>,
    pub members_more: String,
}

/// Everything the Search screen shows right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchView {
    /// "Package lists updated 3 days ago" and its variants.
    pub subtitle: String,
    /// "This is taking longer than usual.", or empty.
    pub status: String,
    /// The refused-search words under the search box, or empty.
    pub inline_note: String,
    pub body: Body,
    pub start: StartView,
    pub no_lists: NoListsView,
    pub no_results: NoResultsView,
    /// The line above the rows.
    pub caption: String,
    pub rows: Vec<ResultRowView>,
    /// Position of the selected row in `rows` (so the window can scroll it into view).
    pub selected_index: Option<usize>,
    pub footer: String,
    pub details: Option<DetailsView>,
}

impl Default for DetailsView {
    fn default() -> Self {
        Self {
            kind: DetailsKind::Loading,
            letter: String::new(),
            name: String::new(),
            description: String::new(),
            version: String::new(),
            repo: String::new(),
            repo_tag: String::new(),
            installed_note: String::new(),
            matched_note: String::new(),
            message: String::new(),
            download_number: String::new(),
            download_unit: String::new(),
            installed_number: String::new(),
            installed_unit: String::new(),
            needs_count: String::new(),
            needs: Vec::new(),
            needs_more: String::new(),
            needs_nothing: String::new(),
            provides: Vec::new(),
            provides_more: String::new(),
            note: String::new(),
            install_label: String::new(),
            error: None,
            technical: Vec::new(),
            group: false,
            group_packages: String::new(),
            group_installed: String::new(),
            members: Vec::new(),
            members_more: String::new(),
        }
    }
}

/// How many names the "Needs" and "Also counts as" lists show before "and N more".
const SHOWN: usize = 5;

/// How many member names the details of a group show before "and N more".
const GROUP_MEMBERS_SHOWN: usize = 8;

/// The example search at this position on the start card, or `None` if there is no such example.
pub fn example_query(index: i32) -> Option<&'static str> {
    let index = usize::try_from(index).ok()?;
    EXAMPLES.get(index).copied()
}

/// `glibc>=2.40`, `java-runtime=25` or just `bash`: a name with its version rule, the way pacman prints it.
pub fn dependency_text(dependency: &Dependency) -> String {
    let Some(rule) = &dependency.rule else {
        return dependency.name.clone();
    };
    let operator = match rule.comparison {
        Comparison::Equal => "=",
        Comparison::Less => "<",
        Comparison::LessOrEqual => "<=",
        Comparison::Greater => ">",
        Comparison::GreaterOrEqual => ">=",
    };
    format!("{}{operator}{}", dependency.name, rule.version)
}

/// Compares the rows on screen with the rows that should be on screen.
/// Rows are the same package when repository and name match (a name alone can repeat across repositories).
pub fn row_update(old: &[ResultRowView], new: &[ResultRowView]) -> RowUpdate {
    let same_rows = old.len() == new.len()
        && old.iter().zip(new).all(|(before, after)| {
            before.repo == after.repo && before.name == after.name && before.group == after.group
        });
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

/// Builds the whole screen from the model. `now` is the caller's clock (the model has none).
pub fn search_view(model: &SearchModel, now: SystemTime) -> SearchView {
    let selected_index = model.selected_index();
    let groups = model.group_rows();
    // The group rows first, then the packages: the model counts the rows the same way.
    let mut rows: Vec<ResultRowView> = groups
        .iter()
        .enumerate()
        .map(|(index, group)| group_row_view(group, Some(index) == selected_index))
        .collect();
    rows.extend(
        model
            .results()
            .iter()
            .enumerate()
            .map(|(index, result)| row_view(result, Some(groups.len() + index) == selected_index)),
    );
    let details = match model.selected_group() {
        Some(group) => Some(group_details_view(model, group)),
        None => model.selected().map(|result| details_view(model, result)),
    };
    if let Some(details) = &details
        && let Some(row) = rows.iter_mut().find(|row| row.selected)
    {
        row.accessible_description = spoken_details(details);
    }
    SearchView {
        subtitle: subtitle(model.lists(), now),
        status: if model.is_searching() && model.is_slow() {
            "This is taking longer than usual.".to_string()
        } else {
            String::new()
        },
        inline_note: inline_note(model),
        body: body(model),
        start: start_view(),
        no_lists: no_lists_view(model),
        no_results: no_results_view(model),
        caption: caption(model.results(), !groups.is_empty()),
        rows,
        selected_index,
        footer: footer(model),
        details,
    }
}

fn subtitle(lists: &ListsState, now: SystemTime) -> String {
    match lists {
        ListsState::Unknown => "Checking the package lists…".to_string(),
        ListsState::Failed(_) => "Couldn't check how new the package lists are".to_string(),
        ListsState::Known(known) => match known.newest {
            None => "No package lists yet".to_string(),
            Some(newest) => match whole_days(newest, now) {
                0 => "Package lists updated today".to_string(),
                1 => "Package lists updated 1 day ago".to_string(),
                days => format!("Package lists updated {days} days ago"),
            },
        },
    }
}

fn inline_note(model: &SearchModel) -> String {
    match model.state() {
        SearchState::BadQuery(text) => format!("{}. {}", text.title, text.body),
        _ => String::new(),
    }
}

fn body(model: &SearchModel) -> Body {
    if model.has_no_package_lists() {
        return Body::NoLists;
    }
    match model.state() {
        SearchState::Start => Body::Start,
        SearchState::Loading => Body::Loading,
        SearchState::Loaded if model.results().is_empty() && model.group_rows().is_empty() => {
            Body::NoResults
        }
        SearchState::Loaded => Body::Results,
        SearchState::Error(text) => Body::Error(error_view(text)),
        SearchState::BadQuery(_) => Body::BadQuery,
    }
}

fn start_view() -> StartView {
    StartView {
        title: "Type to search your package lists".to_string(),
        body: "Search looks at package names and descriptions, like pacman -Ss. \
               AUR packages are not included."
            .to_string(),
        examples: EXAMPLES.map(str::to_string).to_vec(),
    }
}

fn no_lists_view(model: &SearchModel) -> NoListsView {
    let technical = match model.lists() {
        ListsState::Known(lists) => lists
            .missing
            .iter()
            .map(|repo| format!("{repo}: no package list"))
            .collect(),
        _ => Vec::new(),
    };
    NoListsView {
        title: "Tidewise has no package lists to search yet".to_string(),
        body: "pacman keeps a list of every package in the repositories, but this system hasn't \
               downloaded it yet (usually right after installing Arch). Getting the package lists \
               from Tidewise comes in Tidewise 0.1."
            .to_string(),
        next_step: "Until then, running sudo pacman -Syu in a terminal downloads them and \
                    updates your system."
            .to_string(),
        technical,
    }
}

fn no_results_view(model: &SearchModel) -> NoResultsView {
    NoResultsView {
        title: format!("No package matches “{}”", model.answered_query()),
        body: "Check the spelling, or try a word from what the app does (“image editor” instead \
               of a brand name). Tidewise searches the repositories pacman knows about, not the AUR."
            .to_string(),
        button: "Clear search".to_string(),
    }
}

/// The line above the rows: which kinds of match the list holds (an exact name counts as a name match). With a
/// group row it starts "Groups first, then", and a list of groups alone is "Package groups".
fn caption(results: &[RankedResult], groups_shown: bool) -> String {
    if results.is_empty() {
        return if groups_shown { "Package groups" } else { "" }.to_string();
    }
    let has = |kind| results.iter().any(|result| result.matched == kind);
    if groups_shown {
        let kinds = [
            (MatchKind::Name, "name matches"),
            (MatchKind::Description, "description matches"),
            (MatchKind::Provides, "packages that provide it"),
        ];
        let then: Vec<&str> = kinds
            .iter()
            .filter(|(kind, _)| has(*kind))
            .map(|(_, words)| *words)
            .collect();
        return format!("Groups first, then {}", then.join(", then "));
    }
    let text = match (
        has(MatchKind::Name),
        has(MatchKind::Description),
        has(MatchKind::Provides),
    ) {
        (true, true, true) => {
            "Name matches first, then description matches, then packages that provide it"
        }
        (true, true, false) => "Name matches first, then description matches",
        (true, false, true) => "Name matches first, then packages that provide it",
        (false, true, true) => "Description matches first, then packages that provide it",
        _ => "Package",
    };
    text.to_string()
}

fn footer(model: &SearchModel) -> String {
    if *model.state() != SearchState::Loaded || model.results().is_empty() {
        return String::new();
    }
    if model.is_searching() {
        return format!("Searching for “{}”…", model.query());
    }
    let count = model.results().len();
    let noun = if count == 1 { "result" } else { "results" };
    format!("{count} {noun} for “{}”", model.answered_query())
}

/// "", "testing" or "third-party".
fn repo_tag(kind: RepoKind) -> String {
    match kind {
        RepoKind::Official => "",
        RepoKind::Testing => "testing",
        RepoKind::ThirdParty => "third-party",
    }
    .to_string()
}

/// The first character of the name, upper-case ("?" for an empty name).
fn letter(name: &str) -> String {
    name.chars()
        .next()
        .map_or("?".to_string(), |first| first.to_uppercase().collect())
}

fn row_view(ranked: &RankedResult, selected: bool) -> ResultRowView {
    let result = &ranked.result;
    ResultRowView {
        letter: letter(&result.name),
        name: result.name.clone(),
        version: result.version.clone(),
        repo: result.repo.clone(),
        tag: repo_tag(ranked.repo_kind),
        installed: result.installed_version.is_some(),
        description: result.description.clone(),
        selected,
        group: false,
        accessible: package_accessible(ranked),
        accessible_description: String::new(),
    }
}

/// What a screen reader says for a package row: "vlc, extra-testing, testing, installed".
fn package_accessible(ranked: &RankedResult) -> String {
    let result = &ranked.result;
    let mut words = format!("{}, {}", result.name, result.repo);
    let tag = repo_tag(ranked.repo_kind);
    if !tag.is_empty() {
        words.push_str(", ");
        words.push_str(&tag);
    }
    if result.installed_version.is_some() {
        words.push_str(", installed");
    }
    words
}

/// The panel's words for the selected row: the description, then the two sizes once they are known, or for a group how
/// many of its packages are installed (its description already says how many it has).
fn spoken_details(details: &DetailsView) -> String {
    let mut words = details.description.clone();
    if !words.is_empty() && !words.ends_with(['.', '!', '?']) {
        words.push('.');
    }
    if details.group {
        words.push_str(&format!(" {} already installed.", details.group_installed));
    } else if !details.download_number.is_empty() {
        words.push_str(&format!(
            " Download {} {}. On disk after install {} {}.",
            details.download_number,
            details.download_unit,
            details.installed_number,
            details.installed_unit
        ));
    }
    words
}

/// "1 package" or "48 packages".
fn package_count(count: usize) -> String {
    if count == 1 {
        "1 package".to_string()
    } else {
        format!("{count} packages")
    }
}

/// One group row. It has no version, no letter (the window draws the group mark) and "group" where a package has
/// its repository.
fn group_row_view(group: &PackageGroup, selected: bool) -> ResultRowView {
    let count = package_count(group.members.len());
    ResultRowView {
        letter: String::new(),
        name: group.name.clone(),
        version: String::new(),
        repo: "group".to_string(),
        tag: String::new(),
        installed: false,
        description: format!("Package group · {count}"),
        selected,
        group: true,
        accessible: format!("{}, package group, {count}", group.name),
        accessible_description: String::new(),
    }
}

/// The details panel for a selected group: local, nothing to look up.
fn group_details_view(model: &SearchModel, group: &PackageGroup) -> DetailsView {
    let total = group.members.len();
    let installed = model.installed_count(group);
    let mut view = DetailsView {
        kind: DetailsKind::Found,
        name: group.name.clone(),
        description: format!(
            "A group of {}. You choose which to install.",
            package_count(total)
        ),
        group: true,
        group_packages: total.to_string(),
        group_installed: installed.to_string(),
        members: group
            .members
            .iter()
            .take(GROUP_MEMBERS_SHOWN)
            .cloned()
            .collect(),
        members_more: and_more_after(total, GROUP_MEMBERS_SHOWN),
        note: "You choose which ones to install on the next step.".to_string(),
        install_label: "Install group…".to_string(),
        ..DetailsView::default()
    };
    if installed == total {
        view.installed_note = if total == 1 {
            "The 1 package of this group is installed.".to_string()
        } else {
            format!("All {total} packages of this group are installed.")
        };
        view.install_label = String::new();
        view.note = String::new();
    }
    view.technical = vec![format!("source: pacman -Sg {}", group.name)];
    if let ListsState::Known(lists) = model.lists()
        && let Some(newest) = lists.newest
    {
        view.technical
            .push(format!("Package lists  : {}", utc_timestamp(newest)));
    }
    view
}

fn details_view(model: &SearchModel, ranked: &RankedResult) -> DetailsView {
    let result = &ranked.result;
    let state = model.details_state();
    let mut technical = vec![format!(
        "source: pacman -Si {}/{}",
        result.repo, result.name
    )];
    let mut view = DetailsView {
        letter: letter(&result.name),
        name: result.name.clone(),
        description: result.description.clone(),
        version: result.version.clone(),
        repo: result.repo.clone(),
        repo_tag: repo_tag(ranked.repo_kind),
        installed_note: installed_note(result),
        matched_note: matched_note(model, ranked, &state),
        ..DetailsView::default()
    };
    match state {
        DetailsState::NothingSelected | DetailsState::Loading => {
            view.message = "Loading the details…".to_string();
            if result.installed_version.is_none() {
                view.note = "The Install button appears once the details are read.".to_string();
            }
        }
        DetailsState::NotFound => {
            view.kind = DetailsKind::NotFound;
            view.message = "This package isn't in your package lists any more".to_string();
        }
        DetailsState::Failed(text) => {
            view.kind = DetailsKind::Failed;
            view.error = Some(error_view(text));
        }
        DetailsState::Found(details) => {
            view.kind = DetailsKind::Found;
            fill_found(&mut view, details);
            if result.installed_version.is_none() {
                view.install_label = format!("Install {}", result.name);
                view.note = "Next you'll see everything that would be installed, and the total \
                             size, before anything happens."
                    .to_string();
            }
            technical.extend(found_technical(details));
        }
    }
    if let ListsState::Known(lists) = model.lists()
        && let Some(newest) = lists.newest
    {
        technical.push(format!("Package lists  : {}", utc_timestamp(newest)));
    }
    view.technical = technical;
    view
}

fn installed_note(result: &tidewise_pacman::SearchResult) -> String {
    match &result.installed_version {
        None => String::new(),
        Some(installed) if *installed == result.version => "Already installed".to_string(),
        Some(installed) => format!(
            "Already installed (version {installed}; the repository has {})",
            result.version
        ),
    }
}

/// "Matched because it provides <x>" for a result pacman found only through what it provides.
fn matched_note(model: &SearchModel, ranked: &RankedResult, state: &DetailsState<'_>) -> String {
    if ranked.matched != MatchKind::Provides {
        return String::new();
    }
    if let DetailsState::Found(details) = state
        && let Some(provided) = provides_match(details, model.answered_query())
    {
        return format!("Matched because it provides {provided}");
    }
    "Matched because of something it provides".to_string()
}

fn fill_found(view: &mut DetailsView, details: &PackageDetails) {
    (view.download_number, view.download_unit) = split_size(&format_size(details.download_size));
    (view.installed_number, view.installed_unit) = split_size(&format_size(details.installed_size));
    let needs = details.depends_on.len();
    view.needs = details
        .depends_on
        .iter()
        .take(SHOWN)
        .map(|dependency| dependency.name.clone())
        .collect();
    view.needs_count = match needs {
        0 => String::new(),
        1 => "1 package".to_string(),
        many => format!("{many} packages"),
    };
    view.needs_more = and_more(needs);
    if needs == 0 {
        view.needs_nothing = "Needs nothing else.".to_string();
    }
    view.provides = details
        .provides
        .iter()
        .take(SHOWN)
        .map(dependency_text)
        .collect();
    view.provides_more = and_more(details.provides.len());
}

/// "and 2 more" when `total` is more than the five shown, otherwise empty.
fn and_more(total: usize) -> String {
    and_more_after(total, SHOWN)
}

/// "and 2 more" when `total` is more than the `shown` names, otherwise empty.
fn and_more_after(total: usize, shown: usize) -> String {
    match total.checked_sub(shown) {
        Some(more) if more > 0 => format!("and {more} more"),
        _ => String::new(),
    }
}

/// Pacman's own words for the technical details, one line each.
fn found_technical(details: &PackageDetails) -> Vec<String> {
    let depends = if details.depends_on.is_empty() {
        "None".to_string()
    } else {
        details
            .depends_on
            .iter()
            .map(dependency_text)
            .collect::<Vec<_>>()
            .join("  ")
    };
    vec![
        format!("Repository     : {}", details.repo),
        format!("Download Size  : {}", details.download_size_text),
        format!("Installed Size : {}", details.installed_size_text),
        format!("Depends On     : {depends}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_model::GroupsAnswer;
    use std::time::{Duration, UNIX_EPOCH};
    use tidewise_pacman::{
        Comparison, DetailsLookup, PackageDetails, PackageGroup, PacmanError, SearchResult,
        SyncLists, VersionRule,
    };

    const DAY: u64 = 86_400;
    /// 2025-10-14 00:00:00 UTC.
    const LISTS_AT: u64 = 1_760_400_000;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    /// An hour into the day that is `days` days after the lists were made.
    fn now(days: u64) -> SystemTime {
        at(LISTS_AT + days * DAY + 3_600)
    }

    fn lists(newest: Option<u64>, missing: &[&str]) -> Result<SyncLists, PacmanError> {
        Ok(SyncLists {
            newest: newest.map(at),
            missing: missing.iter().map(|repo| repo.to_string()).collect(),
        })
    }

    fn hit(repo: &str, name: &str, description: &str) -> SearchResult {
        SearchResult {
            repo: repo.to_string(),
            name: name.to_string(),
            version: "1.0-1".to_string(),
            groups: Vec::new(),
            installed_version: None,
            description: description.to_string(),
        }
    }

    fn extra(name: &str, description: &str) -> SearchResult {
        hit("extra", name, description)
    }

    fn failed() -> PacmanError {
        PacmanError::Failed {
            code: Some(1),
            stderr: "error: boom".to_string(),
        }
    }

    /// A model with package lists from `LISTS_AT`.
    fn with_lists() -> SearchModel {
        let mut model = SearchModel::new();
        model.set_sync_lists(lists(Some(LISTS_AT), &[]));
        model
    }

    /// A model that has answered `query` with `results`.
    fn answered(query: &str, results: Vec<SearchResult>) -> SearchModel {
        let mut model = with_lists();
        model.set_query(query);
        let ticket = model.start_search().unwrap();
        model.search_done(ticket.number, Ok(results));
        model
    }

    fn view(model: &SearchModel) -> SearchView {
        search_view(model, now(3))
    }

    // ---- header ----

    #[test]
    fn the_subtitle_says_how_old_the_package_lists_are() {
        let model = with_lists();
        let subtitle = |days| search_view(&model, now(days)).subtitle;
        assert_eq!(subtitle(0), "Package lists updated today");
        assert_eq!(subtitle(1), "Package lists updated 1 day ago");
        assert_eq!(subtitle(2), "Package lists updated 2 days ago");
        assert_eq!(subtitle(30), "Package lists updated 30 days ago");
    }

    #[test]
    fn a_clock_behind_the_lists_still_says_today() {
        let model = with_lists();
        let early = at(LISTS_AT - 5 * DAY);
        assert_eq!(
            search_view(&model, early).subtitle,
            "Package lists updated today"
        );
    }

    #[test]
    fn the_subtitle_for_lists_not_checked_missing_or_unreadable() {
        assert_eq!(
            view(&SearchModel::new()).subtitle,
            "Checking the package lists…"
        );
        let mut none = SearchModel::new();
        none.set_sync_lists(lists(None, &["core"]));
        assert_eq!(view(&none).subtitle, "No package lists yet");
        let mut broken = SearchModel::new();
        broken.set_sync_lists(Err(failed()));
        assert_eq!(
            view(&broken).subtitle,
            "Couldn't check how new the package lists are"
        );
    }

    #[test]
    fn a_slow_search_adds_the_longer_than_usual_note() {
        let mut model = with_lists();
        model.set_query("vlc");
        model.start_search();
        assert_eq!(view(&model).status, "");
        model.mark_slow();
        assert_eq!(view(&model).status, "This is taking longer than usual.");
    }

    // ---- the start card, the no-lists card, loading ----

    #[test]
    fn with_nothing_typed_the_start_card_shows() {
        let view = view(&with_lists());
        assert_eq!(view.body, Body::Start);
        assert_eq!(view.start.title, "Type to search your package lists");
        assert_eq!(
            view.start.body,
            "Search looks at package names and descriptions, like pacman -Ss. \
             AUR packages are not included."
        );
        assert_eq!(view.start.examples, ["java", "video", "vlc", "spotfy"]);
        assert!(view.rows.is_empty());
        assert_eq!(view.details, None);
        assert_eq!(view.footer, "");
        assert_eq!(view.inline_note, "");
    }

    #[test]
    fn the_examples_can_be_picked_by_position() {
        assert_eq!(example_query(0), Some("java"));
        assert_eq!(example_query(3), Some("spotfy"));
        assert_eq!(example_query(4), None);
        assert_eq!(example_query(-1), None);
    }

    #[test]
    fn without_package_lists_the_explanation_card_shows_with_no_button() {
        let mut model = SearchModel::new();
        model.set_sync_lists(lists(None, &["core", "extra"]));
        model.set_query("vlc"); // typed text does not matter: nothing can be searched
        let view = view(&model);
        assert_eq!(view.body, Body::NoLists);
        assert_eq!(
            view.no_lists.title,
            "Tidewise has no package lists to search yet"
        );
        assert_eq!(
            view.no_lists.body,
            "pacman keeps a list of every package in the repositories, but this system hasn't \
             downloaded it yet (usually right after installing Arch). Getting the package lists \
             from Tidewise comes in Tidewise 0.1."
        );
        assert_eq!(
            view.no_lists.next_step,
            "Until then, running sudo pacman -Syu in a terminal downloads them and updates your system."
        );
        assert_eq!(
            view.no_lists.technical,
            ["core: no package list", "extra: no package list"]
        );
    }

    #[test]
    fn a_running_first_search_shows_the_skeleton() {
        let mut model = with_lists();
        model.set_query("vlc");
        model.start_search();
        let view = view(&model);
        assert_eq!(view.body, Body::Loading);
        assert!(view.rows.is_empty());
        assert_eq!(view.footer, "");
        assert_eq!(view.details, None);
    }

    // ---- results ----

    #[test]
    fn each_result_row_has_its_texts_and_one_is_selected() {
        let mut vlc = extra("vlc", "Video player");
        vlc.installed_version = Some("1.0-1".to_string());
        let model = answered("vlc", vec![extra("vlc-plugin", "Plugin"), vlc]);
        let view = view(&model);
        assert_eq!(view.body, Body::Results);
        assert_eq!(view.rows.len(), 2);
        // Ranking put the exact name first.
        assert_eq!(
            view.rows[0],
            ResultRowView {
                letter: "V".to_string(),
                name: "vlc".to_string(),
                version: "1.0-1".to_string(),
                repo: "extra".to_string(),
                tag: String::new(),
                installed: true,
                description: "Video player".to_string(),
                selected: true,
                group: false,
                accessible: "vlc, extra, installed".to_string(),
                accessible_description: "Video player.".to_string(),
            }
        );
        assert!(!view.rows[1].installed);
        assert!(!view.rows[1].selected);
        assert_eq!(view.selected_index, Some(0));
    }

    #[test]
    fn testing_and_third_party_repositories_get_a_tag() {
        let model = answered(
            "vlc",
            vec![
                hit("core", "vlc", ""),
                hit("extra-testing", "vlc2", ""),
                hit("chaotic-aur", "vlc3", ""),
            ],
        );
        let screen = view(&model);
        let tags: Vec<&str> = screen.rows.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(tags, ["", "testing", "third-party"]);
    }

    #[test]
    fn the_tile_letter_is_the_first_character_upper_cased() {
        let model = answered("é", vec![extra("épiphany", ""), extra("7zip é", "")]);
        let letters: Vec<String> = view(&model).rows.iter().map(|r| r.letter.clone()).collect();
        assert_eq!(letters, ["É", "7"]);
    }

    #[test]
    fn the_caption_says_which_groups_the_list_has() {
        let name = || extra("video-tool", "Does things");
        let description = || extra("kdenlive", "Video editor");
        let provides = || extra("flac", "Free Lossless Audio Codec");
        let caption = |results: Vec<SearchResult>| view(&answered("video", results)).caption;
        assert_eq!(caption(vec![name()]), "Package");
        assert_eq!(
            caption(vec![name(), description()]),
            "Name matches first, then description matches"
        );
        assert_eq!(
            caption(vec![name(), provides()]),
            "Name matches first, then packages that provide it"
        );
        assert_eq!(
            caption(vec![description(), provides()]),
            "Description matches first, then packages that provide it"
        );
        assert_eq!(
            caption(vec![name(), description(), provides()]),
            "Name matches first, then description matches, then packages that provide it"
        );
    }

    #[test]
    fn the_footer_counts_the_results() {
        let one = answered("vlc", vec![extra("vlc", "")]);
        assert_eq!(view(&one).footer, "1 result for “vlc”");
        let two = answered("vlc", vec![extra("vlc", ""), extra("vlc-x", "")]);
        assert_eq!(view(&two).footer, "2 results for “vlc”");
    }

    #[test]
    fn while_a_later_search_runs_the_rows_stay_and_the_footer_says_so() {
        let mut model = answered("vlc", vec![extra("vlc", "")]);
        model.set_query("  java ");
        model.start_search();
        let view = view(&model);
        assert_eq!(view.body, Body::Results);
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.footer, "Searching for “java”…");
    }

    #[test]
    fn no_results_says_so_with_the_searched_text_and_offers_to_clear() {
        let model = answered("spotfy", Vec::new());
        let view = view(&model);
        assert_eq!(view.body, Body::NoResults);
        assert_eq!(view.no_results.title, "No package matches “spotfy”");
        assert_eq!(
            view.no_results.body,
            "Check the spelling, or try a word from what the app does (“image editor” instead \
             of a brand name). Tidewise searches the repositories pacman knows about, not the AUR."
        );
        assert_eq!(view.no_results.button, "Clear search");
        assert!(view.rows.is_empty());
        assert_eq!(view.footer, "");
        assert_eq!(view.details, None);
        assert_eq!(view.selected_index, None);
    }

    // ---- errors ----

    #[test]
    fn a_pacman_failure_shows_the_amber_panel_for_a_search() {
        let mut model = with_lists();
        model.set_query("vlc");
        let ticket = model.start_search().unwrap();
        model.search_done(ticket.number, Err(failed()));
        let view = view(&model);
        let Body::Error(error) = view.body else {
            panic!("expected the Error body, got {:?}", view.body);
        };
        assert_eq!(error.title, "pacman couldn't finish the search");
        assert_eq!(error.technical, "exit code 1: error: boom");
        assert_eq!(error.unchanged, "Nothing on your system was changed.");
        assert_eq!(view.inline_note, "");
        assert!(view.rows.is_empty());
    }

    #[test]
    fn a_refused_search_text_shows_only_a_note_under_the_search_box() {
        let mut model = with_lists();
        model.set_query("a");
        let ticket = model.start_search().unwrap();
        model.search_done(
            ticket.number,
            Err(PacmanError::BadQuery {
                reason: "the search text is too long",
            }),
        );
        let view = view(&model);
        assert_eq!(view.body, Body::BadQuery);
        assert_eq!(
            view.inline_note,
            "That search can't be used. Tidewise didn't search because the text was too long or \
             had characters it can't use. Try a shorter, simpler search."
        );
        assert!(view.rows.is_empty());
    }

    // ---- details ----

    fn zsh() -> PackageDetails {
        let text = include_str!("../../../tests/fixtures/pacman/si-zsh.txt");
        tidewise_pacman::parse_si(text).unwrap().remove(0)
    }

    /// Details for `extra/<name>` with zsh's real sizes and (unless changed) its three dependencies.
    fn details_of(name: &str) -> PackageDetails {
        PackageDetails {
            repo: "extra".to_string(),
            name: name.to_string(),
            ..zsh()
        }
    }

    fn dependency(name: &str) -> Dependency {
        Dependency {
            name: name.to_string(),
            rule: None,
        }
    }

    /// Answers the lookup of the selected package with `details`.
    fn give_details(model: &mut SearchModel, details: PackageDetails) {
        let package = model.request_details().expect("a lookup to start");
        let lookup = DetailsLookup {
            found: vec![details],
            not_found: Vec::new(),
        };
        model.details_done(&package, Ok(lookup));
    }

    #[test]
    fn there_are_no_details_without_a_selection() {
        assert_eq!(view(&with_lists()).details, None);
    }

    #[test]
    fn while_loading_the_details_the_known_facts_and_a_message_show() {
        let mut vlc = extra("vlc", "Video player");
        vlc.installed_version = Some("1.0-1".to_string());
        let model = answered("vlc", vec![vlc]);
        let details = view(&model).details.unwrap();
        assert_eq!(details.kind, DetailsKind::Loading);
        assert_eq!(details.letter, "V");
        assert_eq!(details.name, "vlc");
        assert_eq!(details.description, "Video player");
        assert_eq!(details.version, "1.0-1");
        assert_eq!(details.repo, "extra");
        assert_eq!(details.repo_tag, "");
        assert_eq!(details.installed_note, "Already installed");
        assert_eq!(details.message, "Loading the details…");
        assert_eq!(details.download_number, "");
        // Already installed: no button is coming, so nothing is promised.
        assert_eq!(details.note, "");
        assert_eq!(
            details.technical,
            [
                "source: pacman -Si extra/vlc",
                "Package lists  : 2025-10-14 00:00:00 UTC"
            ]
        );
    }

    #[test]
    fn while_loading_a_package_that_is_not_installed_the_note_says_what_is_coming() {
        let model = answered("vlc", vec![extra("vlc", "Video player")]);
        let details = view(&model).details.unwrap();
        assert_eq!(details.kind, DetailsKind::Loading);
        assert_eq!(
            details.note,
            "The Install button appears once the details are read."
        );
    }

    #[test]
    fn a_package_that_is_gone_or_could_not_be_looked_up_has_no_note() {
        let mut gone = answered("vlc", vec![extra("vlc", "Video player")]);
        let package = gone.request_details().unwrap();
        gone.details_done(
            &package,
            Ok(DetailsLookup {
                found: Vec::new(),
                not_found: vec![package.clone()],
            }),
        );
        let details = view(&gone).details.unwrap();
        assert_eq!(details.kind, DetailsKind::NotFound);
        assert_eq!(details.note, "");

        let mut broken = answered("vlc", vec![extra("vlc", "Video player")]);
        let package = broken.request_details().unwrap();
        broken.details_done(&package, Err(failed()));
        let details = view(&broken).details.unwrap();
        assert_eq!(details.kind, DetailsKind::Failed);
        assert_eq!(details.note, "");
    }

    #[test]
    fn a_found_package_that_is_not_installed_offers_install() {
        let mut model = answered("vlc", vec![extra("vlc", "Video player")]);
        give_details(&mut model, details_of("vlc"));
        let details = view(&model).details.unwrap();
        assert_eq!(details.install_label, "Install vlc");
        assert_eq!(
            details.note,
            "Next you'll see everything that would be installed, and the total size, \
             before anything happens."
        );
    }

    #[test]
    fn no_install_button_while_loading_for_a_missing_package_or_an_installed_one() {
        let mut vlc = extra("vlc", "Video player");
        let loading = answered("vlc", vec![vlc.clone()]);
        assert_eq!(view(&loading).details.unwrap().install_label, "");
        vlc.installed_version = Some("1.0-1".to_string());
        let mut installed = answered("vlc", vec![vlc]);
        give_details(&mut installed, details_of("vlc"));
        let details = view(&installed).details.unwrap();
        assert_eq!(details.kind, DetailsKind::Found);
        assert_eq!(details.install_label, "");
        let mut gone = answered("vlc", vec![extra("vlc", "Video player")]);
        let package = gone.request_details().unwrap();
        gone.details_done(
            &package,
            Ok(DetailsLookup {
                found: Vec::new(),
                not_found: vec![package.clone()],
            }),
        );
        assert_eq!(view(&gone).details.unwrap().install_label, "");
    }

    // ---- after an install (WBS 6.4b) ----------------------------------------------------------------------

    /// vlc as pacman reports it once it is installed.
    fn installed_vlc() -> SearchResult {
        SearchResult {
            installed_version: Some("1.0-1".to_string()),
            ..extra("vlc", "Video player")
        }
    }

    #[test]
    fn after_an_install_search_asks_again_and_no_longer_offers_install() {
        let mut model = answered("vlc", vec![extra("vlc", "Video player")]);
        give_details(&mut model, details_of("vlc"));
        assert_eq!(view(&model).details.unwrap().install_label, "Install vlc");

        let ticket = model.refresh().expect("a search to run");
        assert_eq!(ticket.query, "vlc");
        // The rows stay on screen meanwhile.
        assert_eq!(view(&model).rows.len(), 1);
        model.search_done(ticket.number, Ok(vec![installed_vlc()]));

        let after = view(&model);
        assert!(after.rows[0].installed);
        let details = after.details.unwrap();
        assert_eq!(details.install_label, "");
        assert_eq!(details.installed_note, "Already installed");
    }

    #[test]
    fn a_search_started_before_the_install_ended_is_run_again() {
        let mut model = with_lists();
        model.set_query("vlc");
        let before = model.start_search().unwrap();
        // It is still running: the new one waits, and the old answer is not used.
        assert_eq!(model.refresh(), None);
        let again = model
            .search_done(before.number, Ok(vec![extra("vlc", "Video player")]))
            .expect("the waiting search");
        assert_ne!(again.number, before.number);
        assert!(view(&model).rows.is_empty());
        model.search_done(again.number, Ok(vec![installed_vlc()]));
        assert!(view(&model).rows[0].installed);
    }

    /// VM 3.5 (WBS 6.30): the details are heard on the selected row, without leaving the list.
    #[test]
    fn the_selected_row_carries_its_details_for_a_screen_reader() {
        let found = vec![extra("vlc", "Video player"), extra("vlc-plugin", "Plugins")];
        let mut model = answered("vlc", found);
        assert_eq!(view(&model).rows[0].accessible_description, "Video player.");
        give_details(&mut model, details_of("vlc"));
        let rows = view(&model).rows;
        assert_eq!(
            rows[0].accessible_description,
            "Video player. Download 2.4 MB. On disk after install 7.3 MB."
        );
        assert_eq!(rows[1].accessible_description, "");
    }

    #[test]
    fn with_nothing_typed_there_is_nothing_to_ask_again() {
        assert_eq!(with_lists().refresh(), None);
    }

    #[test]
    fn found_details_show_sizes_needs_and_pacmans_own_words() {
        let mut model = answered("vlc", vec![extra("vlc", "Video player")]);
        give_details(&mut model, details_of("vlc"));
        let details = view(&model).details.unwrap();
        assert_eq!(details.kind, DetailsKind::Found);
        assert_eq!(details.message, "");
        // zsh: 2.31 MiB to download, 6.94 MiB on disk.
        assert_eq!(
            (
                details.download_number.as_str(),
                details.download_unit.as_str()
            ),
            ("2.4", "MB")
        );
        assert_eq!(
            (
                details.installed_number.as_str(),
                details.installed_unit.as_str()
            ),
            ("7.3", "MB")
        );
        assert_eq!(details.needs_count, "3 packages");
        assert_eq!(details.needs, ["pcre2", "libcap", "gdbm"]);
        assert_eq!(details.needs_more, "");
        assert_eq!(details.needs_nothing, "");
        assert!(details.provides.is_empty());
        assert_eq!(details.provides_more, "");
        assert_eq!(
            details.technical,
            [
                "source: pacman -Si extra/vlc",
                "Repository     : extra",
                "Download Size  : 2.31 MiB",
                "Installed Size : 6.94 MiB",
                "Depends On     : pcre2  libcap  gdbm",
                "Package lists  : 2025-10-14 00:00:00 UTC",
            ]
        );
    }

    #[test]
    fn a_package_that_needs_nothing_says_so() {
        let mut model = answered("vlc", vec![extra("vlc", "")]);
        let lone = PackageDetails {
            depends_on: Vec::new(),
            ..details_of("vlc")
        };
        give_details(&mut model, lone);
        let details = view(&model).details.unwrap();
        assert_eq!(details.needs_count, "");
        assert!(details.needs.is_empty());
        assert_eq!(details.needs_nothing, "Needs nothing else.");
        assert!(
            details
                .technical
                .contains(&"Depends On     : None".to_string())
        );
    }

    #[test]
    fn one_need_is_singular_and_many_end_with_and_n_more() {
        let mut model = answered("vlc", vec![extra("vlc", "")]);
        let one = PackageDetails {
            depends_on: vec![dependency("glibc")],
            ..details_of("vlc")
        };
        give_details(&mut model, one);
        assert_eq!(view(&model).details.unwrap().needs_count, "1 package");

        let mut model = answered("vlc", vec![extra("vlc", "")]);
        let seven = PackageDetails {
            depends_on: ["a", "b", "c", "d", "e", "f", "g"].map(dependency).to_vec(),
            ..details_of("vlc")
        };
        give_details(&mut model, seven);
        let details = view(&model).details.unwrap();
        assert_eq!(details.needs_count, "7 packages");
        assert_eq!(details.needs, ["a", "b", "c", "d", "e"]);
        assert_eq!(details.needs_more, "and 2 more");
    }

    #[test]
    fn also_counts_as_lists_what_the_package_provides_with_versions() {
        let mut model = answered("jre", vec![extra("jre-openjdk", "Java")]);
        let provides =
            ["java-runtime=25", "jre=25", "a", "b", "c", "d", "e"].map(|text| {
                match text.split_once('=') {
                    Some((name, version)) => Dependency {
                        name: name.to_string(),
                        rule: Some(VersionRule {
                            comparison: Comparison::Equal,
                            version: version.to_string(),
                        }),
                    },
                    None => dependency(text),
                }
            });
        let java = PackageDetails {
            provides: provides.to_vec(),
            ..details_of("jre-openjdk")
        };
        give_details(&mut model, java);
        let details = view(&model).details.unwrap();
        assert_eq!(
            details.provides,
            ["java-runtime=25", "jre=25", "a", "b", "c"]
        );
        assert_eq!(details.provides_more, "and 2 more");
    }

    #[test]
    fn dependencies_are_written_the_way_pacman_prints_them() {
        let with = |comparison, version: &str| Dependency {
            name: "glibc".to_string(),
            rule: Some(VersionRule {
                comparison,
                version: version.to_string(),
            }),
        };
        assert_eq!(dependency_text(&dependency("bash")), "bash");
        assert_eq!(
            dependency_text(&with(Comparison::Equal, "2.40")),
            "glibc=2.40"
        );
        assert_eq!(dependency_text(&with(Comparison::Less, "3")), "glibc<3");
        assert_eq!(
            dependency_text(&with(Comparison::LessOrEqual, "3")),
            "glibc<=3"
        );
        assert_eq!(dependency_text(&with(Comparison::Greater, "1")), "glibc>1");
        assert_eq!(
            dependency_text(&with(Comparison::GreaterOrEqual, "1:2.0-1")),
            "glibc>=1:2.0-1"
        );
    }

    #[test]
    fn a_version_rule_shows_in_the_technical_depends_on_line() {
        let mut model = answered("vlc", vec![extra("vlc", "")]);
        let rule = Dependency {
            name: "glibc".to_string(),
            rule: Some(VersionRule {
                comparison: Comparison::GreaterOrEqual,
                version: "2.40".to_string(),
            }),
        };
        let versioned = PackageDetails {
            depends_on: vec![rule, dependency("bash")],
            ..details_of("vlc")
        };
        give_details(&mut model, versioned);
        let technical = view(&model).details.unwrap().technical;
        assert!(technical.contains(&"Depends On     : glibc>=2.40  bash".to_string()));
        // The chips show names only.
        assert_eq!(view(&model).details.unwrap().needs, ["glibc", "bash"]);
    }

    #[test]
    fn the_installed_note_says_when_the_installed_version_differs() {
        let mut old = extra("vlc", "");
        old.version = "3.0.21-12".to_string();
        old.installed_version = Some("3.0.20-1".to_string());
        let details = view(&answered("vlc", vec![old])).details.unwrap();
        assert_eq!(
            details.installed_note,
            "Already installed (version 3.0.20-1; the repository has 3.0.21-12)"
        );
        let not_installed = view(&answered("vlc", vec![extra("vlc", "")]))
            .details
            .unwrap();
        assert_eq!(not_installed.installed_note, "");
    }

    #[test]
    fn a_provides_only_result_says_why_it_matched() {
        // Real pacman data: dmd provides d-compiler=2.113.0 (not in its name or description).
        let text = include_str!("../../../tests/fixtures/pacman/si-dmd.txt");
        let dmd = tidewise_pacman::parse_si(text).unwrap().remove(0);
        let result = hit(
            &dmd.repo,
            &dmd.name,
            "Reference compiler for the D language",
        );
        let mut model = answered("d-compiler", vec![result]);
        // Before the details arrive it can only say it is about what the package provides.
        assert_eq!(
            view(&model).details.unwrap().matched_note,
            "Matched because of something it provides"
        );
        give_details(&mut model, dmd);
        assert_eq!(
            view(&model).details.unwrap().matched_note,
            "Matched because it provides d-compiler"
        );
    }

    #[test]
    fn a_name_or_description_match_has_no_because_note() {
        let model = answered("vlc", vec![extra("vlc", "Video player")]);
        assert_eq!(view(&model).details.unwrap().matched_note, "");
    }

    #[test]
    fn details_pacman_no_longer_knows_say_so() {
        let mut model = answered("vlc", vec![extra("vlc", "")]);
        let package = model.request_details().unwrap();
        let lookup = DetailsLookup {
            found: Vec::new(),
            not_found: vec![package.clone()],
        };
        model.details_done(&package, Ok(lookup));
        let details = view(&model).details.unwrap();
        assert_eq!(details.kind, DetailsKind::NotFound);
        assert_eq!(
            details.message,
            "This package isn't in your package lists any more"
        );
        assert_eq!(details.name, "vlc");
        assert_eq!(details.download_number, "");
    }

    #[test]
    fn a_failed_lookup_shows_the_amber_words_in_the_details_area() {
        let mut model = answered("vlc", vec![extra("vlc", "")]);
        let package = model.request_details().unwrap();
        model.details_done(&package, Err(failed()));
        let details = view(&model).details.unwrap();
        assert_eq!(details.kind, DetailsKind::Failed);
        assert_eq!(details.message, "");
        let error = details.error.unwrap();
        assert_eq!(error.title, "pacman couldn't look up this package");
        assert_eq!(error.technical, "exit code 1: error: boom");
    }

    #[test]
    fn testing_and_third_party_show_in_the_details_too() {
        let model = answered("vlc", vec![hit("extra-testing", "vlc", "")]);
        assert_eq!(view(&model).details.unwrap().repo_tag, "testing");
        let model = answered("vlc", vec![hit("chaotic-aur", "vlc", "")]);
        assert_eq!(view(&model).details.unwrap().repo_tag, "third-party");
    }

    // ---- updating the rows on screen ----

    fn row(repo: &str, name: &str, selected: bool) -> ResultRowView {
        ResultRowView {
            letter: "X".to_string(),
            name: name.to_string(),
            version: "1".to_string(),
            repo: repo.to_string(),
            tag: String::new(),
            installed: false,
            description: String::new(),
            selected,
            group: false,
            accessible: String::new(),
            accessible_description: String::new(),
        }
    }

    #[test]
    fn identical_rows_need_no_update() {
        let rows = [row("extra", "a", true), row("extra", "b", false)];
        assert_eq!(row_update(&rows, &rows), RowUpdate::Patch(vec![]));
    }

    #[test]
    fn moving_the_selection_patches_only_the_two_rows() {
        let old = [
            row("extra", "a", true),
            row("extra", "b", false),
            row("extra", "c", false),
        ];
        let new = [
            row("extra", "a", false),
            row("extra", "b", false),
            row("extra", "c", true),
        ];
        assert_eq!(row_update(&old, &new), RowUpdate::Patch(vec![0, 2]));
    }

    #[test]
    fn different_packages_length_or_order_replace_the_list() {
        let old = [row("extra", "a", true), row("extra", "b", false)];
        assert_eq!(
            row_update(&old, &[row("extra", "a", true)]),
            RowUpdate::Replace
        );
        assert_eq!(
            row_update(&old, &[row("extra", "b", true), row("extra", "a", false)]),
            RowUpdate::Replace
        );
        // The same name in another repository is another package.
        assert_eq!(
            row_update(
                &old,
                &[row("extra-testing", "a", true), row("extra", "b", false)]
            ),
            RowUpdate::Replace
        );
        assert_eq!(row_update(&[], &old), RowUpdate::Replace);
        assert_eq!(row_update(&old, &[]), RowUpdate::Replace);
    }

    // ---- package groups (WBS 6.12) ----

    fn group_with(name: &str, count: usize) -> PackageGroup {
        PackageGroup {
            name: name.to_string(),
            members: (0..count).map(|i| format!("m{i}")).collect(),
        }
    }

    /// A model that read these groups and the installed names, then answered `query` with `results`.
    fn answered_with_groups(
        query: &str,
        results: Vec<SearchResult>,
        groups: Vec<PackageGroup>,
        installed: &[&str],
    ) -> SearchModel {
        let mut model = with_lists();
        let ticket = model.ask_groups().unwrap();
        model.groups_done(
            ticket.number,
            GroupsAnswer {
                groups: Some(Ok(groups)),
                installed: Ok(installed.iter().map(|name| name.to_string()).collect()),
            },
        );
        model.set_query(query);
        let ticket = model.start_search().unwrap();
        model.search_done(ticket.number, Ok(results));
        model
    }

    fn plasma_model() -> SearchModel {
        answered_with_groups(
            "plasma",
            vec![extra("plasma-desktop", "The desktop")],
            vec![group_with("plasma", 48)],
            &[],
        )
    }

    #[test]
    fn a_group_row_has_the_group_chip_and_its_words_and_is_the_selected_first_row() {
        let view = view(&plasma_model());
        assert_eq!(view.body, Body::Results);
        assert_eq!(view.rows.len(), 2);
        assert_eq!(
            view.rows[0],
            ResultRowView {
                letter: String::new(),
                name: "plasma".to_string(),
                version: String::new(),
                repo: "group".to_string(),
                tag: String::new(),
                installed: false,
                description: "Package group · 48 packages".to_string(),
                selected: true,
                group: true,
                accessible: "plasma, package group, 48 packages".to_string(),
                accessible_description:
                    "A group of 48 packages. You choose which to install. 0 already installed."
                        .to_string(),
            }
        );
        assert!(!view.rows[1].group);
        assert!(!view.rows[1].selected);
        assert_eq!(view.selected_index, Some(0));
    }

    #[test]
    fn a_selected_group_row_says_how_many_are_installed() {
        let rows = view(&plasma_model()).rows;
        assert_eq!(
            rows[0].accessible_description,
            "A group of 48 packages. You choose which to install. 0 already installed."
        );
    }

    #[test]
    fn a_group_of_one_package_says_package_not_packages() {
        let model = answered_with_groups(
            "tidewise-grp",
            vec![],
            vec![group_with("tidewise-grp", 1)],
            &[],
        );
        let row = &view(&model).rows[0];
        assert_eq!(row.description, "Package group · 1 package");
        assert_eq!(row.accessible, "tidewise-grp, package group, 1 package");
    }

    #[test]
    fn a_package_row_says_what_a_screen_reader_should_read() {
        let mut installed = hit("extra-testing", "vlc", "");
        installed.installed_version = Some("1.0-1".to_string());
        let model = answered(
            "vlc",
            vec![
                extra("vlc-plugin", ""),
                installed,
                hit("chaotic-aur", "vlc-x", ""),
            ],
        );
        let accessible: Vec<String> = view(&model)
            .rows
            .iter()
            .map(|r| r.accessible.clone())
            .collect();
        assert_eq!(
            accessible,
            [
                "vlc, extra-testing, testing, installed",
                "vlc-plugin, extra",
                "vlc-x, chaotic-aur, third-party",
            ]
        );
    }

    #[test]
    fn a_group_alone_is_a_list_not_the_no_results_message() {
        let model = answered_with_groups("plasma", vec![], vec![group_with("plasma", 3)], &[]);
        let view = view(&model);
        assert_eq!(view.body, Body::Results);
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.caption, "Package groups");
        assert_eq!(view.footer, "");
    }

    #[test]
    fn with_no_group_the_list_is_as_before() {
        let model = answered_with_groups(
            "plasma",
            vec![extra("plasma-desktop", "")],
            vec![group_with("gnome", 3)],
            &[],
        );
        let view = view(&model);
        assert_eq!(view.rows.len(), 1);
        assert!(!view.rows[0].group);
        assert_eq!(view.caption, "Package");
    }

    #[test]
    fn the_caption_names_the_groups_first_only_when_a_group_is_shown() {
        let caption = |results: Vec<SearchResult>| {
            view(&answered_with_groups(
                "plasma",
                results,
                vec![group_with("plasma", 3)],
                &[],
            ))
            .caption
        };
        let name = || extra("plasma-desktop", "Does things");
        let description = || extra("kdenlive", "Plasma editor");
        let provides = || extra("flac", "Free Lossless Audio Codec");
        assert_eq!(caption(vec![name()]), "Groups first, then name matches");
        assert_eq!(
            caption(vec![name(), description()]),
            "Groups first, then name matches, then description matches"
        );
        assert_eq!(
            caption(vec![name(), description(), provides()]),
            "Groups first, then name matches, then description matches, then packages that provide it"
        );
        assert_eq!(
            caption(vec![description(), provides()]),
            "Groups first, then description matches, then packages that provide it"
        );
    }

    #[test]
    fn the_footer_counts_the_packages_only() {
        let model = answered_with_groups(
            "plasma",
            vec![extra("plasma-desktop", ""), extra("plasma-nm", "")],
            vec![group_with("plasma", 3)],
            &[],
        );
        assert_eq!(view(&model).footer, "2 results for “plasma”");
    }

    #[test]
    fn a_group_row_that_replaces_a_package_row_of_the_same_name_replaces_the_rows() {
        let package = row("group", "plasma", true);
        let group = ResultRowView {
            group: true,
            ..row("group", "plasma", true)
        };
        assert_eq!(row_update(&[package], &[group]), RowUpdate::Replace);
    }

    fn group_details(installed: &[&str], count: usize) -> DetailsView {
        let model = answered_with_groups(
            "plasma",
            vec![extra("plasma-desktop", "")],
            vec![group_with("plasma", count)],
            installed,
        );
        view(&model).details.unwrap()
    }

    #[test]
    fn the_details_of_a_group_say_what_it_is_and_that_the_user_chooses() {
        let details = group_details(&["m0", "m1", "m2", "other"], 48);
        assert!(details.group);
        assert_eq!(details.kind, DetailsKind::Found);
        assert_eq!(details.name, "plasma");
        assert_eq!(
            details.description,
            "A group of 48 packages. You choose which to install."
        );
        assert_eq!(details.group_packages, "48");
        assert_eq!(details.group_installed, "3");
        assert_eq!(
            details.members,
            ["m0", "m1", "m2", "m3", "m4", "m5", "m6", "m7"]
        );
        assert_eq!(details.members_more, "and 40 more");
        assert_eq!(
            details.note,
            "You choose which ones to install on the next step."
        );
        assert_eq!(details.install_label, "Install group…");
        assert_eq!(details.installed_note, "");
        assert_eq!(details.technical[0], "source: pacman -Sg plasma");
        // None of a package's own facts.
        assert_eq!(details.version, "");
        assert_eq!(details.repo, "");
        assert!(details.needs.is_empty());
        assert_eq!(details.message, "");
    }

    #[test]
    fn eight_or_fewer_members_have_no_and_more() {
        assert_eq!(group_details(&[], 8).members_more, "");
        assert_eq!(group_details(&[], 8).members.len(), 8);
        assert_eq!(group_details(&[], 9).members_more, "and 1 more");
        let few = group_details(&[], 2);
        assert_eq!(few.members, ["m0", "m1"]);
        assert_eq!(few.members_more, "");
        assert_eq!(
            few.description,
            "A group of 2 packages. You choose which to install."
        );
    }

    #[test]
    fn a_group_of_one_package_has_the_singular_in_its_details() {
        let details = group_details(&[], 1);
        assert_eq!(
            details.description,
            "A group of 1 package. You choose which to install."
        );
    }

    #[test]
    fn a_group_with_every_member_installed_has_no_button() {
        let all: Vec<String> = (0..4).map(|i| format!("m{i}")).collect();
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        let details = group_details(&all, 4);
        assert_eq!(
            details.installed_note,
            "All 4 packages of this group are installed."
        );
        assert_eq!(details.install_label, "");
        assert_eq!(details.note, "");
        assert_eq!(details.group_installed, "4");
        let one = group_details(&["m0"], 1);
        assert_eq!(
            one.installed_note,
            "The 1 package of this group is installed."
        );
        assert_eq!(one.install_label, "");
    }

    #[test]
    fn selecting_a_package_below_the_group_shows_the_package_details() {
        let mut model = plasma_model();
        model.select_next();
        let details = view(&model).details.unwrap();
        assert!(!details.group);
        assert_eq!(details.name, "plasma-desktop");
    }
}
