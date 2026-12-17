# SpaceFinder

[![CI](https://github.com/DaniK-51/space-finder/actions/workflows/ci.yml/badge.svg)](https://github.com/DaniK-51/space-finder/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A Windows file explorer built around finding and inspecting the **largest
files** in a directory. Fast parallel scanning, disk-usage visualization and a
SQLite index so the same folder is never scanned twice.

## Features

- **Scanning** of any folder (recursive, parallel, with progress and cancellation)
- **Two sizes**: how much a file weighs and how much it **actually occupies on
  disk** (NTFS compression, sparse files, cloud-offloaded placeholders of
  Yandex.Disk/OneDrive take ~0) with a "size / on disk" metric toggle
- **File table** sorted by name / size / on-disk size / type / date
- **Filters**: name substring, regular expression, minimum size, extension
- **Folder map (treemap)** of what takes the space; click to descend into a subfolder
- **Folder tree** with size bars and percentages
- **Per-extension statistics** with bars; click to filter
- **File details**: both sizes, exact bytes, share of root/folder, date, full
  path, badges and tooltips (offloaded to the cloud / compressed)
- **Explorer integration**: "Reveal in Explorer" (with the file selected), open
  with the default app, copy path
- **Indexing**: every scan is stored in SQLite
  (`%LOCALAPPDATA%\SpaceFinder\index.db`); on startup the latest snapshot is
  shown right away without rescanning, snapshot history is in the dropdown

## Installation

Run `SpaceFinder-Setup-<version>.exe` from the
[Releases](https://github.com/DaniK-51/space-finder/releases) page:

- per-user installation (`%LOCALAPPDATA%\Programs\SpaceFinder`) — **no UAC prompt**
- Start menu shortcuts (and an optional desktop one)
- an Add/Remove Programs entry, so uninstalling is done the standard way
- the uninstaller asks whether to delete the data (scan index); on silent
  uninstall (`uninstall.exe /S`) the data is always kept

## Build

Builds and installers are produced by CI; the repository contains no local
build scripts.

## Usage

1. Run `spacefinder.exe`
2. Press "Select folder…" and pick a directory
3. Wait for the scan — overview and tree on the left, files in the center
4. Click a file row — details and action buttons appear on the right
5. The "Rescan" button refreshes the data; the index keeps the latest snapshot
   of each folder

## Architecture

```
src/
  main.rs        — entry point, application window
  model.rs       — FileEntry, DirAgg, ScanResult, formatting
  scanner.rs     — parallel walk (rayon), progress, cancellation
  jobs.rs        — background jobs: snapshot loading, file list building
  index.rs       — SQLite index: snapshots, files, folder aggregates
  ui/
    mod.rs       — panels: overview, filters, tabs, details
    tree.rs      — folder tree with size bars
    files.rs     — file table (egui_extras)
    treemap.rs   — treemap visualization
```

## Notes

- For symbols (▸▾▲▼☁ etc.) the **Noto Sans Symbols 2** font is bundled under
  the SIL Open Font License 1.1 (`src/fonts/`).
- On-disk size is measured with `GetCompressedFileSizeW`; the metadata query
  does not download cloud files.
- Symlinks and junction points are not followed (cycle protection).
- Hidden/system Windows files are skipped (`$RECYCLE.BIN`,
  `System Volume Information`, hidden attributes).
- The index keeps one (latest) snapshot per folder: a new scan replaces the old
  snapshot; extra ones can be deleted with the "×" button in the list.

## License

The code is distributed under the [MIT License](LICENSE).
Third-party components keep their own licenses; the full texts are collected in
[`licenses/ThirdParty-Licenses.txt`](licenses/ThirdParty-Licenses.txt) and are
installed alongside the program. The bundled Noto Sans Symbols 2 font is under
the SIL Open Font License 1.1 (`src/fonts/OFL.txt`).
