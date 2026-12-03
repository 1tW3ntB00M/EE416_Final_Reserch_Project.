# Windows setup

## Before you start

Install once:

- Git
- Rust via rustup (MSVC toolchain, 1.85 or newer)
- Visual Studio Build Tools, with the "Desktop development with C++" workload
- CMake

Get the shared ODIN web assets. They are not in this repository. Copy the
`assets` folder from the ODIN installation (it contains `odin_server/` and
`odin_cesium/`) into the parent folder of `gsp_server`, so the layout is:

```
ODIN_experimental/
  gsp_server/   <- this repo (git clone)
  assets/       <- copied from ODIN: odin_server/, odin_cesium/
```

The setup script fails with a "missing source" message if this step is skipped.

## Setup

From the `gsp_server` folder, in PowerShell:

```powershell
.\setup-windows.ps1
```

The script is safe to re-run. It:

1. checks prerequisites,
2. clones `odin-rs` into the parent folder if it's missing,
3. creates links to the shared ODIN configs and assets (`setup-links.ps1`),
4. bootstraps vcpkg and installs GDAL, which can take 20 to 60 minutes the first time,
5. sets the GDAL environment variables,
6. runs `cargo check`. Use `.\setup-windows.ps1 -SkipBuild` to skip this.

Open a new terminal afterwards.

## Run

```powershell
cd gsp_server
cargo run
```

`.cargo/config.toml` sets `ODIN_ROOT` to the `gsp_server` folder, so configs and
assets are found without `launch.sh`.

## Notes

* Don't build the whole `odin-rs` workspace on Windows. It contains a Unix-only
  socket call. Build `gsp_server` instead.
* Don't set `GDAL_VERSION` to `0.12.0`. That's the Rust crate version. The script sets
  the real GDAL library version (for example `3.12.4`).
* If you have a GISInternals GDAL install, the setup script removes the `GDAL_HOME`
  variable, since it breaks linking.
* If the GDAL DLL isn't found when you run `cargo run` in a new terminal, add it to the
  path for that session:
  `$env:PATH = "<parent>\vcpkg\installed\x64-windows\bin;$env:PATH"`.
