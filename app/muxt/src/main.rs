#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(test)]
mod command_palette;
mod commands;
mod diagnostics;
mod local_files;
mod local_history;
mod quick_connect;
mod settings;
mod sftp;
mod sftp_explorer;
mod sftp_protocol;
mod storage;
mod workspace;

#[cfg(test)]
use quick_connect::quick_connect_profile;
#[cfg(target_os = "macos")]
use workspace::{handle_windowless_command, reopen_application};
use workspace::{open_application_window, workspace_snapshot_path};

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    {
        // Console launchers can pass an inheritable "ignore Ctrl+C" flag to
        // ConPTY children. Restore normal handling before any shell is spawned.
        // SAFETY: a null handler changes only this process's inherited flag.
        // A GUI launch without an attached console needs no reset.
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
    }
    // Cocoa may terminate the process with success instead of returning from
    // the event loop. Reject invalid state paths before starting the GUI.
    let snapshot_path = match workspace_snapshot_path() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Muxt could not initialize its state directory: {error:#}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let application = gpui_platform::application();
    #[cfg(target_os = "macos")]
    application.on_reopen(reopen_application);
    application.run(move |cx: &mut gpui::App| {
        guic::init(cx);
        #[cfg(target_os = "macos")]
        cx.on_action(handle_windowless_command);
        if let Err(error) = open_application_window(snapshot_path, cx) {
            eprintln!("Muxt could not open its terminal workspace window: {error:#}");
            // The first window failed, so there is no live workspace to save.
            std::process::exit(1);
        }
    });
    std::process::ExitCode::SUCCESS
}
