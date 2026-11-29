//! A package mirror for measurements and tests that need slow downloads: a small HTTP server on 127.0.0.1 (the test
//! container has no network) with a chosen speed and stall, a timeline it writes into, and throwaway packages to serve.
//! Moved out of `measure_progress.rs` (WBS 6.17).

#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The mirror serves what is under `<BASE>/mirror`.
pub const BASE: &str = "/tmp/measure";

// ---- the timeline ------------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct Timeline {
    pub start: Arc<Mutex<Instant>>,
    pub lines: Arc<Mutex<Vec<String>>>,
}

impl Timeline {
    pub fn new() -> Self {
        Timeline {
            start: Arc::new(Mutex::new(Instant::now())),
            lines: Arc::default(),
        }
    }

    pub fn restart(&self) {
        *self.start.lock().unwrap() = Instant::now();
        self.lines.lock().unwrap().clear();
    }

    pub fn add(&self, source: &str, text: &str) {
        let at = self.start.lock().unwrap().elapsed().as_millis();
        self.lines
            .lock()
            .unwrap()
            .push(format!("{at:>7}  {source:<6} {text}"));
    }
}

// ---- the mirror ---------------------------------------------------------------------------------------------

/// A pause in the middle of one file: after `after` bytes of a path containing `path`, nothing (or one byte every
/// `drip`) for `length`, then the rest at full rate. `before_headers` stalls before the response starts.
#[derive(Clone)]
pub struct Stall {
    pub path: &'static str,
    pub after: usize,
    pub length: Duration,
    pub drip: Option<Duration>,
    pub before_headers: bool,
}

#[derive(Clone)]
pub struct Policy {
    /// Bytes per second, per connection.
    pub rate: usize,
    pub stall: Option<Stall>,
}

pub fn fast() -> Policy {
    Policy {
        rate: 4_000_000,
        stall: None,
    }
}

pub fn at_rate(rate: usize) -> Policy {
    Policy { rate, stall: None }
}

pub struct Mirror {
    pub port: u16,
    policy: Arc<Mutex<Policy>>,
}

impl Mirror {
    pub fn start(name: &'static str, timeline: Timeline) -> Mirror {
        let listener = TcpListener::bind("127.0.0.1:0").expect("no loopback listener");
        let port = listener.local_addr().unwrap().port();
        let policy = Arc::new(Mutex::new(fast()));
        let shared = policy.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let policy = shared.lock().unwrap().clone();
                let timeline = timeline.clone();
                std::thread::spawn(move || serve(name, stream, policy, timeline));
            }
        });
        Mirror { port, policy }
    }

    pub fn set(&self, policy: Policy) {
        *self.policy.lock().unwrap() = policy;
    }
}

/// True once the client has closed its side.
pub fn gone(stream: &mut TcpStream) -> bool {
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => true,
        Ok(_) => false,
        Err(error) => !matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
    }
}

pub fn serve(name: &str, mut stream: TcpStream, policy: Policy, timeline: Timeline) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buffer[..n]),
        }
    }
    let request = String::from_utf8_lossy(&request).into_owned();
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
    let from: usize = request
        .lines()
        .find_map(|line| line.strip_prefix("Range: bytes="))
        .and_then(|range| range.trim_end_matches('-').parse().ok())
        .unwrap_or(0);
    timeline.add(name, &format!("GET {path} from byte {from}"));
    stream
        .set_read_timeout(Some(Duration::from_millis(1)))
        .unwrap();

    let Ok(body) = fs::read(format!("{BASE}/mirror{path}")) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        timeline.add(name, &format!("404 {path}"));
        return;
    };
    let stall = policy.stall.filter(|stall| path.contains(stall.path));
    if let Some(stall) = stall.as_ref().filter(|stall| stall.before_headers) {
        let began = Instant::now();
        while began.elapsed() < stall.length {
            if gone(&mut stream) {
                let ms = began.elapsed().as_millis();
                timeline.add(name, &format!("client closed {path} {ms} ms after asking"));
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    let from = from.min(body.len());
    let status = if from > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}",
            body.len().saturating_sub(1),
            body.len()
        )
    } else {
        "HTTP/1.1 200 OK".to_string()
    };
    let header = format!(
        "{status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len() - from
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }

    // Ten writes a second, or one byte at a time for rates below ten bytes a second.
    let chunk = (policy.rate / 10).max(1);
    let pause = Duration::from_millis((chunk * 1000 / policy.rate.max(1)) as u64);
    let mut at = from;
    let mut stall = stall.filter(|stall| !stall.before_headers && from == 0);
    while at < body.len() {
        if let Some(now) = stall.as_ref().filter(|now| at >= now.after) {
            let began = Instant::now();
            let mut last_byte = Instant::now();
            timeline.add(name, &format!("stall starts on {path} after {at} bytes"));
            while began.elapsed() < now.length {
                if gone(&mut stream) {
                    let since = began.elapsed().as_millis();
                    let quiet = last_byte.elapsed().as_millis();
                    timeline.add(
                        name,
                        &format!(
                            "client closed {path}: {since} ms into the stall, {quiet} ms after the last byte"
                        ),
                    );
                    return;
                }
                if now.drip.is_some_and(|drip| last_byte.elapsed() >= drip) && at < body.len() {
                    if stream.write_all(&body[at..at + 1]).is_err() {
                        break;
                    }
                    at += 1;
                    last_byte = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            timeline.add(name, &format!("stall ends on {path} at byte {at}"));
            stall = None;
            continue;
        }
        let mut end = (at + chunk).min(body.len());
        if let Some(next) = stall.as_ref() {
            end = end.min(next.after.max(at + 1));
        }
        if stream.write_all(&body[at..end]).is_err() || gone(&mut stream) {
            timeline.add(name, &format!("client closed {path} at byte {at}"));
            return;
        }
        at = end;
        std::thread::sleep(pause);
    }
    timeline.add(name, &format!("sent all of {path} ({} bytes)", body.len()));
}

// ---- the repositories ----------------------------------------------------------------------------------------

pub fn run_tool(program: &str, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("{program} did not start: {error}"));
    assert!(
        output.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn random_bytes(count: usize) -> Vec<u8> {
    let mut bytes = vec![0; count];
    File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    bytes
}

/// A package of about `size` bytes (random, so compression changes nothing), put into `repo`'s mirror folder.
pub fn make_package(repo: &str, name: &str, size: usize, install_script: Option<&str>) {
    make_package_of(repo, name, random_bytes(size), install_script);
}

/// A package holding one file with `content`.
pub fn make_package_of(repo: &str, name: &str, content: Vec<u8>, install_script: Option<&str>) {
    let size = content.len();
    let tree = PathBuf::from(format!("{BASE}/build/{name}"));
    fs::create_dir_all(tree.join("usr/share/tidewise-measure")).unwrap();
    fs::write(
        tree.join(format!("usr/share/tidewise-measure/{name}")),
        content,
    )
    .unwrap();
    fs::write(
        tree.join(".PKGINFO"),
        format!(
            "pkgname = {name}\npkgbase = {name}\npkgver = 1.0-1\npkgdesc = measurement\nbuilddate = 0\n\
             size = {size}\narch = any\n"
        ),
    )
    .unwrap();
    let mut members = vec![".PKGINFO"];
    if let Some(script) = install_script {
        fs::write(tree.join(".INSTALL"), script).unwrap();
        members.push(".INSTALL");
    }
    members.push("usr");
    let dir = format!("{BASE}/mirror/{repo}");
    fs::create_dir_all(&dir).unwrap();
    let file = format!("{dir}/{name}-1.0-1-any.pkg.tar.zst");
    let mut args = vec!["-c", "--zstd", "-f", &file, "-C", tree.to_str().unwrap()];
    args.extend(members);
    run_tool("/usr/bin/bsdtar", &args);
    run_tool(
        "/usr/bin/repo-add",
        &["-q", &format!("{dir}/{repo}.db.tar.gz"), &file],
    );
}
