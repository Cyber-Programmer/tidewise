#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_helper::output::{
    count_not_installed, installed_names, is_lock_failure, parse_print, parse_print_sized,
    removed_names, same_transaction,
};
use tidewise_helper_protocol::{MAX_TRANSACTION, TransactionItem, is_valid_transaction_item};

// What the helper reads from pacman's output (outside data): the `--print` lines, the lock messages and the `pacman -Q`
// list. The runner decodes bytes lossily, so the parsers only ever see valid text; invalid UTF-8 is skipped here.
// Ok and Err are both fine; a panic, a hang, or a broken promise below is a bug.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };

    // The size column (decision 0019): every line has one. The sized reader accepts exactly what the plain one does,
    // with the same items, and a list written back with sizes of 0 gives a total of 0.
    match (parse_print(text), parse_print_sized(text)) {
        (Ok(items), Ok(sized)) => {
            assert_eq!(items, sized.items, "the two readers disagree");
            let with_sizes: String = sized
                .items
                .iter()
                .map(|i| format!("{}/{} {} 0\n", i.repo, i.name, i.version))
                .collect();
            assert_eq!(
                parse_print_sized(&with_sizes).map(|p| p.download_total),
                Ok(0)
            );
        }
        (Err(a), Err(b)) => assert_eq!(a, b),
        (a, b) => panic!("the two readers disagree: {a:?} {b:?}"),
    }

    if let Ok(items) = parse_print(text) {
        assert!(items.len() <= MAX_TRANSACTION, "too many lines accepted");
        assert!(
            items.iter().all(is_valid_transaction_item),
            "an invalid line was accepted"
        );
        assert!(
            same_transaction(&items, &items),
            "a list differs from itself"
        );

        // Printing the items back gives text that parses to the same items.
        let again: String = items
            .iter()
            .map(|i| format!("{}/{} {} 0\n", i.repo, i.name, i.version))
            .collect();
        assert_eq!(
            parse_print(&again).as_ref(),
            Ok(&items),
            "did not round-trip"
        );

        // Everything listed is "installed" according to its own `name version` listing.
        let listing: String = items
            .iter()
            .map(|i| format!("{} {}\n", i.name, i.version))
            .collect();
        assert_eq!(count_not_installed(&items, &listing), 0);
    }

    // The same text as a `pacman -Q` answer or an error text: never a panic.
    let confirmed = [TransactionItem {
        repo: "extra".to_string(),
        name: "vim".to_string(),
        version: "9.1-1".to_string(),
    }];
    assert!(count_not_installed(&confirmed, text) <= 1);
    let _ = is_lock_failure(text);

    // The `pacman -Q` snapshots (5.3c): the same text as a "before" list, and as an "after" list with some lines gone.
    let names = installed_names(text);
    assert!(
        removed_names(text, text).is_empty(),
        "a list differs from itself"
    );
    let thinned: String = text
        .split('\n')
        .enumerate()
        .filter(|(index, _)| index % 3 != 0)
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    let removed = removed_names(text, &thinned);
    let still_there = installed_names(&thinned);
    for name in &removed {
        assert!(names.contains(name), "removed a name that was never listed");
        assert!(
            !still_there.contains(name),
            "removed a name that is still listed"
        );
    }
    let mut unique = removed.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), removed.len(), "a name reported twice");
    // Against an empty list everything that was listed is removed, each name once.
    let mut everything = names.clone();
    everything.sort_unstable();
    everything.dedup();
    let mut gone = removed_names(text, "");
    gone.sort_unstable();
    assert_eq!(gone, everything);
});
