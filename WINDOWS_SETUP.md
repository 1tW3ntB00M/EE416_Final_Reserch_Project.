# Windows setup

Prerequisites (install once): Git, Rust via rustup (MSVC toolchain, 1.85+),
VS Build Tools "Desktop development with C++", CMake.

## Layout

The server expects these sibling folders. Only `gsp_server` is a clone of this
repository; the others are set up next to it.

```
ODIN_experimental/
  gsp_server/   <- this repo
  odin-rs/      <- git clone https://github.com/ODIN-fire/odin-rs (required by [patch] in Cargo.toml)
  assets/       <- shared ODIN web assets (odin_server/, odin_cesium/)
  vcpkg/        <- created by setup-windows.ps1 (GDAL, x64-windows)
```

`assets/` is the shared web-asset folder from the ODIN installation. It isn't part
of this repo, so copy it in alongside `gsp_server` before running the links step.

## Setup

1. Move aside any existing plain folders `gsp_server/configs/odin_server` and
   `gsp_server/configs/odin_cesium` (and the matching `gsp_server/assets/` ones).
   The setup creates junctions at those paths and won't overwrite real folders.
2. From `gsp_server`, run:

   ```powershell
   .\setup-windows.ps1
   ```

   This is idempotent and does, in order: checks prerequisites, clones `odin-rs`
   if missing, creates the shared-asset junctions (via `setup-links.ps1`), bootstraps
   vcpkg and installs `gdal:x64-windows` if missing, sets the `GDAL_*` variables for
   the current session and for future terminals, and runs `cargo check`.
   Use `-SkipBuild` to skip the check.
3. Open a new terminal, then run the server:

   ```powershell
   cd gsp_server
   $env:GSP_HTTP_TOKEN = "<token>"
   cargo run
   ```

   `.cargo/config.toml` sets `ODIN_ROOT` to the `gsp_server` folder, so configs and
   assets are found without `launch.sh`.

## Notes

* `GSP_HTTP_TOKEN` must be set before the server starts. There is no default.
* `setup-windows.ps1` only sets up the environment; it doesn't change `odin-rs`.
  The `gdal-sys` build uses the local patch in `vendor/`, so no edit to `odin-rs` is needed.
* Delete the user-level `GDAL_HOME` variable if you have a GISInternals install,
  since it hijacks linking. The setup script removes it.
* Each new terminal needs the GDAL DLL folder on `PATH` if the setup didn't persist it:
  `$env:PATH = "<ODIN>\vcpkg\installed\x64-windows\bin;$env:PATH"`.
* Don't build the whole `odin-rs` workspace on Windows: `gpshub` uses a Unix-only
  socket call. Build `gsp_server` instead.
* Don't set `GDAL_VERSION` to `0.12.0`; that's the Rust crate version. The script sets
  the real library version (for example `3.12.4`).
