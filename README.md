# Scout

All-in-one Windows NTFS file search, WizTree-style cushion treemap, duplicate finder, and dev cache cleaner. Built with pure Rust (`egui` + `glow`, zero WebView2).

## Highlights

- **Fast drive indexing**: Uses direct NTFS `$MFT` reading (`ntfs-reader`) when elevated, with automatic fallback to parallel `rayon` + `walkdir` scanning.
- **Nested cushion treemap**: Interactive squarified treemap with hover tooltips, click-to-zoom into folders, and click-to-reveal files in Explorer.
- **Cached instant search**: Zero-allocation case-insensitive search with result caching and extension filters.
- **3-stage duplicate finder**: Size grouping, `4 KB` head hash, `64 KB` pre-check (for files over `128 KB`), and full `BLAKE3` verification.
- **Krokiet-style cleanup tabs**: Empty folders, 0-byte files, temp/junk files, broken symlinks, and integrated Sweep dev/AI cache cleanup with Recycle Bin deletion.
- **Offline typography**: Bundled `Instrument Sans` and `Geist Mono` fonts.

## Tech Stack

- Rust, `eframe` / `egui` (`glow` backend), `ntfs-reader`, `blake3`, `rayon`, `walkdir`, `trash`, `windows-sys`

## Notes

`build.rs` embeds a `requireAdministrator` manifest so direct NTFS `$MFT` scanning works out of the box. Use `cargo test --no-run` when compiling tests from a non-elevated shell.

## Build from Source

```powershell
cargo test --no-run
cargo build --release
```

The release binary is output to `target/release/scout.exe` (around 5.2 MB).
