//! Library rescans, run off the engine task so it stays responsive.

use std::sync::Arc;
use std::thread;

use tokio::sync::mpsc;

use crate::engine::Reply;
use crate::library::Track;
use crate::ports::{MediaScanner, ScanError};

/// How the library changed in a rescan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibrarySummary {
    /// Tracks in the library after the scan.
    pub tracks: usize,
    pub added: usize,
    pub removed: usize,
}

pub(crate) type ScanResult = Result<Vec<Track>, ScanError>;

/// Runs scans on a background thread, one at a time.
///
/// Requests made while a scan is running wait for that scan instead of
/// starting another: the result would be the same.
#[derive(Debug)]
pub(crate) struct Scans<S> {
    scanner: Arc<S>,
    results_tx: mpsc::UnboundedSender<ScanResult>,
    results: mpsc::UnboundedReceiver<ScanResult>,
    /// `Some` while a scan is running: everyone waiting for it.
    waiting: Option<Vec<Reply<LibrarySummary>>>,
}

impl<S: MediaScanner> Scans<S> {
    pub(crate) fn new(scanner: S) -> Self {
        let (results_tx, results) = mpsc::unbounded_channel();
        Self {
            scanner: Arc::new(scanner),
            results_tx,
            results,
            waiting: None,
        }
    }

    /// Starts a scan unless one is already running; `reply` gets its outcome.
    pub(crate) fn request(&mut self, reply: Reply<LibrarySummary>) {
        if let Some(waiting) = &mut self.waiting {
            waiting.push(reply);
            return;
        }
        self.waiting = Some(vec![reply]);
        let (scanner, results) = (Arc::clone(&self.scanner), self.results_tx.clone());
        let spawned = thread::Builder::new()
            .name("library-scan".into())
            .spawn(move || {
                let _ = results.send(scanner.scan());
            });
        if let Err(err) = spawned {
            let _ = self.results_tx.send(Err(ScanError(err.into())));
        }
    }

    /// Waits for the running scan to finish; returns its result and the
    /// replies waiting for it. Cancel-safe, for use in `select!`.
    pub(crate) async fn completed(&mut self) -> (ScanResult, Vec<Reply<LibrarySummary>>) {
        // We hold a sender ourselves, so the channel never closes.
        let result = self.results.recv().await.expect("sender is owned by self");
        (result, self.waiting.take().unwrap_or_default())
    }
}
