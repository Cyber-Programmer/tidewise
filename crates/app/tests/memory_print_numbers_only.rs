//! What holds the memory of Storage after a folder is browsed (WBS 9.10). Prints numbers only: no names, no paths.
//! It runs the real code of the screen without a window on the desktop: the drive scan, the folder reads on their own
//! threads, the model, the fill of the Slint models, and Slint's software renderer drawing the screen into a buffer
//! after every step (so its glyph and layout caches are in the numbers). What a real window adds (the window system's
//! own buffers) and the other renderer are not; the commands that measure the real window, with both renderers, are in
//! the progress log.
//!
//! `TIDEWISE_MEASURE_DIR=<a folder with 1,668 items> cargo test --release -p tidewise-app --test
//! memory_print_numbers_only -- --ignored --nocapture`
//!
//! Run it again with `GLIBC_TUNABLES=glibc.malloc.arena_max=1` and others to see what the allocator does.

use slint::ComponentHandle;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, WindowAdapter};
use std::rc::Rc;

struct Software(Rc<MinimalSoftwareWindow>);

impl Platform for Software {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

include!(concat!(env!("OUT_DIR"), "/main_with_debug.rs"));

#[path = "../src/storage_fill.rs"]
mod storage_fill;

use slint::Model;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime};

use tidewise_app::storage_browse::BrowsePress;
use tidewise_app::storage_model::{Listed, ListedDrive, StorageModel, Work, mounting_of};
use tidewise_app::storage_view::Press;
use tidewise_core::disk_scan::Limits;
use tidewise_core::drive_check::{Machine, RealMachine};
use tidewise_core::drive_scan::{
    DriveScanRequest, known_folders, main_point, resolve_home, start_drive_scan,
};
use tidewise_core::drives::{device_behind, look_at_drives, plan_drives, system_look};
use tidewise_core::folder_read::{ReadRequest, start_folder_read};
use tidewise_core::mountinfo::{parse_mount_details, reachable};
use tidewise_core::scan_plan::plan_scan;
use tidewise_core::trash::LOOK_LIMIT;

/// A number from a line like `Pss:   1234 kB`.
fn rollup(key: &str) -> u64 {
    let text = fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    text.lines()
        .find_map(|line| {
            line.strip_prefix(key)?
                .trim()
                .strip_suffix("kB")?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

/// Resident kB of the main heap (`[heap]`) and of anonymous mappings that are not it (the other arenas, big blocks).
fn heap_and_anonymous() -> (u64, u64) {
    let text = fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    let (mut heap, mut anonymous) = (0, 0);
    let mut kind = 0; // 0 other, 1 heap, 2 anonymous
    for line in text.lines() {
        let first = line.split_whitespace().next().unwrap_or("");
        if first.contains('-') && first.chars().next().is_some_and(|c| c.is_ascii_hexdigit()) {
            let fields = line.split_whitespace().count();
            kind = if line.ends_with("[heap]") {
                1
            } else if fields == 5 {
                2
            } else {
                0
            };
        } else if let Some(rest) = line.strip_prefix("Rss:") {
            let value: u64 = rest
                .trim()
                .strip_suffix("kB")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            match kind {
                1 => heap += value,
                2 => anonymous += value,
                _ => {}
            }
        }
    }
    (heap, anonymous)
}

fn threads() -> u64 {
    let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines()
        .find_map(|line| line.strip_prefix("Threads:")?.trim().parse().ok())
        .unwrap_or(0)
}

fn measure(step: &str, note: &str) {
    let (heap, anonymous) = heap_and_anonymous();
    println!(
        "step {step:<28} pss_kb {:>7} private_dirty_kb {:>7} anonymous_kb {:>7} heap_rss_kb {:>7} other_anon_rss_kb {:>7} threads {} {note}",
        rollup("Pss:"),
        rollup("Private_Dirty:"),
        rollup("Anonymous:"),
        heap,
        anonymous,
        threads(),
    );
}

fn listed(machine: &RealMachine) -> (Listed, Vec<u8>) {
    let text = fs::read("/proc/self/mountinfo").unwrap_or_default();
    let table = reachable(parse_mount_details(&text));
    let home = resolve_home(std::env::var_os("HOME").as_deref());
    let listing = plan_drives(table.clone(), &device_behind, home.as_deref());
    let listing = look_at_drives(
        listing,
        system_look("/sys".into(), "/run/udev/data".into()),
        LOOK_LIMIT,
    );
    let home_mount = home.as_deref().and_then(|home| {
        table
            .iter()
            .filter(|mount| home.starts_with(&mount.mount.point))
            .max_by_key(|mount| mount.mount.point.as_os_str().len())
            .map(|found| found.mount.point.clone())
    });
    let drives = listing
        .drives
        .into_iter()
        .filter_map(|drive| {
            let plan = plan_scan(&drive, &table, home.as_deref());
            let point = main_point(drive.role, &plan.scans, home_mount.as_deref())?;
            let main = plan
                .scans
                .iter()
                .map(|planned| &planned.mount)
                .find(|mount| mount.mount.point == point)
                .or(drive.mounts.first())?;
            let unique = machine.mount_ids(point).and_then(|(_, unique)| unique);
            let mounting = mounting_of(&drive, main, unique);
            Some(ListedDrive { drive, mounting })
        })
        .collect();
    (
        Listed {
            drives,
            left_out: listing.left_out,
            home,
        },
        text,
    )
}

fn scan_request(drive: ListedDrive) -> DriveScanRequest {
    let table = reachable(parse_mount_details(
        &fs::read("/proc/self/mountinfo").unwrap_or_default(),
    ));
    let home = resolve_home(std::env::var_os("HOME").as_deref());
    let plan = plan_scan(&drive.drive, &table, home.as_deref());
    let known = home
        .as_deref()
        .map(|home| known_folders(home, std::env::var_os("XDG_DATA_HOME").as_deref()))
        .unwrap_or_default();
    DriveScanRequest {
        drive: drive.drive,
        plan,
        table,
        known,
        limits: Limits::default(),
        progress_every: 4_096,
        machine: Arc::new(RealMachine { sys: "/sys".into() }),
        now: SystemTime::now(),
        uid: tidewise_app::job_look::this_user().unwrap_or(0),
    }
}

/// Reads `folder` as the screen does (its own thread, joined here) and gives the model every event.
fn read_into(model: &mut StorageModel, work: &[Work], folder: &Path) -> usize {
    let Some((number, mut ask)) = work.iter().find_map(|work| match work {
        Work::Read { number, ask } => Some((*number, (**ask).clone())),
        _ => None,
    }) else {
        return 0;
    };
    ask.folder = folder.to_path_buf();
    let table = reachable(parse_mount_details(
        &fs::read("/proc/self/mountinfo").unwrap_or_default(),
    ));
    let request = ReadRequest {
        drive: ask.drive,
        folder: ask.folder,
        table,
        drives: ask.drives,
        same: ask.same,
        skips: ask.skips,
        left_out: ask.left_out,
        known: ask.known,
        mount_sizes: ask.mount_sizes,
        machine: Arc::new(RealMachine { sys: "/sys".into() }),
        pin: ask.pin.0,
    };
    let events =
        start_folder_read(request, Arc::new(AtomicBool::new(false)), Box::new(|| {})).finish();
    let mut rows = 0;
    for event in events {
        model.read_event(number, event);
        rows = model.view().browse.map_or(rows, |browse| browse.rows.len());
    }
    rows
}

#[test]
#[ignore = "reads the whole machine; run by hand in release"]
fn memory_of_browsing_numbers_only() {
    let (width, height) = (1040_u32, 520_u32);
    let software = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Software(software.clone()))).expect("one platform");
    let window = MainWindow::new().expect("the window");
    software.set_size(slint::PhysicalSize::new(width, height));
    window
        .window()
        .set_size(slint::LogicalSize::new(width as f32, height as f32));
    window.global::<NavBridge>().set_current(Screen::Storage);
    let mut buffer = vec![Rgb565Pixel(0); (width * height) as usize];
    let lists = storage_fill::Lists::default();
    let bridge = window.global::<StorageBridge>();
    storage_fill::install(&bridge, &lists);
    storage_fill::install_dropdown(&window.global::<DropdownPlace>());
    let mut before = None;
    let mut paint = |model: &StorageModel| {
        let view = model.view();
        storage_fill::fill(
            &window.global::<StorageBridge>(),
            &lists,
            &view,
            before.as_ref(),
        );
        before = Some(view);
        // Drawn as a window would be: layout, text, and the renderer's caches.
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
        }
        software.request_redraw();
        software.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width as usize);
        });
    };
    measure("start", "");

    let machine = RealMachine { sys: "/sys".into() };
    let mut model = StorageModel::new();
    let number = match model.opened().first() {
        Some(Work::List { number, .. }) => *number,
        _ => panic!("a list was asked for"),
    };
    let (drives, text) = listed(&machine);
    let work = model.listed(number, drives, text);
    paint(&model);
    let Some((scan_number, drive)) = work.iter().find_map(|work| match work {
        Work::Scan { number, drive } => Some((*number, (**drive).clone())),
        _ => None,
    }) else {
        panic!("no drive to scan");
    };
    measure("drives listed", "");
    let begun = Instant::now();
    let result = start_drive_scan(scan_request(drive), Arc::new(AtomicBool::new(false))).finish();
    model.finished_at(scan_number, result, "15:40".to_string());
    paint(&model);
    measure(
        "scanned",
        &format!("scan_ms {}", begun.elapsed().as_millis()),
    );

    // The folder to measure: the one given, else the first with the most entries under /usr/lib.
    let given = std::env::var_os("TIDEWISE_MEASURE_DIR").map(PathBuf::from);
    let folder = given.unwrap_or_else(|| PathBuf::from("/usr/lib"));
    let work = model.press(Press::BrowseHome);
    let rows = read_into(&mut model, &work, &folder);
    paint(&model);
    measure("folder open", &format!("rows {rows}"));

    model.browse_press(BrowsePress::Back);
    paint(&model);
    measure(
        "left the folder",
        &format!(
            "rows_still_in_the_screen_model {}",
            lists.browse_rows.row_count()
        ),
    );
    // What the screen's own list still holds, emptied by hand: is that where the memory stays?
    lists.browse_rows.set_vec(Vec::new());
    paint(&model);
    measure("screen rows emptied by hand", "");

    // Many folders one after another: each is opened, drawn and left.
    let mut folders: Vec<PathBuf> = fs::read_dir("/usr/share")
        .map(|read| {
            read.flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default();
    folders.sort();
    folders.truncate(50);
    for (index, folder) in folders.iter().enumerate() {
        let work = model.press(Press::BrowseHome);
        read_into(&mut model, &work, folder);
        paint(&model);
        model.browse_press(BrowsePress::Back);
        paint(&model);
        if matches!(index + 1, 1 | 10 | 25 | 50) {
            measure(&format!("after {} more folders", index + 1), "");
        }
    }

    // The same folder 50 more times: does it grow when nothing new is read?
    for _ in 0..50 {
        let work = model.press(Press::BrowseHome);
        read_into(&mut model, &work, &folder);
        paint(&model);
        model.browse_press(BrowsePress::Back);
        paint(&model);
    }
    measure("same folder 50 times", "");

    // A folder that could not be read leaves browsing open: leave it, so the tab can show.
    for _ in 0..3 {
        if model.view().browse.is_some() {
            model.browse_press(BrowsePress::Back);
        }
    }
    model.choose_tab(1);
    paint(&model);
    let rows = model.view().largest.map_or(0, |largest| largest.rows.len());
    measure("largest files open", &format!("rows {rows}"));
}
