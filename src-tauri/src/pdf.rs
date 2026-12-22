//! Saves a webview window as a PDF through WebView2's `PrintToPdf`.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use tokio::sync::oneshot;

/// How long WebView2 gets to write the file before we stop waiting.
const PRINT_TIMEOUT: Duration = Duration::from_secs(30);

/// Paper size and margins in inches, the unit WebView2's print settings use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSetup {
    pub width_in: f64,
    pub height_in: f64,
    pub margin_in: f64,
}

/// A4 portrait with 16 mm margins on every side. The margins are set here,
/// in the print settings, because Chromium may ignore CSS `@page` margins
/// when the print settings carry their own.
pub const A4: PageSetup = PageSetup {
    width_in: 8.27,
    height_in: 11.69,
    margin_in: 0.63,
};

#[derive(Debug)]
pub enum PdfError {
    /// The webview isn't a WebView2 that offers `PrintToPdf`.
    NotWebView2,
    Failed(String),
    /// `PrintToPdf` gave no answer in time. It cannot be cancelled, so it may
    /// still be running in that webview and writing the file.
    TimedOut,
    /// The print page did not say it had rendered in time; nothing was
    /// printed.
    NotReady,
    /// The print page had no report to render.
    NothingToPrint,
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PdfError::NotWebView2 => {
                f.write_str("PDF printing needs a WebView2 that can print to PDF")
            }
            PdfError::Failed(why) => write!(f, "PDF printing failed: {why}"),
            PdfError::TimedOut => f.write_str("PDF printing timed out"),
            PdfError::NotReady => f.write_str("the print page did not render in time"),
            PdfError::NothingToPrint => f.write_str("the print page had nothing to print"),
        }
    }
}

impl std::error::Error for PdfError {}

type Reply = oneshot::Sender<Result<(), PdfError>>;

/// Prints `window`'s current page to `path` (absolute). The window can be
/// hidden. Resolves once WebView2 reports the file written, or after 30 s.
pub async fn print_to_pdf(
    window: &tauri::WebviewWindow,
    path: &Path,
    page: PageSetup,
) -> Result<(), PdfError> {
    check_path(path)?;
    let (tx, rx) = oneshot::channel();
    let path = path.to_path_buf();
    window
        .with_webview(move |webview| webview2::start(&webview, &path, page, tx))
        .map_err(|e| PdfError::Failed(e.to_string()))?;
    match tokio::time::timeout(PRINT_TIMEOUT, rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(PdfError::Failed(
            "PrintToPdf ended without an answer".to_string(),
        )),
        Err(_) => Err(PdfError::TimedOut),
    }
}

/// `PrintToPdf` only takes absolute paths; say so before asking it.
fn check_path(path: &Path) -> Result<(), PdfError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(PdfError::Failed("path must be absolute".to_string()))
    }
}

/// What `PrintToPdf`'s completion handler reported, as our result.
#[cfg_attr(not(windows), allow(dead_code))]
fn completion(hr: Result<(), String>, ok: bool) -> Result<(), PdfError> {
    match hr {
        Err(why) => Err(PdfError::Failed(why)),
        Ok(()) if !ok => Err(PdfError::Failed("PrintToPdf returned false".to_string())),
        Ok(()) => Ok(()),
    }
}

#[cfg(windows)]
mod webview2 {
    use std::cell::Cell;
    use std::path::Path;
    use std::rc::Rc;

    use tauri::webview::PlatformWebview;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment6, ICoreWebView2_7,
    };
    use webview2_com::PrintToPdfCompletedHandler;
    use windows62::core::{Interface, HSTRING};

    use super::{completion, PageSetup, PdfError, Reply};

    /// Runs on the UI thread. Every outcome, an early failure or the
    /// completion handler's answer, is sent to `tx` exactly once.
    pub(super) fn start(webview: &PlatformWebview, path: &Path, page: PageSetup, tx: Reply) {
        let slot = Rc::new(Cell::new(Some(tx)));
        let reply = move |result: Result<(), PdfError>| {
            if let Some(tx) = slot.take() {
                // The caller may have timed out and gone; nothing to tell.
                let _ = tx.send(result);
            }
        };
        if let Err(e) = begin(webview, path, page, reply.clone()) {
            reply(Err(e));
        }
    }

    fn begin(
        webview: &PlatformWebview,
        path: &Path,
        page: PageSetup,
        reply: impl FnOnce(Result<(), PdfError>) + 'static,
    ) -> Result<(), PdfError> {
        let failed = |e: windows62::core::Error| PdfError::Failed(e.to_string());
        // SAFETY: plain COM calls on interfaces wry hands out, made on the UI
        // thread that owns them (`with_webview` runs us there).
        unsafe {
            let core = webview.controller().CoreWebView2().map_err(failed)?;
            let core7 = core
                .cast::<ICoreWebView2_7>()
                .map_err(|_| PdfError::NotWebView2)?;
            let env6 = webview
                .environment()
                .cast::<ICoreWebView2Environment6>()
                .map_err(|_| PdfError::NotWebView2)?;

            let settings = env6.CreatePrintSettings().map_err(failed)?;
            settings.SetPageWidth(page.width_in).map_err(failed)?;
            settings.SetPageHeight(page.height_in).map_err(failed)?;
            settings.SetMarginTop(page.margin_in).map_err(failed)?;
            settings.SetMarginBottom(page.margin_in).map_err(failed)?;
            settings.SetMarginLeft(page.margin_in).map_err(failed)?;
            settings.SetMarginRight(page.margin_in).map_err(failed)?;
            settings.SetShouldPrintBackgrounds(true).map_err(failed)?;
            settings
                .SetShouldPrintHeaderAndFooter(false)
                .map_err(failed)?;

            let handler = PrintToPdfCompletedHandler::create(Box::new(move |hr, ok| {
                reply(completion(hr.map_err(|e| e.to_string()), ok));
                Ok(())
            }));
            core7
                .PrintToPdf(&HSTRING::from(path), &settings, &handler)
                .map_err(failed)
        }
    }
}

#[cfg(not(windows))]
mod webview2 {
    use std::path::Path;

    use tauri::webview::PlatformWebview;

    use super::{PageSetup, PdfError, Reply};

    pub(super) fn start(_: &PlatformWebview, _: &Path, _: PageSetup, tx: Reply) {
        let _ = tx.send(Err(PdfError::NotWebView2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM_PER_INCH: f64 = 25.4;

    #[test]
    fn a4_is_210_by_297_mm() {
        assert!((A4.width_in * MM_PER_INCH - 210.0).abs() < 0.5);
        assert!((A4.height_in * MM_PER_INCH - 297.0).abs() < 0.5);
    }

    #[test]
    fn a4_margins_are_16_mm() {
        assert!((A4.margin_in * MM_PER_INCH - 16.0).abs() < 0.5);
    }

    #[test]
    fn pdf_error_messages_name_the_step() {
        assert_eq!(PdfError::TimedOut.to_string(), "PDF printing timed out");
        assert_eq!(
            PdfError::NotReady.to_string(),
            "the print page did not render in time"
        );
        assert_eq!(
            PdfError::NotWebView2.to_string(),
            "PDF printing needs a WebView2 that can print to PDF"
        );
    }

    #[test]
    fn a_relative_path_is_refused() {
        let e = check_path(Path::new("report.pdf")).unwrap_err();
        assert_eq!(e.to_string(), "PDF printing failed: path must be absolute");
        let temp = std::env::temp_dir().join("report.pdf");
        assert!(check_path(&temp).is_ok());
    }

    #[test]
    fn a_false_completion_is_a_failure() {
        assert!(completion(Ok(()), true).is_ok());
        let e = completion(Ok(()), false).unwrap_err();
        assert_eq!(
            e.to_string(),
            "PDF printing failed: PrintToPdf returned false"
        );
        let e = completion(Err("access denied".to_string()), true).unwrap_err();
        assert_eq!(e.to_string(), "PDF printing failed: access denied");
    }
}
