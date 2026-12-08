# Security and remote transfers

## Terminal output

Muxt treats terminal escape sequences as untrusted input:

- OSC 7 updates working-directory metadata only for valid UTF-8 `file://` paths
  with an empty or `localhost` authority. It does not open or execute the path.
- OSC 8 hyperlinks open only after a user action. Credential-free HTTP and HTTPS
  URLs open directly; `mailto:` requires confirmation. Other schemes are rejected.
- OSC 52 clipboard writes are ignored. Clipboard changes come from application
  copy actions, including copy-on-select when enabled.
- OSC 9/777 notifications can show in-app attention when enabled globally or for
  the SSH profile. They are not forwarded to the OS notification service.

## SSH authentication

OpenSSH handles authentication, private keys, agents, configuration, and host-key
verification. Muxt does not automatically trust new or changed host keys.

The native file browser uses SFTP v3 over the OpenSSH subsystem. It requires a
trusted host and noninteractive credentials. Interactive SSH and SFTP sessions
remain available for connections that require prompts.

SFTP filenames must be valid UTF-8. Remote names that Windows cannot represent
safely must be renamed before downloading to Windows.

## File transfers

Downloads use private temporary directories; uploads use exclusively created
remote temporary files. Completed files replace their destinations atomically.
Overwriting an upload requires the server's OpenSSH atomic rename extension and
fails if it is unavailable.

Resume verifies the existing prefix byte for byte. Upload resume still sends the
complete source to a temporary file so replacement remains atomic; it does not
reduce upload bandwidth. Keep source files stable during transfer. SFTP cannot
provide a consistent snapshot of files changed by another process.

Cancellation terminates the SSH process group or job, but cannot undo changes
already accepted by the server. Interrupted uploads may leave hidden
`.muxt-*.part` files; inspect and remove these after reconnecting. Local partial
downloads can be retried or removed from the queue.

See the [user guide](user-guide.md#sftp-file-explorer) for folder transfers and
queue controls, and the [local file explorer guide](local-file-explorer.md) for
local copy, move, and undo limits.
