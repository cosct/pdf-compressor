//! Native GPUI startup, file-event intake and a single, consistent lifecycle.

pub mod instance;

use std::{cell::Cell, path::PathBuf, rc::Rc};

use async_channel::{Receiver, Sender, TrySendError};
use gpui::{AnyWindowHandle, App, Entity, QuitMode};

use crate::{app::view::AppView, platform};
use instance::AdmissionError;

/// Admission is acknowledged only after the bounded GUI intake owns a request.
/// Empty paths intentionally mean "raise the existing window".
pub(crate) fn admit_paths(
    sender: &Sender<Vec<PathBuf>>,
    paths: Vec<PathBuf>,
) -> Result<(), AdmissionError> {
    instance::validate_paths(&paths)
        .map_err(|_| AdmissionError::Rejected("invalid or oversized PDF request"))?;
    sender.try_send(paths).map_err(|error| match error {
        TrySendError::Full(_) => AdmissionError::Rejected("the GUI intake queue is full"),
        TrySendError::Closed(_) => AdmissionError::Failed("the GUI is shutting down"),
    })
}

/// Shared by the actual macOS callback and isolated tests. Registering it
/// before run/open_window allows early Finder events to stay in the channel.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn admit_open_urls(
    sender: &Sender<Vec<PathBuf>>,
    urls: Vec<String>,
) -> Result<(), AdmissionError> {
    let paths = platform::file_url_pdf_paths(urls);
    if paths.is_empty() {
        return Ok(());
    }
    admit_paths(sender, paths)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn handle_reopen(
    window: Option<AnyWindowHandle>,
    sender: &Sender<Vec<PathBuf>>,
    cx: &mut App,
) -> Result<(), AdmissionError> {
    if let Some(window) = window {
        window
            .update(cx, |_, window, cx| platform::restore_and_focus(window, cx))
            .map_err(|_| AdmissionError::Failed("the main window has closed"))?;
        Ok(())
    } else {
        // The initial async open may not have completed yet. Its activation
        // and this buffered request will both target that same window.
        admit_paths(sender, Vec::new())
    }
}

pub(crate) fn dispatch_paths(
    window: AnyWindowHandle,
    view: &Entity<AppView>,
    paths: Vec<PathBuf>,
    cx: &mut App,
) -> Result<(), String> {
    window
        .update(cx, |_, window, cx| {
            platform::restore_and_focus(window, cx);
            view.update(cx, |view, cx| view.receive_external_paths(paths, cx));
        })
        .map_err(|error| format!("external PDF intake failed: {error:#}"))
}

/// Retain a strong AppView until shutdown: LastWindowClosed must still flush
/// after the root entity disappears, AND cancel + await any in-flight
/// compression/analysis workers so `OutputClaimGuard` / temp files are cleaned
/// up before process exit.
pub(crate) fn install_exit_flush(
    view: &Entity<AppView>,
    receiver: &Receiver<Vec<PathBuf>>,
    cx: &mut App,
) {
    let view = view.clone();
    let receiver = receiver.clone();
    cx.on_app_quit(move |cx| {
        receiver.close();
        let (result, worker_handles) = view.update(cx, |view, _| {
            let handles = view.begin_shutdown();
            while let Ok(paths) = receiver.try_recv() {
                view.buffer_external_paths(paths);
            }
            (view.flush_on_exit(), handles)
        });
        if let Err(error) = result {
            eprintln!("failed to flush GUI state at exit: {error}");
        }
        async move {
            for done in worker_handles {
                let _ = done.recv().await;
            }
        }
    })
    .detach();
}

pub fn run(sender: Sender<Vec<PathBuf>>, receiver: Receiver<Vec<PathBuf>>) -> Result<(), String> {
    // Keep the full bundled icon set and the existing high-fidelity AppView.
    let application = gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::LastWindowClosed);
    let main_window = Rc::new(Cell::new(None));
    #[cfg(target_os = "macos")]
    {
        let open_sender = sender.clone();
        application.on_open_urls(move |urls| {
            if let Err(error) = admit_open_urls(&open_sender, urls) {
                eprintln!("could not accept native file-open event: {error:?}");
            }
        });
        let reopen_sender = sender.clone();
        let reopen_window = main_window.clone();
        application.on_reopen(move |cx| {
            if let Err(error) = handle_reopen(reopen_window.get(), &reopen_sender, cx) {
                eprintln!("could not reopen the main window: {error:?}");
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = sender;

    let failure = Rc::new(std::cell::RefCell::new(None));
    let run_failure = failure.clone();
    application.run(move |cx| {
        gpui_kit::init(cx);
        let opening = gpui_kit::open_window(
            crate::app::view::main_window_options(cx),
            cx,
            AppView::build,
        );
        cx.spawn(async move |cx| {
            let (window, view) = match opening.await {
                Ok(opened) => opened,
                Err(error) => {
                    *run_failure.borrow_mut() =
                        Some(format!("failed to open the main window: {error:#}"));
                    receiver.close();
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            main_window.set(Some(window));
            cx.update(|cx| {
                install_exit_flush(&view, &receiver, cx);
                window
                    .update(cx, |_, window, cx| platform::restore_and_focus(window, cx))
                    .ok();
            });
            // Consume only after async open completed. AppView then buffers
            // imports until its restore finishes, preserving saved job settings.
            while let Ok(paths) = receiver.recv().await {
                let result = cx.update(|cx| dispatch_paths(window, &view, paths, cx));
                if result.is_err() {
                    receiver.close();
                    cx.update(|cx| cx.quit());
                    break;
                }
            }
        })
        .detach();
    });
    match failure.borrow_mut().take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_native_file_urls_are_buffered_and_invalid_urls_do_not_become_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("中文 file.PDF");
        let (sender, receiver) = async_channel::bounded(2);
        admit_open_urls(
            &sender,
            vec![
                url::Url::from_file_path(&path).unwrap().to_string(),
                "https://example.com/not-a-file.pdf".into(),
            ],
        )
        .unwrap();
        assert_eq!(receiver.try_recv().unwrap(), vec![path]);
        admit_open_urls(&sender, vec!["file:///tmp/not-a-pdf.txt".into()]).unwrap();
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn bounded_admission_distinguishes_full_from_closed_and_keeps_empty_activation() {
        let (sender, receiver) = async_channel::bounded(1);
        admit_paths(&sender, Vec::new()).unwrap();
        assert!(matches!(
            admit_paths(&sender, Vec::new()),
            Err(AdmissionError::Rejected(_))
        ));
        assert!(receiver.try_recv().unwrap().is_empty());
        receiver.close();
        assert!(matches!(
            admit_paths(&sender, Vec::new()),
            Err(AdmissionError::Failed(_))
        ));
    }
}
