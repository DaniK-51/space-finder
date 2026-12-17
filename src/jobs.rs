//! Background jobs for the UI: loading snapshots from the index and building
//! the filtered/sorted file list. Heavy work never runs on the UI thread -
//! the window always stays responsive.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use crate::index::Index;
use crate::model::{build_view, Prepared, ScanResult, ViewSpec};

/// A job for the background thread.
pub enum Job {
    /// Load a snapshot from the index.
    LoadScan { id: i64 },
    /// Build the file list by filters. `seq` is the request number (stale-response guard).
    BuildView {
        result: Arc<ScanResult>,
        spec: ViewSpec,
        seq: u64,
    },
}

/// An event from the background thread.
pub enum JobEvent {
    Loaded(Box<Prepared>),
    LoadFailed(String),
    ViewDone { seq: u64, view: Vec<u32> },
}

/// Handle to the background job pool.
pub struct Jobs {
    pub tx: Sender<Job>,
    pub rx: Receiver<JobEvent>,
    /// Progress of the current background operation (rows read/saved).
    pub progress: Arc<AtomicU64>,
}

/// Starts the single job worker thread.
pub fn start() -> Jobs {
    let (tx, job_rx) = channel::<Job>();
    let (event_tx, rx) = channel::<JobEvent>();
    let progress = Arc::new(AtomicU64::new(0));
    let p = progress.clone();

    let _ = std::thread::Builder::new()
        .name("jobs".into())
        .spawn(move || {
            while let Ok(job) = job_rx.recv() {
                match job {
                    Job::LoadScan { id } => {
                        p.store(0, Relaxed);
                        let outcome = Index::open_default()
                            .and_then(|index| index.load_scan(id, Some(&p)));
                        match outcome {
                            Ok(result) => {
                                let prepared = Prepared::from_result(result);
                                let _ = event_tx.send(JobEvent::Loaded(Box::new(prepared)));
                            }
                            Err(e) => {
                                let _ = event_tx.send(JobEvent::LoadFailed(e));
                            }
                        }
                    }
                    Job::BuildView { result, spec, seq } => {
                        let view = build_view(&result, &spec);
                        let _ = event_tx.send(JobEvent::ViewDone { seq, view });
                    }
                }
            }
        });

    Jobs { tx, rx, progress }
}
