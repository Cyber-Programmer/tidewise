# Cleaner fixtures (WBS 8.4, decision 0022)

| File | From | What it shows |
|---|---|---|
| `pacman-cache-listing.txt` | hand-written after a real cache | names, owners, modes; `download-*` leftovers |
| `paccache-scratch.txt` | `paccache -d` on empty files | keep-N takes the installed version's file, counts `.part` |
| `pacman-sc.txt` | `cleaner_pacman_sc.rs` | what `pacman -Sc` keeps and removes |
| `pacman-lock.txt` | `cleaner_pacman_lock.rs` | the cache during a download and after a kill |
| `cache-links.txt`, `cache-is-a-link.txt` | `cleaner_cache_symlinks.rs` | links inside the cache, and a linked `CacheDir` |
| `journal-header.txt`, `journal-vacuum.txt` | `cleaner_journal_vacuum.rs` | header fields; `--vacuum-time` judges by first entry |
| `home-cache-shape.txt`, `proc-in-use.txt` | hand-written after a real home | `~/.cache` shape; open files against memory maps |
| `trash-shape.txt` | hand-written after a real Trash | layout and stale `directorysizes` lines |
| `mountinfo.txt` | hand-written after a real `/proc/self/mountinfo` | one mount of each kind the Trash scan tells apart |

The hand-written ones have **made-up names, sizes and counts**. No file here holds anything from a real journal; the
journal fixtures come from files the container test makes itself. The container outputs are cut from
`tests/container/run.sh cleaner --nocapture` between the `=== FIXTURE` markers.
