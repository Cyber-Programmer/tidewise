//! Keeping a job alive through logout, reboot and suspend (decision 0012, threat model 46, WBS 6.18).
//!
//! **Not built yet:** these are stubs, so that the tests below fail on what they assert.

use std::ffi::{OsStr, OsString};
use std::io;
use std::process::{Command, ExitStatus};

/// Makes the transient scope.
pub const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
/// Holds the block lock while the inner helper runs.
pub const SYSTEMD_INHIBIT: &str = "/usr/bin/systemd-inhibit";
/// Set for the inner helper. It can only make a helper refuse, never skip the protection.
pub const JOB_MARKER: &str = "TIDEWISE_JOB";

/// What `main` found out about where this helper runs.
#[derive(Debug)]
pub struct System {
    /// The text of `/proc/self/cgroup`.
    pub cgroup: io::Result<String>,
    /// `TIDEWISE_JOB` is set: an outer helper started this one.
    pub marker: bool,
    /// `/run/systemd/system` is a folder (what `sd_booted` looks at).
    pub systemd: bool,
    /// `/run/.containerenv` exists.
    pub container: bool,
}

/// What a helper does about the protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// It is in its job scope: run the job.
    Protected,
    /// Start the job scope and wait for it.
    Start,
    /// No systemd, in a container: run the job here, unprotected, and say so.
    InPlace,
    /// Do not run the job.
    Refuse,
}

/// Decision 0012, "Where the helper finds itself".
pub fn placement(_system: &System) -> Placement {
    Placement::Protected
}

/// The scope of the job started by the outer helper with this process id.
pub fn unit_name(_pid: u32) -> String {
    String::new()
}

/// A program with its arguments as a list, a cleared environment plus exactly `environment`, in `/`, in a process
/// group of its own, with the three standard streams inherited.
#[expect(
    clippy::disallowed_methods,
    reason = "the helper's second place that starts a program: systemd-run by absolute path, argument list, cleared environment, no shell (golden rule 3, decision 0012)"
)]
fn launch_command(
    program: &str,
    arguments: &[OsString],
    _environment: &[(&str, String)],
) -> Command {
    let mut command = Command::new(program);
    command.args(arguments);
    command
}

/// The command the outer helper runs (decision 0012, "Decision").
pub fn job_command(_pid: u32, _summary: &OsStr, _caller: Option<u32>) -> Command {
    launch_command("", &[], &[])
}

/// The outer helper's exit code: its child's own, or 1 if the child was killed by a signal.
pub fn exit_code_of(_status: ExitStatus) -> u8 {
    0
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    const APP_CGROUP: &str =
        "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.service\n";
    const JOB_CGROUP: &str = "0::/system.slice/tidewise-job-4021.scope\n";

    fn system(cgroup: &str, marker: bool, systemd: bool, container: bool) -> System {
        System {
            cgroup: Ok(cgroup.to_string()),
            marker,
            systemd,
            container,
        }
    }

    #[test]
    fn only_a_cgroup_that_is_exactly_the_job_scope_is_protected() {
        for marker in [false, true] {
            assert_eq!(
                placement(&system(JOB_CGROUP, marker, true, false)),
                Placement::Protected
            );
        }
        for text in [
            "",
            APP_CGROUP,
            "0::/system.slice/tidewise-job-.scope\n",
            "0::/system.slice/tidewise-job-x.scope\n",
            "0::/system.slice/tidewise-job-12x.scope\n",
            "0::/system.slice/tidewise-job-12.service\n",
            "0::/system.slice/tidewise-job-12.scope/sub\n",
            "0::/system.slice/a-tidewise-job-12.scope\n",
            "0::/user.slice/tidewise-job-12.scope\n",
            "0::/system.slice/tidewise-job-12.scope \n",
            " 0::/system.slice/tidewise-job-12.scope\n",
            "1:name=systemd:/system.slice/tidewise-job-12.scope\n",
            "0::/system.slice/tidewise-job-12.scope\n0::/\n",
        ] {
            assert_eq!(
                placement(&system(text, false, true, false)),
                Placement::Start,
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_helper_outside_the_scope_on_a_systemd_system_starts_it() {
        // The container mark changes nothing where systemd runs.
        for container in [false, true] {
            assert_eq!(
                placement(&system(APP_CGROUP, false, true, container)),
                Placement::Start
            );
        }
        let unreadable = System {
            cgroup: Err(io::Error::from(io::ErrorKind::NotFound)),
            marker: false,
            systemd: true,
            container: false,
        };
        assert_eq!(placement(&unreadable), Placement::Start);
    }

    #[test]
    fn a_marked_helper_outside_the_scope_is_refused_never_started_again() {
        for (systemd, container) in [(true, false), (true, true), (false, true), (false, false)] {
            assert_eq!(
                placement(&system(APP_CGROUP, true, systemd, container)),
                Placement::Refuse,
                "systemd {systemd}, container {container}"
            );
        }
    }

    #[test]
    fn without_systemd_the_test_container_runs_in_place() {
        assert_eq!(
            placement(&system("0::/\n", false, false, true)),
            Placement::InPlace
        );
    }

    #[test]
    fn without_systemd_and_without_the_container_mark_it_is_refused() {
        assert_eq!(
            placement(&system("0::/\n", false, false, false)),
            Placement::Refuse
        );
    }

    /// What `systemd-run` would rewrite by default (`${X}`, `$$`, a lone `$`) and bytes that are not UTF-8: the summary
    /// is passed on as it came.
    const SUMMARY: &[u8] = b"install extra/a ${X} $$ $ \xff (1 package)";

    #[test]
    fn the_job_command_is_exactly_this_program_and_argument_list() {
        let command = job_command(4021, OsStr::from_bytes(SUMMARY), Some(1000));
        assert_eq!(command.get_program(), "/usr/bin/systemd-run");
        let arguments: Vec<&[u8]> = command.get_args().map(OsStr::as_bytes).collect();
        let expected: [&[u8]; 16] = [
            b"--scope",
            b"--quiet",
            b"--collect",
            b"--no-ask-password",
            // Without it the inner helper would not get the summary the password dialog showed.
            b"--expand-environment=no",
            b"--unit=tidewise-job-4021",
            b"--description=Tidewise package job",
            b"--property=OOMPolicy=continue",
            b"--",
            b"/usr/bin/systemd-inhibit",
            b"--what=shutdown:sleep",
            b"--mode=block",
            b"--who=Tidewise",
            b"--why=Installing or updating packages. Please wait until it has finished.",
            b"--",
            b"/usr/lib/tidewise/tidewise-helper",
        ];
        let mut expected = expected.to_vec();
        expected.push(SUMMARY);
        assert_eq!(arguments, expected);
        assert_eq!(command.get_current_dir(), Some(std::path::Path::new("/")));
        assert_eq!(unit_name(4021), "tidewise-job-4021.scope");
    }

    #[test]
    fn the_job_command_sets_exactly_this_environment() {
        let set = |caller| {
            let command = job_command(1, OsStr::new("x"), caller);
            command
                .get_envs()
                .map(|(key, value)| {
                    (
                        key.to_string_lossy().into_owned(),
                        value.map(|v| v.to_string_lossy().into_owned()),
                    )
                })
                .collect::<Vec<_>>()
        };
        let pair = |key: &str, value: &str| (key.to_string(), Some(value.to_string()));
        // `get_envs` lists them by name.
        assert_eq!(
            set(Some(1000)),
            [
                pair("LC_ALL", "C"),
                pair("PKEXEC_UID", "1000"),
                pair("TIDEWISE_JOB", "1")
            ]
        );
        assert_eq!(set(None), [pair("LC_ALL", "C"), pair("TIDEWISE_JOB", "1")]);
    }

    #[test]
    fn nothing_of_the_outer_helpers_environment_is_passed_on() {
        // The test process has a PATH and more of its own.
        let output = launch_command("/usr/bin/env", &[], &[("LC_ALL", "C".to_string())])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "LC_ALL=C\n");
    }

    #[test]
    fn the_job_starts_in_a_process_group_of_its_own() {
        let output = launch_command("/usr/bin/cat", &[OsString::from("/proc/self/stat")], &[])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        // `pid (comm) state ppid pgrp ...`
        let pid = text.split(' ').next().unwrap();
        let group = text.rsplit(')').next().unwrap().split_whitespace().nth(2);
        assert_eq!(group, Some(pid), "{text}");
    }

    #[test]
    fn the_jobs_exit_code_comes_back_and_a_signal_death_is_1() {
        // A wait status holds an exit code in its second byte, and a signal number in its first.
        for code in [0u8, 1, 2, 126] {
            let status = ExitStatus::from_raw(i32::from(code) << 8);
            assert_eq!(exit_code_of(status), code);
        }
        for signal in [9, 15] {
            assert_eq!(exit_code_of(ExitStatus::from_raw(signal)), 1);
        }
    }
}
