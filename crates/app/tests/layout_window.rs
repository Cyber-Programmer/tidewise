//! Layout checks on the real window, without a display: Slint's testing backend builds `MainWindow`, the test fills
//! the bridges, sets a window size and asks where the elements ended up (docs/design/tokens.md, "Layout rules").
//!
//! The UI included here is the copy build.rs compiles with debug info; the app itself uses the one without.

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, ElementQuery, TestingBackend, TestingBackendOptions,
};
use slint::ComponentHandle;

include!(concat!(env!("OUT_DIR"), "/main_with_debug.rs"));

/// Sets up the testing backend for this thread, the first time only. Each test runs on its own thread, and without this
/// Slint would pick the desktop's backend, which fails where there is no display (CI).
fn testing_backend() {
    thread_local! {
        static SET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !SET.replace(true) {
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            ..Default::default()
        })))
        .expect("no other platform on this thread");
    }
}

/// A `MainWindow` of this logical size. Safe to call any number of times in a test.
fn window(width: f32, height: f32) -> MainWindow {
    testing_backend();
    let window = MainWindow::new().expect("the window");
    window
        .window()
        .set_size(slint::LogicalSize::new(width, height));
    window
}

/// The only element with this accessible label and role.
fn element(window: &MainWindow, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut found = ElementHandle::find_by_accessible_label(window, label)
        .filter(|element| element.accessible_role() == Some(role));
    let first = found
        .next()
        .unwrap_or_else(|| panic!("no {role:?} labelled {label:?}"));
    assert!(found.next().is_none(), "two {role:?}s labelled {label:?}");
    first
}

// Every other check here depends on these two: text must be measured with the app's own fonts. The testing backend's
// README says it measures with a fixed font size; in 1.18.1 that is only so for the family "FixedTestFont"
// (testing_backend.rs, `is_fixed_test_font`). The ranges are narrow on purpose. Measured on 4 Dec 2026 by changing
// main.slint: IBM Plex 129px; without the Medium font 127px; without any embedded font 132px; fixed test font 242px.
#[test]
fn a_button_is_as_wide_as_its_words_in_ibm_plex_sans() {
    let window = window(1093.0, 541.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    let install = window.global::<InstallBridge>();
    install.set_open(true);
    install.set_has_primary(true);
    install.set_primary_enabled(true);
    install.set_primary_text("Install dbeaver".into());

    let width = element(&window, "Install dbeaver", AccessibleRole::Button)
        .size()
        .width;

    // IBM Plex Sans Medium 14px: the words are about 97px (97.3px from the font file's advance widths, a little less
    // with kerning), rounded up, plus 2 x 16px padding.
    assert!((128.0..=130.0).contains(&width), "got {width}px");
}

#[test]
fn a_number_is_as_wide_as_its_digits_in_ibm_plex_mono() {
    let window = window(1093.0, 541.0);
    let apps = window.global::<AppsBridge>();
    apps.set_subtitle_message("".into());
    apps.set_subtitle_all("1342".into());

    let width = element(&window, "1342", AccessibleRole::Text).size().width;

    // IBM Plex Mono 14px: 4 x 8.4px = 33.6px, rounded up. Without the embedded fonts: 33px.
    assert!((33.5..=34.5).contains(&width), "got {width}px");
}

fn strings(lines: &[&str]) -> slint::ModelRc<slint::SharedString> {
    let lines: Vec<slint::SharedString> = lines.iter().map(|line| (*line).into()).collect();
    slint::ModelRc::new(slint::VecModel::from(lines))
}

/// The only element of this component type.
fn component(window: &MainWindow, type_name: &str) -> ElementHandle {
    let mut found = ElementHandle::find_by_element_type_name(window, type_name);
    let first = found
        .next()
        .unwrap_or_else(|| panic!("no {type_name} in the window"));
    assert!(found.next().is_none(), "two {type_name}s in the window");
    first
}

fn bottom(element: &ElementHandle) -> f32 {
    element.absolute_position().y + element.size().height
}

fn press(window: &MainWindow, label: &str) {
    settle();
    element(window, label, AccessibleRole::Button).invoke_accessible_default_action();
}

const TECHNICAL: [&str; 8] = [
    "pacman -Syu --noconfirm ended with exit code 1",
    "error: failed to commit transaction (conflicting files)",
    "python-requests: /usr/lib/python3.14/site-packages/requests/__init__.py exists in filesystem",
    "python-requests: /usr/lib/python3.14/site-packages/requests/adapters.py exists in filesystem",
    "python-requests: /usr/lib/python3.14/site-packages/requests/api.py exists in filesystem",
    "Errors occurred, no packages were upgraded.",
    "unreadable lines from the helper: 0",
    "the helper's own words: pacman ended with exit code 1 before it changed anything on this computer",
];

/// The update screen after a failed update, as update_view.rs fills it.
fn failed_update(window: &MainWindow) {
    window.global::<NavBridge>().set_current(Screen::Updates);
    let update = window.global::<UpdateBridge>();
    update.set_kind(UpdateCardKind::Alert);
    update.set_title("Tidewise couldn't update your system".into());
    update.set_body(
        "A file that is already on this computer is in the way of the new version, so pacman stopped before it \
         changed anything. Tidewise never overwrites files. The technical details name the file and the package."
            .into(),
    );
    update.set_technical(strings(&TECHNICAL));
    update.set_has_primary(true);
    update.set_primary_text("Check again".into());
    update.set_has_secondary(true);
    update.set_secondary_text("Close".into());
}

// WBS 6.14 item 1: the card's height comes from its layout, so opening the technical details makes the card taller
// and nothing is drawn below it (seen in the 1 Dec VM check).
#[test]
fn the_update_error_card_holds_its_technical_details() {
    for (width, height) in [(1093.0, 541.0), (1300.0, 800.0), (1920.0, 1200.0)] {
        let window = window(width, height);
        failed_update(&window);
        press(&window, "Technical details");

        let card = component(&window, "UpdateCard");
        let mut inside: Vec<ElementHandle> = TECHNICAL
            .iter()
            .map(|line| element(&window, line, AccessibleRole::Text))
            .collect();
        for button in ["Check again", "Close", "Hide technical details"] {
            inside.push(element(&window, button, AccessibleRole::Button));
        }
        for element in inside {
            assert!(
                bottom(&element) <= bottom(&card) + 0.5,
                "at {width}x{height}: {:?} ends at {} but the card ends at {}",
                element.accessible_label(),
                bottom(&element),
                bottom(&card),
            );
        }
    }
}

// Longer than anything the app says today, so that it wraps at every width the card can have.
const LONG_ADVICE: &str = "Run sudo pacman -Syu in a terminal; pacman will ask you about every package it would \
                           replace or remove, one at a time, and nothing happens until you have answered the last of \
                           those questions. Read each one before you answer it. Then come back to Tidewise and check \
                           again.";

// WBS 6.14 item 1: wrapped advice makes its box, and so the card, taller.
#[test]
fn the_update_card_holds_advice_that_wraps() {
    for (width, height) in [(1093.0, 541.0), (1300.0, 800.0)] {
        let window = window(width, height);
        failed_update(&window);
        let update = window.global::<UpdateBridge>();
        update.set_kind(UpdateCardKind::Blocked);
        update.set_advice(LONG_ADVICE.into());

        let card = component(&window, "UpdateCard");
        let advice = element(&window, LONG_ADVICE, AccessibleRole::Text);
        assert!(
            advice.size().height > 30.0,
            "the advice should wrap: {}px high",
            advice.size().height
        );
        for button in ["Check again", "Close"] {
            let button = element(&window, button, AccessibleRole::Button);
            assert!(
                bottom(&button) <= bottom(&card) + 0.5,
                "at {width}x{height}: {:?} ends at {} but the card ends at {}",
                button.accessible_label(),
                bottom(&button),
                bottom(&card),
            );
        }
    }
}

/// Lets `changed` handlers run, as the app's event loop does between frames.
fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

fn height_of(window: &MainWindow, id: &str) -> f32 {
    let mut found = ElementHandle::find_by_element_id(window, id);
    let first = found
        .next()
        .unwrap_or_else(|| panic!("no element {id} in the window"));
    assert!(found.next().is_none(), "two elements {id} in the window");
    first.size().height
}

fn running_job(lines: usize) -> JobPanelData {
    let lines: Vec<String> = (1..=lines)
        .map(|number| format!("({number}/{lines}) upgrading a package"))
        .collect();
    JobPanelData {
        keep_on: true,
        keep_on_title: "Keep the computer on.".into(),
        keep_on_body: "An interrupted update can leave the system unable to start.".into(),
        details_open: true,
        details: lines.join("\n").into(),
        ..Default::default()
    }
}

fn running_update(window: &MainWindow, lines: usize) {
    window.global::<NavBridge>().set_current(Screen::Updates);
    let update = window.global::<UpdateBridge>();
    update.set_kind(UpdateCardKind::Progress);
    update.set_title("Updating your system".into());
    update.set_job(running_job(lines));
    update.set_has_secondary(true);
    update.set_secondary_text("Close".into());
}

fn running_install(window: &MainWindow, lines: usize) {
    window.global::<NavBridge>().set_current(Screen::Search);
    let install = window.global::<InstallBridge>();
    install.set_open(true);
    install.set_kind(InstallCardKind::Progress);
    install.set_heading("Install dbeaver".into());
    install.set_title_before("Installing dbeaver".into());
    install.set_job(running_job(lines));
    install.set_has_secondary(true);
    install.set_secondary_text("Close".into());
}

/// The details box's height, once the window has settled. A window too short for the card scrolls it, and the
/// testing backend does not find what is scrolled out of sight, so only the box is asked for here.
fn short_details_box(window: &MainWindow) -> f32 {
    settle();
    height_of(window, "JobDetails::box")
}

/// The same in a window with room: also that the card's last button ends inside the card, with no empty room under it.
fn details_box(window: &MainWindow, card: &str) -> f32 {
    let height = short_details_box(window);
    let card = component(window, card);
    let button = element(window, "Close", AccessibleRole::Button);
    let room = bottom(&card) - bottom(&button);
    assert!(
        (0.0..=32.0).contains(&room),
        "{room}px between the last button and the end of the card"
    );
    height
}

// WBS 6.14 item 1: pacman's lines sit in a bounded list box (layout rule 3): at least 96px, then the spare height,
// never more than the lines need.
#[test]
fn the_details_box_of_a_running_update_takes_the_spare_height() {
    // This card has about 3px to spare at 1093x541, so "short" is the smallest window.
    let short = window(1093.0, 480.0);
    running_update(&short, 100);
    assert_eq!(short_details_box(&short), 96.0);

    let tall = window(1093.0, 1000.0);
    running_update(&tall, 100);
    let height = details_box(&tall, "UpdateCard");
    assert!(height > 300.0, "got {height}px in a 1000px window");

    let few = window(1093.0, 1000.0);
    running_update(&few, 2);
    assert_eq!(details_box(&few, "UpdateCard"), 96.0);

    // Ten lines need less than the window has to give: the box stops at its text.
    let some = window(1093.0, 1000.0);
    running_update(&some, 10);
    let height = details_box(&some, "UpdateCard");
    assert!((150.0..=220.0).contains(&height), "got {height}px");
}

#[test]
fn the_details_box_of_a_running_install_takes_the_spare_height() {
    let short = window(1093.0, 541.0);
    running_install(&short, 100);
    assert_eq!(short_details_box(&short), 96.0);

    let tall = window(1093.0, 1000.0);
    running_install(&tall, 100);
    let height = details_box(&tall, "InstallCard");
    assert!(height > 300.0, "got {height}px in a 1000px window");

    let few = window(1093.0, 1000.0);
    running_install(&few, 2);
    assert_eq!(details_box(&few, "InstallCard"), 96.0);
}

// A card without a list stays as short as its words, however tall the window: the spare height goes under it.
#[test]
fn a_short_update_card_stays_short_in_a_tall_window() {
    let window = window(1093.0, 1200.0);
    failed_update(&window);

    let height = component(&window, "UpdateCard").size().height;

    assert!((150.0..=320.0).contains(&height), "got {height}px");
}

// ---- WBS 6.14 item 2: long text wraps, it never widens a card (layout rule 4) ----

// Paths and URLs have no spaces to wrap at. A line may still break after "/" or "-", so this one ends in a stretch,
// wider than any card, with no such place.
const LONG_PATH: &str = "/var/cache/pacman/pkg/libreoffice-fresh-25.8.3-1-x86_64.pkg.tar.zst/usr/lib/python3.14/\
                         site_packages.requests_toolbelt.adapters.host_header_ssl_and_source_address_adapter_with_a_\
                         name_that_goes_on_and_on_without_any_place_to_break_the_line_at_all_until_it_ends.py";
const LONG_NAME: &str =
    "libreoffice-fresh-extension-writer2latex-and-calc2latex-nightly-build-with-debug-symbols";
const LONG_COMMAND: &str = "sudo pacman -U /var/cache/pacman/pkg/libreoffice-fresh-extension-writer2latex-\
                            25.8.3-1-x86_64.pkg.tar.zst  /var/cache/pacman/pkg/second-package-1.0-1-any.pkg.tar.zst";

fn right(element: &ElementHandle) -> f32 {
    element.absolute_position().x + element.size().width
}

/// Every text, button and text field in `container` ends inside it, sideways and downwards.
fn holds_its_content(window: &MainWindow, container: &str) {
    check_content(window, container, true);
}

/// The same for a box that scrolls: sideways only (what is below is reached by scrolling).
fn holds_its_width(window: &MainWindow, container: &str) {
    check_content(window, container, false);
}

fn check_content(window: &MainWindow, container: &str, downwards: bool) {
    settle();
    let outer = component(window, container);
    let inner = outer
        .query_descendants()
        .match_predicate(|element| {
            matches!(
                element.accessible_role(),
                Some(AccessibleRole::Text | AccessibleRole::Button | AccessibleRole::TextInput)
            )
        })
        .find_all();
    assert!(!inner.is_empty(), "nothing in {container}");
    for element in inner {
        if element.size().height == 0.0 {
            continue;
        }
        let name = element.accessible_label().unwrap_or_default();
        assert!(
            right(&element) <= right(&outer) + 0.5,
            "{name:?} ends {}px right of {container}",
            right(&element) - right(&outer)
        );
        assert!(
            !downwards || bottom(&element) <= bottom(&outer) + 0.5,
            "{name:?} ends {}px below {container}",
            bottom(&element) - bottom(&outer)
        );
    }
    assert!(
        right(&outer) <= window.window().size().width as f32 + 0.5,
        "{container} ends right of the window, at {}px",
        right(&outer)
    );
}

fn install_card(window: &MainWindow, kind: InstallCardKind) -> InstallBridge<'_> {
    window.global::<NavBridge>().set_current(Screen::Search);
    let install = window.global::<InstallBridge>();
    install.set_open(true);
    install.set_kind(kind);
    install.set_heading("Install dbeaver".into());
    install.set_crumb("dbeaver".into());
    install.set_title_before("Tidewise couldn't install dbeaver".into());
    install.set_has_secondary(true);
    install.set_secondary_text("Close".into());
    install
}

#[test]
fn a_long_package_name_wraps_in_the_install_heading() {
    let window = window(1093.0, 1400.0);
    let heading = format!("Install {LONG_NAME}");
    install_card(&window, InstallCardKind::Alert).set_heading(heading.as_str().into());

    let title = element(&window, &heading, AccessibleRole::Text);
    assert!(
        title.size().height > 50.0,
        "the heading should take two lines, it is {}px high",
        title.size().height
    );
    let last_step = element(&window, "3 Install", AccessibleRole::Text);
    for element in [&title, &last_step] {
        assert!(
            right(element) <= 1093.0 - 40.0 + 0.5,
            "{:?} ends at {}",
            element.accessible_label(),
            right(element)
        );
    }
    assert!(
        right(&title) <= last_step.absolute_position().x,
        "the heading runs under the steps"
    );
}

#[test]
fn long_lines_wrap_inside_the_install_card() {
    let window = window(1093.0, 1400.0);
    let install = install_card(&window, InstallCardKind::Alert);
    install.set_body(format!("pacman could not write {LONG_PATH}").into());
    install.set_code_lines(strings(&[LONG_PATH, LONG_PATH]));
    install.set_report(format!("Please report this: {LONG_PATH}").into());
    install.set_technical(strings(&[LONG_PATH, &TECHNICAL.join(" "), LONG_PATH]));
    press(&window, "Technical details");

    holds_its_content(&window, "InstallCard");
}

#[test]
fn long_lines_wrap_inside_the_update_card() {
    let window = window(1093.0, 1400.0);
    failed_update(&window);
    let update = window.global::<UpdateBridge>();
    update.set_body(format!("pacman could not write {LONG_PATH}").into());
    update.set_advice(format!("Look at {LONG_PATH}").into());
    update.set_technical(strings(&[LONG_PATH, &TECHNICAL.join(" "), LONG_PATH]));
    press(&window, "Technical details");

    holds_its_content(&window, "UpdateCard");
}

#[test]
fn long_notes_and_technical_lines_wrap_on_the_update_review() {
    let window = window(1093.0, 1400.0);
    failed_update(&window);
    let update = window.global::<UpdateBridge>();
    update.set_kind(UpdateCardKind::Review);
    update.set_title("Review: update 1 package".into());
    update.set_rows(slint::ModelRc::new(slint::VecModel::from(vec![
        ReviewRowData {
            name: "dbeaver".into(),
            version: "25.2.0-1 -> 25.2.1-1".into(),
            why: "Update".into(),
            size: "120 MB".into(),
            bold: false,
        },
    ])));
    let note = TECHNICAL.join(" ");
    update.set_notes(strings(&[&note, LONG_PATH]));
    update.set_technical(strings(&[LONG_PATH]));
    holds_its_content(&window, "UpdateCard");

    press(&window, "Technical details");
    holds_its_width(&window, "UpdateList");
}

#[test]
fn long_technical_lines_wrap_on_the_install_review() {
    let window = window(1093.0, 1400.0);
    let install = install_card(&window, InstallCardKind::Review);
    install.set_review_rows(slint::ModelRc::new(slint::VecModel::from(vec![
        ReviewRowData {
            name: "dbeaver".into(),
            version: "25.2.0-1".into(),
            why: "You asked for it".into(),
            size: "120 MB".into(),
            bold: true,
        },
    ])));
    install.set_technical(strings(&[LONG_PATH]));
    press(&window, "Technical details");

    holds_its_width(&window, "ReviewList");
}

#[test]
fn long_technical_lines_wrap_on_the_apps_error_panel_and_details() {
    let window = window(1100.0, 1400.0);
    let apps = window.global::<AppsBridge>();
    apps.set_body(BodyKind::Error);
    apps.set_error_title("Couldn't read the list of installed packages".into());
    apps.set_error_technical(LONG_PATH.into());
    apps.set_error_report(format!("Please report this: {LONG_PATH}").into());
    press(&window, "Technical details");
    holds_its_content(&window, "ErrorPanel");

    let window = self::window(1100.0, 1400.0);
    let apps = window.global::<AppsBridge>();
    apps.set_body(BodyKind::List);
    apps.set_has_details(true);
    apps.set_details(DetailsData {
        name: LONG_NAME.into(),
        description: LONG_PATH.into(),
        technical_source: LONG_PATH.into(),
        ..Default::default()
    });
    press(&window, "Technical details");
    holds_its_width(&window, "DetailsPanel");
}

#[test]
fn long_technical_lines_wrap_on_the_search_cards_and_details() {
    let window = window(1100.0, 1400.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    let search = window.global::<SearchBridge>();
    search.set_body(SearchBodyKind::NoLists);
    search.set_no_lists_technical(strings(&[LONG_PATH]));
    press(&window, "Technical details");
    holds_its_content(&window, "NoListsCard");

    let window = self::window(1100.0, 1400.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    let search = window.global::<SearchBridge>();
    search.set_body(SearchBodyKind::Results);
    search.set_has_details(true);
    search.set_details(SearchDetailsData {
        name: LONG_NAME.into(),
        description: LONG_PATH.into(),
        technical: strings(&[LONG_PATH]),
        ..Default::default()
    });
    press(&window, "Technical details");
    holds_its_width(&window, "SearchDetailsPanel");
}

/// A text field that exists only here, to read the clipboard back: the testing backend keeps it to itself.
// Slint 1.19 warns that this inline component has no `#[edition]`. Raising it changes how Slint reads the language, and
// the app's own UI stays on the old behaviour in this task (decision 0020), so the test's component stays on it too.
// `expect`, not `allow`: when the edition is raised, the warning goes and this line then fails, so it gets deleted.
#[expect(
    deprecated,
    reason = "slint! without #[edition]: the edition is raised for the app and the tests together"
)]
mod paste_target {
    slint::slint! {
        export component PasteTarget inherits Window {
            out property <string> pasted <=> field.text;
            public function paste() {
                field.paste();
            }
            field := TextInput {
                single-line: false;
            }
        }
    }
}

#[test]
fn a_long_command_wraps_and_copy_copies_it_unchanged() {
    let window = window(1093.0, 1400.0);
    failed_update(&window);
    window
        .global::<UpdateBridge>()
        .set_commands(strings(&[LONG_COMMAND]));
    holds_its_content(&window, "UpdateCard");
    holds_its_content(&window, "CommandLine");
    let row = component(&window, "CommandLine").size().height;
    assert!(row > 44.0, "the row should grow, it is {row}px high");

    press(&window, &format!("Copy {LONG_COMMAND}"));
    let target = paste_target::PasteTarget::new().expect("the paste target");
    target.invoke_paste();
    assert_eq!(target.get_pasted().as_str(), LONG_COMMAND);
}

// A review row has a fixed height, so a name too long for it is cut, not wrapped.
#[test]
fn a_long_name_in_a_review_row_stays_inside_the_list() {
    let window = window(1093.0, 1400.0);
    let install = install_card(&window, InstallCardKind::Review);
    let name = LONG_NAME.repeat(2);
    install.set_review_rows(slint::ModelRc::new(slint::VecModel::from(vec![
        ReviewRowData {
            name: name.as_str().into(),
            version: "25.2.0-1".into(),
            why: "You asked for it".into(),
            size: "120 MB".into(),
            bold: true,
        },
    ])));

    holds_its_width(&window, "ReviewList");
}

/// Turns the mouse wheel over `element`; a negative `delta` moves towards the end.
fn wheel(window: &MainWindow, element: &ElementHandle, delta: f32) {
    let at = element.absolute_position();
    let position = slint::LogicalPosition::new(
        at.x + element.size().width / 2.0,
        at.y + element.size().height / 2.0,
    );
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: delta,
        });
    settle();
}

// A scrolling box has to count the height of wrapped lines, or its end can't be reached.
#[test]
fn the_end_of_wrapped_lines_in_the_update_list_can_be_scrolled_to() {
    let window = window(1093.0, 800.0);
    failed_update(&window);
    let update = window.global::<UpdateBridge>();
    update.set_kind(UpdateCardKind::Review);
    update.set_title("Review: update 1 package".into());
    update.set_held_title("Held back by your pacman.conf".into());
    let long = TECHNICAL.join(" ");
    let held: Vec<String> = (1..=12).map(|number| format!("{number}: {long}")).collect();
    let held: Vec<&str> = held.iter().map(String::as_str).collect();
    update.set_held_lines(strings(&held));
    update.set_held_warning("This is the last line.".into());
    settle();

    for _ in 0..50 {
        wheel(&window, &component(&window, "UpdateList"), -400.0);
    }

    let last = element(&window, "This is the last line.", AccessibleRole::Text);
    let list = component(&window, "UpdateList");
    assert!(
        bottom(&last) <= bottom(&list),
        "the last line ends {}px below the list",
        bottom(&last) - bottom(&list)
    );
}

/// `upper` ends where `lower` starts, or before it.
fn stacked(upper: &ElementHandle, lower: &ElementHandle) {
    assert!(
        bottom(upper) <= lower.absolute_position().y + 0.5,
        "{:?} runs {}px into {:?}",
        upper.accessible_label(),
        bottom(upper) - lower.absolute_position().y,
        lower.accessible_label()
    );
}

#[test]
fn a_wrapped_installed_note_pushes_down_what_follows_it() {
    let window = window(1100.0, 1400.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    let search = window.global::<SearchBridge>();
    search.set_body(SearchBodyKind::Results);
    search.set_has_details(true);
    let installed = TECHNICAL.join(" ");
    search.set_details(SearchDetailsData {
        name: "dbeaver".into(),
        installed_note: installed.as_str().into(),
        note: "This is the note under it.".into(),
        ..Default::default()
    });
    settle();

    stacked(
        &element(&window, &installed, AccessibleRole::Text),
        &element(&window, "This is the note under it.", AccessibleRole::Text),
    );
}

#[test]
fn wrapped_words_about_no_results_do_not_overlap() {
    let window = window(1100.0, 900.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    let search = window.global::<SearchBridge>();
    search.set_body(SearchBodyKind::NoResults);
    let title = format!("No results for {}", TECHNICAL.join(" "));
    let body = format!("Check the spelling. {}", TECHNICAL.join(" "));
    search.set_no_results_title(title.as_str().into());
    search.set_no_results_body(body.as_str().into());
    search.set_no_results_button("Clear search".into());
    settle();
    let title = element(&window, &title, AccessibleRole::Text);
    let body = element(&window, &body, AccessibleRole::Text);
    stacked(&title, &body);
    stacked(
        &body,
        &element(&window, "Clear search", AccessibleRole::Button),
    );

    let window = self::window(1100.0, 900.0);
    let apps = window.global::<AppsBridge>();
    apps.set_body(BodyKind::Empty);
    let title = format!("Nothing matches {}", TECHNICAL.join(" "));
    let body = format!("Try a shorter word. {}", TECHNICAL.join(" "));
    apps.set_empty_title(title.as_str().into());
    apps.set_empty_body(body.as_str().into());
    apps.set_empty_button("Show all".into());
    settle();
    let title = element(&window, &title, AccessibleRole::Text);
    let body = element(&window, &body, AccessibleRole::Text);
    stacked(&title, &body);
    stacked(&body, &element(&window, "Show all", AccessibleRole::Button));
}

// ---- WBS 6.14 item 3: the Search header keeps its own height; what is under it takes the spare height ----

const FIELD: &str = "Find an app, e.g. vlc or video editor";

#[test]
fn the_search_header_keeps_its_height_whatever_is_under_it() {
    let bodies = [
        SearchBodyKind::Start,
        SearchBodyKind::NoLists,
        SearchBodyKind::Loading,
        SearchBodyKind::Results,
        SearchBodyKind::NoResults,
        SearchBodyKind::Error,
        SearchBodyKind::BadQuery,
    ];
    let first = window(1100.0, 1000.0);
    for (index, body) in bodies.into_iter().enumerate() {
        let window = if index == 0 {
            first.clone_strong()
        } else {
            window(1100.0, 1000.0)
        };
        window.global::<NavBridge>().set_current(Screen::Search);
        let search = window.global::<SearchBridge>();
        search.set_body(body);
        search.set_subtitle("Package lists from 2 hours ago".into());
        settle();

        let y = element(&window, FIELD, AccessibleRole::TextInput)
            .absolute_position()
            .y;

        // 32px of page, the 28px title and the 14px subtitle on their own lines, 4px and 12px between: about 108px.
        // The field's text sits inside its 48px box.
        assert!((90.0..=125.0).contains(&y), "{body:?}: the box is at {y}px");
    }
}

// ---- WBS 6.14 item 4: short windows ----

/// How many skeleton rows can be found (rows wholly out of sight are not).
fn skeleton_rows(window: &MainWindow) -> usize {
    settle();
    ElementHandle::find_by_element_type_name(window, "SkeletonRow").count()
}

#[test]
fn the_loading_skeletons_show_as_many_rows_as_fit() {
    let tall = window(1100.0, 1400.0);
    tall.global::<AppsBridge>().set_body(BodyKind::Loading);
    assert_eq!(skeleton_rows(&tall), 8, "Apps, tall");

    // 1100x560: about 330px for the rows, so five.
    let middle = window(1100.0, 560.0);
    middle.global::<AppsBridge>().set_body(BodyKind::Loading);
    assert_eq!(skeleton_rows(&middle), 5, "Apps, 560px");

    // Shorter than the smallest layout: still three, and the page scrolls.
    let short = window(1100.0, 380.0);
    short.global::<AppsBridge>().set_body(BodyKind::Loading);
    assert_eq!(skeleton_rows(&short), 3, "Apps, 380px");

    for (height, rows) in [(1400.0, 8), (560.0, 5), (420.0, 3)] {
        let window = window(1100.0, height);
        window.global::<NavBridge>().set_current(Screen::Search);
        window
            .global::<SearchBridge>()
            .set_body(SearchBodyKind::Loading);
        assert_eq!(skeleton_rows(&window), rows, "Search, {height}px");
    }
}

fn loaded_apps(window: &MainWindow) {
    let apps = window.global::<AppsBridge>();
    apps.set_body(BodyKind::List);
    let rows: Vec<PackageRow> = (0..100)
        .map(|number| PackageRow {
            letter: "P".into(),
            name: format!("package-{number}").into(),
            version: "1.0-1".into(),
            description: "A package".into(),
            size: "1 MB".into(),
            ..Default::default()
        })
        .collect();
    apps.set_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    settle();
}

/// Where the word "Sort by" is: it belongs to the page, not to the list.
fn page_y(window: &MainWindow) -> f32 {
    element(window, "Sort by", AccessibleRole::Text)
        .absolute_position()
        .y
}

#[test]
fn the_wheel_over_the_package_list_scrolls_the_list_and_not_the_page() {
    for height in [640.0, 480.0, 420.0] {
        let window = window(1100.0, height);
        loaded_apps(&window);
        let before = page_y(&window);

        wheel(&window, &component(&window, "ListPanel"), -200.0);

        let list = window.global::<AppsBridge>().get_list_content_y();
        assert!(list < 0.0, "at {height}px the list did not scroll");
        assert_eq!(page_y(&window), before, "at {height}px the page moved");
    }
}

/// Turns the wheel with the pointer on the page's own words, beside the list.
fn wheel_on_the_page(window: &MainWindow) {
    let words = element(window, "Sort by", AccessibleRole::Text);
    wheel(window, &words, -60.0);
}

#[test]
fn the_apps_page_scrolls_only_in_a_window_shorter_than_its_smallest_layout() {
    for height in [640.0, 480.0] {
        let window = window(1100.0, height);
        loaded_apps(&window);
        let before = page_y(&window);
        wheel_on_the_page(&window);
        assert_eq!(page_y(&window), before, "at {height}px the page moved");
    }

    let short = window(1100.0, 340.0);
    loaded_apps(&short);
    let before = page_y(&short);
    wheel_on_the_page(&short);
    assert!(page_y(&short) < before, "at 340px the page did not scroll");
    // The list kept its three rows.
    let list = component(&short, "ListPanel").size().height;
    assert!(list >= 3.0 * 64.0, "the list is {list}px high");
}

#[test]
fn the_search_page_scrolls_in_a_window_shorter_than_its_smallest_layout() {
    let window = window(1100.0, 340.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    window
        .global::<SearchBridge>()
        .set_body(SearchBodyKind::Start);
    window
        .global::<SearchBridge>()
        .set_start_title("Search the package lists".into());
    window
        .global::<SearchBridge>()
        .set_start_body(TECHNICAL.join(" ").repeat(3).into());
    settle();
    let field = element(&window, FIELD, AccessibleRole::TextInput);
    let before = field.absolute_position().y;

    wheel(&window, &field, -60.0);

    let after = element(&window, FIELD, AccessibleRole::TextInput)
        .absolute_position()
        .y;
    assert!(after < before, "the page did not scroll");
}

// ---- WBS 6.14 items 5 and 6: every card is as wide as the content may be; stage statuses follow the names ----

const INSTALL_CARDS: [InstallCardKind; 10] = [
    InstallCardKind::Working,
    InstallCardKind::Stale,
    InstallCardKind::Provider,
    InstallCardKind::Members,
    InstallCardKind::Choice,
    InstallCardKind::Differs,
    InstallCardKind::Alert,
    InstallCardKind::Review,
    InstallCardKind::Progress,
    InstallCardKind::Done,
];

#[test]
fn every_install_card_is_as_wide_as_the_content_may_be() {
    let first = window(1500.0, 900.0);
    for (index, kind) in INSTALL_CARDS.into_iter().enumerate() {
        // Wide: 1000px (content-max-width). At 1093px: all of the column, 1093 - 64 (icons-only sidebar) - 80.
        for (width, expected) in [(1500.0, 1000.0), (1093.0, 949.0)] {
            let window = if index == 0 && width == 1500.0 {
                first.clone_strong()
            } else {
                window(width, 900.0)
            };
            install_card(&window, kind).set_title_before("Short".into());
            settle();

            let card = component(&window, "InstallCard").size().width;

            assert_eq!(card, expected, "{kind:?} in a {width}px window");
        }
    }
}

#[test]
fn the_last_step_lines_up_with_the_cards_right_edge() {
    let window = window(1500.0, 900.0);
    install_card(&window, InstallCardKind::Alert);
    settle();

    let card = right(&component(&window, "InstallCard"));
    let step = right(&element(&window, "3 Install", AccessibleRole::Text));

    assert!((card - step).abs() <= 1.0, "card {card}, steps {step}");
}

#[test]
fn the_running_update_card_is_as_wide_as_the_content_may_be() {
    let window = window(1500.0, 900.0);
    running_update(&window, 0);
    settle();

    assert_eq!(component(&window, "UpdateCard").size().width, 1000.0);
}

fn stage(label: &str, state: InstallStageState, detail: &str) -> InstallStageData {
    InstallStageData {
        label: label.into(),
        state,
        detail: detail.into(),
    }
}

#[test]
fn stage_statuses_stand_in_a_column_after_the_stage_names() {
    let window = window(1500.0, 900.0);
    running_install(&window, 0);
    window
        .global::<InstallBridge>()
        .set_stages(slint::ModelRc::new(slint::VecModel::from(vec![
            stage(
                "Downloading packages",
                InstallStageState::Now,
                "7.8 MB of 191.8 MB",
            ),
            stage("Checking keys and integrity", InstallStageState::Done, ""),
            stage("Installing packages", InstallStageState::Later, "3 of 4"),
        ])));
    settle();

    // What a screen reader says stays word for word.
    let names = [
        "Downloading packages, 7.8 MB of 191.8 MB, now",
        "Checking keys and integrity, done",
        "Installing packages, 3 of 4, later",
    ]
    .map(|label| element(&window, label, AccessibleRole::Text));
    let statuses = ["7.8 MB of 191.8 MB", "done", "3 of 4"]
        .map(|label| element(&window, label, AccessibleRole::Text));

    let start = names[0].absolute_position().x;
    let column = statuses[0].absolute_position().x;
    for (name, status) in names.iter().zip(&statuses) {
        assert_eq!(name.absolute_position().x, start);
        assert_eq!(status.absolute_position().x, column);
        assert_eq!(
            status.absolute_position().y,
            name.absolute_position().y,
            "{:?} is not beside its name",
            status.accessible_label()
        );
    }
    // The widest name, "Checking keys and integrity", is 172px in Plex Sans 14; then a 12px gap.
    let gap = column - start;
    assert!((183.0..=186.0).contains(&gap), "the column is {gap}px in");
}

// A short window gives everything its smallest height; a wrapped command's smallest is all of its lines.
#[test]
fn a_wrapped_command_keeps_all_its_lines_in_a_short_window() {
    let commands = [LONG_COMMAND.repeat(2)];
    let commands = [commands[0].as_str()];
    let fill_install = |window: &MainWindow| {
        let install = install_card(window, InstallCardKind::Alert);
        install.set_body("Run this:".into());
        install.set_commands(strings(&commands));
        // Words below the command, so that the window is short of room while the command stays in sight.
        install.set_after_commands(LONG_ADVICE.repeat(6).into());
        settle();
        component(window, "CommandLine").size().height
    };
    let fill_update = |window: &MainWindow| {
        failed_update(window);
        let update = window.global::<UpdateBridge>();
        update.set_body("Run this:".into());
        update.set_commands(strings(&commands));
        update.set_after_commands(LONG_ADVICE.repeat(6).into());
        settle();
        component(window, "CommandLine").size().height
    };

    let tall = window(1093.0, 1400.0);
    let install_natural = fill_install(&tall);
    let update_natural = fill_update(&window(1093.0, 1400.0));

    assert!(
        install_natural > 60.0,
        "three lines or more, got {install_natural}px"
    );
    assert_eq!(
        fill_install(&window(1093.0, 480.0)),
        install_natural,
        "install card"
    );
    assert_eq!(
        fill_update(&window(1093.0, 480.0)),
        update_natural,
        "update card"
    );
}

/// The card's height in a window with room for everything, and the same card after the window is made short. A card
/// without a list must not shrink: whatever it lost would be words cut off or lying over each other.
fn tall_and_short(window: &MainWindow, card: &str) -> (f32, f32) {
    settle();
    let tall = component(window, card).size().height;
    window
        .window()
        .set_size(slint::LogicalSize::new(1093.0, 480.0));
    settle();
    (tall, component(window, card).size().height)
}

#[test]
fn cards_full_of_words_keep_their_height_in_a_short_window() {
    let commands = [LONG_COMMAND];
    let first = window(1093.0, 2400.0);
    for (index, kind) in [InstallCardKind::Alert, InstallCardKind::Done]
        .into_iter()
        .enumerate()
    {
        let window = if index == 0 {
            first.clone_strong()
        } else {
            window(1093.0, 2400.0)
        };
        let install = install_card(&window, kind);
        install.set_title_before(TECHNICAL.join(" ").into());
        install.set_body(LONG_ADVICE.into());
        install.set_commands(strings(&commands));
        install.set_after_commands(LONG_ADVICE.into());
        install.set_code_lines(strings(&TECHNICAL));
        install.set_unchanged(LONG_ADVICE.into());
        install.set_report(LONG_ADVICE.into());
        install.set_technical(strings(&TECHNICAL));
        settle();
        press(&window, "Technical details");

        let (tall, short) = tall_and_short(&window, "InstallCard");

        assert_eq!(short, tall, "{kind:?}");
    }

    let window = window(1093.0, 2400.0);
    failed_update(&window);
    let update = window.global::<UpdateBridge>();
    update.set_title(TECHNICAL.join(" ").into());
    update.set_body(LONG_ADVICE.into());
    update.set_commands(strings(&commands));
    update.set_after_commands(LONG_ADVICE.into());
    update.set_notes(strings(&TECHNICAL));
    settle();
    press(&window, "Technical details");

    let (tall, short) = tall_and_short(&window, "UpdateCard");

    assert_eq!(short, tall, "update");
}

// ---- WBS 6.14, the collapsed sidebar: 64px below 1120px of window width, today's 220px from there ----

const NAV: [&str; 5] = ["Apps", "Search", "Updates", "Clean up", "Storage"];

fn nav_item(window: &MainWindow, label: &str) -> ElementHandle {
    element(window, label, AccessibleRole::Tab)
}

fn sidebar_width(window: &MainWindow) -> f32 {
    settle();
    component(window, "Sidebar").size().width
}

/// The nav labels drawn as a dark chip (a hover tooltip or the focus label).
fn chips(window: &MainWindow) -> usize {
    settle();
    ElementHandle::find_by_element_type_name(window, "NavLabelChip").count()
}

fn key(window: &MainWindow, key: slint::platform::Key) {
    let text: slint::SharedString = key.into();
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    settle();
}

/// Tab until the first nav item holds the focus.
fn focus_first_nav_item(window: &MainWindow) {
    key(window, slint::platform::Key::Tab);
}

#[test]
fn the_sidebar_is_icons_only_on_the_laptop_and_whole_on_a_wider_window() {
    let narrow = window(1093.0, 541.0);
    assert_eq!(sidebar_width(&narrow), 64.0, "1093x541");
    for label in NAV {
        let item = nav_item(&narrow, label);
        let (size, at) = (item.size(), item.absolute_position());
        assert!(
            size.width >= 44.0 && size.height >= 44.0,
            "{label}: {}x{}",
            size.width,
            size.height
        );
        assert!(
            at.x >= 0.0 && at.x + size.width <= 64.0,
            "{label} is outside the sidebar"
        );
        assert!(
            at.y >= 0.0 && at.y + size.height <= 541.0,
            "{label} is outside the window"
        );
    }

    let wide = window(1280.0, 647.0);
    assert_eq!(sidebar_width(&wide), 220.0, "1280x647");
}

#[test]
fn the_sidebar_switches_at_1120px_and_back_in_the_same_window() {
    let window = window(1119.0, 600.0);
    assert_eq!(sidebar_width(&window), 64.0, "1119");

    window
        .window()
        .set_size(slint::LogicalSize::new(1120.0, 600.0));
    assert_eq!(sidebar_width(&window), 220.0, "1120");

    window
        .window()
        .set_size(slint::LogicalSize::new(1119.0, 600.0));
    assert_eq!(sidebar_width(&window), 64.0, "1119 again");
}

#[test]
fn the_switch_keeps_the_screen_and_the_open_card() {
    let window = window(1300.0, 800.0);
    failed_update(&window);
    settle();
    let card = component(&window, "UpdateCard").size().height;

    window
        .window()
        .set_size(slint::LogicalSize::new(1093.0, 800.0));
    settle();

    assert!(
        nav_item(&window, "Updates")
            .accessible_checked()
            .unwrap_or(false)
    );
    assert!(
        !nav_item(&window, "Apps")
            .accessible_checked()
            .unwrap_or(true)
    );
    // Still the same card, on the same screen: it has only got wider.
    assert_eq!(component(&window, "UpdateCard").size().height, card);
}

#[test]
fn the_nav_items_are_named_and_checked_the_same_when_collapsed() {
    for (width, height) in [(1093.0, 541.0), (1280.0, 647.0)] {
        let window = window(width, height);
        window.global::<NavBridge>().set_current(Screen::Search);
        settle();

        for label in NAV {
            let item = nav_item(&window, label);
            assert_eq!(
                item.accessible_checked(),
                Some(label == "Search"),
                "{label} at {width}px"
            );
        }
    }
}

#[test]
fn the_words_of_the_sidebar_hide_when_it_is_collapsed() {
    let narrow = window(1093.0, 541.0);
    settle();
    assert_eq!(
        ElementHandle::find_by_accessible_label(&narrow, "Arch Linux").count(),
        0
    );
    assert!(
        !text_is_drawn(&narrow, "Tidewise") && !text_is_drawn(&narrow, "Arch Linux"),
        "the words are still drawn"
    );

    let wide = window(1280.0, 647.0);
    settle();
    assert!(text_is_drawn(&wide, "Tidewise") && text_is_drawn(&wide, "Arch Linux"));
}

/// Whether a Text with these words is found in the window: hidden elements are not found.
fn text_is_drawn(window: &MainWindow, words: &str) -> bool {
    settle();
    ElementHandle::find_by_accessible_label(window, words)
        .any(|element| element.accessible_role() == Some(AccessibleRole::Text))
}

#[test]
fn hovering_a_nav_item_shows_its_name_only_when_collapsed() {
    for (width, shown) in [(1093.0, 1), (1280.0, 0)] {
        let window = if width == 1093.0 {
            window(width, 541.0)
        } else {
            window(width, 647.0)
        };
        settle();
        let item = nav_item(&window, "Search");
        let at = item.absolute_position();
        window
            .window()
            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(
                    at.x + item.size().width / 2.0,
                    at.y + item.size().height / 2.0,
                ),
            });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        settle();

        assert_eq!(chips(&window), shown, "at {width}px");
    }
}

#[test]
fn keyboard_focus_shows_the_name_beside_the_item_only_when_collapsed() {
    let narrow = window(1093.0, 541.0);
    assert_eq!(chips(&narrow), 0, "nothing has the focus yet");
    focus_first_nav_item(&narrow);

    assert_eq!(chips(&narrow), 1, "collapsed, with the focus on Apps");
    let chip = component(&narrow, "NavLabelChip");
    let item = nav_item(&narrow, "Apps");
    let (at, size) = (chip.absolute_position(), chip.size());
    assert!(at.x >= 64.0, "it starts over the sidebar, at {}", at.x);
    assert!(at.x + size.width <= 1093.0 && at.y >= 0.0 && at.y + size.height <= 541.0);
    assert!(
        (at.y + size.height / 2.0 - (item.absolute_position().y + item.size().height / 2.0)).abs()
            <= 1.0,
        "it is not level with the item"
    );

    let wide = window(1280.0, 647.0);
    focus_first_nav_item(&wide);
    assert_eq!(chips(&wide), 0, "the sidebar already shows the names");
}

#[test]
fn the_focus_label_goes_when_the_focus_leaves_or_the_sidebar_widens() {
    // Tab on, out of the sidebar and into the screen.
    let window = window(1093.0, 541.0);
    focus_first_nav_item(&window);
    assert_eq!(chips(&window), 1);
    for _ in 0..NAV.len() {
        key(&window, slint::platform::Key::Tab);
    }
    assert_eq!(chips(&window), 0, "the focus is in the screen now");

    // Growing the window while an item holds the focus.
    let window = self::window(1093.0, 541.0);
    focus_first_nav_item(&window);
    assert_eq!(chips(&window), 1);
    window
        .window()
        .set_size(slint::LogicalSize::new(1120.0, 541.0));
    settle();
    assert_eq!(chips(&window), 0, "the names are in the sidebar now");
}

#[test]
fn a_mouse_click_on_a_nav_item_shows_no_focus_label() {
    let window = window(1093.0, 541.0);
    settle();
    let item = nav_item(&window, "Search");
    let at = item.absolute_position();
    let position = slint::LogicalPosition::new(at.x + 20.0, at.y + 20.0);
    for event in [
        slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
        slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
    ] {
        window.window().dispatch_event(event);
    }
    // The pointer has gone before the label could show on hover.
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerExited);
    settle();

    assert_eq!(chips(&window), 0);
}

#[test]
fn apps_and_search_fit_the_smallest_window_of_928px() {
    let window = window(928.0, 480.0);
    loaded_apps(&window);
    let apps = window.global::<AppsBridge>();
    apps.set_has_details(true);
    apps.set_details(DetailsData {
        name: "package-1".into(),
        description: "A package".into(),
        ..Default::default()
    });
    settle();
    holds_its_width(&window, "AppsScreen");
    assert!(right(&component(&window, "AppsScreen")) <= 928.0);

    let window = self::window(928.0, 480.0);
    window.global::<NavBridge>().set_current(Screen::Search);
    let search = window.global::<SearchBridge>();
    search.set_body(SearchBodyKind::Results);
    search.set_has_details(true);
    search.set_details(SearchDetailsData {
        name: "dbeaver".into(),
        description: "A database tool".into(),
        ..Default::default()
    });
    settle();
    holds_its_width(&window, "SearchScreen");
    assert!(right(&component(&window, "SearchScreen")) <= 928.0);
}

// ---- WBS 6.14, part two: the install card's percentage, at the far right of the title row ----

#[test]
fn the_install_percentage_stands_at_the_right_end_of_the_title_row() {
    let window = window(1500.0, 900.0);
    running_install(&window, 0);
    let install = window.global::<InstallBridge>();
    install.set_percent(71);
    install.set_percent_text("71 %".into());
    settle();

    let percent = element(&window, "71 %", AccessibleRole::Text);
    let title = element(&window, "Installing dbeaver", AccessibleRole::Text);
    let bar = element(
        &window,
        "Install progress",
        AccessibleRole::ProgressIndicator,
    );

    assert!(
        (right(&percent) - right(&bar)).abs() <= 1.0,
        "the percentage ends at {}, the bar at {}",
        right(&percent),
        right(&bar)
    );
    assert_eq!(
        percent.absolute_position().y.round(),
        title.absolute_position().y.round()
    );
}

#[test]
fn the_install_percentage_still_ends_the_row_with_a_monospaced_name() {
    let window = window(1500.0, 900.0);
    running_install(&window, 0);
    let install = window.global::<InstallBridge>();
    install.set_title_before("Installing".into());
    install.set_title_mono("dbeaver".into());
    install.set_percent(71);
    install.set_percent_text("71 %".into());
    settle();

    let percent = element(&window, "71 %", AccessibleRole::Text);
    let bar = element(
        &window,
        "Install progress",
        AccessibleRole::ProgressIndicator,
    );

    let title = element(&window, "Installing", AccessibleRole::Text);
    let name = element(&window, "dbeaver", AccessibleRole::Text);

    assert!((right(&percent) - right(&bar)).abs() <= 1.0);
    // The name follows the title, one gap (12px) after it, not spread out along the row.
    let gap = name.absolute_position().x - right(&title);
    assert!(
        (0.0..=14.0).contains(&gap),
        "the name is {gap}px after the title"
    );
}

// ---- Hover and keyboard focus look and sit the same: the name chip beside the item, after about 500ms ----

fn pointer_on(window: &MainWindow, item: &ElementHandle) {
    let at = item.absolute_position();
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(
                at.x + item.size().width / 2.0,
                at.y + item.size().height / 2.0,
            ),
        });
    settle();
}

fn wait(window: &MainWindow, milliseconds: u64) {
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(milliseconds));
    let _ = window;
    settle();
}

#[test]
fn hovering_shows_the_name_beside_the_item_after_a_delay_and_leaving_hides_it() {
    let window = window(1093.0, 541.0);
    settle();
    let item = nav_item(&window, "Search");

    pointer_on(&window, &item);
    wait(&window, 300);
    assert_eq!(chips(&window), 0, "after 300ms: not yet");

    wait(&window, 400);
    assert_eq!(chips(&window), 1, "after 700ms");
    let chip = component(&window, "NavLabelChip");
    let (at, size) = (chip.absolute_position(), chip.size());
    // Beside the item: right of the sidebar, level with the item, never over its icon.
    assert!(
        at.x >= 64.0,
        "the chip starts at {}, over the sidebar",
        at.x
    );
    assert!(
        (at.y + size.height / 2.0 - (item.absolute_position().y + item.size().height / 2.0)).abs()
            <= 1.0,
        "the chip is not level with the item"
    );
    assert!(at.x + size.width <= 1093.0);

    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerExited);
    settle();
    assert_eq!(chips(&window), 0, "after the pointer left");

    // And it can come back.
    pointer_on(&window, &item);
    wait(&window, 700);
    assert_eq!(chips(&window), 1, "hovering again");
}

#[test]
fn hovering_shows_no_name_when_the_sidebar_is_expanded() {
    let window = window(1280.0, 647.0);
    settle();
    pointer_on(&window, &nav_item(&window, "Search"));
    wait(&window, 1500);

    assert_eq!(chips(&window), 0);
}

// ---- WBS 6.12: package groups in Search ----

fn group_row(name: &str, accessible: &str) -> ResultRow {
    ResultRow {
        letter: "".into(),
        name: name.into(),
        version: "".into(),
        repo: "group".into(),
        tag: "".into(),
        installed: false,
        description: "Package group · 48 packages".into(),
        selected: true,
        group: true,
        accessible: accessible.into(),
        accessible_description: "".into(),
    }
}

fn package_row(name: &str) -> ResultRow {
    ResultRow {
        letter: "P".into(),
        name: name.into(),
        version: "6.2.1-1".into(),
        repo: "extra".into(),
        tag: "".into(),
        installed: false,
        description: "The desktop".into(),
        selected: false,
        group: false,
        accessible: format!("{name}, extra").into(),
        accessible_description: "".into(),
    }
}

fn search_results(window: &MainWindow, rows: Vec<ResultRow>) {
    window.global::<NavBridge>().set_current(Screen::Search);
    let search = window.global::<SearchBridge>();
    search.set_body(SearchBodyKind::Results);
    search.set_caption("Groups first, then name matches".into());
    search.set_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    settle();
}

#[test]
fn a_group_row_is_one_list_item_with_its_own_words_and_its_chip_inside_it() {
    for (width, height) in [(1093.0, 541.0), (1300.0, 800.0)] {
        let window = window(width, height);
        search_results(
            &window,
            vec![
                group_row("plasma", "plasma, package group, 48 packages"),
                package_row("plasma-desktop"),
            ],
        );
        let row = element(
            &window,
            "plasma, package group, 48 packages",
            AccessibleRole::ListItem,
        );
        let chip = element(&window, "group", AccessibleRole::Text);
        assert!(
            right(&chip) <= right(&row) + 0.5 && bottom(&chip) <= bottom(&row) + 0.5,
            "the chip leaves the row at {width}x{height}"
        );
        // The package row keeps the words it always had.
        element(&window, "plasma-desktop, extra", AccessibleRole::ListItem);
    }
}

#[test]
fn a_long_group_name_is_cut_inside_its_row() {
    let window = window(1093.0, 541.0);
    let name = "kodi-addons-imagedecoder-and-then-a-lot-more-letters-than-a-row-can-hold";
    search_results(
        &window,
        vec![group_row(
            name,
            &format!("{name}, package group, 7 packages"),
        )],
    );
    let row = element(
        &window,
        &format!("{name}, package group, 7 packages"),
        AccessibleRole::ListItem,
    );
    let chip = element(&window, "group", AccessibleRole::Text);
    assert!(
        right(&chip) <= right(&row) + 0.5,
        "the chip is pushed out of the row"
    );
}

fn group_details() -> SearchDetailsData {
    SearchDetailsData {
        kind: SearchDetailsKind::Found,
        name: "plasma".into(),
        description: "A group of 48 packages. You choose which to install.".into(),
        group: true,
        group_packages: "48".into(),
        group_installed: "20".into(),
        members: strings(&["m0", "m1", "m2", "m3", "m4", "m5", "m6", "m7"]),
        members_more: "and 40 more".into(),
        note: "You choose which ones to install on the next step.".into(),
        install_label: "Install group…".into(),
        technical: strings(&["source: pacman -Sg plasma"]),
        ..Default::default()
    }
}

fn group_panel(window: &MainWindow, details: SearchDetailsData) {
    search_results(
        window,
        vec![group_row("plasma", "plasma, package group, 48 packages")],
    );
    let search = window.global::<SearchBridge>();
    search.set_has_details(true);
    search.set_details(details);
    settle();
}

#[test]
fn the_details_of_a_group_show_its_numbers_and_members_and_not_a_packages_facts() {
    // A tall window: the testing backend does not list what a scrolling panel has below its edge.
    for (width, height) in [(1093.0, 1400.0), (1300.0, 1400.0)] {
        let window = window(width, height);
        group_panel(&window, group_details());
        element(&window, "Packages 48 ", AccessibleRole::Text);
        element(&window, "Already installed 20 ", AccessibleRole::Text);
        element(&window, "and 40 more", AccessibleRole::Text);
        for name in ["m0", "m7"] {
            element(&window, name, AccessibleRole::Text);
        }
        for absent in [
            "Version",
            "Repository",
            "Needs",
            "Download",
            "On disk after install",
        ] {
            assert_eq!(
                ElementHandle::find_by_accessible_label(&window, absent).count(),
                0,
                "{absent:?} is shown for a group"
            );
        }
        holds_its_width(&window, "SearchDetailsPanel");
    }
}

#[test]
fn install_group_is_a_button_that_asks_to_install_and_follows_the_members() {
    let window = window(1093.0, 1400.0);
    group_panel(&window, group_details());
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = asked.clone();
    window
        .global::<SearchBridge>()
        .on_install_chosen(move || counter.set(counter.get() + 1));
    stacked(
        &element(&window, "and 40 more", AccessibleRole::Text),
        &element(&window, "Install group…", AccessibleRole::Button),
    );
    press(&window, "Install group…");
    assert_eq!(asked.get(), 1);
}

#[test]
fn a_group_with_every_member_installed_has_its_note_and_no_button() {
    let window = window(1093.0, 1400.0);
    let mut details = group_details();
    details.install_label = "".into();
    details.note = "".into();
    details.installed_note = "All 48 packages of this group are installed.".into();
    group_panel(&window, details);
    element(
        &window,
        "All 48 packages of this group are installed.",
        AccessibleRole::Text,
    );
    assert_eq!(
        ElementHandle::find_by_accessible_label(&window, "Install group…").count(),
        0
    );
}

#[test]
fn at_the_smallest_window_the_install_group_button_is_reached_by_scrolling_the_details() {
    let window = window(1093.0, 541.0);
    group_panel(&window, group_details());
    let panel = component(&window, "SearchDetailsPanel");
    for _ in 0..20 {
        wheel(&window, &panel, -200.0);
    }
    let button = element(&window, "Install group…", AccessibleRole::Button);
    let panel = component(&window, "SearchDetailsPanel");
    assert!(
        bottom(&button) <= bottom(&panel) + 0.5
            && button.absolute_position().y >= panel.absolute_position().y,
        "the button is not inside the panel after scrolling"
    );
}

#[test]
fn the_limit_note_is_an_amber_note_under_the_count_and_inside_the_card() {
    let window = window(1093.0, 800.0);
    let install = install_card(&window, InstallCardKind::Members);
    let count = "193 of 193 selected";
    let note = "Untick at least 93 to continue. You can install the rest afterwards.";
    install.set_selection_text(count.into());
    install.set_show_select_buttons(true);
    install.set_limit_note(note.into());
    settle();

    let count = element(&window, count, AccessibleRole::Text);
    // The amber box and the text inside it share the words: the box is the first, the larger.
    let notes: Vec<_> = ElementHandle::find_by_accessible_label(&window, note).collect();
    assert_eq!(notes.len(), 2, "the box and its text");
    let note = notes
        .iter()
        .max_by(|a, b| a.size().height.total_cmp(&b.size().height))
        .unwrap();
    stacked(&count, note);
    assert!(
        right(note) <= 1093.0 - 40.0 + 0.5,
        "the note ends at {}",
        right(note)
    );

    // No words, no note.
    install.set_limit_note("".into());
    settle();
    assert_eq!(
        ElementHandle::find_by_accessible_label(
            &window,
            "Untick at least 93 to continue. You can install the rest afterwards."
        )
        .count(),
        0
    );
}

// ---- WBS 6.28: the window as it opens fits a small laptop ----

#[test]
fn the_window_opens_small_enough_for_a_1366x768_laptop_at_125_percent() {
    testing_backend();
    // No set_size: the testing backend gives a shown window its preferred size, as a desktop does.
    let window = MainWindow::new().expect("the window");
    window.show().expect("shown");
    settle();
    let size = window.window().size();
    // The largest title bar and frame measured in the VM (6.8, Xfce): 10 wide, 34 high.
    let (width, height) = (size.width as f32 + 10.0, size.height as f32 + 34.0);
    assert!(
        width <= 1093.0 && height <= 568.0,
        "opens {width}x{height} with its frame, the space is 1093x568"
    );
    assert!(size.width >= 928 && size.height >= 480, "below the minimum");
}

// ---- WBS 6.30: screen reader basics (VM 3.4, 3.5) ----

fn all_of(window: &MainWindow, role: AccessibleRole) -> Vec<ElementHandle> {
    ElementQuery::from_root(window)
        .match_accessible_role(role)
        .find_all()
}

/// One named list of `count` items, with rows inside it, and no other list.
fn is_the_only_list(window: &MainWindow, label: &str, count: usize) {
    let list = element(window, label, AccessibleRole::List);
    assert_eq!(list.accessible_item_count(), Some(count));
    let rows = list
        .query_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    assert!(!rows.is_empty(), "the rows are not inside the list");
    assert_eq!(
        all_of(window, AccessibleRole::List).len(),
        1,
        "a second list, with no name"
    );
}

#[test]
fn the_apps_list_is_one_named_list_that_holds_its_rows() {
    let window = window(1300.0, 800.0);
    loaded_apps(&window);
    window
        .global::<AppsBridge>()
        .set_list_label("Packages installed by you".into());
    settle();
    is_the_only_list(&window, "Packages installed by you", 100);
}

#[test]
fn the_search_results_are_one_named_list_and_the_selected_row_says_its_details() {
    let window = window(1300.0, 800.0);
    let heard = "A curses screen. Download 33 kB. On disk after install 97 kB.";
    let mut selected = package_row("cmatrix");
    selected.selected = true;
    selected.accessible_description = heard.into();
    search_results(&window, vec![selected, package_row("libcmatrix")]);
    settle();
    is_the_only_list(&window, "Search results", 2);
    let row = element(&window, "cmatrix, extra", AccessibleRole::ListItem);
    assert_eq!(row.accessible_description().as_deref(), Some(heard));
}

#[test]
fn the_breadcrumb_says_what_it_does() {
    let window = window(1300.0, 800.0);
    install_card(&window, InstallCardKind::Working);
    settle();
    element(&window, "Back to Search", AccessibleRole::Button);
    let plain = ElementHandle::find_by_accessible_label(&window, "Search")
        .filter(|found| found.accessible_role() == Some(AccessibleRole::Button))
        .count();
    assert_eq!(plain, 0, "a button called just Search");
}

/// Tab through the five sidebar items, once more, then Space: that must press something on the screen. Before this,
/// the stop after the sidebar was a scope that draws nothing and does nothing.
fn press_the_sixth_stop(window: &MainWindow) {
    for _ in 0..6 {
        key(window, slint::platform::Key::Tab);
    }
    key(window, slint::platform::Key::Space);
}

#[test]
fn tab_goes_from_the_sidebar_straight_to_the_breadcrumb() {
    let window = window(1300.0, 800.0);
    let install = install_card(&window, InstallCardKind::Working);
    let left = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = left.clone();
    install.on_cancel(move || count.set(count.get() + 1));
    settle();
    press_the_sixth_stop(&window);
    assert_eq!(left.get(), 1, "the sixth Tab stop is not the breadcrumb");

    // Escape from a control still reaches the screen's own scope, which Tab no longer stops on.
    let escaped = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = escaped.clone();
    install.on_secondary(move || count.set(count.get() + 1));
    key(&window, slint::platform::Key::Escape);
    assert_eq!(escaped.get(), 1);
}

#[test]
fn tab_goes_from_the_sidebar_straight_to_the_update_cards_button() {
    let window = window(1300.0, 800.0);
    failed_update(&window);
    let update = window.global::<UpdateBridge>();
    // No button takes the focus by itself, so Tab starts at the sidebar.
    update.set_focus(InstallFocus::List);
    let pressed = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = pressed.clone();
    update.on_primary(move || count.set(count.get() + 1));
    settle();
    press_the_sixth_stop(&window);
    assert_eq!(
        pressed.get(),
        1,
        "the sixth Tab stop is not the card's button"
    );
}

// WBS 6.31: each time Apps or Search is shown, the app gets to ask whether what is installed changed.
#[test]
fn apps_and_search_say_each_time_they_are_shown() {
    let window = window(1300.0, 800.0);
    let apps = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = apps.clone();
    window
        .global::<AppsBridge>()
        .on_opened(move || count.set(count.get() + 1));
    let search = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = search.clone();
    window
        .global::<SearchBridge>()
        .on_opened(move || count.set(count.get() + 1));

    // Looking an element up is what makes the testing backend build the screen that is now current.
    let show = |screen: Screen| {
        window.global::<NavBridge>().set_current(screen);
        settle();
        let _ = ElementHandle::find_by_accessible_label(&window, "nothing").count();
        settle();
    };
    show(Screen::Search);
    assert_eq!(search.get(), 1, "Search shown once");
    show(Screen::Apps);
    assert_eq!(apps.get(), 1, "Apps shown");
    show(Screen::Search);
    assert_eq!(search.get(), 2, "Search shown again");
}

// WBS 6.32: X11 title bars (xfwm4) show the image the window itself carries, not the desktop file's icon.
#[test]
fn the_window_has_the_app_icon() {
    let window = window(1300.0, 800.0);
    let size = window.get_app_icon().size();
    assert_eq!((size.width, size.height), (256, 256));
}

// --- Removing (WBS 7.2 to 7.4, 7.7): every card at the window's smallest and opening size. ---

const SIZES: [(f32, f32); 2] = [(928.0, 480.0), (1040.0, 520.0)];

fn model<T: Clone + 'static>(items: Vec<T>) -> slint::ModelRc<T> {
    slint::ModelRc::new(slint::VecModel::from(items))
}

/// A review of twelve packages with long names, chips and notes: far more than fits.
fn removal_review(window: &MainWindow) {
    let remove = window.global::<RemoveBridge>();
    remove.set_open(true);
    remove.set_kind(RemoveKind::Card);
    let rows = (0..12)
        .map(|number| RemoveRowData {
            name: format!("{LONG_NAME}-{number}").into(),
            version: "25.8.3-1".into(),
            size: "about 1.67 GB".into(),
            chip: format!("used by {LONG_NAME} and 3 more").into(),
        })
        .collect();
    remove.set_sections(model(vec![RemoveSectionData {
        heading: "You chose".into(),
        rows: model(rows),
    }]));
    remove.set_card(RemoveCardData {
        title: format!("Uninstall {LONG_NAME}?").into(),
        body: strings(&["12 packages will be removed. This frees about 1.67 GB."]),
        notes: strings(&[&format!(
            "{LONG_NAME} uses {LONG_NAME} for some features. They stop working until you install it again."
        )]),
        after: "Settings files you changed are kept, with .pacsave added to their names.".into(),
        technical: strings(&[LONG_PATH]),
        primary: "Uninstall 12 packages".into(),
        danger: true,
        secondary: "Back".into(),
        footnote: "Next: one password prompt for all 12.".into(),
        note: "The list changed since you looked. Nothing was changed. Check the new list.".into(),
        ..Default::default()
    });
}

/// A refusal with a long list, a command and technical details.
fn removal_refusal(window: &MainWindow) {
    let remove = window.global::<RemoveBridge>();
    remove.set_open(true);
    remove.set_kind(RemoveKind::Card);
    remove.set_sections(model(Vec::new()));
    remove.set_card(RemoveCardData {
        title: format!(
            "Uninstalling {LONG_NAME} would also remove your kernel's firmware or microcode"
        )
        .into(),
        body: strings(&[LONG_PATH]),
        list_heading: "Needed by".into(),
        list: strings(&[LONG_NAME, "b", "c", "d", "e"]),
        show_all: "Show all 5".into(),
        command_intro: "To keep it, mark it as installed by you in a terminal, then try again:"
            .into(),
        commands: strings(&[LONG_COMMAND]),
        technical: strings(&[LONG_PATH]),
        secondary: "Back".into(),
        ..Default::default()
    });
}

/// Turns the wheel over the card's words until their end is in view.
fn scroll_to_the_end(window: &MainWindow) {
    settle();
    let card = component(window, "RemoveCard");
    wheel(window, &card, -100_000.0);
}

/// Every button of the card's footer is on screen.
fn on_screen(window: &MainWindow, label: &str) {
    let button = element(window, label, AccessibleRole::Button);
    assert!(
        bottom(&button) <= window.window().size().height as f32 + 0.5,
        "{label:?} ends at {}px",
        bottom(&button)
    );
}

#[test]
fn a_long_review_scrolls_and_keeps_its_buttons_on_screen() {
    for (width, height) in SIZES {
        let window = window(width, height);
        removal_review(&window);
        on_screen(&window, "Uninstall 12 packages");
        scroll_to_the_end(&window);
        press(&window, "Show technical details");
        scroll_to_the_end(&window);
        holds_its_width(&window, "RemoveCard");
        on_screen(&window, "Uninstall 12 packages");
        on_screen(&window, "Back");
    }
}

#[test]
fn every_removal_card_is_as_wide_as_the_others_and_holds_its_words() {
    for (width, height) in SIZES {
        let window = window(width, height);
        removal_review(&window);
        settle();
        let wide = component(&window, "RemoveCard").size().width;

        removal_refusal(&window);
        scroll_to_the_end(&window);
        press(&window, "Show technical details");
        holds_its_width(&window, "RemoveCard");
        wheel(&window, &component(&window, "RemoveCard"), 100_000.0);
        holds_its_width(&window, "RemoveCard");
        on_screen(&window, "Back");
        assert_eq!(component(&window, "RemoveCard").size().width, wide);

        let remove = window.global::<RemoveBridge>();
        remove.set_kind(RemoveKind::Checking);
        remove.set_checking("Checking what would be removed".into());
        settle();
        assert_eq!(component(&window, "RemoveCard").size().width, wide);

        remove.set_kind(RemoveKind::Running);
        remove.set_running_title("Removing packages".into());
        remove.set_running_body(LONG_PATH.into());
        remove.set_running_hint("You can close this window; the removal carries on.".into());
        remove.set_percent_text("3 of 6".into());
        remove.set_job(running_job(30));
        holds_its_width(&window, "RemoveCard");
        assert_eq!(component(&window, "RemoveCard").size().width, wide);
    }
}

#[test]
fn a_short_removal_card_stays_short() {
    let window = window(1040.0, 900.0);
    let remove = window.global::<RemoveBridge>();
    remove.set_open(true);
    remove.set_kind(RemoveKind::Card);
    remove.set_card(RemoveCardData {
        title: "vlc is uninstalled".into(),
        body: strings(&["2 packages were removed."]),
        primary: "Back to Apps".into(),
        ..Default::default()
    });
    settle();
    let card = component(&window, "RemoveCard");
    assert!(card.size().height < 300.0, "{}px", card.size().height);
    holds_its_content(&window, "RemoveCard");
}

#[test]
fn the_not_needed_rows_hold_their_words_and_the_button_stays_on_screen() {
    for (width, height) in SIZES {
        let window = window(width, height);
        let apps = window.global::<AppsBridge>();
        apps.set_body(BodyKind::Orphans);
        let row = |name: &str, kept: &str, command: &str| OrphanRow {
            name: name.into(),
            version: "25.8.3-1".into(),
            description: LONG_PATH.into(),
            size: "1.67 GB".into(),
            ticked: kept.is_empty(),
            kept: kept.into(),
            command: command.into(),
        };
        apps.set_orphans(model(vec![
            row(LONG_NAME, "", ""),
            row("b", "Sound. Tidewise keeps it.", ""),
            row(
                "c",
                "Also the name of a group, so Tidewise won't remove it.",
                LONG_COMMAND,
            ),
        ]));
        apps.set_orphan_footer("1 of 3 selected · about 1.67 GB".into());
        apps.set_orphan_button("Review 1 package…".into());
        apps.set_orphan_can_review(true);
        holds_its_width(&window, "OrphansPanel");
        on_screen(&window, "Review 1 package…");
    }
}

#[test]
fn the_details_panel_holds_the_uninstall_button_and_the_shield_words() {
    let window = window(928.0, 900.0);
    let apps = window.global::<AppsBridge>();
    apps.set_body(BodyKind::List);
    apps.set_has_details(true);
    let details = |uninstall: bool, kept: &str| DetailsData {
        name: "vlc".into(),
        description: "A media player".into(),
        uninstall,
        kept: kept.into(),
        ..Default::default()
    };
    apps.set_details(details(true, ""));
    holds_its_content(&window, "DetailsPanel");
    element(&window, "Uninstall…", AccessibleRole::Button);
    apps.set_details(details(
        false,
        "Kept by HoldPkg in your pacman settings. Tidewise keeps it.",
    ));
    holds_its_content(&window, "DetailsPanel");
}

// ---- WBS 7.9 prep: the done cards after a skipped after-check, in the smallest window ----

const SKIPPED_NOTE: &str = "Tidewise couldn't check afterwards what pacman changed, because it couldn't read the \
                            installed list. Apps shows what is installed now.";
const SKIPPED_BODY: &str = "The update you started at 21:03 ran while Tidewise was closed.\npacman reported success.\n\
                            The helper could not write its entry in the system journal. The package manager's own log \
                            still records every change.\nThe list included a new kernel or core system part. Restart \
                            when convenient.";

#[test]
fn the_update_done_card_with_a_skipped_after_check_fits_the_smallest_window() {
    let window = window(928.0, 480.0);
    window.global::<NavBridge>().set_current(Screen::Updates);
    let update = window.global::<UpdateBridge>();
    update.set_kind(UpdateCardKind::Done);
    update.set_title("pacman finished".into());
    update.set_body(SKIPPED_BODY.into());
    update.set_check_note(SKIPPED_NOTE.into());
    update.set_has_primary(true);
    update.set_primary_text("OK".into());

    holds_its_content(&window, "UpdateCard");
    assert!(bottom(&component(&window, "UpdateCard")) <= 480.0);
}

#[test]
fn the_install_done_card_with_a_skipped_after_check_fits_the_smallest_window() {
    let window = window(928.0, 480.0);
    let install = install_card(&window, InstallCardKind::Done);
    install.set_title_before("pacman finished".into());
    install.set_body(SKIPPED_BODY.into());
    install.set_check_note(SKIPPED_NOTE.into());
    install.set_has_primary(true);
    install.set_primary_text("Show in Apps".into());

    holds_its_content(&window, "InstallCard");
    assert!(bottom(&component(&window, "InstallCard")) <= 480.0);
}

// WBS 7.11 (7.9 finding 1): the hidden names take no space, so "Show all N" follows the third name.
#[test]
fn show_all_follows_the_third_name_of_a_long_needed_by_list() {
    let names: Vec<String> = (1..=20)
        .map(|number| format!("needs-it-{number}"))
        .collect();
    for (width, height) in [(928.0, 480.0), (1040.0, 520.0)] {
        let window = window(width, height);
        removal_refusal(&window);
        let remove = window.global::<RemoveBridge>();
        let mut card = remove.get_card();
        card.list = model(names.iter().map(slint::SharedString::from).collect());
        card.show_all = "Show all 20".into();
        remove.set_card(card);
        settle();

        let third = element(&window, "needs-it-3", AccessibleRole::Text);
        let button = element(&window, "Show all 20", AccessibleRole::Button);
        let gap = button.absolute_position().y - bottom(&third);
        assert!((0.0..=4.5).contains(&gap), "{width}px: a gap of {gap}px");
        assert!(
            ElementHandle::find_by_accessible_label(&window, "needs-it-4")
                .next()
                .is_none()
        );

        press(&window, "Show all 20");
        settle();
        // Only what is scrolled into view can be found.
        element(&window, "needs-it-4", AccessibleRole::Text);
        scroll_to_the_end(&window);
        element(&window, "needs-it-20", AccessibleRole::Text);
    }
}

/// The only element with this id.
fn by_id(window: &MainWindow, id: &str) -> ElementHandle {
    let mut found = ElementHandle::find_by_element_id(window, id);
    let first = found
        .next()
        .unwrap_or_else(|| panic!("no element {id} in the window"));
    assert!(found.next().is_none(), "two elements {id} in the window");
    first
}

// WBS 7.11 (7.9 finding 2): the focus ring of a "Not needed" row goes round the whole row, clear of its size.
#[test]
fn the_focus_ring_of_a_not_needed_row_goes_round_the_whole_row() {
    for (width, height) in [(928.0, 480.0), (1040.0, 520.0)] {
        let window = window(width, height);
        let apps = window.global::<AppsBridge>();
        apps.set_body(BodyKind::Orphans);
        apps.set_orphans(model(vec![OrphanRow {
            name: "rust".into(),
            version: "1.100.1-1".into(),
            description: "Systems programming language".into(),
            size: "459.3 MB".into(),
            ticked: true,
            kept: "".into(),
            command: "".into(),
        }]));
        settle();

        let ring = by_id(&window, "TickArea::ring");
        let item = component(&window, "OrphanItem");
        let size = element(&window, "459.3 MB", AccessibleRole::Text);
        let name = element(&window, "rust", AccessibleRole::Text);
        let check = by_id(&window, "OrphanItem::box");

        let spare = right(&ring) - right(&size);
        assert!(spare >= 4.0, "{width}px: {spare}px right of the size");
        assert!(check.absolute_position().x - ring.absolute_position().x >= 4.0);
        assert!(name.absolute_position().y - ring.absolute_position().y >= 4.0);
        let inset = item.size().width - ring.size().width;
        assert!(
            (3.5..=4.5).contains(&inset),
            "{width}px: {inset}px narrower"
        );
        let inset = item.size().height - ring.size().height;
        assert!((3.5..=4.5).contains(&inset), "{width}px: {inset}px lower");
    }
}

// ---- WBS 7.11 (7.9 finding 3): the keyboard on a removal review ----

/// A review with the focus on Back, as a new card has it.
fn review_with_back_focused(window: &MainWindow) {
    removal_review(window);
    window.global::<RemoveBridge>().set_serial(1);
    settle();
}

/// How often Back was asked for, from the button or Escape.
fn backs(window: &MainWindow) -> std::rc::Rc<std::cell::Cell<i32>> {
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = asked.clone();
    window
        .global::<RemoveBridge>()
        .on_back(move || count.set(count.get() + 1));
    asked
}

#[test]
fn a_review_has_no_tab_stop_that_shows_nothing() {
    let window = window(1040.0, 520.0);
    review_with_back_focused(&window);
    // From Back: Apps, Search, Updates, Clean up, Storage, and then the card's first button.
    for _ in 0..6 {
        key(&window, slint::platform::Key::Tab);
    }
    key(&window, slint::platform::Key::Space);
    // Only what is scrolled into view can be found.
    scroll_to_the_end(&window);
    element(&window, "Hide technical details", AccessibleRole::Button);
    // So two more: Uninstall, then Back.
    let asked = backs(&window);
    key(&window, slint::platform::Key::Tab);
    key(&window, slint::platform::Key::Tab);
    key(&window, slint::platform::Key::Space);
    assert_eq!(asked.get(), 1, "Back is not the second stop after it");
}

#[test]
fn escape_is_back_from_a_sidebar_button_too() {
    let window = window(1040.0, 520.0);
    review_with_back_focused(&window);
    let asked = backs(&window);
    key(&window, slint::platform::Key::Escape);
    assert_eq!(asked.get(), 1, "Escape on the card");
    key(&window, slint::platform::Key::Tab); // on to the sidebar's Apps
    key(&window, slint::platform::Key::Escape);
    assert_eq!(asked.get(), 2, "Escape on the sidebar");
}

#[test]
fn the_arrows_scroll_a_review_while_back_has_the_focus() {
    let window = window(928.0, 480.0);
    review_with_back_focused(&window);
    let top = || {
        element(
            &window,
            &format!("Uninstall {LONG_NAME}?"),
            AccessibleRole::Text,
        )
        .absolute_position()
        .y
    };
    let before = top();
    key(&window, slint::platform::Key::DownArrow);
    assert!(top() < before, "{} then {}", before, top());
}

#[test]
fn escape_asks_for_no_removal_back_on_other_screens() {
    let window = window(1040.0, 520.0);
    let asked = backs(&window);

    // A removal is open on Apps, and the person is on Search.
    removal_review(&window);
    window.global::<NavBridge>().set_current(Screen::Search);
    settle();
    focus_first_nav_item(&window);
    key(&window, slint::platform::Key::Escape);

    // Apps with a details panel open, and no removal.
    window.global::<NavBridge>().set_current(Screen::Apps);
    window.global::<RemoveBridge>().set_open(false);
    let apps = window.global::<AppsBridge>();
    apps.set_body(BodyKind::List);
    apps.set_has_details(true);
    apps.set_details(DetailsData {
        name: "vlc".into(),
        uninstall: true,
        ..Default::default()
    });
    settle();
    focus_first_nav_item(&window);
    key(&window, slint::platform::Key::Escape);

    assert_eq!(asked.get(), 0);
}

// ---- WBS 8.5, the Cleaner ----

/// A review longer than a small window, with its two buttons.
fn long_clean_review(window: &MainWindow) -> CleanBridge<'_> {
    window.global::<NavBridge>().set_current(Screen::Clean);
    let clean = window.global::<CleanBridge>();
    let lines: Vec<slint::SharedString> = (1..=40)
        .map(|number| format!("Line {number}").into())
        .collect();
    clean.set_card(CleanCardData {
        title: "Remove 1.60 GB for good?".into(),
        body: std::rc::Rc::new(slint::VecModel::from(lines)).into(),
        primary: CleanPress::Confirm,
        primary_text: "Remove 1.60 GB".into(),
        danger: true,
        secondary: CleanPress::Back,
        secondary_text: "Back".into(),
        ..CleanCardData::default()
    });
    clean.set_kind(CleanKind::Card);
    clean.set_serial(1);
    clean
}

#[test]
fn a_long_clean_review_keeps_its_buttons_in_the_smallest_window() {
    let window = window(928.0, 480.0);
    long_clean_review(&window);
    settle();
    for label in ["Remove 1.60 GB", "Back"] {
        let button = element(&window, label, AccessibleRole::Button);
        assert!(
            button.absolute_position().y + button.size().height <= 480.0,
            "{label} is outside the window"
        );
    }
}

#[test]
fn escape_is_back_on_a_clean_review_and_nothing_removes_by_itself() {
    let window = window(1040.0, 520.0);
    let clean = long_clean_review(&window);
    let pressed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = pressed.clone();
    clean.on_press(move |press| seen.borrow_mut().push(press));
    settle();
    // Back holds the focus, so Enter does not remove.
    key(&window, slint::platform::Key::Return);
    key(&window, slint::platform::Key::Escape);
    assert_eq!(*pressed.borrow(), [CleanPress::Back, CleanPress::Back]);
}

use slint::Model as _;

// ---- WBS 9.2a, the Storage screen ----

use tidewise_app::storage_view::{GAP, bar_widths};

const STORAGE_SIZES: [(f32, f32); 6] = [
    (928.0, 480.0),
    (1040.0, 520.0),
    (1119.0, 600.0),
    (1120.0, 600.0),
    (1440.0, 900.0),
    (1920.0, 1080.0),
];

const LONG_DRIVE_NAME: &str =
    "Samsung Portable SSD T7 Shield, the backup of the photo archive 2019";
const NO_SPACES: &str = "SAMSUNGPORTABLESSDT7SHIELDBACKUPOFTHEPHOTOARCHIVE20192020202120222023";

/// What the bar was asked for: its width, and the pixels the tested function gave back.
type BarAsked = std::rc::Rc<std::cell::RefCell<Vec<(f32, Vec<u32>)>>>;

fn drive(name: &str, selected: bool) -> StorageDriveData {
    StorageDriveData {
        name: name.into(),
        detail: "999 GB available".into(),
        selected,
        usb: false,
        label: format!(
            "{name}, 999 GB available of 1,000 GB, {}",
            if selected { "selected" } else { "not selected" }
        )
        .into(),
    }
}

fn part(colour: StorageColour, gb: f32) -> StoragePartData {
    StoragePartData {
        colour,
        bytes: gb * 1.0e9,
    }
}

fn legend(colour: StorageColour, name: &str, size: &str) -> StorageLegendData {
    StorageLegendData {
        colour,
        name: name.into(),
        size: size.into(),
    }
}

fn row(
    colour: StorageColour,
    size: &str,
    title: &str,
    detail: &str,
    button: Option<(StoragePress, &str)>,
) -> StorageRowData {
    StorageRowData {
        colour,
        size: size.into(),
        title: title.into(),
        detail: detail.into(),
        button: button.map_or(StoragePress::None, |(press, _)| press),
        button_text: button.map_or("", |(_, text)| text).into(),
    }
}

/// The Storage screen as storage_model fills it after a scan, with the bar's pixels from the tested function.
fn storage_done(window: &MainWindow, names: &[&str]) -> BarAsked {
    window.global::<NavBridge>().set_current(Screen::Storage);
    let bridge = window.global::<StorageBridge>();
    let asked: BarAsked = Default::default();
    let record = asked.clone();
    bridge.on_bar_widths(move |parts, width| {
        let bytes: Vec<u64> = (0..parts.row_count())
            .filter_map(|index| parts.row_data(index))
            .map(|part| part.bytes as u64)
            .collect();
        let widths = bar_widths(&bytes, width as u32);
        record.borrow_mut().push((width, widths.clone()));
        model(widths.into_iter().map(|width| width as f32).collect())
    });
    let drives = names
        .iter()
        .enumerate()
        .map(|(index, name)| drive(name, index == 0))
        .collect();
    bridge.set_drives(model(drives));
    bridge.set_has_panel(true);
    bridge.set_available("999 GB".into());
    bridge.set_of_total("available of 1,000 GB".into());
    bridge.set_button(StoragePress::ScanAgain);
    bridge.set_button_text("Scan again".into());
    bridge.set_button_enabled(true);
    bridge.set_parts(model(vec![
        part(StorageColour::Indigo, 182.0),
        part(StorageColour::Teal, 74.0),
        part(StorageColour::Plum, 0.000_000_003),
        part(StorageColour::NotCounted, 42.0),
        part(StorageColour::Kept, 24.0),
        part(StorageColour::Available, 999.0),
    ]));
    bridge.set_legend(model(vec![
        legend(StorageColour::Indigo, "Your files", "at least 999 GB"),
        legend(StorageColour::Teal, "Apps and system", "74 GB"),
        legend(
            StorageColour::Plum,
            "Caches, logs and Trash",
            "less than 1 MB",
        ),
        legend(StorageColour::NotCounted, "Not counted", ""),
        legend(StorageColour::Kept, "Kept for the system", "24 GB"),
        legend(StorageColour::Available, "Available", "999 GB"),
    ]));
    bridge.set_bar_words("1,000 GB in all: Your files 182 GB, Available 999 GB.".into());
    bridge.set_rows(model(vec![
        row(
            StorageColour::Indigo,
            "at least 999 GB",
            "Your files",
            "Everything in your home folder, with the files your apps keep there.",
            None,
        ),
        row(
            StorageColour::Plum,
            "21 GB",
            "Caches, logs and Trash",
            "Leftovers that can usually go. Clean up shows what is safe to remove.",
            Some((StoragePress::OpenCleanUp, "Open Clean up")),
        ),
        row(
            StorageColour::NotCounted,
            "",
            "Not counted",
            "Tidewise didn't look at everything, so it can't tell how much this is.",
            Some((StoragePress::Why, "Why?")),
        ),
    ]));
    bridge.set_technical_link("Show technical details".into());
    settle();
    asked
}

fn six_drives() -> [&'static str; 6] {
    [
        LONG_DRIVE_NAME,
        NO_SPACES,
        "System disk",
        "Backup drive",
        "USB stick",
        "Another drive",
    ]
}

fn drive_buttons(window: &MainWindow) -> Vec<ElementHandle> {
    settle();
    all_of(window, AccessibleRole::Button)
        .into_iter()
        .filter(|button| {
            button
                .accessible_label()
                .is_some_and(|label| label.ends_with("selected"))
        })
        .collect()
}

fn overlap(a: &ElementHandle, b: &ElementHandle) -> bool {
    let (pa, pb) = (a.absolute_position(), b.absolute_position());
    pa.x + 0.5 < right(b)
        && pb.x + 0.5 < right(a)
        && pa.y + 0.5 < bottom(b)
        && pb.y + 0.5 < bottom(a)
}

#[test]
fn storage_holds_its_words_at_every_size_with_long_names_and_six_drives() {
    for (width, height) in STORAGE_SIZES {
        let window = window(width, height);
        storage_done(&window, &six_drives());
        holds_its_width(&window, "StorageContent");
        let buttons = drive_buttons(&window);
        assert_eq!(buttons.len(), 6, "at {width}x{height}");
        let content = component(&window, "StorageContent");
        for button in &buttons {
            assert!(
                right(button) <= right(&content) + 0.5,
                "at {width}x{height}"
            );
        }
        for (a, first) in buttons.iter().enumerate() {
            for second in &buttons[a + 1..] {
                assert!(
                    !overlap(first, second),
                    "two drives overlap at {width}x{height}"
                );
            }
        }
    }
}

#[test]
fn drive_buttons_wrap_onto_more_lines_and_a_long_name_makes_its_button_taller() {
    let window = window(928.0, 480.0);
    storage_done(&window, &six_drives());
    let buttons = drive_buttons(&window);
    let mut lines: Vec<i32> = buttons
        .iter()
        .map(|button| button.absolute_position().y as i32)
        .collect();
    lines.dedup();
    assert!(lines.len() >= 2, "six 220px buttons fit one line of 784px");
    // The first line holds the two long names, the second only short ones.
    let tall = buttons[0].size().height;
    let short = buttons[3].size().height;
    assert!(tall > short, "a 64-character name wraps: {tall} vs {short}");
    // Buttons of one line are as tall as the tallest of it.
    assert!((tall - buttons[1].size().height).abs() < 1.0);
}

#[test]
fn the_bar_is_as_wide_as_it_was_asked_and_its_parts_and_gaps_fill_it_exactly() {
    for (width, height) in [(1040.0, 520.0), (1920.0, 1080.0)] {
        let window = window(width, height);
        let asked = storage_done(&window, &["System disk"]);
        let bar = element(
            &window,
            "1,000 GB in all: Your files 182 GB, Available 999 GB.",
            AccessibleRole::Text,
        );
        let (asked_width, widths) = asked
            .borrow()
            .last()
            .cloned()
            .expect("the bar was asked for its pixels");
        assert!(
            (asked_width - bar.size().width).abs() < 0.5,
            "asked for {asked_width}px, drawn {}px",
            bar.size().width
        );
        let gaps = GAP * (widths.len() as u32 - 1);
        assert_eq!(widths.iter().sum::<u32>() + gaps, asked_width as u32);
        // The tiny part is there.
        assert_eq!(widths[2], 2);
    }
}

#[test]
fn the_bar_reads_as_one_sentence_and_the_drive_says_its_name_space_and_choice() {
    let window = window(1040.0, 520.0);
    storage_done(&window, &["System disk", "Backup drive"]);
    element(
        &window,
        "1,000 GB in all: Your files 182 GB, Available 999 GB.",
        AccessibleRole::Text,
    );
    element(
        &window,
        "System disk, 999 GB available of 1,000 GB, selected",
        AccessibleRole::Button,
    );
    element(
        &window,
        "Backup drive, 999 GB available of 1,000 GB, not selected",
        AccessibleRole::Button,
    );
}

#[test]
fn stripes_are_drawn_for_not_counted_only_and_not_while_scanning() {
    // Tall: only what is scrolled into view can be found.
    let window = window(1040.0, 1300.0);
    storage_done(&window, &["System disk"]);
    // The bar's part, its legend square and its row's square.
    let stripes = ElementHandle::find_by_element_type_name(&window, "Stripes").count();
    assert_eq!(stripes, 3);
    let bridge = window.global::<StorageBridge>();
    bridge.set_parts(model(vec![
        part(StorageColour::CountedSoFar, 96.0),
        part(StorageColour::StillLooking, 245.0),
        part(StorageColour::Available, 999.0),
    ]));
    bridge.set_legend(model(vec![legend(
        StorageColour::CountedSoFar,
        "Counted so far",
        "96 GB",
    )]));
    bridge.set_rows(model(vec![]));
    settle();
    assert_eq!(
        ElementHandle::find_by_element_type_name(&window, "Stripes").count(),
        0
    );
}

#[test]
fn nothing_moves_when_a_scan_ends() {
    let window = window(1040.0, 1300.0);
    storage_done(&window, &["System disk", "Backup drive"]);
    let bridge = window.global::<StorageBridge>();
    // Scanning: Stop, the progress and the notes, the grey bar.
    bridge.set_button(StoragePress::Stop);
    bridge.set_button_text("Stop".into());
    bridge.set_progress("1,204,310 items looked at \u{b7} 18 s".into());
    bridge.set_scan_notes(strings(&[
        "You can use the rest of Tidewise meanwhile. Nothing is changed by looking.",
        "Stop the scan before you eject this drive.",
    ]));
    bridge.set_parts(model(vec![
        part(StorageColour::CountedSoFar, 96.0),
        part(StorageColour::StillLooking, 245.0),
        part(StorageColour::Available, 999.0),
    ]));
    bridge.set_rows(model(vec![]));
    settle();
    let place = |window: &MainWindow| {
        let bar = element(
            window,
            "1,000 GB in all: Your files 182 GB, Available 999 GB.",
            AccessibleRole::Text,
        );
        let drives: Vec<f32> = drive_buttons(window)
            .iter()
            .map(|button| button.absolute_position().y)
            .collect();
        let big = element(window, "999 GB", AccessibleRole::Text);
        (bar.absolute_position().y, drives, big.absolute_position().y)
    };
    let scanning = place(&window);
    // Done: Scan again, no progress, the coloured bar.
    storage_done_again(&window);
    assert_eq!(place(&window), scanning);
}

/// What `storage_done` sets, without replacing the handler that records the bar.
fn storage_done_again(window: &MainWindow) {
    let bridge = window.global::<StorageBridge>();
    bridge.set_button(StoragePress::ScanAgain);
    bridge.set_button_text("Scan again".into());
    bridge.set_progress("".into());
    bridge.set_scan_notes(strings(&[]));
    bridge.set_parts(model(vec![
        part(StorageColour::Indigo, 182.0),
        part(StorageColour::Teal, 74.0),
        part(StorageColour::Available, 999.0),
    ]));
    settle();
}

#[test]
fn a_rows_button_stands_beside_its_words_and_moves_under_them_when_they_would_be_squeezed() {
    let wide = window(1040.0, 1300.0);
    storage_done(&wide, &["System disk"]);
    let words = "Leftovers that can usually go. Clean up shows what is safe to remove.";
    let beside = element(&wide, "Open Clean up", AccessibleRole::Button);
    let detail = element(&wide, words, AccessibleRole::Text);
    assert!(
        beside.absolute_position().x >= right(&detail) - 0.5,
        "the button is beside the words"
    );
    // A window narrower than the smallest the app opens at: the order when space runs out.
    let narrow = window(700.0, 1300.0);
    storage_done(&narrow, &["System disk"]);
    let under = element(&narrow, "Open Clean up", AccessibleRole::Button);
    let detail = element(&narrow, words, AccessibleRole::Text);
    stacked(&detail, &under);
}

#[test]
fn the_whole_screen_scrolls_only_when_the_window_is_too_short() {
    let tall = window(1920.0, 1080.0);
    storage_done(&tall, &["System disk", "Backup drive"]);
    let content = component(&tall, "StorageContent");
    assert!(
        bottom(&content) <= 1080.0,
        "nothing needs scrolling at 1920x1080"
    );
    let short = window(928.0, 480.0);
    storage_done(&short, &six_drives());
    let content = component(&short, "StorageContent");
    assert!(
        content.size().height > 480.0,
        "six drives with long names do not fit 928x480: the screen scrolls"
    );
}

#[test]
fn escape_closes_the_why_card_and_the_screens_buttons_press_back() {
    // Tall: only what is scrolled into view can be found.
    let window = window(1040.0, 1300.0);
    storage_done(&window, &["System disk"]);
    let bridge = window.global::<StorageBridge>();
    let pressed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = pressed.clone();
    bridge.on_press(move |press| log.borrow_mut().push(press));
    key(&window, slint::platform::Key::Escape);
    assert!(
        pressed.borrow().is_empty(),
        "nothing is open: Escape does nothing"
    );
    bridge.set_has_overlay(true);
    bridge.set_overlay(StorageCardData {
        title: "42 GB isn't counted".into(),
        body: strings(&["This is normal. Nothing was changed."]),
        primary: StoragePress::Close,
        primary_text: "Close".into(),
        ..StorageCardData::default()
    });
    settle();
    key(&window, slint::platform::Key::Escape);
    assert_eq!(*pressed.borrow(), [StoragePress::Close]);
    press(&window, "Close");
    assert_eq!(pressed.borrow().len(), 2);
}

// ---- 9.2a hand check: the bar follows its parts, the drive button holds its words, one line for the big number ----

#[path = "../src/storage_fill.rs"]
mod storage_fill;

use tidewise_app::storage_view::{
    Bar, Panel, Press, StorageView, done_bar, scanning_bar, used_bar,
};
use tidewise_core::drive_groups::{DriveGroups, Group, GroupKind};
use tidewise_core::drives::Space;

const GB: u64 = 1_000_000_000;

/// A 502 GB drive: 319 GB used, 24 GB kept for the system, 159 GB available.
fn space() -> Space {
    Space {
        used: 319 * GB,
        available: 159 * GB,
        reserved: 24 * GB,
    }
}

fn view_of(bar: Bar) -> StorageView {
    StorageView {
        panel: Some(Panel {
            available: "159 GB".to_string(),
            of_total: "available of 502 GB".to_string(),
            button: Some((Press::Stop, "Stop".to_string(), true)),
            bar,
            ..Panel::default()
        }),
        ..StorageView::default()
    }
}

/// A scanning bar: four parts.
fn scanning(counted: u64) -> StorageView {
    view_of(scanning_bar(counted, space()))
}

/// A finished bar with three groups: six parts.
fn finished() -> StorageView {
    let group = |kind, bytes| Group {
        kind,
        bytes,
        at_least: false,
    };
    view_of(done_bar(
        &DriveGroups {
            groups: vec![
                group(GroupKind::YourFiles, 219 * GB),
                group(GroupKind::AppsAndSystem, 40 * GB),
                group(GroupKind::CachesLogsTrash, 21 * GB),
            ],
            counted: 280 * GB,
            not_counted: Some(39 * GB),
            counted_over_used: None,
            partial: false,
        },
        space(),
    ))
}

/// What the real window does with a new view: the one `fill`.
struct Shown {
    lists: storage_fill::Lists,
    before: Option<StorageView>,
}

fn storage_window(width: f32, height: f32) -> (MainWindow, Shown) {
    let window = window(width, height);
    window.global::<NavBridge>().set_current(Screen::Storage);
    let shown = Shown {
        lists: Default::default(),
        before: None,
    };
    storage_fill::install(&window.global::<StorageBridge>(), &shown.lists);
    storage_fill::install_dropdown(&window.global::<DropdownPlace>());
    (window, shown)
}

fn show(window: &MainWindow, shown: &mut Shown, view: StorageView) {
    storage_fill::fill(
        &window.global::<StorageBridge>(),
        &shown.lists,
        &view,
        shown.before.as_ref(),
    );
    shown.before = Some(view);
    settle();
}

/// The drawn width of every part of the bar is the width `bar_widths` gives for the parts now shown, and the parts
/// and the gaps fill the bar.
fn the_bar_is_drawn_as_its_parts(window: &MainWindow, view: &StorageView, what: &str) {
    settle();
    let bytes: Vec<u64> = view
        .panel
        .as_ref()
        .expect("a panel")
        .bar
        .parts
        .iter()
        .map(|part| part.bytes)
        .collect();
    let bar = component(window, "StorageBar").size().width;
    let expected = bar_widths(&bytes, bar as u32);
    let mut drawn: Vec<ElementHandle> =
        ElementHandle::find_by_element_id(window, "StorageBar::cell").collect();
    drawn.sort_by(|a, b| a.absolute_position().x.total_cmp(&b.absolute_position().x));
    let widths: Vec<f32> = drawn.iter().map(|part| part.size().width).collect();
    assert_eq!(
        widths.len(),
        expected.len(),
        "{what}: {} parts drawn, {} shown",
        widths.len(),
        expected.len()
    );
    for (index, (width, want)) in widths.iter().zip(&expected).enumerate() {
        assert!(
            (width - *want as f32).abs() < 0.5,
            "{what}: part {index} is drawn {width}px wide, it should be {want}px (drawn {widths:?}, wanted {expected:?})"
        );
    }
    let gaps = GAP * (expected.len() as u32 - 1);
    assert_eq!(expected.iter().sum::<u32>() + gaps, bar as u32, "{what}");
}

#[test]
fn the_bar_is_redrawn_at_each_new_set_of_parts_through_the_same_function_as_the_window() {
    for (width, height) in [(1040.0, 1300.0), (1920.0, 1080.0)] {
        let (window, mut shown) = storage_window(width, height);
        // Scanning, four parts; the figures grow (the same number of parts, other bytes).
        for (counted, what) in [
            (96 * GB, "scanning at 96 GB"),
            (200 * GB, "scanning at 200 GB"),
        ] {
            let view = scanning(counted);
            show(&window, &mut shown, view.clone());
            the_bar_is_drawn_as_its_parts(&window, &view, what);
        }
        // The scan finishes: six parts.
        let view = finished();
        show(&window, &mut shown, view.clone());
        assert_eq!(view.panel.as_ref().map(|p| p.bar.parts.len()), Some(6));
        the_bar_is_drawn_as_its_parts(&window, &view, "finished, six parts");
        // Scan again: back to four.
        let view = scanning(10 * GB);
        show(&window, &mut shown, view.clone());
        the_bar_is_drawn_as_its_parts(&window, &view, "scanning again, four parts");
        // And finished once more with other figures.
        let view = finished();
        show(&window, &mut shown, view.clone());
        the_bar_is_drawn_as_its_parts(&window, &view, "finished again");
    }
}

/// Every drive button's words end inside it, with its padding below them, and the buttons of one line are as tall as
/// each other.
fn drive_buttons_hold_their_words(window: &MainWindow, what: &str) {
    let buttons = drive_buttons(window);
    assert!(!buttons.is_empty(), "{what}: no drive buttons");
    for id in [
        "StorageDriveButton::name-text",
        "StorageDriveButton::detail-text",
    ] {
        for text in ElementHandle::find_by_element_id(window, id) {
            let at = text.absolute_position();
            let Some(button) = buttons.iter().find(|button| {
                let place = button.absolute_position();
                at.x >= place.x && at.x < right(button) && at.y >= place.y && at.y < bottom(button)
            }) else {
                panic!("{what}: a text at {at:?} is in no drive button");
            };
            assert!(
                bottom(&text) + 12.0 <= bottom(button) + 0.5,
                "{what}: the words of {:?} end {}px from the bottom of the button; the padding is 12px",
                button.accessible_label(),
                bottom(button) - bottom(&text)
            );
        }
    }
    for first in &buttons {
        for second in &buttons {
            if (first.absolute_position().y - second.absolute_position().y).abs() < 0.5 {
                assert!(
                    (first.size().height - second.size().height).abs() < 0.5,
                    "{what}: two buttons on one line are {} and {}px tall",
                    first.size().height,
                    second.size().height
                );
            }
        }
    }
}

#[test]
fn a_drive_button_is_as_tall_as_its_words_and_padding_and_at_least_44px() {
    for (width, height) in STORAGE_SIZES {
        let window = window(width, height);
        storage_done(&window, &six_drives());
        let what = format!("at {width}x{height}");
        drive_buttons_hold_their_words(&window, &what);
        for button in drive_buttons(&window) {
            assert!(button.size().height >= 44.0, "{what}: under 44px");
        }
    }
}

#[test]
fn a_drive_name_takes_two_lines_at_most_whatever_its_length() {
    // Each name alone (buttons of one line are made as tall as the tallest): a 67-letter name with no place to break,
    // a 68-character name with spaces, and one that needs two lines.
    let two = "Samsung Portable SSD T7 Shield";
    let mut heights = Vec::new();
    for name in [two, NO_SPACES, LONG_DRIVE_NAME] {
        let window = window(928.0, 480.0);
        storage_done(&window, &[name]);
        drive_buttons_hold_their_words(&window, name);
        heights.push(drive_buttons(&window)[0].size().height);
    }
    assert!(
        heights[0] > 60.0,
        "{two:?} needs two lines, so more than one line's 60px: {}px",
        heights[0]
    );
    for (name, height) in [NO_SPACES, LONG_DRIVE_NAME].into_iter().zip(&heights[1..]) {
        assert!(
            *height <= heights[0] + 0.5,
            "{name:?} is {height}px tall, more than the two lines of {two:?} ({}px)",
            heights[0]
        );
    }
}

#[test]
fn a_long_drive_name_stays_whole_in_the_words_a_screen_reader_hears() {
    let window = window(928.0, 480.0);
    storage_done(&window, &[LONG_DRIVE_NAME]);
    let names: Vec<_> =
        ElementHandle::find_by_element_id(&window, "StorageDriveButton::name-text").collect();
    assert_eq!(names.len(), 1);
    // The words are cut at two lines when drawn, not in what the button says.
    element(
        &window,
        &format!("{LONG_DRIVE_NAME}, 999 GB available of 1,000 GB, selected"),
        AccessibleRole::Button,
    );
}

#[test]
fn the_size_words_are_beside_the_big_number_when_they_fit_and_below_it_when_they_do_not() {
    let (window, mut shown) = storage_window(1040.0, 1300.0);
    show(&window, &mut shown, finished());
    let big = element(&window, "159 GB", AccessibleRole::Text);
    let words = element(&window, "available of 502 GB", AccessibleRole::Text);
    assert!(
        words.absolute_position().x >= right(&big) - 0.5,
        "beside: the words start {}px left of where the number ends",
        right(&big) - words.absolute_position().x
    );
    assert!(
        words.absolute_position().y < bottom(&big) && bottom(&words) > big.absolute_position().y,
        "beside: the two share a line"
    );
    // So narrow that they cannot stand side by side with the button.
    let (window, mut shown) = storage_window(420.0, 1300.0);
    show(&window, &mut shown, finished());
    let big = element(&window, "159 GB", AccessibleRole::Text);
    let words = element(&window, "available of 502 GB", AccessibleRole::Text);
    stacked(&big, &words);
}

// ---- 9.2a, the outline of the last part of the bar, looked at in pixels ----

mod pixels {
    use super::*;
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel,
    };
    use slint::platform::{Platform, WindowAdapter};
    use std::rc::Rc;

    struct Software(Rc<MinimalSoftwareWindow>);

    impl Platform for Software {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// The window drawn by the software renderer: the pixels (`[r, g, b]`, 5-6-5 bits each) and the width.
    pub struct Drawn {
        pub window: MainWindow,
        pub buffer: Vec<Rgb565Pixel>,
        pub width: usize,
    }

    pub fn draw(width: u32, height: u32) -> Drawn {
        let software = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Software(software.clone())))
            .expect("one platform per test thread");
        let window = MainWindow::new().expect("the window");
        software.set_size(slint::PhysicalSize::new(width, height));
        window
            .window()
            .set_size(slint::LogicalSize::new(width as f32, height as f32));
        window.global::<NavBridge>().set_current(Screen::Storage);
        Drawn {
            window,
            buffer: vec![Rgb565Pixel(0); (width * height) as usize],
            width: width as usize,
        }
        .with_software(software)
    }

    thread_local! {
        static SOFTWARE: std::cell::RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { std::cell::RefCell::new(None) };
    }

    impl Drawn {
        fn with_software(self, software: Rc<MinimalSoftwareWindow>) -> Self {
            SOFTWARE.with(|slot| *slot.borrow_mut() = Some(software));
            self
        }

        /// Draws the window again.
        pub fn render(&mut self) {
            settle();
            let software = SOFTWARE.with(|slot| slot.borrow().clone().expect("drawn by `draw`"));
            self.buffer.fill(Rgb565Pixel(0));
            software.request_redraw();
            software.draw_if_needed(|renderer| {
                renderer.render(&mut self.buffer, self.width);
            });
        }

        /// The red, green and blue of a pixel, 0 to 255.
        pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
            let pixel = self.buffer[y * self.width + x].0;
            let (r, g, b) = (pixel >> 11, (pixel >> 5) & 0x3f, pixel & 0x1f);
            [
                (r << 3 | r >> 2) as u8,
                (g << 2 | g >> 4) as u8,
                (b << 3 | b >> 2) as u8,
            ]
        }
    }
}

/// A bar of these parts, drawn at 1040x520 by the software renderer.
fn drawn_bar(view: StorageView) -> (pixels::Drawn, ElementHandle) {
    let mut shown = Shown {
        lists: Default::default(),
        before: None,
    };
    let mut drawn = pixels::draw(1040, 520);
    storage_fill::install(&drawn.window.global::<StorageBridge>(), &shown.lists);
    storage_fill::fill(
        &drawn.window.global::<StorageBridge>(),
        &shown.lists,
        &view,
        None,
    );
    shown.before = Some(view);
    drawn.render();
    let bar = component(&drawn.window, "StorageBar");
    (drawn, bar)
}

/// Along the arc of a corner of radius 6 (the middle of a 1px outline just inside it), from the end of the straight
/// side to the end of the straight edge, every pixel is the outline's grey, not the white of the panel and the part.
fn the_outline_goes_round(
    drawn: &pixels::Drawn,
    bar: &ElementHandle,
    right_side: bool,
    what: &str,
) {
    let (x0, y0) = (bar.absolute_position().x, bar.absolute_position().y);
    let (w, h) = (bar.size().width, bar.size().height);
    for corner_below in [false, true] {
        let centre_x = if right_side { x0 + w - 6.0 } else { x0 + 6.0 };
        let centre_y = if corner_below { y0 + h - 6.0 } else { y0 + 6.0 };
        for degrees in [20.0_f32, 35.0, 45.0, 55.0, 70.0] {
            let angle = degrees.to_radians();
            let dx = angle.cos() * 5.5 * if right_side { 1.0 } else { -1.0 };
            let dy = angle.sin() * 5.5 * if corner_below { 1.0 } else { -1.0 };
            let (x, y) = ((centre_x + dx) as usize, (centre_y + dy) as usize);
            // The outline is anti-aliased and only 1 px wide: the darkest of the nine pixels round the sample.
            let darkest = (0..9)
                .map(|n| drawn.at(x + n % 3 - 1, y + n / 3 - 1)[1])
                .min()
                .expect("nine pixels");
            let [r, g, b] = drawn.at(x, y);
            assert!(
                darkest < 230,
                "{what}: no outline at {degrees} degrees of the {} {} corner (pixel {x},{y} is {r},{g},{b})",
                if corner_below { "bottom" } else { "top" },
                if right_side { "right" } else { "left" },
            );
        }
    }
}

#[test]
fn the_outline_of_available_goes_round_the_bars_right_corners() {
    // Available is the last part, after others.
    let space = space();
    let (drawn, bar) = drawn_bar(view_of(scanning_bar(96 * GB, space)));
    the_outline_goes_round(&drawn, &bar, true, "last of four");
}

#[test]
fn the_outline_of_an_only_part_goes_round_both_ends() {
    let only = Space {
        used: 0,
        available: 159 * GB,
        reserved: 0,
    };
    let (drawn, bar) = drawn_bar(view_of(used_bar(only)));
    assert_eq!(
        element(
            &drawn.window,
            "159 GB in all: Available 159 GB.",
            AccessibleRole::Text
        )
        .size()
        .width,
        bar.size().width
    );
    the_outline_goes_round(&drawn, &bar, true, "only part, right");
    the_outline_goes_round(&drawn, &bar, false, "only part, left");
}

// ---- WBS 9.2b, browsing folders in Storage ----

use tidewise_app::storage_browse::{BrowseView, ROW_HEIGHT};
use tidewise_app::storage_browse_view::{Bar as BrowseBar, Crumb, Row as BrowseRow, RowKind};

const LONG_FILE_NAME: &str = "a-very-long-name-for-a-file-that-someone-saved-with-every-word-of-the-title-of-the-talk-and-the-date-and-the-place-and-the-version-number-final-final-2-copy-of-the-copy-that-goes-on-and-on.tar.xz";

fn browse_row(index: usize, name: &str, selected: bool) -> BrowseRow {
    BrowseRow {
        name: name.to_string(),
        detail: format!("Archive \u{b7} last changed {} Jun 2026", index % 28 + 1),
        size: format!("{} MB", 2_000 - index),
        share: 1.0 - index as f32 / 2_000.0,
        kind: RowKind::File,
        can_open: index.is_multiple_of(3),
        selected,
        label: format!(
            "{name}, file, {} MB{}",
            2_000 - index,
            if selected { ", selected" } else { "" }
        ),
    }
}

/// A folder of `count` rows, one selected (its name `selected_name`), with a path `depth` folders deep.
fn browse_view(
    count: usize,
    selected: usize,
    selected_name: &str,
    depth: usize,
    scroll: f32,
    serial: u64,
) -> StorageView {
    let rows: Vec<BrowseRow> = (0..count)
        .map(|index| {
            if index == selected {
                browse_row(index, selected_name, true)
            } else {
                browse_row(index, &format!("item {index:04}"), false)
            }
        })
        .collect();
    let mut crumbs = vec![Crumb {
        text: "System disk".to_string(),
        depth: 0,
    }];
    for level in 1..=depth {
        crumbs.push(Crumb {
            text: format!("folder-{level}"),
            depth: level,
        });
    }
    let path = format!(
        "/{}/{selected_name}",
        (1..=depth)
            .map(|level| format!("folder-{level}"))
            .collect::<Vec<_>>()
            .join("/")
    );
    StorageView {
        browse: Some(BrowseView {
            crumbs,
            summary: "61 GB \u{b7} 2,000 items \u{b7} largest first".to_string(),
            rows,
            more: "and 500 smaller items \u{b7} 3 MB".to_string(),
            bar: BrowseBar {
                selected: true,
                name: selected_name.to_string(),
                path: path.clone(),
                facts: "412 MB \u{b7} last changed 14 Jun 2026".to_string(),
                can_copy: true,
                copy_text: path,
                ..BrowseBar::default()
            },
            scroll,
            scroll_serial: serial,
            ..BrowseView::default()
        }),
        ..StorageView::default()
    }
}

fn list_box(window: &MainWindow) -> ElementHandle {
    element(window, "Folder contents", AccessibleRole::List)
}

fn rows_drawn(window: &MainWindow) -> usize {
    ElementHandle::find_by_element_type_name(window, "BrowseRow").count()
}

#[test]
fn the_row_height_of_the_model_is_the_one_the_screen_draws() {
    let window = window(1040.0, 520.0);
    assert_eq!(
        window.global::<StorageBridge>().get_browse_row_height(),
        ROW_HEIGHT
    );
}

#[test]
fn browsing_fits_every_size_with_a_200_character_name_2000_rows_and_a_path_20_deep() {
    for (width, height) in STORAGE_SIZES {
        for name in [LONG_FILE_NAME, &"x".repeat(200)] {
            let (window, mut shown) = storage_window(width, height);
            show(&window, &mut shown, browse_view(2_000, 3, name, 20, 0.0, 1));
            let at = format!("at {width}x{height}");
            holds_its_width(&window, "BrowsePage");
            holds_its_width(&window, "ActionsBar");
            let bar = component(&window, "ActionsBar");
            assert!(
                bottom(&bar) <= height + 0.5,
                "the actions bar ends below the window {at}"
            );
            assert!(
                bar.size().height >= 60.0,
                "the actions bar is squeezed {at}"
            );
            let list = list_box(&window);
            assert!(
                list.size().height >= 3.0 * ROW_HEIGHT - 0.5,
                "the list shows less than 3 rows ({}px) {at}",
                list.size().height
            );
            assert!(
                bottom(&list) <= bar.absolute_position().y + 0.5,
                "the list and the bar overlap {at}"
            );
            assert!(
                rows_drawn(&window) < 60,
                "{} rows drawn: not virtualized {at}",
                rows_drawn(&window)
            );
        }
    }
}

#[test]
fn the_whole_actions_bar_and_three_rows_fit_the_smallest_window() {
    let (window, mut shown) = storage_window(928.0, 480.0);
    show(
        &window,
        &mut shown,
        browse_view(2_000, 0, LONG_FILE_NAME, 20, 0.0, 1),
    );
    let bar = component(&window, "ActionsBar");
    let list = list_box(&window);
    assert!(list.size().height >= 156.0 - 0.5);
    assert!(bottom(&bar) <= 480.0 + 0.5);
    // Copy path stays inside the bar however long the name is.
    let copy = element(
        &window,
        &format!("Copy path of {LONG_FILE_NAME}"),
        AccessibleRole::Button,
    );
    assert!(right(&copy) <= right(&bar) + 0.5 && bottom(&copy) <= bottom(&bar) + 0.5);
    assert!(copy.absolute_position().y >= bar.absolute_position().y - 0.5);
}

#[test]
fn selecting_another_item_never_moves_the_list_but_a_new_serial_does() {
    let (window, mut shown) = storage_window(928.0, 480.0);
    show(
        &window,
        &mut shown,
        browse_view(2_000, 12, "item 0012", 2, 520.0, 2),
    );
    let bridge = window.global::<StorageBridge>();
    assert!((bridge.get_browse_content_y() + 520.0).abs() < 0.5);
    for selected in [13, 14, 9, 400] {
        show(
            &window,
            &mut shown,
            browse_view(2_000, selected, "picked", 2, 520.0, 2),
        );
        assert!(
            (bridge.get_browse_content_y() + 520.0).abs() < 0.5,
            "selecting row {selected} moved the list to {}",
            bridge.get_browse_content_y()
        );
    }
    show(
        &window,
        &mut shown,
        browse_view(2_000, 400, "picked", 2, 780.0, 3),
    );
    assert!((bridge.get_browse_content_y() + 780.0).abs() < 0.5);
}

#[test]
fn copy_path_puts_the_exact_path_on_the_clipboard() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let view = browse_view(40, 3, "report 2026.pdf", 3, 0.0, 1);
    let want = view
        .browse
        .as_ref()
        .map(|browse| browse.bar.copy_text.clone())
        .unwrap();
    show(&window, &mut shown, view);
    press(&window, "Copy path of report 2026.pdf");
    let target = paste_target::PasteTarget::new().expect("the paste target");
    target.invoke_paste();
    assert_eq!(target.get_pasted().as_str(), want);
}

#[test]
fn a_path_that_cannot_be_copied_leaves_copy_path_off() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let mut view = browse_view(10, 1, "odd\u{fffd}name", 1, 0.0, 1);
    if let Some(browse) = view.browse.as_mut() {
        browse.bar.can_copy = false;
        browse.bar.copy_text = String::new();
        browse.bar.note = "This name has characters that can't be copied as text.".to_string();
    }
    show(&window, &mut shown, view);
    let copy = element(
        &window,
        "Copy path of odd\u{fffd}name",
        AccessibleRole::Button,
    );
    assert_eq!(copy.accessible_enabled(), Some(false));
}

#[test]
fn a_row_reports_what_a_click_on_it_means() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let clicked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = clicked.clone();
    window
        .global::<StorageBridge>()
        .on_browse_click(move |index| record.borrow_mut().push(index));
    show(
        &window,
        &mut shown,
        browse_view(30, 0, "item 0000", 1, 0.0, 1),
    );
    let row = element(
        &window,
        "item 0002, file, 1998 MB",
        AccessibleRole::ListItem,
    );
    row.invoke_accessible_default_action();
    assert_eq!(*clicked.borrow(), [2]);
}

/// Pss of this process in kB (`/proc/self/smaps_rollup`).
fn pss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/smaps_rollup")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix("Pss:")?
                    .trim()
                    .strip_suffix("kB")?
                    .trim()
                    .parse()
                    .ok()
            })
        })
        .unwrap_or(0)
}

// A number for the hand check (the real budget is measured with the release build and the software renderer): what a
// 2,000-row folder adds to this test process.
#[test]
fn a_2000_row_folder_adds_little_memory() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    show(
        &window,
        &mut shown,
        browse_view(10, 0, "item 0000", 2, 0.0, 1),
    );
    let before = pss_kb();
    show(
        &window,
        &mut shown,
        browse_view(2_000, 0, "item 0000", 2, 0.0, 2),
    );
    let after = pss_kb();
    eprintln!(
        "2,000-row folder: Pss {before} kB -> {after} kB (+{} kB)",
        after.saturating_sub(before)
    );
    assert!(
        after.saturating_sub(before) < 10_000,
        "2,000 rows added {} kB",
        after.saturating_sub(before)
    );
}

// ---- 9.2b review: focus, the reading card, the path parts, the row ----

use tidewise_app::storage_browse::{BrowseCard, BrowsePress};

/// A view of a folder whose list arrived with this focus serial.
fn focused_browse(serial: u64) -> StorageView {
    let mut view = browse_view(30, 0, "item 0000", 3, 0.0, 1);
    if let Some(browse) = view.browse.as_mut() {
        browse.focus_serial = serial;
    }
    view
}

/// A view of a folder being read: no list yet, the busy card.
fn reading_browse() -> StorageView {
    let mut view = browse_view(0, 0, "x", 2, 0.0, 1);
    if let Some(browse) = view.browse.as_mut() {
        browse.reading = true;
        browse.summary = String::new();
        browse.rows.clear();
        browse.card = Some(BrowseCard {
            busy: true,
            title: "Reading this folder\u{2026}".to_string(),
            body: Vec::new(),
            buttons: vec![(BrowsePress::Stop, "Stop".to_string())],
        });
    }
    view
}

type Calls<T> = std::rc::Rc<std::cell::RefCell<Vec<T>>>;

fn recorded_keys(window: &MainWindow) -> Calls<StorageBrowseKey> {
    let calls: Calls<StorageBrowseKey> = Default::default();
    let record = calls.clone();
    window
        .global::<StorageBridge>()
        .on_browse_key(move |key| record.borrow_mut().push(key));
    calls
}

fn click_at(window: &MainWindow, element: &ElementHandle) {
    let at = element.absolute_position();
    let position = slint::LogicalPosition::new(
        at.x + element.size().width / 2.0,
        at.y + element.size().height / 2.0,
    );
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
    settle();
}

#[test]
fn down_works_right_after_a_folder_opens_with_no_tab() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let keys = recorded_keys(&window);
    show(&window, &mut shown, focused_browse(2));
    key(&window, slint::platform::Key::DownArrow);
    assert_eq!(*keys.borrow(), [StorageBrowseKey::Down]);
    // Another folder arrives (Back, or an arrow): the list takes the focus again, wherever it was.
    key(&window, slint::platform::Key::Backtab);
    show(&window, &mut shown, focused_browse(3));
    key(&window, slint::platform::Key::UpArrow);
    assert_eq!(keys.borrow().last(), Some(&StorageBrowseKey::Up));
}

#[test]
fn a_click_on_a_row_gives_the_list_the_focus() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let keys = recorded_keys(&window);
    show(&window, &mut shown, focused_browse(2));
    // Focus somewhere else first.
    key(&window, slint::platform::Key::Backtab);
    key(&window, slint::platform::Key::Backtab);
    let row = ElementHandle::find_by_element_type_name(&window, "BrowseRow")
        .nth(2)
        .expect("a row");
    click_at(&window, &row);
    key(&window, slint::platform::Key::DownArrow);
    assert_eq!(keys.borrow().last(), Some(&StorageBrowseKey::Down));
}

#[test]
fn the_reading_card_waits_200_ms_and_never_takes_the_focus() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let presses: Calls<StorageBrowsePress> = Default::default();
    let record = presses.clone();
    window
        .global::<StorageBridge>()
        .on_browse_press(move |press| record.borrow_mut().push(press));
    let keys = recorded_keys(&window);
    show(&window, &mut shown, reading_browse());
    let stop = |window: &MainWindow| {
        ElementHandle::find_by_accessible_label(window, "Stop")
            .filter(|element| element.accessible_role() == Some(AccessibleRole::Button))
            .count()
    };
    wait(&window, 150);
    assert_eq!(stop(&window), 0, "the card shows before 200 ms");
    // The timer starts when the page first runs it, which may be a frame after the view is shown.
    wait(&window, 300);
    assert_eq!(stop(&window), 1, "the card did not show after 450 ms");
    // Enter twice, quickly: it must not press Stop.
    key(&window, slint::platform::Key::Return);
    key(&window, slint::platform::Key::Return);
    assert!(
        presses.borrow().is_empty(),
        "Enter pressed {:?}",
        presses.borrow()
    );
    let _ = keys;
}

#[test]
fn a_quick_folder_never_flashes_the_reading_card() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    show(&window, &mut shown, reading_browse());
    wait(&window, 100);
    show(&window, &mut shown, focused_browse(2));
    wait(&window, 300);
    let stops = ElementHandle::find_by_accessible_label(&window, "Stop").count();
    assert_eq!(stops, 0);
}

#[test]
fn the_path_parts_are_reached_with_tab_and_work_with_enter_and_space() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let crumbs: Calls<i32> = Default::default();
    let record = crumbs.clone();
    window
        .global::<StorageBridge>()
        .on_browse_crumb(move |depth| record.borrow_mut().push(depth));
    show(&window, &mut shown, focused_browse(2));
    // The list has the focus; one Shift+Tab back is the last part that opens something ("folder-2"), not the last
    // part ("folder-3": where the person is).
    key(&window, slint::platform::Key::Backtab);
    key(&window, slint::platform::Key::Return);
    assert_eq!(*crumbs.borrow(), [2]);
    key(&window, slint::platform::Key::Backtab);
    for event in [
        slint::platform::WindowEvent::KeyPressed { text: " ".into() },
        slint::platform::WindowEvent::KeyReleased { text: " ".into() },
    ] {
        window.window().dispatch_event(event);
    }
    settle();
    assert_eq!(*crumbs.borrow(), [2, 1]);
}

#[test]
fn a_part_of_the_path_with_the_focus_has_an_outline() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    show(&window, &mut shown, focused_browse(2));
    key(&window, slint::platform::Key::Backtab);
    let rings = ElementHandle::find_by_element_id(&window, "Crumb::ring")
        .filter(|ring| ring.computed_opacity() > 0.0)
        .count();
    assert_eq!(rings, 1, "one part has the focus and shows a ring");
}

#[test]
fn a_row_has_an_icon_a_96_px_bar_the_size_and_the_arrow_in_that_order_and_no_line_under_it() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    show(&window, &mut shown, focused_browse(2));
    let row = ElementHandle::find_by_element_type_name(&window, "BrowseRow")
        .next()
        .expect("a row");
    let find = |id: &str| {
        row.query_descendants()
            .match_id(id)
            .find_first()
            .unwrap_or_else(|| panic!("no {id} in a row"))
    };
    let icon = find("BrowseRow::icon");
    let name = find("BrowseRow::name-text");
    let track = find("BrowseRow::track");
    let size = find("BrowseRow::size-text");
    assert!(
        (track.size().width - 96.0).abs() < 0.5,
        "{}",
        track.size().width
    );
    assert!(
        (track.size().height - 6.0).abs() < 0.5,
        "{}",
        track.size().height
    );
    let x = |element: &ElementHandle| element.absolute_position().x;
    assert!(x(&icon) < x(&name) && x(&name) < x(&track) && x(&track) < x(&size));
    // A row 0 (can_open) has an arrow after the size.
    let arrow = find("BrowseRow::arrow");
    assert!(x(&size) < x(&arrow));
    // Nothing thin runs along the row.
    let thin = row
        .query_descendants()
        .match_predicate(|element| element.size().height <= 3.0 && element.size().width >= 200.0)
        .find_all();
    assert!(thin.is_empty(), "{} thin lines in a row", thin.len());
}

#[test]
fn the_panel_and_the_bar_do_not_move_between_reading_and_listed() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let places = |window: &MainWindow| {
        let panel = ElementHandle::find_by_element_id(window, "BrowsePage::panel")
            .next()
            .expect("the list panel is there");
        let bar = component(window, "ActionsBar");
        (
            panel.absolute_position().y,
            panel.size().width,
            bar.absolute_position().y,
        )
    };
    show(&window, &mut shown, reading_browse());
    wait(&window, 50);
    let reading = places(&window);
    show(&window, &mut shown, focused_browse(2));
    let listed = places(&window);
    assert_eq!(reading.0, listed.0, "the panel's top moved");
    assert_eq!(reading.1, listed.1, "the panel's width changed");
    assert_eq!(reading.2, listed.2, "the actions bar moved");
}

// ---- 9.11: the note of a drive that isn't answering ----

#[test]
fn the_note_of_a_drive_that_is_not_answering_fits_with_stop_waiting() {
    let notes = [
        format!(
            "{LONG_DRIVE_NAME} isn't answering. It may be asleep, busy or disconnected. Nothing was changed."
        ),
        format!(
            "{NO_SPACES} isn't answering. It may be asleep, busy or disconnected. Nothing was changed."
        ),
    ];
    for (width, height) in [(928.0, 480.0), (1040.0, 520.0), (1440.0, 900.0)] {
        for note in &notes {
            let (window, mut shown) = storage_window(width, height);
            let mut view = scanning(96 * GB);
            if let Some(panel) = view.panel.as_mut() {
                panel.button = Some((Press::Stop, "Stop waiting".to_string(), true));
                panel.notice = note.clone();
                panel.progress = "1,204,310 items looked at \u{b7} 18 s".to_string();
            }
            show(&window, &mut shown, view);
            let what = format!("at {width}x{height}");
            let button = element(&window, "Stop waiting", AccessibleRole::Button);
            let words = element(&window, note, AccessibleRole::Text);
            let bar = component(&window, "StorageBar");
            assert!(
                right(&button) <= width + 0.5 && bottom(&button) <= height + 0.5,
                "{what}"
            );
            assert!(
                right(&words) <= width + 0.5,
                "{what}: the note is cut at the right"
            );
            assert!(
                words.absolute_position().y >= bottom(&button) - 0.5,
                "{what}: the note and the button overlap"
            );
            assert!(
                bar.absolute_position().y >= bottom(&words) - 0.5,
                "{what}: the note and the bar overlap"
            );
        }
    }
}

// ---- 9.5 Largest files: one page that scrolls, the actions bar fixed below it ----

use tidewise_app::storage_largest::{LargestCard, LargestView};
use tidewise_app::storage_view::DriveButton;

fn largest_row(index: usize, name: &str, selected: bool) -> BrowseRow {
    BrowseRow {
        name: name.to_string(),
        detail: format!(
            "/home/you/Downloads \u{b7} last changed {} Apr 2026",
            index % 28 + 1
        ),
        size: format!("{} GB", 50 - index),
        share: 1.0 - index as f32 / 50.0,
        kind: RowKind::File,
        can_open: false,
        selected,
        label: format!(
            "{name}, file, {} GB{}",
            50 - index,
            if selected { ", selected" } else { "" }
        ),
    }
}

/// The Largest files page with `count` rows, the one at `selected` marked and named `selected_name`.
fn largest_view(
    count: usize,
    selected: usize,
    selected_name: &str,
    scroll: f32,
    serial: u64,
) -> StorageView {
    let rows: Vec<BrowseRow> = (0..count)
        .map(|index| {
            if index == selected {
                largest_row(index, selected_name, true)
            } else {
                largest_row(index, &format!("big file {index:02}.iso"), false)
            }
        })
        .collect();
    let path = format!("/home/you/Downloads/{selected_name}");
    StorageView {
        drives: vec![
            DriveButton {
                name: "System disk".to_string(),
                detail: "159 GB available".to_string(),
                selected: true,
                usb: false,
                label: "System disk, 159 GB available, selected".to_string(),
            },
            DriveButton {
                name: LONG_DRIVE_NAME.to_string(),
                detail: "1.2 TB available".to_string(),
                selected: false,
                usb: true,
                label: "Backup, selected: no".to_string(),
            },
        ],
        tabs: true,
        tab: 1,
        largest: Some(LargestView {
            filters: true,
            types: [
                "All",
                "Videos",
                "Pictures",
                "Music",
                "Archives and disk images",
                "Documents",
                "Other",
            ]
            .map(String::from)
            .to_vec(),
            type_current: 4,
            ages: ["Any time", "Over 6 months ago", "Over 1 year ago"]
                .map(String::from)
                .to_vec(),
            age_current: 1,
            summary: format!("{count} files \u{b7} 14 GB \u{b7} in your home folder"),
            scan_note: "From the scan at 15:40.".to_string(),
            cut_note: "The scan didn't finish, so this list may be incomplete.".to_string(),
            rows,
            bar: BrowseBar {
                selected: true,
                name: selected_name.to_string(),
                path: path.clone(),
                facts: "4.1 GB \u{b7} last changed 11 Apr 2026".to_string(),
                can_copy: true,
                copy_text: path,
                ..BrowseBar::default()
            },
            scroll,
            scroll_serial: serial,
            ..LargestView::default()
        }),
        ..StorageView::default()
    }
}

/// How far the list is scrolled in the tests that scroll it.
const LIST_SCROLLED: f32 = 330.0;

// ---- 9.5, layout B: the filters are two drop-downs on the tab row, and only the list scrolls ----

fn combo(window: &MainWindow, name: &str) -> ElementHandle {
    element(window, name, AccessibleRole::Combobox)
}

fn the_list_box(window: &MainWindow) -> ElementHandle {
    element(window, "Largest files", AccessibleRole::List)
}

fn typed(window: &MainWindow, text: &str) {
    let text: slint::SharedString = text.into();
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    settle();
}

/// The open list's options, from the top.
fn options(window: &MainWindow) -> Vec<ElementHandle> {
    let mut found: Vec<ElementHandle> =
        ElementHandle::find_by_element_type_name(window, "DropdownOption").collect();
    found.sort_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y));
    found
}

/// The drop-down that holds the keyboard focus, by the name a screen reader gives it.
fn focused_dropdown(window: &MainWindow) -> Option<&'static str> {
    settle();
    let rings: Vec<ElementHandle> =
        ElementHandle::find_by_element_id(window, "Dropdown::ring").collect();
    assert!(rings.len() <= 1, "{} focus rings", rings.len());
    let ring = rings.first()?;
    ["Type", "Last changed"].into_iter().find(|name| {
        let button = combo(window, name);
        (button.absolute_position().x - ring.absolute_position().x).abs() < 1.0
            && (button.absolute_position().y - ring.absolute_position().y).abs() < 1.0
    })
}

/// The same page with one-line drive names: a name that wraps makes its button taller, and at 928x480 the page has
/// no room to spare (see `largest_files_fit_every_size...`).
fn with_short_drive_names(mut view: StorageView) -> StorageView {
    for (drive, name) in view.drives.iter_mut().zip(["System disk", "Backup"]) {
        drive.name = name.to_string();
        drive.label = format!("{name}, {}", drive.detail);
    }
    view
}

/// Where the parts that must not move are: both tabs, both drop-downs, the summary line, the list's box and the bar.
fn fixed_parts(window: &MainWindow, summary: &str) -> Vec<(f32, f32, f32, f32)> {
    settle();
    let mut parts = vec![
        element(window, "What uses space", AccessibleRole::Tab),
        element(window, "Largest files", AccessibleRole::Tab),
        combo(window, "Type"),
        combo(window, "Last changed"),
        element(window, summary, AccessibleRole::Text),
        component(window, "ActionsBar"),
    ];
    parts.push(component(window, "LargestPage"));
    parts
        .iter()
        .map(|part| {
            let at = part.absolute_position();
            (at.x, at.y, part.size().width, part.size().height)
        })
        .collect()
}

#[test]
fn largest_files_fit_every_size_with_long_names_and_50_rows() {
    for (width, height) in STORAGE_SIZES {
        for (name, long_drive) in [
            (LONG_FILE_NAME, true),
            (LONG_FILE_NAME, false),
            (&"x".repeat(200), false),
        ] {
            let (window, mut shown) = storage_window(width, height);
            let at = format!("at {width}x{height}, long drive name: {long_drive}");
            let view = largest_view(50, 3, name, 0.0, 1);
            show(
                &window,
                &mut shown,
                if long_drive {
                    view
                } else {
                    with_short_drive_names(view)
                },
            );
            // A drive name takes two lines at most and the top padding is 16px under 520px of height, so even the
            // 68-letter name leaves three whole rows and the whole bar at 928x480.
            holds_its_width(&window, "LargestPage");
            // The tab row: the tabs, and both drop-downs to their right on the same line (the window is never so
            // narrow that they need a line of their own: at 928 the room is 784px).
            let tab = element(&window, "Largest files", AccessibleRole::Tab);
            let kind = combo(&window, "Type");
            let age = combo(&window, "Last changed");
            for button in [&kind, &age] {
                assert!(
                    button.size().height >= 44.0 - 0.5,
                    "a drop-down is {}px tall {at}",
                    button.size().height
                );
                assert!(
                    right(button) <= width - 40.0 + 0.5 && button.absolute_position().x >= 0.0,
                    "a drop-down is cut at the side {at}"
                );
                let middle = |e: &ElementHandle| e.absolute_position().y + e.size().height / 2.0;
                assert!(
                    (middle(button) - middle(&tab)).abs() <= 4.0,
                    "a drop-down is not on the line of the tabs {at}: {} against {}",
                    middle(button),
                    middle(&tab)
                );
            }
            assert!(
                right(&tab) + 8.0 <= kind.absolute_position().x + 0.5,
                "the tabs touch the Type drop-down {at}"
            );
            assert!(
                right(&kind) + 8.0 <= age.absolute_position().x + 0.5,
                "the two drop-downs touch {at}"
            );
            // The list: three whole rows inside its own box, the box above the fixed bar, and the whole bar in the window.
            let bar = component(&window, "ActionsBar");
            let list = the_list_box(&window);
            assert!(
                bottom(&bar) <= height + 0.5,
                "the actions bar ends below the window {at}"
            );
            assert!(bar.size().height >= 88.0 - 0.5, "the bar is squeezed {at}");
            assert!(
                bottom(&list) <= bar.absolute_position().y + 0.5,
                "the list runs into the bar {at}"
            );
            let whole_rows = ElementHandle::find_by_element_type_name(&window, "BrowseRow")
                .filter(|row| {
                    row.absolute_position().y >= list.absolute_position().y - 0.5
                        && bottom(row) <= bottom(&list) + 0.5
                })
                .count();
            assert!(
                whole_rows >= 3,
                "{whole_rows} whole rows in the list {at}: the list is {}px tall, the bar starts at {}",
                list.size().height,
                bar.absolute_position().y
            );
            for row in ElementHandle::find_by_element_type_name(&window, "BrowseRow") {
                assert!(
                    right(&row) <= right(&list) + 0.5,
                    "a row is wider than its box {at}"
                );
            }
        }
    }
}

#[test]
fn the_tab_row_the_summary_and_the_bar_do_not_move_when_the_list_scrolls_or_a_filter_changes() {
    for (width, height) in [(928.0, 480.0), (1040.0, 520.0), (1920.0, 1080.0)] {
        let (window, mut shown) = storage_window(width, height);
        let at = format!("at {width}x{height}");
        let full = "50 files \u{b7} 14 GB \u{b7} in your home folder";
        show(
            &window,
            &mut shown,
            with_short_drive_names(largest_view(50, 3, "a.iso", 0.0, 1)),
        );
        let before = fixed_parts(&window, full);
        show(
            &window,
            &mut shown,
            with_short_drive_names(largest_view(50, 3, "a.iso", LIST_SCROLLED, 2)),
        );
        assert_eq!(before, fixed_parts(&window, full), "the list scrolled {at}");
        let mut none = with_short_drive_names(largest_view(0, 0, "", 0.0, 3));
        let empty = "0 files \u{b7} 0 MB \u{b7} in your home folder";
        if let Some(largest) = none.largest.as_mut() {
            largest.summary = empty.to_string();
            largest.card = Some(LargestCard {
                title: "No files like that. Try another type or age.".to_string(),
                body: Vec::new(),
                button: Some("Clear filters".to_string()),
                scan: false,
            });
            largest.bar = BrowseBar::default();
        }
        show(&window, &mut shown, none);
        assert_eq!(
            before,
            fixed_parts(&window, empty),
            "a filter showed no files {at}"
        );
        element(&window, "Clear filters", AccessibleRole::Button);
    }
}

#[test]
fn a_screen_reader_finds_two_combo_boxes_with_their_values_and_the_page_by_name() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    show(&window, &mut shown, largest_view(50, 3, "a.iso", 0.0, 1));
    for (name, value) in [
        ("Type", "Archives and disk images"),
        ("Last changed", "Over 6 months ago"),
    ] {
        let button = combo(&window, name);
        assert_eq!(button.accessible_value().as_deref(), Some(value), "{name}");
        assert_eq!(button.accessible_expandable(), Some(true), "{name}");
        assert_eq!(button.accessible_expanded(), Some(false), "{name}");
    }
    // The title is gone from sight, and the page is still named for a screen reader.
    let screen = component(&window, "StorageScreen");
    let labelled: Vec<Option<AccessibleRole>> =
        ElementHandle::find_by_accessible_label(&window, "Storage")
            .filter(|e| e.absolute_position().x >= screen.absolute_position().x)
            .map(|e| e.accessible_role())
            .collect();
    assert!(
        !labelled.contains(&Some(AccessibleRole::Text)),
        "a visible Storage title is still drawn: {labelled:?}"
    );
    element(&window, "Storage", AccessibleRole::TabPanel);
}

fn overview_view() -> StorageView {
    let mut view = largest_view(5, 0, "a.iso", 0.0, 1);
    view.tab = 0;
    view.largest = None;
    view.panel = Some(Panel {
        available: "159 GB".to_string(),
        of_total: "available of 502 GB".to_string(),
        bar: scanning_bar(96 * GB, space()),
        ..Panel::default()
    });
    view
}

#[test]
fn the_drives_and_the_tabs_are_where_they_were_when_the_tab_changes_and_neither_page_has_a_title() {
    for (width, height) in [(928.0, 480.0), (1440.0, 900.0)] {
        let (window, mut shown) = storage_window(width, height);
        let at = format!("at {width}x{height}");
        let place = |window: &MainWindow| {
            settle();
            let drive = drive_buttons(window)
                .into_iter()
                .map(|b| b.absolute_position())
                .min_by(|a, b| a.y.total_cmp(&b.y))
                .expect("a drive button");
            let tab = element(window, "What uses space", AccessibleRole::Tab).absolute_position();
            (drive.x, drive.y, tab.x, tab.y)
        };
        show(&window, &mut shown, overview_view());
        let overview = place(&window);
        // (The sidebar's own label "Storage" is a text too, at the left of the screen.)
        let screen = component(&window, "StorageScreen");
        for e in ElementHandle::find_by_accessible_label(&window, "Storage") {
            if e.absolute_position().x >= screen.absolute_position().x {
                assert_ne!(e.accessible_role(), Some(AccessibleRole::Text), "{at}");
            }
        }
        element(&window, "Storage", AccessibleRole::TabPanel);
        show(&window, &mut shown, largest_view(50, 3, "a.iso", 0.0, 1));
        assert_eq!(overview, place(&window), "switching tabs moved them {at}");
    }
}

#[test]
fn the_top_padding_of_storage_is_16px_in_a_window_under_520px_and_32px_from_520() {
    for (height, top) in [(480.0, 16.0), (519.0, 16.0), (520.0, 32.0), (900.0, 32.0)] {
        for largest in [false, true] {
            let (window, mut shown) = storage_window(928.0, height);
            let view = if largest {
                largest_view(50, 3, "a.iso", 0.0, 1)
            } else {
                overview_view()
            };
            show(&window, &mut shown, view);
            let first = drive_buttons(&window)
                .into_iter()
                .map(|b| b.absolute_position().y)
                .fold(f32::MAX, f32::min);
            assert_eq!(
                first, top,
                "the drives start {first}px down at height {height}, largest files: {largest}"
            );
        }
    }
}

#[test]
fn an_open_list_is_inside_the_window_and_moves_nothing() {
    for (width, height) in STORAGE_SIZES {
        let (window, mut shown) = storage_window(width, height);
        let at = format!("at {width}x{height}");
        let full = "50 files \u{b7} 14 GB \u{b7} in your home folder";
        for (name, count, first) in [("Type", 7, "All"), ("Last changed", 3, "Any time")] {
            show(&window, &mut shown, largest_view(50, 3, "a.iso", 0.0, 1));
            let before = fixed_parts(&window, full);
            let button = combo(&window, name);
            button.invoke_accessible_expand_action();
            settle();
            assert_eq!(button.accessible_expanded(), Some(true), "{name} {at}");
            let items = options(&window);
            assert_eq!(items.len(), count, "{name} {at}");
            assert_eq!(items[0].accessible_label().as_deref(), Some(first));
            for item in &items {
                assert!(
                    item.absolute_position().x >= 0.0
                        && right(item) <= width + 0.5
                        && item.absolute_position().y >= 0.0
                        && bottom(item) <= height + 0.5,
                    "an option of {name} is cut by the window {at}: {:?}",
                    (item.absolute_position(), item.size())
                );
                assert!(item.size().height >= 44.0 - 0.5, "{name} {at}");
            }
            assert_eq!(before, fixed_parts(&window, full), "{name} {at}");
            // A click anywhere else closes it.
            click_at(
                &window,
                &element(
                    &window,
                    "System disk, 159 GB available, selected",
                    AccessibleRole::Button,
                ),
            );
            assert_eq!(options(&window).len(), 0, "{name} {at}");
        }
    }
}

#[test]
fn a_click_outside_a_list_only_closes_it() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let bridge = window.global::<StorageBridge>();
    let touched: Calls<&'static str> = Default::default();
    let record = touched.clone();
    bridge.on_largest_click(move |_| record.borrow_mut().push("a row"));
    let record = touched.clone();
    bridge.on_choose_tab(move |_| record.borrow_mut().push("a tab"));
    let record = touched.clone();
    bridge.on_select(move |_| record.borrow_mut().push("a drive"));
    let record = touched.clone();
    bridge.on_largest_type_chosen(move |_| record.borrow_mut().push("a choice"));
    show(&window, &mut shown, largest_view(50, 3, "a.iso", 0.0, 1));
    // The Last changed list is the narrow one at the right: the first row's middle and the left tab are not under it.
    let row = ElementHandle::find_by_element_type_name(&window, "BrowseRow")
        .min_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
        .expect("a row");
    let targets = [
        row,
        element(&window, "What uses space", AccessibleRole::Tab),
        element(&window, "Backup, selected: no", AccessibleRole::Button),
    ];
    for target in &targets {
        combo(&window, "Last changed").invoke_accessible_expand_action();
        settle();
        assert_eq!(options(&window).len(), 3);
        click_at(&window, target);
        assert_eq!(options(&window).len(), 0, "the list is still open");
    }
    assert!(
        touched.borrow().is_empty(),
        "a click outside also did {:?}",
        touched.borrow()
    );
}

#[test]
fn the_keyboard_opens_moves_chooses_and_cancels_and_the_focus_stays_on_the_button() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let bridge = window.global::<StorageBridge>();
    let chosen: Calls<i32> = Default::default();
    let record = chosen.clone();
    bridge.on_largest_type_chosen(move |index| record.borrow_mut().push(index));
    let elsewhere: Calls<&'static str> = Default::default();
    let record = elsewhere.clone();
    bridge.on_largest_key(move |_| record.borrow_mut().push("a file key"));
    let record = elsewhere.clone();
    bridge.on_choose_tab(move |_| record.borrow_mut().push("a tab"));
    let record = elsewhere.clone();
    bridge.on_press(move |_| record.borrow_mut().push("a press"));
    show(&window, &mut shown, largest_view(50, 3, "a.iso", 0.0, 1));
    // Tab reaches Type, then Last changed: one stop each.
    let mut stops = Vec::new();
    for _ in 0..30 {
        key(&window, slint::platform::Key::Tab);
        if let Some(name) = focused_dropdown(&window)
            && stops.last() != Some(&name)
        {
            stops.push(name);
        }
        if stops.len() == 2 {
            break;
        }
    }
    assert_eq!(stops, ["Type", "Last changed"], "the Tab order");
    key(&window, slint::platform::Key::Backtab);
    assert_eq!(focused_dropdown(&window), Some("Type"));
    let highlighted = |window: &MainWindow| {
        options(window)
            .iter()
            .position(|o| o.accessible_item_selected() == Some(true))
    };
    let kind = combo(&window, "Type");
    // Down opens it, on the current choice (Archives and disk images is the fifth).
    key(&window, slint::platform::Key::DownArrow);
    assert_eq!(kind.accessible_expanded(), Some(true));
    assert_eq!(highlighted(&window), Some(4));
    key(&window, slint::platform::Key::DownArrow);
    key(&window, slint::platform::Key::DownArrow);
    key(&window, slint::platform::Key::DownArrow);
    assert_eq!(highlighted(&window), Some(6), "the last one, no wrapping");
    key(&window, slint::platform::Key::UpArrow);
    assert_eq!(highlighted(&window), Some(5));
    assert!(chosen.borrow().is_empty(), "moving chose");
    // Nothing else heard a key while the list was open.
    assert!(elsewhere.borrow().is_empty(), "{:?}", elsewhere.borrow());
    key(&window, slint::platform::Key::Return);
    assert_eq!(*chosen.borrow(), [5]);
    assert_eq!(kind.accessible_expanded(), Some(false));
    assert_eq!(options(&window).len(), 0);
    assert_eq!(focused_dropdown(&window), Some("Type"));
    // Space opens it; Escape closes it with no change; the focus is back on the button (Down opens it again).
    typed(&window, " ");
    assert_eq!(kind.accessible_expanded(), Some(true));
    window.global::<StorageBridge>().set_has_overlay(true);
    key(&window, slint::platform::Key::Escape);
    assert_eq!(kind.accessible_expanded(), Some(false));
    assert_eq!(*chosen.borrow(), [5], "Escape chose");
    assert!(
        elsewhere.borrow().is_empty(),
        "Escape went on to the page: {:?}",
        elsewhere.borrow()
    );
    assert_eq!(focused_dropdown(&window), Some("Type"));
    key(&window, slint::platform::Key::DownArrow);
    assert_eq!(
        kind.accessible_expanded(),
        Some(true),
        "the focus left the button"
    );
    key(&window, slint::platform::Key::Escape);
    // Enter opens it too.
    key(&window, slint::platform::Key::Return);
    assert_eq!(kind.accessible_expanded(), Some(true));
    // A Tab away closes it.
    key(&window, slint::platform::Key::Tab);
    assert_eq!(kind.accessible_expanded(), Some(false));
    assert_eq!(*chosen.borrow(), [5]);
}

#[test]
fn a_click_chooses_an_option_and_a_click_on_the_button_opens_it() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let chosen: Calls<i32> = Default::default();
    let record = chosen.clone();
    window
        .global::<StorageBridge>()
        .on_largest_age_chosen(move |index| record.borrow_mut().push(index));
    show(&window, &mut shown, largest_view(50, 3, "a.iso", 0.0, 1));
    let button = combo(&window, "Last changed");
    click_at(&window, &button);
    assert_eq!(button.accessible_expanded(), Some(true));
    assert_eq!(focused_dropdown(&window), Some("Last changed"));
    let items = options(&window);
    click_at(&window, &items[2]);
    assert_eq!(*chosen.borrow(), [2]);
    assert_eq!(options(&window).len(), 0);
}

#[test]
fn a_new_serial_moves_the_page_and_a_selection_does_not() {
    let (window, mut shown) = storage_window(928.0, 480.0);
    show(
        &window,
        &mut shown,
        largest_view(50, 12, "item 12", 260.0, 2),
    );
    let bridge = window.global::<StorageBridge>();
    assert!((bridge.get_largest_content_y() + 260.0).abs() < 0.5);
    for selected in [13, 14, 9] {
        show(
            &window,
            &mut shown,
            largest_view(50, selected, "picked", 260.0, 2),
        );
        assert!(
            (bridge.get_largest_content_y() + 260.0).abs() < 0.5,
            "selecting row {selected} moved the page to {}",
            bridge.get_largest_content_y()
        );
    }
    show(&window, &mut shown, largest_view(50, 9, "picked", 300.0, 3));
    assert!((bridge.get_largest_content_y() + 300.0).abs() < 0.5);
}

#[test]
fn a_key_tells_the_model_how_much_of_the_list_shows() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let keys: Calls<StorageBrowseKey> = Default::default();
    let told: std::rc::Rc<std::cell::RefCell<Vec<f32>>> = Default::default();
    let (record, hear) = (keys.clone(), told.clone());
    let bridge = window.global::<StorageBridge>();
    let weak = window.as_weak();
    bridge.on_largest_key(move |key| {
        record.borrow_mut().push(key);
        if let Some(window) = weak.upgrade() {
            hear.borrow_mut().push(
                window
                    .global::<StorageBridge>()
                    .get_largest_visible_height(),
            );
        }
    });
    show(
        &window,
        &mut shown,
        largest_view(50, 0, "a.iso", LIST_SCROLLED, 1),
    );
    let row = ElementHandle::find_by_element_type_name(&window, "BrowseRow")
        .min_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
        .expect("a row");
    click_at(&window, &row);
    key(&window, slint::platform::Key::DownArrow);
    assert_eq!(keys.borrow().last(), Some(&StorageBrowseKey::Down));
    let list = the_list_box(&window);
    let visible = *told.borrow().last().expect("told");
    assert!(
        (visible - list.size().height).abs() < 2.5,
        "told {visible}px, the list box is {}px tall",
        list.size().height
    );
    // The first row starts at the top of the list, so the model needs nothing else: no row is above it.
    let top_row = ElementHandle::find_by_element_type_name(&window, "BrowseRow")
        .map(|row| row.absolute_position().y)
        .fold(f32::MAX, f32::min);
    let rows_from_top = (top_row - list.absolute_position().y + LIST_SCROLLED) / ROW_HEIGHT;
    assert!(
        (rows_from_top - rows_from_top.round()).abs() * ROW_HEIGHT < 2.5,
        "the top row is {rows_from_top} rows from the first"
    );
}

#[test]
fn copy_path_on_the_largest_page_puts_the_exact_path_on_the_clipboard() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let view = largest_view(10, 3, "report 2026.pdf", 0.0, 1);
    let want = view
        .largest
        .as_ref()
        .map(|largest| largest.bar.copy_text.clone())
        .unwrap();
    show(&window, &mut shown, view);
    press(&window, "Copy path of report 2026.pdf");
    let target = paste_target::PasteTarget::new().expect("the paste target");
    target.invoke_paste();
    assert_eq!(target.get_pasted().as_str(), want);
}

#[test]
fn the_tabs_choose_the_page() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let chosen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = chosen.clone();
    window
        .global::<StorageBridge>()
        .on_choose_tab(move |index| seen.borrow_mut().push(index));
    let mut view = largest_view(5, 0, "a.iso", 0.0, 1);
    view.tab = 0;
    view.largest = None;
    view.panel = Some(Panel {
        available: "159 GB".to_string(),
        of_total: "available of 502 GB".to_string(),
        bar: scanning_bar(96 * GB, space()),
        ..Panel::default()
    });
    show(&window, &mut shown, view);
    settle();
    element(&window, "Largest files", AccessibleRole::Tab).invoke_accessible_default_action();
    assert_eq!(*chosen.borrow(), [1]);
    show(&window, &mut shown, largest_view(5, 0, "a.iso", 0.0, 1));
    element(&window, "What uses space", AccessibleRole::Tab).invoke_accessible_default_action();
    assert_eq!(*chosen.borrow(), [1, 0]);
}

// ---- 9.8 Open folder: a button beside Copy path, on the browsing page and on Largest files ----

#[test]
fn open_folder_sits_beside_copy_path_inside_the_bar_at_every_size() {
    for (width, height) in STORAGE_SIZES {
        for largest in [false, true] {
            let (window, mut shown) = storage_window(width, height);
            let view = if largest {
                largest_view(50, 3, LONG_FILE_NAME, LIST_SCROLLED, 1)
            } else {
                browse_view(2_000, 3, LONG_FILE_NAME, 20, 0.0, 1)
            };
            show(&window, &mut shown, view);
            let at = format!("at {width}x{height}, largest files: {largest}");
            let bar = component(&window, "ActionsBar");
            let copy = element(
                &window,
                &format!("Copy path of {LONG_FILE_NAME}"),
                AccessibleRole::Button,
            );
            let open = element(
                &window,
                &format!("Open folder of {LONG_FILE_NAME}"),
                AccessibleRole::Button,
            );
            assert!(
                right(&open) <= right(&bar) + 0.5 && bottom(&open) <= bottom(&bar) + 0.5,
                "Open folder leaves the bar {at}"
            );
            assert!(
                open.absolute_position().y >= bar.absolute_position().y - 0.5,
                "{at}"
            );
            assert!(
                open.absolute_position().x >= right(&copy) - 0.5,
                "Open folder is not beside Copy path {at}"
            );
            assert!(
                (open.absolute_position().y - copy.absolute_position().y).abs() < 1.0,
                "the two buttons are not on one line {at}"
            );
        }
    }
}

#[test]
fn open_folder_is_off_while_it_opens_and_says_so() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let presses = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counted = presses.clone();
    let bridge = window.global::<StorageBridge>();
    bridge.on_open_folder(move || counted.set(counted.get() + 1));
    show(&window, &mut shown, browse_view(10, 1, "a.iso", 2, 0.0, 1));
    press(&window, "Open folder of a.iso");
    assert_eq!(presses.get(), 1);
    bridge.set_bar_opening(true);
    settle();
    element(&window, "Open folder of a.iso", AccessibleRole::Button)
        .invoke_accessible_default_action();
    assert_eq!(presses.get(), 1, "a press while it opens was not ignored");
    assert!(bridge.get_bar_opening());
    bridge.set_bar_opening(false);
    press(&window, "Open folder of a.iso");
    assert_eq!(presses.get(), 2);
}

#[test]
fn what_the_bar_says_when_the_file_manager_does_not_answer_stays_inside_it() {
    let words = "Your file manager didn't answer. You can copy the path instead.";
    for (width, height) in STORAGE_SIZES {
        let (window, mut shown) = storage_window(width, height);
        show(
            &window,
            &mut shown,
            browse_view(10, 1, LONG_FILE_NAME, 20, 0.0, 1),
        );
        window
            .global::<StorageBridge>()
            .set_bar_open_message(words.into());
        settle();
        holds_its_width(&window, "ActionsBar");
        let bar = component(&window, "ActionsBar");
        let said = element(&window, words, AccessibleRole::Text);
        assert!(
            right(&said) <= right(&bar) + 0.5,
            "the message leaves the bar at {width}x{height}"
        );
    }
}

#[test]
fn the_scan_button_of_largest_files_is_the_scan_button_of_the_other_tab() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let pressed: Calls<StoragePress> = Default::default();
    let record = pressed.clone();
    window
        .global::<StorageBridge>()
        .on_press(move |press| record.borrow_mut().push(press));
    let cleared = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counted = cleared.clone();
    window
        .global::<StorageBridge>()
        .on_largest_clear(move || counted.set(counted.get() + 1));
    let mut view = largest_view(0, 0, "", 0.0, 1);
    if let Some(largest) = view.largest.as_mut() {
        largest.filters = false;
        largest.summary = String::new();
        largest.card = Some(LargestCard {
            title: "Scan this drive first to see its largest files.".to_string(),
            body: Vec::new(),
            button: Some("Scan".to_string()),
            scan: true,
        });
        largest.bar = BrowseBar::default();
    }
    show(&window, &mut shown, view);
    press(&window, "Scan");
    assert_eq!(*pressed.borrow(), [StoragePress::ScanAgain]);
    assert_eq!(cleared.get(), 0, "Scan cleared the filters");
}

// ---- 9.6 stage B: Move to Trash. Layout first: the third button, the reason, the steps and the overlay ----

use tidewise_app::storage_trash::{BarMode, CardView, Slot, TrashPress, TrashView};

/// A browsing or Largest files view with Move to Trash as `trash` says.
fn with_trash(view: StorageView, trash: TrashView) -> StorageView {
    StorageView { trash, ..view }
}

fn trash_buttons_of_the_bar() -> TrashView {
    TrashView {
        slot: Slot::Button,
        ..TrashView::default()
    }
}

/// The question about a file with a 200-character name, as the model words it.
fn question_card(name: &str) -> CardView {
    CardView {
        title: format!("Move \u{201c}{name}\u{201d} to the Trash?"),
        facts: format!("4.1 GB \u{b7} /home/you/Downloads/{name}"),
        body: "You can restore it from the Trash in your file manager. The space comes back only when you empty the Trash."
            .to_string(),
        buttons: vec![
            (TrashPress::Cancel, "Cancel".to_string()),
            (TrashPress::Confirm, "Move to Trash".to_string()),
        ],
        ..CardView::default()
    }
}

#[test]
fn move_to_trash_is_the_third_button_inside_the_bar_at_every_size() {
    for (width, height) in STORAGE_SIZES {
        for largest in [false, true] {
            let (window, mut shown) = storage_window(width, height);
            let base = if largest {
                largest_view(50, 3, LONG_FILE_NAME, LIST_SCROLLED, 1)
            } else {
                browse_view(2_000, 3, LONG_FILE_NAME, 20, 0.0, 1)
            };
            show(
                &window,
                &mut shown,
                with_trash(base, trash_buttons_of_the_bar()),
            );
            let at = format!("at {width}x{height}, largest files: {largest}");
            let bar = component(&window, "ActionsBar");
            let open = element(
                &window,
                &format!("Open folder of {LONG_FILE_NAME}"),
                AccessibleRole::Button,
            );
            let trash = element(
                &window,
                &format!("Move to Trash: {LONG_FILE_NAME}"),
                AccessibleRole::Button,
            );
            assert!(
                right(&trash) <= right(&bar) + 0.5 && bottom(&trash) <= bottom(&bar) + 0.5,
                "Move to Trash leaves the bar {at}"
            );
            assert!(
                trash.absolute_position().x >= right(&open) - 0.5,
                "Move to Trash is not after Open folder {at}"
            );
            assert!(
                (trash.absolute_position().y - open.absolute_position().y).abs() < 1.0,
                "the three buttons are not on one line {at}"
            );
            holds_its_width(&window, "ActionsBar");
        }
    }
}

#[test]
fn a_refused_item_has_its_reason_in_the_bar_and_no_button_at_all() {
    let reason = "Hidden files and folders hold your apps' settings and data, so Tidewise doesn't move them.";
    for (width, height) in STORAGE_SIZES {
        for largest in [false, true] {
            let (window, mut shown) = storage_window(width, height);
            let base = if largest {
                largest_view(50, 3, LONG_FILE_NAME, LIST_SCROLLED, 1)
            } else {
                browse_view(2_000, 3, LONG_FILE_NAME, 20, 0.0, 1)
            };
            let trash = TrashView {
                slot: Slot::Reason(reason.to_string()),
                ..TrashView::default()
            };
            show(&window, &mut shown, with_trash(base, trash));
            let at = format!("at {width}x{height}, largest files: {largest}");
            let bar = component(&window, "ActionsBar");
            let said = element(&window, reason, AccessibleRole::Text);
            assert!(
                right(&said) <= right(&bar) + 0.5,
                "the reason leaves the bar {at}"
            );
            // Never a greyed button: no button of Move to Trash exists, enabled or not.
            let none = ElementHandle::find_by_accessible_label(
                &window,
                &format!("Move to Trash: {LONG_FILE_NAME}"),
            )
            .count();
            assert_eq!(none, 0, "a button stands where the reason should {at}");
            // Copy path and Open folder stay.
            element(
                &window,
                &format!("Copy path of {LONG_FILE_NAME}"),
                AccessibleRole::Button,
            );
            element(
                &window,
                &format!("Open folder of {LONG_FILE_NAME}"),
                AccessibleRole::Button,
            );
        }
    }
}

#[test]
fn a_step_replaces_the_bar_with_its_words_and_one_button_and_done_with_open_clean_up() {
    for (width, height) in STORAGE_SIZES {
        for (bar, button) in [
            (
                BarMode::Busy {
                    text: format!("Checking \u{201c}{LONG_FILE_NAME}\u{201d}\u{2026}"),
                    button: (TrashPress::Cancel, "Cancel".to_string()),
                },
                "Cancel",
            ),
            (
                BarMode::Busy {
                    text: format!("Moving \u{201c}{LONG_FILE_NAME}\u{201d} to the Trash\u{2026}"),
                    button: (TrashPress::Stop, "Stop".to_string()),
                },
                "Stop",
            ),
            (
                BarMode::Done {
                    text: format!(
                        "\u{201c}{LONG_FILE_NAME}\u{201d} is in the Trash. Empty the Trash to free its space."
                    ),
                    button: (TrashPress::OpenCleanUp, "Open Clean up".to_string()),
                },
                "Open Clean up",
            ),
        ] {
            let (window, mut shown) = storage_window(width, height);
            let text = match &bar {
                BarMode::Busy { text, .. } | BarMode::Done { text, .. } => text.clone(),
                BarMode::Item => unreachable!(),
            };
            let trash = TrashView {
                slot: Slot::Button,
                bar,
                ..TrashView::default()
            };
            show(
                &window,
                &mut shown,
                with_trash(browse_view(2_000, 3, LONG_FILE_NAME, 20, 0.0, 1), trash),
            );
            let at = format!("at {width}x{height}, {button}");
            let bar = component(&window, "ActionsBar");
            let said = element(&window, &text, AccessibleRole::Text);
            assert!(
                right(&said) <= right(&bar) + 0.5,
                "the words leave the bar {at}"
            );
            let pressed = element(&window, button, AccessibleRole::Button);
            assert!(
                right(&pressed) <= right(&bar) + 0.5 && bottom(&pressed) <= bottom(&bar) + 0.5,
                "the button leaves the bar {at}"
            );
            // The item's own buttons are not there while a step shows.
            assert_eq!(
                ElementHandle::find_by_accessible_label(
                    &window,
                    &format!("Copy path of {LONG_FILE_NAME}")
                )
                .count(),
                0,
                "{at}"
            );
            holds_its_width(&window, "ActionsBar");
        }
    }
}

#[test]
fn the_question_covers_the_whole_window_and_every_word_and_button_is_inside_it() {
    for (width, height) in STORAGE_SIZES {
        let (window, mut shown) = storage_window(width, height);
        let trash = TrashView {
            slot: Slot::Button,
            card: Some(question_card(LONG_FILE_NAME)),
            ..TrashView::default()
        };
        show(
            &window,
            &mut shown,
            with_trash(browse_view(2_000, 3, LONG_FILE_NAME, 20, 0.0, 1), trash),
        );
        let at = format!("at {width}x{height}");
        let overlay = component(&window, "TrashOverlay");
        assert_eq!(
            (overlay.absolute_position().x, overlay.absolute_position().y),
            (0.0, 0.0),
            "{at}"
        );
        assert_eq!(
            (overlay.size().width, overlay.size().height),
            (width, height),
            "{at}"
        );
        let card = question_card(LONG_FILE_NAME);
        let cancel_at = element(&window, "Cancel", AccessibleRole::Button)
            .absolute_position()
            .y;
        for words in [&card.title, &card.facts, &card.body] {
            let text = element(&window, words, AccessibleRole::Text);
            assert!(
                right(&text) <= width + 0.5 && bottom(&text) <= height + 0.5,
                "{words:?} leaves the window {at}"
            );
            // Every word is in sight above the buttons: nothing is left to be scrolled to.
            assert!(
                bottom(&text) <= cancel_at + 0.5,
                "{words:?} runs under the buttons {at}"
            );
        }
        for label in ["Cancel", "Move to Trash"] {
            let button = element(&window, label, AccessibleRole::Button);
            assert!(
                right(&button) <= width + 0.5 && bottom(&button) <= height + 0.5,
                "{label} leaves the window {at}"
            );
            assert!(button.size().height >= 44.0, "{label} is under 44px {at}");
        }
        // The sidebar and the screen are not there to be reached.
        assert_eq!(
            ElementHandle::find_by_accessible_label(&window, "Open folder of a.iso").count(),
            0
        );
    }
}

#[test]
fn cancel_has_the_focus_enter_alone_moves_nothing_and_escape_is_cancel() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let pressed: Calls<StorageTrashPress> = Default::default();
    let record = pressed.clone();
    window
        .global::<StorageBridge>()
        .on_trash_pressed(move |press| record.borrow_mut().push(press));
    let trash = TrashView {
        slot: Slot::Button,
        card: Some(question_card("a.iso")),
        ..TrashView::default()
    };
    show(
        &window,
        &mut shown,
        with_trash(browse_view(10, 1, "a.iso", 2, 0.0, 1), trash),
    );
    // Enter on opening: Cancel has it, so nothing moves.
    key(&window, slint::platform::Key::Return);
    assert_eq!(*pressed.borrow(), [StorageTrashPress::Cancel]);
    // Escape cancels too.
    key(&window, slint::platform::Key::Escape);
    assert_eq!(
        *pressed.borrow(),
        [StorageTrashPress::Cancel, StorageTrashPress::Cancel]
    );
    assert!(!pressed.borrow().contains(&StorageTrashPress::Confirm));
}

#[test]
fn tab_stays_inside_the_question_and_only_the_second_button_confirms() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let pressed: Calls<StorageTrashPress> = Default::default();
    let record = pressed.clone();
    let bridge = window.global::<StorageBridge>();
    bridge.on_trash_pressed(move |press| record.borrow_mut().push(press));
    let behind: Calls<()> = Default::default();
    let touched = behind.clone();
    bridge.on_browse_key(move |_| touched.borrow_mut().push(()));
    let trash = TrashView {
        slot: Slot::Button,
        card: Some(question_card("a.iso")),
        ..TrashView::default()
    };
    show(
        &window,
        &mut shown,
        with_trash(browse_view(10, 1, "a.iso", 2, 0.0, 1), trash),
    );
    // Tab once: Move to Trash; Tab again: round to Cancel, never out to the screen or the sidebar.
    key(&window, slint::platform::Key::Tab);
    key(&window, slint::platform::Key::Return);
    assert_eq!(*pressed.borrow(), [StorageTrashPress::Confirm]);
    key(&window, slint::platform::Key::Tab);
    key(&window, slint::platform::Key::Return);
    assert_eq!(
        *pressed.borrow(),
        [StorageTrashPress::Confirm, StorageTrashPress::Cancel]
    );
    // Nothing reached the list behind.
    key(&window, slint::platform::Key::DownArrow);
    assert!(behind.borrow().is_empty());
}

#[test]
fn a_card_with_technical_lines_keeps_its_buttons_in_the_window_at_every_size() {
    for (width, height) in STORAGE_SIZES {
        let (window, mut shown) = storage_window(width, height);
        let lines: Vec<String> = (0..12)
            .map(|number| format!("Path: /home/you/{LONG_FILE_NAME}/{number}"))
            .collect();
        let card = CardView {
            title: format!("The file couldn't be moved to the Trash {LONG_FILE_NAME}"),
            body: "The drive can only be read, not changed. The file is still where it was."
                .to_string(),
            buttons: vec![(TrashPress::Close, "Close".to_string())],
            technical_link: "Hide technical details".to_string(),
            technical: lines,
            ..CardView::default()
        };
        let trash = TrashView {
            slot: Slot::Button,
            card: Some(card),
            ..TrashView::default()
        };
        show(
            &window,
            &mut shown,
            with_trash(browse_view(10, 1, "a.iso", 2, 0.0, 1), trash),
        );
        let at = format!("at {width}x{height}");
        let close = element(&window, "Close", AccessibleRole::Button);
        assert!(
            right(&close) <= width + 0.5 && bottom(&close) <= height + 0.5,
            "Close leaves the window {at}"
        );
        let link = element(&window, "Hide technical details", AccessibleRole::Button);
        assert!(bottom(&link) <= height + 0.5, "{at}");
    }
}

#[test]
fn the_card_buttons_and_the_bar_buttons_tell_the_model_which_was_pressed() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let pressed: Calls<StorageTrashPress> = Default::default();
    let record = pressed.clone();
    window
        .global::<StorageBridge>()
        .on_trash_pressed(move |press| record.borrow_mut().push(press));
    show(
        &window,
        &mut shown,
        with_trash(
            browse_view(10, 1, "a.iso", 2, 0.0, 1),
            trash_buttons_of_the_bar(),
        ),
    );
    press(&window, "Move to Trash: a.iso");
    assert_eq!(*pressed.borrow(), [StorageTrashPress::Start]);
    let trash = TrashView {
        slot: Slot::Button,
        bar: BarMode::Busy {
            text: "Checking \u{201c}a.iso\u{201d}\u{2026}".to_string(),
            button: (TrashPress::Cancel, "Cancel".to_string()),
        },
        ..TrashView::default()
    };
    show(
        &window,
        &mut shown,
        with_trash(browse_view(10, 1, "a.iso", 2, 0.0, 1), trash),
    );
    press(&window, "Cancel");
    assert_eq!(
        *pressed.borrow(),
        [StorageTrashPress::Start, StorageTrashPress::Cancel]
    );
    let trash = TrashView {
        slot: Slot::Button,
        card: Some(question_card("a.iso")),
        ..TrashView::default()
    };
    show(
        &window,
        &mut shown,
        with_trash(browse_view(10, 1, "a.iso", 2, 0.0, 1), trash),
    );
    press(&window, "Move to Trash");
    assert_eq!(pressed.borrow().last(), Some(&StorageTrashPress::Confirm));
}

#[test]
fn the_focus_on_the_bars_move_to_trash_goes_to_cancel_when_the_question_opens() {
    let (window, mut shown) = storage_window(1040.0, 520.0);
    let pressed: Calls<StorageTrashPress> = Default::default();
    let record = pressed.clone();
    window
        .global::<StorageBridge>()
        .on_trash_pressed(move |press| record.borrow_mut().push(press));
    show(
        &window,
        &mut shown,
        with_trash(
            browse_view(10, 1, "a.iso", 2, 0.0, 1),
            trash_buttons_of_the_bar(),
        ),
    );
    // Tab until the bar's Move to Trash holds the focus: a Return on it is a Start. Other buttons do nothing here.
    let mut on_the_button = false;
    for _ in 0..60 {
        key(&window, slint::platform::Key::Tab);
        key(&window, slint::platform::Key::Return);
        if pressed.borrow().last() == Some(&StorageTrashPress::Start) {
            on_the_button = true;
            break;
        }
    }
    assert!(on_the_button, "Tab never reached the bar's Move to Trash");
    pressed.borrow_mut().clear();
    // The question opens while the focus is on that button.
    let trash = TrashView {
        slot: Slot::Button,
        card: Some(question_card("a.iso")),
        ..TrashView::default()
    };
    show(
        &window,
        &mut shown,
        with_trash(browse_view(10, 1, "a.iso", 2, 0.0, 1), trash),
    );
    key(&window, slint::platform::Key::Return);
    assert_eq!(*pressed.borrow(), [StorageTrashPress::Cancel]);
}
