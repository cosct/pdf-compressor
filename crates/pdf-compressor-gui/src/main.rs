//! Native GPUI desktop shell over the shared pdf-core engine.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

rust_i18n::i18n!("locales", fallback = "en");

pub mod app;
mod platform;
mod runtime;
#[cfg(test)]
mod test_support;

fn main() -> std::process::ExitCode {
    // Informational flags are intentionally independent of display, fonts,
    // IPC, configuration and GPUI platform construction.
    let paths = match platform::startup_action(std::env::args_os()) {
        Ok(platform::StartupAction::Version) => {
            print!("{}", platform::VERSION_TEXT);
            return std::process::ExitCode::SUCCESS;
        }
        Ok(platform::StartupAction::Help) => {
            print!("{}", platform::HELP_TEXT);
            return std::process::ExitCode::SUCCESS;
        }
        Ok(platform::StartupAction::Open(paths)) => paths,
        Err(error) => {
            eprintln!("{error}");
            return std::process::ExitCode::from(2);
        }
    };
    let paths = if paths.iter().any(|path| !path.is_absolute()) {
        let cwd = match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(error) => {
                eprintln!("cannot resolve the invoking working directory: {error}");
                return std::process::ExitCode::FAILURE;
            }
        };
        platform::absolute_pdf_paths(paths, &cwd)
    } else {
        paths
    };
    let (handoff_tx, handoff_rx) = async_channel::bounded(runtime::instance::MAX_PENDING_HANDOFFS);
    let callback_tx = handoff_tx.clone();
    let _instance = match runtime::instance::SingleInstance::start(&paths, move |paths| {
        runtime::admit_paths(&callback_tx, paths)
    }) {
        Ok(runtime::instance::StartOutcome::Forwarded) => return std::process::ExitCode::SUCCESS,
        Ok(runtime::instance::StartOutcome::Primary(instance)) => instance,
        Err(error) => {
            eprintln!("cannot acquire or contact the existing instance: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    // A headless second invocation can still hand off to a desktop process.
    // Only the exclusive first instance needs a display and native fonts.
    if let Err(error) = platform::check_display_server() {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    if !platform::cjk_fonts_available() {
        eprintln!("warning: no CJK font was detected; Chinese text may render incorrectly");
    }
    if !paths.is_empty()
        && let Err(error) = runtime::admit_paths(&handoff_tx, paths)
    {
        eprintln!("cannot queue startup PDF paths: {error:?}");
        return std::process::ExitCode::FAILURE;
    }
    match runtime::run(handoff_tx, handoff_rx) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
