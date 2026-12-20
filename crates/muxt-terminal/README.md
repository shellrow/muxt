# muxt-terminal

Terminal emulation, GPUI rendering, and PTY/ConPTY transport for Muxt. This crate
is a workspace dependency and is not published separately.

`TerminalModel` parses terminal output and stores the grid and scrollback.
`Terminal` renders it through GPUI. `LocalPtySession` manages the child process
and its input/output streams.

Feed raw PTY output to `TerminalModel::write_bytes`, which preserves incomplete
UTF-8 sequences between reads. After parsing output, call `flush_responses`
with the transport. Retry on `WouldBlock` even if no more output arrives.
Use `take_response_bytes` to drain pending replies before changing processes.
`write` is a convenience for decoded text.

PTY input is queued asynchronously. A successful `TerminalTransport::write`
queues the whole write; `WouldBlock` means the queue is full and no bytes from
that call were accepted. Writer failures appear as `TerminalReaderStatus::Failed`
and wake the output notifier.

- The model and renderer cap the grid at 512 columns, 256 rows and 32,768
  cells. Use the same size for the renderer, model and PTY.
- The default scrollback byte budget is 64 MiB. Muxt sets 16 MiB per pane.
  The byte budget and line count both apply.
- `LocalPtySession` buffers up to 128 output chunks of 8 KiB and stops draining
  after the chunk that reaches 512 KiB. It accepts eight queued writes, each up to 1 MiB plus
  12 bytes for bracketed paste delimiters.
- The model buffers up to 64 KiB of protocol replies. It discards a reply
  that would exceed the budget. Drain replies promptly and handle input
  backpressure in the host.

Build the API documentation locally.

```sh
cargo doc -p muxt-terminal --no-deps --locked --open
```

On Windows, ConPTY children inherit the host process's Ctrl+C handling flag.
Hosts that inherit disabled Ctrl+C handling must call
`SetConsoleCtrlHandler(NULL, FALSE)` before spawning shells. Muxt does this at
startup; the library does not change this process-wide setting.

## License

Apache-2.0. See [LICENSE](../../LICENSE).
