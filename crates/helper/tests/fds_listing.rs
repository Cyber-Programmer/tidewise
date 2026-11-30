//! `read_fd_entries` against the real `/proc/self/fd` of this process (6.19).
//!
//! **This file holds one test only, on purpose.** The function lists the descriptors and then reads each link. If
//! another thread closes one in between, the link is gone and the read fails with "No such file or directory". Inside
//! the library's test binary other tests did exactly that. A file in `tests/` is its own process, and with a single
//! test nothing else here opens or closes descriptors while it lists. A second test in this file brings the race back.
//!
//! The function itself is right to fail then: the helper calls it before it starts any thread.

use tidewise_helper::fds::read_fd_entries;

#[test]
fn the_real_listing_has_the_standard_descriptors_and_its_own_listing_descriptor() {
    let entries = read_fd_entries().unwrap();
    for fd in 0..=2 {
        assert!(entries.iter().any(|e| e.0 == fd), "fd {fd} missing");
    }
    let listing = format!("/proc/{}/fd", std::process::id());
    assert!(
        entries.iter().any(|e| e.0 > 2 && e.1 == listing),
        "the listing's own descriptor was not seen: {entries:?}"
    );
}
