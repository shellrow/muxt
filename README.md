# Muxt

[![Latest GitHub release](https://img.shields.io/github/v/release/shellrow/muxt)](https://github.com/shellrow/muxt/releases/latest)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](LICENSE)

A native terminal workspace with tabs, split panes, SSH, and SFTP. Keep local
shells, remote sessions, and file operations in one desktop application.

![Muxt with three terminal panes showing tests, Vim, and a running Rust CLI](assets/screenshots/terminal-workspace.png)

Muxt is under active development. It targets macOS, Linux, and Windows.

## Features

- Terminal layouts: tabs, resizable splits, pane zoom, multiple
  windows, and live tab movement between windows.
- Local and remote sessions: discovered local shells, OpenSSH profiles,
  Quick Connect, interactive SFTP, and a native SFTP file browser.
- Terminal tools: Unicode and IME input, selection and clipboard support,
  scrollback search with regular expressions, and configurable fonts and colors.
- File management: a local explorer with dual panes, text and image previews,
  background copy/move operations, and session undo. The SFTP explorer adds
  uploads, downloads, recursive folder transfers, and a transfer queue.
- Workspaces: saved layouts, named workspaces, project windows,
  workspace templates, and task profiles.
- Keyboard access: a searchable command palette, configurable shortcuts,
  and keyboard navigation between panes.

### Local file explorer

Browse files, preview their contents, and open a terminal in the selected folder.

![Muxt local file explorer showing a sample project and a text preview](assets/screenshots/local-file-explorer.png)

See the [local file explorer guide](docs/local-file-explorer.md) for file
operations, shortcuts, conflict handling, and undo limits.

## Installation

### Download an installer (recommended)

Open [GitHub Releases](https://github.com/shellrow/muxt/releases) and expand
**Assets** for the latest release. Download the installer for your operating
system and CPU architecture, then run it to install Muxt.

SSH and SFTP use `ssh` on `PATH`. Interactive SFTP also needs `sftp`. Local
terminals work without either tool.

### Build from source

#### Prerequisites

| Platform | Build requirements | Native backend |
| --- | --- | --- |
| macOS | Xcode command line tools | Metal |
| Linux | Native GNU toolchain and system libraries listed below | X11 / Wayland |
| Windows | MSVC Rust toolchain, Visual Studio C++ Build Tools, Windows SDK | DirectX |

All platforms use Rust 1.95.0, pinned in `rust-toolchain.toml`.
With rustup installed, Cargo selects this toolchain automatically.

On Ubuntu, install the build and runtime dependencies.

```sh
sudo apt-get update
sudo apt-get install build-essential pkg-config libasound2-dev libfontconfig1-dev \
  libxkbcommon-x11-dev libx11-xcb-dev libwayland-dev libegl1 libvulkan1 openssh-client
```

#### Build and run

```sh
git clone https://github.com/shellrow/muxt.git
cd muxt
cargo build -p muxt --release --locked
cargo run -p muxt --release --locked
```

The executable is `target/release/muxt` on macOS/Linux or
`target/release/muxt.exe` on Windows. For a development build:

```sh
cargo run -p muxt --locked
```

## Getting started

On first launch, Muxt opens a local shell. Use **+ New** to choose a shell
profile, **Split** to arrange panes, or **Commands** to find an action.
The folder button opens the local file explorer. In narrow windows, use
**More** (the three dots) to reach the command palette, navigator, and settings.

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Command palette | Command+Shift+P | Ctrl+Shift+P |
| New terminal | Command+Shift+T | Ctrl+Shift+T |
| Split right / down | Command+Option+Right / Down | Ctrl+Alt+Right / Down |
| Previous / next pane | Command+Shift+Left / Right | Ctrl+Shift+Left / Right |
| Search terminal history | Command+Shift+F | Ctrl+Shift+F |
| Local file explorer | Command+Shift+E | Ctrl+Shift+E |
| Copy / paste | Command+C / V | Ctrl+C / V (Windows), Ctrl+Shift+C / V (Linux) |
| Save workspace | Command+Shift+S | Ctrl+Shift+S |

These are the defaults for a new configuration. Search the command palette for
**Quick Connect** to start SSH or open the SFTP browser, or select a profile from
`~/.ssh/config`. OpenSSH handles authentication and host-key verification.
The native SFTP browser requires an already trusted host and noninteractive
credentials, such as an SSH key or agent.

Workspace layouts are saved automatically. Restoring a workspace starts new
local shells; it does not resume terminated processes. Tasks, remote sessions,
and tmux attachments restore stopped and require an explicit restart.

## Configuration

Settings and workspace state are stored in:

| Platform | Directory |
| --- | --- |
| macOS | `~/Library/Application Support/muxt/` |
| Linux | `$XDG_STATE_HOME/muxt/` or `~/.local/state/muxt/` |
| Windows | `%LOCALAPPDATA%\muxt\` or `%APPDATA%\muxt\` |

Use **Settings** in the command palette or edit `settings.json` in that directory.
Settings include terminal appearance, key bindings, shell arguments and
environment, SSH profiles, tasks, and workspace templates.

To try a separate configuration, launch a new process with `MUXT_STATE_DIR` set
to an absolute directory. This separates Muxt state; shell home directories and
OpenSSH configuration remain unchanged.

- [User guide](docs/user-guide.md): configuration examples, workspaces, clipboard,
  SFTP transfers, limits, and diagnostics.
- [Security and remote transfers](docs/security.md): terminal escape-sequence
  policy, OpenSSH integration, and transfer safety.

## License

Apache-2.0. See [LICENSE](LICENSE).
