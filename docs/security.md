# Security and remote transfers

## Terminal output

Muxt treats terminal escape sequences as untrusted input:

- OSC 7 updates working-directory metadata only for valid UTF-8 `file://` paths
  with an empty or `localhost` authority. The sequence runs no command. The
  recorded path can become the working directory of a split or restored shell.
  Check the directory before running tools that load project configuration.
- OSC 8 hyperlinks open only after a user action. Credential-free HTTP and HTTPS
  URLs open directly; `mailto:` requires confirmation. Other schemes are rejected.
- OSC 52 clipboard writes are ignored. Clipboard changes come from application
  copy actions, including copy-on-select when enabled.
- OSC 9/777 notifications can show in-app attention when enabled globally or for
  the SSH profile. They are not forwarded to the OS notification service.

## SSH authentication

OpenSSH handles authentication, private keys, agents, configuration, and host-key
verification. Interactive sessions follow your OpenSSH policy. Check host keys
against a trusted fingerprint before accepting them.

The native browser starts `ssh` for each SFTP v3 operation. It sets
[`StrictHostKeyChecking=yes`](https://man.openbsd.org/ssh_config#StrictHostKeyChecking),
`BatchMode=yes` and `ClearAllForwardings=yes` for the destination. Provision
host keys and noninteractive credentials first. Review jump hosts, agents,
connection sharing and proxy commands separately in your OpenSSH configuration.
If the selected profile's connection arguments change, reopen the browser.
Muxt cannot pin external configuration or DNS between operations.

SFTP filenames must be valid UTF-8. Remote names that Windows cannot represent
safely must be renamed before downloading to Windows.

## File transfers

Downloads stage files under `.muxt-transfer-*/payload` in the destination
directory. On Unix the directory is owner-only and the file starts with mode
0600. Saving without replacement requires hard-link support. Uploads create
a remote temporary file exclusively and request mode 0600. Overwrite and
Resume replace individual files atomically. Upload replacement requires the
server's `posix-rename@openssh.com` extension. Check permissions afterwards.
Replacement can change ownership, mode and ACLs.

Resume verifies the existing prefix byte for byte. Expect to transfer the
full file even when resuming. Downloads check the length when the server
reports it. Uploads check length and available modification times. These checks
cannot guarantee a consistent snapshot. Use trusted directories and avoid
concurrent writers. Path checks can miss a replacement between checking an
entry and opening, renaming or deleting it.

Cancellation terminates the SSH process group or job. It cannot undo changes
already accepted by the server. After a disconnect, refresh both sides and
verify the destination before retrying. Inspect any hidden `.muxt-*.part`
files before removing them. The queue supports retry and local partial-file
cleanup. Folder transfers and recursive deletion can stop partway through.

See the [user guide](user-guide.md#sftp-file-explorer) for folder transfers and
queue controls, and the [local file explorer guide](local-file-explorer.md) for
local copy, move, and undo limits.
