//! Layout checks on the real window, without a display: Slint's testing backend builds `MainWindow`, the test fills
//! the bridges, sets a window size and asks where the elements ended up (docs/design/tokens.md, "Layout rules").
//!
//! The UI included here is the copy build.rs compiles with debug info; the app itself uses the one without.

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, TestingBackend, TestingBackendOptions,
};
use slint::ComponentHandle;

include!(concat!(env!("OUT_DIR"), "/main_with_debug.rs"));

/// A `MainWindow` of this logical size. Each test runs on its own thread, so each sets up its own backend.
fn window(width: f32, height: f32) -> MainWindow {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        ..Default::default()
    })))
    .expect("one backend per test thread");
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
