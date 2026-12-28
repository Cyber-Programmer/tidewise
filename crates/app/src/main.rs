mod apps_window;
mod clean_window;
mod install_window;
mod job_clock;
mod reattach_window;
mod remove_window;
mod search_window;
mod storage_fill;
mod storage_window;
mod update_window;

use std::time::Duration;

use slint::CloseRequestResponse;
use tidewise_app::job::{CLOSE_ANYWAY, KEEP_OPEN, close_warning};

slint::include_modules!();

/// How long leaving the app waits for a stopped list refresh: SIGTERM, 2 s, SIGKILL, then a margin.
const REFRESH_EXIT_WAIT: Duration = Duration::from_secs(5);

fn main() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    // After the window exists (the call needs Slint's platform), before it is shown: the desktop then finds the
    // desktop file, and with it the icon.
    slint::set_xdg_app_id(tidewise_app::APP_ID)?;
    window.set_app_name(tidewise_core::app_name().into());
    let apps = apps_window::start(&window);
    let apps_for_updates = apps.clone();
    let install = install_window::start(&window, apps);
    let search = search_window::start(&window, install.clone());
    let apps_for_reattach = apps_for_updates.clone();
    let clean = clean_window::start(&window, apps_for_updates.clone());
    let storage = storage_window::start(&window);
    // An item went to the Trash: what Clean up read is old, so its next visit looks again.
    let clean_for_trash = clean.clone();
    storage.set_moved(std::rc::Rc::new(move || clean_for_trash.job_finished()));
    let search_for_reattach = search.clone();
    install.set_search(search.clone());
    let remove = remove_window::start(&window, apps_for_updates.clone(), search.clone());
    let updates = update_window::start(&window, apps_for_updates, search);
    install.set_updates(updates.clone());
    // A job this app did not see start or end (WBS 6.25b). Runs beside the first screen's own reading.
    reattach_window::start(
        &window,
        updates.clone(),
        install.clone(),
        apps_for_reattach,
        search_for_reattach,
        remove.clone(),
        clean.clone(),
    );
    ask_before_closing(
        &window,
        install.clone(),
        updates.clone(),
        remove,
        clean,
        storage.clone(),
    );
    let result = window.run();
    // A scan left running would only be ended by the process's end: ask it to stop first.
    storage.stop_all();
    // A refresh left running would have nobody to end it.
    install.stop_refresh();
    updates.stop_refresh();
    result
}

/// Closing the window during a job asks first: the helper keeps running without the window.
fn ask_before_closing(
    window: &MainWindow,
    install: install_window::Install,
    updates: update_window::Updates,
    remove: remove_window::Remove,
    clean: clean_window::Clean,
    storage: storage_window::Storage,
) {
    let bridge = window.global::<CloseBridge>();
    bridge.set_keep_text(KEEP_OPEN.into());
    bridge.set_close_text(CLOSE_ANYWAY.into());
    let weak = window.as_weak();
    bridge.on_close_anyway(move || {
        if let Some(window) = weak.upgrade() {
            // The last window is gone, so `run` returns. A window that cannot be hidden stays open.
            let _ = window.hide();
        }
    });
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        let warning = close_warning(
            install.job_running(),
            updates.job_running(),
            remove.job_running(),
            clean.closing(),
        );
        match (weak.upgrade(), warning) {
            (Some(window), Some(warning)) => {
                let bridge = window.global::<CloseBridge>();
                bridge.set_warning(warning.into());
                bridge.set_open(true);
                // The dialog hides the Move to Trash question: it closes, so it cannot come back under a double click.
                storage.close_dialog_opened();
                CloseRequestResponse::KeepWindowShown
            }
            _ => CloseRequestResponse::HideWindow,
        }
    });
}
