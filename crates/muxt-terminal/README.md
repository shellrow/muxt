# muxt-terminal

Terminal emulation, GPUI rendering, and PTY/ConPTY transport for Muxt. This crate
is a workspace dependency and is not published separately.

`TerminalModel` parses terminal output and stores the grid and scrollback.
`Terminal` renders it through GPUI. `LocalPtySession` manages the child process
and its input/output streams.

Feed raw PTY output to `TerminalModel::write_bytes`, which preserves incomplete
UTF-8 sequences between reads. After parsing output, send any bytes returned by
`take_response_bytes` back to the PTY. `write` is a convenience for decoded text.

PTY input is queued asynchronously. A successful `TerminalTransport::write`
queues the whole write; `WouldBlock` means the queue is full and no bytes from
that call were accepted. Writer failures appear as `TerminalReaderStatus::Failed`
and wake the output notifier. See the API documentation for limits:

```sh
cargo doc -p muxt-terminal --no-deps --locked --open
```

On Windows, ConPTY children inherit the host process's Ctrl+C handling flag.
Hosts that inherit disabled Ctrl+C handling must call
`SetConsoleCtrlHandler(NULL, FALSE)` before spawning shells. Muxt does this at
startup; the library does not change this process-wide setting.

## License

Apache-2.0. See [LICENSE](../../LICENSE).
