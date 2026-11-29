# muxt

[![Latest GitHub release](https://img.shields.io/github/v/release/shellrow/muxt)](https://github.com/shellrow/muxt/releases/latest)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](LICENSE)

A native terminal workspace with tabs, split panes, SSH, and SFTP. Keep local
shells, remote sessions, and file operations in one desktop application.
Built with Rust and [GUIC](https://github.com/foctal/guic).

![muxt with three terminal panes showing tests, Vim, and a running Rust CLI](assets/screenshots/terminal-workspace.png)

muxt is under active development. It targets macOS, Linux, and Windows.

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

![muxt local file explorer showing a sample project and a text preview](assets/screenshots/local-file-explorer.png)

See the [local file explorer guide](docs/local-file-explorer.md) for file
operations, shortcuts, conflict handling, and undo limits.

## Installation

Build muxt from source using the steps below. The workspace crates are not
published for installation with `cargo install muxt`.

### Prerequisites

| Platform | Build requirements | Native backend |
| --- | --- | --- |
| macOS | Xcode command line tools | Metal |
| Linux | Native GNU toolchain and system libraries listed below | X11 / Wayland |
| Windows | MSVC Rust toolchain, Visual Studio C++ Build Tools, Windows SDK | DirectX |

All platforms use Rust 1.95.0, pinned in `rust-toolchain.toml`.
With rustup installed, Cargo selects this toolchain automatically. SSH and SFTP
require the OpenSSH client tools on `PATH`; local terminals work without them.

On Ubuntu 24.04, install the build and runtime dependencies:

```sh
sudo apt-get update
sudo apt-get install build-essential pkg-config libasound2-dev libfontconfig1-dev \
  libxkbcommon-x11-dev libx11-xcb-dev libwayland-dev libegl1 libvulkan1 openssh-client
```

CI runs tests and Clippy on all three platforms. This does not cover native
rendering, input methods, accessibility, or installer behavior.

### Build and run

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

For local macOS app/DMG, Windows NSIS/MSI/MSIX, and Linux deb/AppImage builds,
see [Native packaging](docs/packaging.md).

## Getting started

muxt opens a local shell on launch. Use **+** to add a terminal with a shell
profile, **Split** to arrange panes, or the command palette to find an action.

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Command palette | Command+Shift+P | Ctrl+Shift+P |
| New terminal | Command+Shift+T | Ctrl+Shift+T |
| Split right / down | Command+Option+Right / Down | Ctrl+Alt+Right / Down |
| Previous / next pane | Command+Shift+Left / Right | Ctrl+Shift+Left / Right |
| Search terminal history | Command+Shift+F | Ctrl+Shift+F |
| Local file explorer | Command+Shift+E | Ctrl+Shift+E |
| Copy / paste | Command+C / V | Ctrl+Shift+C / V |
| Save workspace | Command+Shift+S | Ctrl+Shift+S |

These are the defaults for a new configuration. Search the command palette for
**Quick Connect** to start SSH or SFTP, or select a profile discovered from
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
| Windows | `%LOCALAPPDATA%\muxt\` |

Use **Settings** in the command palette or edit `settings.json` in that directory.
Settings include terminal appearance, key bindings, shell arguments and
environment, SSH profiles, tasks, and workspace templates.

To try a separate configuration, launch a new process with `MUXT_STATE_DIR` set
to an absolute directory. This separates muxt state; shell home directories and
OpenSSH configuration remain unchanged.

- [User guide](docs/user-guide.md): configuration examples, workspaces, clipboard,
  SFTP transfers, limits, and diagnostics.
- [Security and remote transfers](docs/security.md): terminal escape-sequence
  policy, OpenSSH integration, and transfer safety.

## Contributing

Bug reports and focused contributions are welcome. Include the muxt version,
operating system, and steps to reproduce a bug. Review diagnostic output for
sensitive information before sharing it.

The native application lives in `app/muxt`;
[`muxt-terminal`](crates/muxt-terminal/README.md) contains the terminal model,
renderer, and PTY/ConPTY host.

Run these checks from the repository root:

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

On Linux, SSH/SFTP integration tests also require `openssh-server`:

```sh
sudo mkdir -p /run/sshd
scripts/test-ephemeral-ssh.sh
```

The script uses temporary keys and loopback servers, then removes them on exit.
Terminal-model benchmarks are available with
`cargo bench -p muxt-terminal --bench terminal_models --locked`; they measure
parsing, scrollback, reflow, and search, not GPU rendering or input latency.

## License

Apache-2.0. See [LICENSE](LICENSE).
