#![no_main]

use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Output};

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // The first byte is the exit code; the rest is stdout and stderr, split at the first NUL byte.
    let Some((&code, rest)) = data.split_first() else {
        return;
    };
    let mut streams = rest.splitn(2, |&byte| byte == 0);
    let output = Output {
        status: ExitStatus::from_raw(i32::from(code % 3) << 8),
        stdout: streams.next().unwrap_or_default().to_vec(),
        stderr: streams.next().unwrap_or_default().to_vec(),
    };
    let path = Path::new("/usr/lib/modules/1/pkgbase");
    match tidewise_pacman::judge_owner(&output, path) {
        // An owner is one package name from a successful run; "nobody" only from the failed one.
        Ok(Some(name)) => {
            assert!(tidewise_names::is_valid_package_name(&name));
            assert_eq!(output.status.code(), Some(0));
        }
        Ok(None) => {
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
        }
        Err(_) => {}
    }
});
