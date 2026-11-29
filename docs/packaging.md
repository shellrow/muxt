# Native packaging

Use the same source revision on all three machines. Install the
[build prerequisites](../README.md#prerequisites) and run the following from
the repository root on each host. Rust 1.95.0 comes from `rust-toolchain.toml`.

```sh
cargo install cargo-guic --version '=0.2.1' --locked
cargo guic --version
```

The distribution commands below use [Guic.toml](../app/muxt/Guic.toml).
`--inspect` shows the configuration and `--check` checks prerequisites.
Both modes stop before compilation, signing or submission. PowerShell uses
`-Inspect` and `-Check`. A build checks prerequisites before packaging.
Run each build manually on the matching OS.

## Apple Silicon macOS

Install Xcode with the Metal build tools, Python 3, and a Developer ID
Application certificate with its private key. List available identities with
`security find-identity -v -p codesigning`. For the first notarization, save a
Keychain profile interactively with `xcrun notarytool store-credentials muxt-notary`.
Substitute your certificate name and stored profile below.

```sh
export MUXT_MACOS_IDENTITY='Developer ID Application: Your Name (TEAMID)'
export MUXT_NOTARY_PROFILE='muxt-notary'
./scripts/package-macos.sh --signed-dmg --check
./scripts/package-macos.sh --signed-dmg
```

`--signed-dmg` selects `aarch64-apple-darwin` and the DMG format. The build
signs the application and disk image, submits to Apple, waits for acceptance,
and staples the ticket. Check that the final report has `complete: true` and
`verified` for `code_signing`, `notarization` and `stapling`. Use its DMG path
for the following checks, then copy the app to Applications and launch it from
Finder on a clean Mac. Check the executable's deployment metadata and test the
oldest macOS version you intend to support.
[Apple's distribution guide](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution)

```sh
dmg='/path/from/the/report.dmg'
xcrun stapler validate "$dmg"
spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
```

For unsigned local builds, use `./scripts/package-macos.sh` (host app and DMG)
or `--formats app`. For a universal build, install both Rust targets with
`rustup target add aarch64-apple-darwin x86_64-apple-darwin` and pass
`--target universal-apple-darwin`. Native dependencies must support both architectures.

## x64 Linux

On Ubuntu 24.04 amd64, install the RPM tools in addition to the build prerequisites.

```sh
sudo apt-get install rpm dpkg jq
./scripts/package-linux.sh --formats deb,appimage,rpm --check
./scripts/package-linux.sh --formats deb,appimage,rpm
```

Read the deb and AppImage paths from the completed cargo-guic report. The last
`RPM:` line gives the RPM path beside that build's deb. The default formats
remain deb and AppImage. You can select any one format with `--formats`.
An RPM-only request also generates the intermediate deb.

The [RPM spec](../packaging/muxt.spec) reuses the deb payload from this build,
including the executable, desktop entry and icon. It adds the Apache license,
uses RPM's ELF dependency generator, and declares OpenSSH and graphics loader
dependencies. Package builds run as a regular user. AppImage packaging downloads
its tools on first use. AppImage users need OpenSSH on the host for SSH/SFTP.

Build on the oldest distribution you intend to support. A binary built on
Ubuntu 24.04 retains its glibc requirements in all three formats. Inspect
`dpkg-deb -I <file.deb>`, `rpm -qpl <file.rpm>` and `rpm -qpR <file.rpm>`.
Install the deb with `sudo apt install ./<file.deb>` on Ubuntu, and the RPM
with `sudo dnf install ./<file.rpm>` on the intended Fedora desktop. Make the
AppImage executable and launch it directly on a clean desktop.

## x64 Windows (Microsoft Store)

Open an x64 Visual Studio Developer PowerShell with the C++ build tools and
Windows SDK. The Store workflow uses `makeappx.exe` on PATH. In an SSH
PowerShell session with Visual Studio 2022 Community installed, initialize the
environment from the repository root with the following command.

```powershell
& "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community\Common7\Tools\Launch-VsDevShell.ps1" `
  -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
```

Copy all three values from **Partner Center → Product identity** for muxt.

```powershell
$env:MUXT_STORE_IDENTITY = '<Package/Identity/Name>'
$env:MUXT_STORE_PUBLISHER = '<Package/Identity/Publisher>'
$env:MUXT_STORE_PUBLISHER_DISPLAY_NAME = '<Package/Properties/PublisherDisplayName>'
.\scripts\package-windows.ps1 -Store -Check
.\scripts\package-windows.ps1 -Store
```

Use the file printed on the final `Store MSIX:` line for manual Partner Center
submission. The script reuses the executable, logos and full-trust declaration
from the local MSIX and repacks them with the registered identity using the
Windows SDK. The app version is `0.1.0` and its first Store package version is
`1.0.0.0`. Increase `$storeVersion` in the Windows script for each Store update.
The Store requires a positive first component and reserves the fourth component.
[Microsoft's package requirements](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-package-requirements)

To inspect the final manifest, run
`makeappx unpack /p <file.msix> /d <new-directory>` and check `AppxManifest.xml`
against Product identity. Microsoft signs the Store distribution. For a local
install test, sign a separate copy with a trusted certificate matching the
manifest publisher. After Store publication, use the product link on the
GitHub Release. [Partner Center package submission](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/upload-app-packages)

For unsigned local installers, `.\scripts\package-windows.ps1` defaults to NSIS.
Select `-Formats nsis,msi` or `-Formats msix` as needed. Use
`-Target x86_64-pc-windows-msvc` or `-Target aarch64-pc-windows-msvc` on a
matching native host. MSI requires x64 with these scripts. The packager may
download installer tools into its cache. SSH and SFTP use Windows OpenSSH Client.

## Output and distribution checks

The application version comes from the Cargo workspace. The scripts use locked
dependency resolution and respect `CARGO_TARGET_DIR`. Cargo-guic writes artifacts
under its target directory and reports their full paths. Use outputs from a
successful invocation. The local app identifier is `com.foctal.muxt`. If changing
[icon.svg](../packaging/icon.svg), update the corresponding square RGBA
[icon.png](../packaging/icon.png).

Test launch, local terminals, SSH and SFTP on each target OS. Check uninstall
and user data preservation, and test upgrades on subsequent releases.
For GitHub, collect the stapled DMG and the three tested Linux packages in a
clean directory. On the Mac, run the following there before manually uploading
the four files and `SHA256SUMS`.

```sh
shasum -a 256 *.dmg *.AppImage *.deb *.rpm > SHA256SUMS
shasum -a 256 -c SHA256SUMS
```
