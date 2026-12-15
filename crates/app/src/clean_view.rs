//! What the Cleaner screen shows (WBS 8.5, decision 0022): plain data the Slint window copies, and the small ways of
//! writing numbers, sizes and dates that its words share. `clean_model` decides what goes in. No Slint types.

use chrono::{Datelike, Local, TimeZone};

/// What a button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Review,
    ShowCaches,
    TrashReview,
    LogsReview,
    OpenApps,
    ScanAgain,
    /// The red button of a review.
    Confirm,
    Back,
    /// Look again, then show the same review with what is there now.
    ReviewAgain,
    /// Leave a result: the screen is read again.
    BackToCleanUp,
}

/// The three rows that clean in one go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    OldVersions,
    RemovedApps,
    AppCaches,
}

/// One choice of a picker, with the size it frees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub size: String,
}

/// A line of a card's list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub title: String,
    pub detail: String,
    /// The size or count at the right.
    pub meta: String,
    pub chip: String,
    /// `Some` for a row with a checkbox: whether it is ticked.
    pub check: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    pub rows: Vec<Row>,
}

/// A card: a review, a result, a refusal or the list of app caches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardView {
    pub title: String,
    pub body: Vec<String>,
    pub picker_label: String,
    pub picker: Vec<Choice>,
    pub picker_current: usize,
    pub sections: Vec<Section>,
    /// Set apart under the lists.
    pub inset: Vec<String>,
    /// Plain lines under the inset.
    pub after: Vec<String>,
    pub commands: Vec<String>,
    pub technical: Vec<String>,
    pub primary: Option<(Press, String)>,
    /// The primary button deletes: it is red.
    pub danger: bool,
    pub secondary: Option<(Press, String)>,
    /// Said above the buttons.
    pub note: String,
}

/// One of the rows that clean in one go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupView {
    pub id: Group,
    pub checked: bool,
    pub size: String,
    pub title: String,
    /// "Needs your password".
    pub password: bool,
    pub detail: String,
    /// The "Keep" choices, on the old versions row only.
    pub picker: Vec<Choice>,
    pub picker_current: usize,
    /// "Show 24 folders", on the app caches row only.
    pub link: String,
}

/// A row of "Look at these yourself".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookView {
    pub press: Press,
    pub size: String,
    /// What the size is of, under it; empty for most rows.
    pub size_note: String,
    pub title: String,
    pub detail: String,
    pub button: String,
}

/// The screen after a scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    /// The big number: what is ticked.
    pub selected: String,
    /// The teal button, empty when nothing is ticked.
    pub review: String,
    pub groups: Vec<GroupView>,
    /// Why the package rows are left out: a title and a line.
    pub refusal: Option<(String, String)>,
    pub refusal_technical: Vec<String>,
    /// "The next n files are offered after this clean."
    pub waiting: String,
    pub look: Vec<LookView>,
    /// Cache folders that were left out, and why.
    pub skipped: Vec<String>,
    /// Nothing to clean: a title and a line, in place of the groups.
    pub empty: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageState {
    Done,
    Now,
    Later,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub label: String,
    pub state: StageState,
    pub detail: String,
}

/// The card of a clean that runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Running {
    pub title: String,
    pub stages: Vec<Stage>,
    /// 0 to 100, never backwards.
    pub percent: u8,
    /// No count yet: the bar only moves.
    pub indeterminate: bool,
    /// "x of y removed".
    pub summary: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    Scanning,
    Overview(Overview),
    Card(CardView),
    Running(Running),
}

/// "14,478".
pub fn count(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// "1 file", "14,478 files".
pub fn counted(number: u64, one: &str, many: &str) -> String {
    let word = if number == 1 { one } else { many };
    format!("{} {word}", count(number))
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "22 Nov", for a month of 1 to 12.
pub fn day_month(day: u32, month: u32) -> String {
    let name = month
        .checked_sub(1)
        .and_then(|index| MONTHS.get(index as usize));
    name.map_or_else(String::new, |name| format!("{day} {name}"))
}

/// The local day of a time in microseconds since 1970; empty for a time no calendar has.
pub fn day_of(us: u64) -> String {
    i64::try_from(us / 1_000_000)
        .ok()
        .and_then(|seconds| Local.timestamp_opt(seconds, 0).single())
        .map(|time| day_month(time.day(), time.month()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_dates_are_written_for_people() {
        for (number, words) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(count(number), words);
        }
        assert_eq!(counted(1, "file", "files"), "1 file");
        assert_eq!(counted(21_000, "file", "files"), "21,000 files");
        assert_eq!(day_month(22, 11), "22 Nov");
        assert_eq!(day_month(1, 13), "");
        // Noon UTC: the same day in every usual time zone.
        assert_eq!(day_of(1_764_504_000_000_000), "30 Nov");
    }
}
