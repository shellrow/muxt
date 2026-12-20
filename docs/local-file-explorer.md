# Local file explorer

Open File > Open File Explorer, use the command palette, or press
Command+Shift+E on macOS / Ctrl+Shift+E on Windows and Linux. Back to terminal
restores terminal focus without changing the layout. Escape dismisses the
current menu, prompt, or preview before closing the explorer.

With an active SSH session opened through Muxt, **Open File Explorer** asks
whether to open the [SFTP explorer](user-guide.md#sftp-file-explorer) for that
host. Choose **Cancel** or press Escape to return to the terminal. Running
`ssh` manually in a local shell keeps the local explorer shortcut.

On first open, both panes start in the active local terminal's directory.
On macOS and Linux, Muxt checks the running shell's working directory even
when the shell does not report directory changes through OSC 7. If that lookup
is unavailable, Muxt uses the terminal's recorded directory, then the configured
startup directory, Muxt's working directory, or the home directory.

Reopening the explorer preserves each pane's browsing location. Choose
Terminal folder to check the shell's directory again and navigate the active
explorer pane there. Terminal output never moves the explorer automatically.

## Navigation

Use single or dual panes with independent paths, history, filters, sorting, and
selection. Path fields accept absolute and relative paths. Home, parent folders,
clickable ancestors, filesystem roots, and Windows drives provide quick navigation.

Saved places, hidden-file visibility, and the dual-pane preference persist in
`file-explorer.json` beside settings. History and selection last only for the
session. All windows share one preferences file and the last write wins.
Each pane retains up to 100 history entries; up to 64 places can be saved.

Sort by Name, Size, Kind, or Modified, with folders first. Shift selects a range;
Ctrl/Command toggles individual items. Hidden files include dotfiles and entries
with the Windows hidden attribute.

Search tree finds filenames below the current folder using the active filter.
It does not follow directory links. Results are snapshots; Refresh returns to
the directory listing. Ordinary listings update through filesystem watchers,
with manual Refresh available if watching fails.

| Shortcut | Action |
| --- | --- |
| Ctrl/Command+L | Edit path; Enter navigates |
| Ctrl/Command+F | Focus filename filter |
| Alt+Left / Alt+Right | Back / forward |
| Alt+Up / Backspace | Parent directory |
| Up / Down / Home / End / Page Up / Page Down | Navigate selection |
| Shift with navigation | Extend selection |
| Ctrl/Command+A | Select visible items |
| Enter | Open folder or default application |
| Space | Preview and properties |
| F2 / F5 | Rename / refresh |
| Ctrl/Command+C / X / V | Copy / cut / paste |
| Ctrl/Command+Z | Undo |
| Ctrl/Command+Shift+C | Copy full paths |
| Ctrl/Command+Shift+N | New folder |
| Ctrl/Command+. | Toggle hidden files |
| Delete | Confirm moving selected items to Trash |

## Copy, move, and delete

Create files and folders, rename, copy, move, or send items to Trash / Recycle
Bin. One batch runs per workspace at a time. Progress shows completed items,
copied bytes, speed, and cancellation. Returning to the terminal leaves the
operation running; closing the window or quitting requires finishing or
cancelling it first.

Copies include empty folders, hidden files, and symbolic links without following
link targets. Windows may require permission to create links. Special files are
rejected. Copies preserve regular-file permissions and modification times, but
not ACLs, extended attributes, resource forks, ownership, hard-link relationships,
or sparse allocation.

Each top-level copy is staged in the destination filesystem and committed
atomically without replacement. Conflicts default to Stop. Keep both creates a
new name; Skip leaves the destination untouched. Rename, create, and move also
refuse replacement. Filesystems without atomic no-replace rename support report
an error.

Moves within a filesystem use atomic rename. Cut/Paste and Move to other pane
across filesystems copy and verify content with SHA-256, commit the destination,
then send the original to Trash. If Trash fails, both copies remain and that
item is not added to undo history. Trash failures never cause permanent deletion.
Restore deleted items through the operating system's Trash / Recycle Bin.

Drag onto a folder row or pane background to use that destination. Drops move
items within a filesystem and copy across filesystems, retaining the source.
Dropping into the original folder does nothing. This also applies to incoming
desktop file drops. Outgoing drags depend on the platform backend.

For batch rename, select multiple items and press F2. Patterns support `{name}`,
`{stem}`, `{ext}`, `{n}`, and `{n:03}` for a three-digit sequence. Numbering follows
the displayed selection order. The preview shows the first eight results, and a
batch accepts up to 1,000 items. Existing names, duplicate destinations, invalid
names, and rename cycles are rejected before renaming starts.

## Undo and cancellation

Undo reverses creation, copying, moving, and renaming within the workspace
session. History retains up to 20 batches and 4,096 top-level items; older
batches or a batch exceeding the item limit are discarded. There is no redo or
persistent history. Confirming a normal Trash operation clears undo history.

Undo checks for changes before starting and refuses conflicts. Moves and renames
within a filesystem use identity and metadata checks; copies and newly created
items use content checks before being sent to Trash. Undo across filesystems uses
verified copy followed by Trash.

Batches and undo can partially complete. Finished items remain in place when a
later operation fails or is cancelled. Completed batch items remain undoable;
unfinished undo steps can be retried. Cancellation cannot roll back an OS Trash
operation or atomic rename already in progress.

Uncommitted copies are cleaned up on cancellation or error. Forced termination
or cleanup failures may leave `.muxt-copy-*` directories. Keep source trees
stable while copying: size and modification-time checks detect ordinary edits,
but do not provide a consistent snapshot or protection against hostile changes
to directory entries. Listings, searches, and copy trees are limited to 100,000
entries and 64 directory levels.

## Terminal and clipboard

Terminal here opens a new terminal tab in the displayed or selected folder.
It uses the normal shell profile and counts toward the sixteen-pane limit.

Insert quoted paths into terminal pastes arguments without pressing Enter.
It supports sh, bash, zsh, dash, ksh, fish, and PowerShell. Use it only while the
original shell is accepting input; quoting may be wrong for an interpreter
started inside that shell. Unknown shells, remote/task profiles, non-text paths,
and control characters are rejected. Copy path remains available.

Copy/cut preserves native paths within the workspace and writes text paths with
private clipboard metadata. It does not publish native file clipboard entries,
but Paste accepts those from other applications when the platform supports them.
Plain copied text is never treated as a file-operation request.

## Preview

Space shows properties, link targets, and up to 64 KiB of text. Binary files are
not rendered as text. PNG, JPEG, GIF, WebP, and BMP previews show a thumbnail and
original dimensions; animated images show their first frame. Image preview does
not follow links.

Image decoding accepts at most 16 MiB of input, 8,192 pixels per dimension, and
16 megapixels, with a 64 MiB decoder allocation limit. Thumbnails fit within
1,024 × 1,024 pixels. Unsupported, damaged, or oversized files still show their
properties. Enter or Open with default application delegates to the OS.
Video/PDF previews, archive browsing, and file-content search are not supported.
