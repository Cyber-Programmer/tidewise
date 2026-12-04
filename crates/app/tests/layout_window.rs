//! Layout checks on the real window, without a display: Slint's testing backend builds `MainWindow`, the test fills
//! the bridges, sets a window size and asks where the elements ended up (docs/design/tokens.md, "Layout rules").
//!
//! The UI included here is the copy build.rs compiles with debug info; the app itself uses the one without.

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, TestingBackend, TestingBackendOptions,
};
use slint::ComponentHandle;

include!(concat!(env!("OUT_DIR"), "/main_with_debug.rs"));

/// A `MainWindow` of this logical size. Each test runs on its own thread, so each sets up its own backend, once.
fn window(width: f32, height: f32) -> MainWindow {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        ..Default::default()
    })))
    .expect("one backend per test thread");
    resized(width, height)
}

/// Another `MainWindow` on a thread that already has its backend.
fn resized(width: f32, height: f32) -> MainWindow {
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
        let window = if width == 1093.0 {
            window(width, height)
        } else {
            resized(width, height)
        };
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
        let window = if width == 1093.0 {
            window(width, height)
        } else {
            resized(width, height)
        };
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
