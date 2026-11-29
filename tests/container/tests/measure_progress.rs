//! WBS 6.17, step 0a: what pacman prints, and what it leaves on disk while it downloads, when its output is not a
//! terminal. A measurement, not a test of product code: it asserts nothing about pacman and only prints what it saw.
//!
//! Real pacman as root, inside the Tidewise test container only (`--network=none`: the "mirror" is a small HTTP server
//! on 127.0.0.1 in this process, with a speed and a stall we choose). It takes several minutes, so it does nothing
//! unless it is asked for by name:
//!
//! ```text
//! tests/container/run.sh measure --nocapture
//! ```
//!
//! Each run prints one timeline: pacman's stdout and stderr (written to files, as the helper does), the files in the
//! `download-*` folder, and the server's own events, all in milliseconds from pacman's start.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod common;
mod mirror;
use common::*;
use mirror::*;

/// No run may take longer: pacman is killed and the timeline says so.
const RUN_LIMIT: Duration = Duration::from_secs(150);

const SCRIPT: &str =
    "post_install() {\n  echo 'scriptlet says one'\n  sleep 3\n  echo 'scriptlet says two'\n}\n";

fn make_repositories() {
    make_package("m-core", "m-core-pkg", 2_000, None);
    for (name, size) in [
        ("m-a", 40_000),
        ("m-b", 50_000),
        ("m-c", 60_000),
        ("m-d", 30_000),
        ("m-e", 70_000),
        ("m-slow", 16_000),
    ] {
        make_package("m-extra", name, size, None);
    }
    make_package("m-extra", "m-script", 4_000, Some(SCRIPT));
    make_package("m-multilib", "m-multilib-pkg", 2_000, None);
    // The `.db` names pacman asks for are links to the archives; the mirror just reads through them.

    fs::create_dir_all("/etc/pacman.d/hooks").unwrap();
    for (name, when) in [("pre", "PreTransaction"), ("post", "PostTransaction")] {
        fs::write(
            format!("/etc/pacman.d/hooks/zz-measure-{name}.hook"),
            format!(
                "[Trigger]\nOperation = Install\nType = Package\nTarget = m-script\n\n[Action]\n\
                 Description = Measuring a slow {name} hook...\nWhen = {when}\n\
                 Exec = /usr/bin/sh -c 'echo hook {name} says one; sleep 3; echo hook {name} says two'\n"
            ),
        )
        .unwrap();
    }
}

// ---- one run of pacman ---------------------------------------------------------------------------------------

fn write_conf(path: &str, parallel: u32, mirrors: &[&Mirror]) {
    let mut conf = format!(
        "[options]\nArchitecture = auto\nParallelDownloads = {parallel}\nDownloadUser = alpm\nSigLevel = Never\n"
    );
    for repo in ["m-core", "m-extra", "m-multilib"] {
        conf.push_str(&format!("\n[{repo}]\n"));
        for mirror in mirrors {
            conf.push_str(&format!(
                "Server = http://127.0.0.1:{}/{repo}\n",
                mirror.port
            ));
        }
    }
    fs::write(path, conf).unwrap();
}

/// The files of the `download-*` folders inside `dir`, and the finished files in `dir` itself: `name=size`.
fn listing(dir: &Path) -> String {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return String::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() && name.starts_with("download-") {
            let Ok(inner) = fs::read_dir(entry.path()) else {
                continue;
            };
            for file in inner.flatten() {
                let size = file.metadata().map(|m| m.len()).unwrap_or(0);
                found.push(format!(
                    "download-*/{}={size}",
                    file.file_name().to_string_lossy()
                ));
            }
        } else if meta.is_file() {
            found.push(format!("{name}={}", meta.len()));
        }
    }
    found.sort();
    found.join(" ")
}

/// Runs `pacman <args>` as the helper does (absolute path, cleared environment, stdin null, output to files, own
/// process group) and prints the timeline. `watch` is the folder pacman downloads into.
fn measure(name: &str, timeline: &Timeline, args: &[&str], watch: &Path) {
    let out_path = format!("{BASE}/{name}.out");
    let err_path = format!("{BASE}/{name}.err");
    let mut readers = [
        ("stdout", {
            File::create(&out_path).unwrap();
            File::open(&out_path).unwrap()
        }),
        ("stderr", {
            File::create(&err_path).unwrap();
            File::open(&err_path).unwrap()
        }),
    ];
    let append = |path: &str| fs::OpenOptions::new().append(true).open(path).unwrap();

    timeline.restart();
    let mut child = Command::new("/usr/bin/pacman")
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::from(append(&out_path)))
        .stderr(Stdio::from(append(&err_path)))
        .process_group(0)
        .spawn()
        .expect("pacman did not start");
    let started = Instant::now();
    let mut before = String::new();
    let status = loop {
        let done = child.try_wait().unwrap();
        for (source, reader) in readers.iter_mut() {
            let mut chunk = Vec::new();
            reader.read_to_end(&mut chunk).unwrap();
            if !chunk.is_empty() {
                // Escaped, so `\r`, escape sequences and missing new lines are visible.
                timeline.add(source, &chunk.escape_ascii().to_string());
            }
        }
        let now = listing(watch);
        if now != before {
            timeline.add("files", &now);
            before = now;
        }
        if let Some(status) = done {
            break format!("{status}");
        }
        if started.elapsed() > RUN_LIMIT {
            child.kill().unwrap();
            child.wait().unwrap();
            break "killed by the measurement after its limit".to_string();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    timeline.add("end", &status);
    // Late server events (the client closing a stalled connection) are part of the story.
    std::thread::sleep(Duration::from_millis(500));

    println!("=== FILE {name}.timeline");
    println!("# pacman {}", args.join(" "));
    for line in timeline.lines.lock().unwrap().iter() {
        println!("{line}");
    }
    println!("=== FILE {name}.out");
    print!("{}", String::from_utf8_lossy(&fs::read(&out_path).unwrap()));
    println!("=== FILE {name}.err");
    print!("{}", String::from_utf8_lossy(&fs::read(&err_path).unwrap()));
    println!("=== END");
}

/// A pacman run that only prepares the next measurement: it must work.
fn set_up(args: &[&str]) {
    let output = pacman(args);
    assert!(
        output.status.success(),
        "setting up with {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A fresh database folder (synced at full speed, unless the run measures the sync) and a fresh cache folder.
struct Bench {
    timeline: Timeline,
    a: Mirror,
    b: Mirror,
}

impl Bench {
    fn folders(&self, name: &str) -> (String, String, String) {
        let root = format!("{BASE}/run/{name}");
        let (db, cache) = (format!("{root}/db"), format!("{root}/cache"));
        fs::create_dir_all(&db).unwrap();
        fs::create_dir_all(&cache).unwrap();
        (format!("{root}/pacman.conf"), db, cache)
    }

    /// `-Sw` of `targets` into a new cache, with `policy_a` on mirror A (mirror B, if listed, is always fast).
    fn download(
        &self,
        name: &str,
        parallel: u32,
        two_mirrors: bool,
        policy_a: Policy,
        targets: &[&str],
    ) {
        let (conf, db, cache) = self.folders(name);
        let mirrors: Vec<&Mirror> = if two_mirrors {
            vec![&self.a, &self.b]
        } else {
            vec![&self.a]
        };
        write_conf(&conf, parallel, &mirrors);
        self.a.set(fast());
        self.b.set(fast());
        set_up(&[
            "-Sy",
            "--config",
            &conf,
            "--dbpath",
            &db,
            "--logfile",
            "/dev/null",
        ]);
        self.a.set(policy_a);
        let mut args = vec![
            "-Sw",
            "--noconfirm",
            "--config",
            &conf,
            "--dbpath",
            &db,
            "--cachedir",
            &cache,
            "--logfile",
            "/dev/null",
            "--",
        ];
        args.extend_from_slice(targets);
        measure(name, &self.timeline, &args, Path::new(&cache));
    }

    /// `-Sy` into an empty database folder.
    fn sync(&self, name: &str, parallel: u32, policy_a: Policy) {
        let (conf, db, _) = self.folders(name);
        write_conf(&conf, parallel, &[&self.a]);
        self.a.set(policy_a);
        measure(
            name,
            &self.timeline,
            &[
                "-Sy",
                "--config",
                &conf,
                "--dbpath",
                &db,
                "--logfile",
                "/dev/null",
            ],
            &Path::new(&db).join("sync"),
        );
    }
}

fn stall(path: &'static str, seconds: u64, drip: Option<Duration>) -> Stall {
    Stall {
        path,
        after: 20_000,
        length: Duration::from_secs(seconds),
        drip,
        before_headers: false,
    }
}

fn stalled(path: &'static str, seconds: u64) -> Policy {
    Policy {
        rate: 20_000,
        stall: Some(stall(path, seconds, None)),
    }
}

/// These runs take minutes, so a full container run skips them.
fn asked_for() -> bool {
    let asked = std::env::args().any(|argument| argument.contains("measure"));
    if !asked {
        println!("skipped: ask for it by name (tests/container/run.sh measure --nocapture)");
    }
    asked
}

fn bench() -> Bench {
    let timeline = Timeline::new();
    Bench {
        a: Mirror::start("A", timeline.clone()),
        b: Mirror::start("B", timeline.clone()),
        timeline,
    }
}

/// Do `installing <name>...` lines arrive one by one when no script or hook runs in between? The packages are big and
/// all zeros: quick to download, slow to unpack. The timeline watches the folder they unpack into.
#[test]
#[ignore = "real pacman as root: only inside the test container"]
fn measure_when_the_installing_lines_arrive() {
    assert_inside_the_test_container();
    if !asked_for() {
        return;
    }
    for name in ["m-big1", "m-big2", "m-big3"] {
        make_package_of("m-extra", name, vec![0; 400_000_000], None);
    }
    make_package("m-core", "m-core-pkg", 2_000, None);
    make_package("m-multilib", "m-multilib-pkg", 2_000, None);
    let bench = bench();
    let (conf, _, cache) = bench.folders("install-big");
    write_conf(&conf, 3, &[&bench.a]);
    set_up(&["-Sy", "--config", &conf]);
    fs::create_dir_all("/usr/share/tidewise-measure").unwrap();
    measure(
        "install-big",
        &bench.timeline,
        &[
            "-S",
            "--noconfirm",
            "--ask",
            "66",
            "--config",
            &conf,
            "--cachedir",
            &cache,
            "--",
            "m-big1",
            "m-big2",
            "m-big3",
        ],
        Path::new("/usr/share/tidewise-measure"),
    );
}

#[test]
#[ignore = "real pacman as root: only inside the test container"]
fn measure_what_pacman_shows_while_it_works() {
    assert_inside_the_test_container();
    if !asked_for() {
        return;
    }
    make_repositories();
    let bench = bench();

    println!("=== FILE environment.txt");
    println!(
        "{}",
        String::from_utf8_lossy(&pacman(&["--version"]).stdout)
    );
    for line in fs::read_to_string("/etc/pacman.conf").unwrap().lines() {
        if [
            "ParallelDownloads",
            "DownloadUser",
            "DisableDownloadTimeout",
            "DisableSandbox",
        ]
        .iter()
        .any(|key| line.contains(key))
        {
            println!("/etc/pacman.conf: {line}");
        }
    }
    println!("=== END");

    // What is printed and left on disk.
    bench.sync("sync-slow", 5, at_rate(400));
    bench.download(
        "download-parallel",
        3,
        false,
        at_rate(8_000),
        &["m-a", "m-b", "m-c", "m-d", "m-e"],
    );
    bench.download("download-very-slow", 1, false, at_rate(500), &["m-slow"]);

    // The real run, with a scriptlet and hooks. It uses the container's own database folder (throwaway).
    {
        let (conf, _, cache) = bench.folders("install-hooks");
        write_conf(&conf, 3, &[&bench.a]);
        bench.a.set(fast());
        set_up(&["-Sy", "--config", &conf]);
        bench.a.set(at_rate(20_000));
        measure(
            "install-hooks",
            &bench.timeline,
            &[
                "-S",
                "--noconfirm",
                "--ask",
                "66",
                "--config",
                &conf,
                "--cachedir",
                &cache,
                "--",
                "m-a",
                "m-b",
                "m-script",
            ],
            Path::new(&cache),
        );
    }

    // The low-speed limit: when and how pacman gives up.
    bench.download("stall-15s", 1, false, stalled("m-e-", 15), &["m-e"]);
    bench.download("stall-60s", 1, false, stalled("m-e-", 60), &["m-e"]);
    bench.download("stall-8s", 1, false, stalled("m-e-", 8), &["m-e"]);
    bench.download(
        "stall-15s-next-mirror",
        1,
        true,
        stalled("m-e-", 15),
        &["m-e"],
    );
    bench.download(
        "stall-headers-next-mirror",
        1,
        true,
        Policy {
            rate: 20_000,
            stall: Some(Stall {
                before_headers: true,
                ..stall("m-e-", 60, None)
            }),
        },
        &["m-e"],
    );
    for (name, drip) in [
        ("drip-1-byte-per-5s", Duration::from_secs(5)),
        ("drip-2-bytes-per-s", Duration::from_millis(500)),
    ] {
        bench.download(
            name,
            1,
            false,
            Policy {
                rate: 20_000,
                stall: Some(stall("m-e-", 30, Some(drip))),
            },
            &["m-e"],
        );
    }
    bench.download(
        "stall-one-of-three",
        3,
        false,
        Policy {
            rate: 8_000,
            stall: Some(stall("m-e-", 60, None)),
        },
        &["m-a", "m-b", "m-e"],
    );
    bench.sync(
        "sync-stall",
        5,
        Policy {
            rate: 20_000,
            stall: Some(Stall {
                after: 100,
                ..stall("m-extra.db", 60, None)
            }),
        },
    );
}
