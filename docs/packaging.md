# Native packaging

The packaging scripts use `cargo-guic 0.2.0` and
[`app/muxt/Guic.toml`](../app/muxt/Guic.toml). Run them on the matching operating
system with the [build prerequisites](../README.md#prerequisites) installed.
They produce unsigned local packages. Signing, notarization, installation, and
publication are separate manual steps.

Install the packaging tool:

```sh
cargo install cargo-guic --version 0.2.0 --locked
```

`--inspect` resolves configuration; `--check` checks prerequisites. Neither
builds or packages the application. Without either flag, the scripts check
prerequisites and then build. PowerShell uses `-Inspect` and `-Check`.

## macOS

The default formats are `.app` and `.dmg` for the host architecture:

```sh
./scripts/package-macos.sh --check
./scripts/package-macos.sh
./scripts/package-macos.sh --formats app
```

For a Universal Binary, install both Rust targets:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
./scripts/package-macos.sh --target universal-apple-darwin
```

Native dependencies must also support both architectures. The configuration does
not specify a minimum macOS version. Check the resulting binary's deployment
metadata and test it on the intended minimum OS before distribution.

## Windows

Use a PowerShell session with the Visual Studio C++ MSVC environment and Windows
SDK initialized. `link.exe` and `dumpbin.exe` must be on `PATH`. NSIS is the
default format; MSI and MSIX are optional:

```powershell
./scripts/package-windows.ps1 -Check
./scripts/package-windows.ps1
./scripts/package-windows.ps1 -Formats nsis,msi
./scripts/package-windows.ps1 -Formats msix
```

Use `-Target x86_64-pc-windows-msvc` or `-Target aarch64-pc-windows-msvc` on a
matching native host. MSI requires x64 with these scripts. MSIX requires
`makeappx.exe` from the Windows SDK. The packager may download installer tools
into its cache. OpenSSH Client is a runtime dependency and is not bundled.

For Store distribution, set the application identifier and MSIX publisher fields
in `Guic.toml` to the registered product identity. The checked-in identity has
not been verified for Store submission. Sideloaded MSIX packages need a trusted
signature whose certificate subject matches `msix-publisher`. Stable Cargo
versions map to four-part MSIX versions; prerelease/build versions need an
explicit `msix-version` in `[backend.cargo-packager]`.

## Linux

The default formats are deb and AppImage:

```sh
./scripts/package-linux.sh --check
./scripts/package-linux.sh
./scripts/package-linux.sh --formats deb
./scripts/package-linux.sh --formats appimage
```

Use a native GNU toolchain on the oldest distribution you intend to support.
Building on a newer system does not lower the binary's glibc requirements.
AppImage packaging requires Bash and the tools reported by `--check`; the
backend downloads AppImage tooling as needed.

The Debian package declares its runtime dependencies in `Guic.toml`. Check them
against the target distribution and the binary's imported libraries. AppImage
users need OpenSSH on the host for SSH/SFTP.

## Configuration and output

The package version comes from the Cargo workspace. The application identifier
is `com.foctal.muxt`. Keep it stable for upgrades. If changing
[`packaging/icon.svg`](../packaging/icon.svg), update the corresponding square
RGBA [`packaging/icon.png`](../packaging/icon.png) used by the packager.

The scripts use locked dependency resolution and respect `CARGO_TARGET_DIR`.
Cargo-guic prints JSON reports with artifact paths, normally below `target/guic`.
Use those paths rather than assuming installer filenames. A nonzero exit or
incomplete report indicates failure even if output files exist.

Successful packaging does not verify installation. Test launch, upgrade,
uninstall, and preservation of user data on each target OS.
