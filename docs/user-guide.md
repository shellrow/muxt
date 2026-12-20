# User guide

For installation and default shortcuts, see the [README](../README.md).

## Working with terminals

Use the sidebar button to show the navigator and filter sessions by title,
shell, or status. When space is tight, choose **More → Show Navigator**.
The navigator remembers its preferred width when you resize the window.

Choose **More → Zoom Active Pane** to give one terminal the full workspace.
Use **Restore** in the toolbar to return to the layout. Splitting a zoomed
terminal also reveals the layout so you can see both panes.

Use **Find** to search the active terminal's history. While the search field
has focus, press **Enter** for the next match or **Shift+Enter** for the
previous one. **Esc** returns focus to the terminal. Use **Aa** for case
sensitivity, **Word** for whole words, and `.*` for regular expressions.
**Selection** limits the search to selected text. **Output** limits it to
command output marked by shell integration.

## Settings

Open **Settings** from the application menu or command palette. Choose a
category in the sidebar, or use the category menu in a narrow window. The
search field filters across categories, including SSH profile destinations
and keyboard shortcuts. To change a shortcut, select its binding, enter the
new key or chord, and choose **Save**. Leave the field empty to unbind it.

**Open JSON** opens `settings.json` in your system editor. Muxt creates this
file in the [state directory](../README.md#configuration) on first launch.
Unknown fields and invalid values are rejected.

Use **Export…** to choose where to save a settings JSON file. Exports omit
SSH identity-file paths, the startup directory, shell arguments and environment,
task profiles, and workspace templates. **Import…** opens a file picker. After
validation, Muxt asks you to confirm replacing your current settings and
profiles. Fields missing from the file take their default values. Shell and
scrollback changes apply when you open a new terminal.

Review exports before sharing. They can still contain hosts, usernames, remote
paths, port forwards and workspace names. Exports cannot restore all settings.
Only import trusted files. A hand-edited file can supply shell arguments,
environment variables, tasks and startup connections that run under your account.

The following example adds an SSH profile and a workspace template. Replace the
host and absolute paths with your own values.

```json
{
  "version": 1,
  "autosave_delay_ms": 500,
  "keymap": {
    "workspace.show_palette": "secondary-shift-p",
    "terminal.new": "secondary-shift-t",
    "terminal.search": "secondary-shift-f"
  },
  "ssh_profiles": [
    {
      "id": "example-server",
      "label": "Example server",
      "host": "server.example.com",
      "user": "dev",
      "port": 22,
      "identity_file": "/absolute/path/to/id_ed25519",
      "use_ssh_config": false
    }
  ],
  "workspace_templates": [
    {
      "id": "project",
      "label": "My project",
      "project_directory": "/absolute/path/to/project",
      "profiles": ["default"]
    }
  ]
}
```

`secondary` means Command on macOS and Ctrl on Windows/Linux. Customize
shortcuts in `keymap`, or use `keymap_macos`, `keymap_linux`, and `keymap_windows`
for platform overrides. Duplicate shortcuts are rejected.

Settings also control the default shell, startup directory, shell arguments and
environment, login-shell mode, terminal font, cursor, theme, ANSI colors,
scrollback, visual bell, copy-on-select, and multiline-paste confirmation.
Shell arguments are passed directly to the executable without shell expansion.

To use separate settings and workspaces, launch a new process with
`MUXT_STATE_DIR` set to an absolute directory. Empty or relative values are
rejected. This also relocates diagnostics; it does not change shell home
folders or OpenSSH configuration.

If another process changes settings while you edit them, Muxt reports a save
conflict. Keep your unsaved edits or discard them and reload the file.

## Workspaces

The default layout saves to `workspace.json` after a delay (500 ms by default).
Restoring it starts new local shells. It cannot resume processes or recover
terminal output. Tasks, remote sessions and tmux attachments restore stopped.
Review the profile before confirming a restart.

The Workspace menu manages named workspaces, imports, exports, and backups.
Creating or duplicating a workspace preserves the current layout. Switching
saves the active workspace and asks before closing its processes. Export copies
JSON to the clipboard. It can include titles, local paths and profile IDs.
Import reads clipboard JSON. Review its source before restoring a layout.

Muxt tries an existing legacy `.json.backup` if the primary snapshot cannot be
read or validated. A later save can replace the primary. If neither loads,
the recovery window saves separately on close. Current saves do not rotate
backups. Before attempting repairs, quit Muxt and copy the entire state directory.

Workspace > Open Project Directory opens an existing directory in a separate
window. Templates appear in the command palette as `Workspace: <label>` and
require confirmation before launch. Their `profiles` list accepts shell profile
IDs and `task:`, `ssh:`, `sftp:`, or `tmux:` profile IDs. An empty list opens the
default shell.

Quit saves every open workspace and stays open if a save fails. Forced
termination may lose unsaved changes. On macOS, closing the last window keeps
Muxt running; its Dock icon or File > New Window reopens the last closed
workspace. On Windows and Linux, closing the last window exits the application.

## Remote sessions

**Quick Connect SSH** opens a terminal. **Quick Connect SFTP** opens the native
file browser. For an interactive session, select **SFTP Terminal** for a profile
in the command palette. Profiles discovered
from `~/.ssh/config` use their aliases, so OpenSSH applies its configuration,
including `Include`, `ProxyJump`, `Match`, agents, and host-key checks. An omitted
Quick Connect port uses the OpenSSH configuration; `host:port` overrides it.

In **Settings → SSH Profiles**, open **Options** and use the ↑ or ↓ button
to move a saved profile by one position. **Open SSH** and **Open SFTP** use the
same order. Hosts discovered from OpenSSH configuration follow the saved profiles.

Profiles in settings can specify reconnection policy, keepalive intervals,
startup connections, a remote working directory, and local or remote port
forwarding. Startup connections run in new windows without a project or a
saved layout. Muxt passes configured forwards only to SSH terminals. With
`use_ssh_config` enabled, the profile ID is the OpenSSH alias. Explicit host,
user, port, identity file and remote working directory are ignored. Otherwise,
the SSH working directory option assumes a POSIX-compatible remote shell.
See [SSH authentication](security.md#ssh-authentication) for browser restrictions.

## Clipboard and terminal history

Copy and Paste default to Command+C/V on macOS, Ctrl+C/V on Windows, and
Ctrl+Shift+C/V on Linux. On Windows, Ctrl+C reaches the foreground process
when no terminal text is selected. On Linux, both Ctrl+C and Ctrl+V reach the
foreground process even when text is selected.
Existing bindings in `settings.json` take precedence over these defaults.
Multiline paste confirmation shows the destination and an
escaped preview. Approved text goes to the original pane even if focus changes.
Pastes larger than 1 MiB are rejected.

Scrolling back keeps your position while output arrives, until the retained
history expires. Terminal > Jump to Latest Output (Command+End / Ctrl+End)
returns to the live screen without sending input. Typing also returns to the
live screen. Full-screen applications use a separate screen buffer.

## SFTP file explorer

In an active **Open SSH** or **Quick Connect SSH** tab, choose **Open File
Explorer** and review the destination. **Open SFTP** starts a separate
connection using the tab's SSH profile. **Cancel** or Escape returns to the
terminal without connecting. To choose a different profile, use **Open SFTP**
from the File menu.

The native SFTP explorer requires an already trusted host and noninteractive
credentials, such as an SSH key or agent. Use interactive SSH first if you need
to verify a new host key.

Local files appear on the left and remote files on the right. The remote pane
starts in the server's login directory. Each pane has a path field, navigation
history, Home, parent navigation, a filename filter, and sortable columns.

Click to select, Shift to select a range, or Ctrl/Command to toggle items.
Double-click or Enter opens folders or transfers regular files. Upload/Download
and dragging to the opposite pane also transfer folders. Downloads use the
shown local directory; external files can be dropped onto the remote pane.

| Shortcut | Action |
| --- | --- |
| Ctrl/Command+L | Edit the active pane's path |
| F2 | Rename |
| F5 | Refresh |
| Backspace | Open parent directory |

Right-click for other actions, including copying paths and deleting entries.
**Deletion in either pane is permanent**, including on the local side. Check
the path before confirming. Folder deletion includes hidden entries and
removes links without following their targets. Use the separate local file
explorer for Trash or Recycle Bin support.

Folder transfers include nested and empty folders and hidden files. Trees with
symlinks or special files are rejected before creating the destination.
Keep Both creates a new destination name. Overwrite and Resume merge into an
existing folder while preserving unrelated entries. Each file is saved
atomically, but a folder transfer is not atomic: cancellation or failure leaves
completed files and folders in place. Retry uses the same destination.

The transfer queue shows progress, speed, remaining time, cancellation, retry,
and partial-download cleanup. Completed entries can be cleared. Closing the
explorer cancels active transfers. See [transfer safety](security.md#file-transfers)
for resume behavior and remote temporary files.

## Limits

Muxt permits four windows and sixteen terminal panes per window. Each terminal
has at most 512 columns, 256 rows, and 32,768 cells. Scrollback is limited by both
the configured line count and a 16 MiB history allocation budget per pane.
These are not limits on total application memory.

Native SFTP permits sixteen simultaneous operations per process. Each browser
can run three transfers at a time and retain 256 queue entries. Remote paths
are limited to 4,096 UTF-8 bytes. Listings are bounded by 32,768 entries and
8 MiB of listing data. Recursive transfers are limited to 32,768 entries,
64 directory levels and 16 MiB of path storage. `sftp_transfer_timeout_seconds` defaults to 3,600 and
accepts values from 30 to 86,400.

## Diagnostics

Help > Diagnostics shows the version, platform, active profile, OpenSSH
availability, state paths, and a copyable log tail. Logs redact recognized
secret fields, authorization values, URI credentials, and private-key blocks.
Review them before sharing; automatic redaction cannot identify every secret.

By default, each log is limited to 1 MiB, with three rotated files retained.
Use `diagnostic_log_max_bytes` and `diagnostic_log_files` to adjust these limits.
Set `debug_logging` to `true` for debug events.

Crash reports and performance tracing are off by default. With
`crash_reports_enabled`, Muxt retains up to five local reports containing its
version, platform, architecture, source filename/line, and timestamp. Reports
exclude panic payloads, terminal contents, and environment variables.
`performance_tracing_enabled` enables debug logging and records slow workspace
refresh durations. Muxt does not upload logs or reports.

For local browsing and file operations, see the
[local file explorer guide](local-file-explorer.md).
