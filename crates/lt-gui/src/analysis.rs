//! Analysis workers: model identification, tuning, loop-health diagnostics,
//! verification and feedforward design run off the UI thread.
//!
//! Five threads, one for identification (seconds), one for tuning
//! (milliseconds), one for diagnostics (about a second), one for
//! verification (under a second) and one for feedforward (about a
//! second), so a long job never delays a tuning update. Each thread keeps only the newest job when several are queued; the UI tags every job
//! with an id and ignores results whose id is no longer current, so there
//! is no need to cancel a running fit (decision D-022).

use crate::worker::Wake;
use crossbeam_channel::{Receiver, Sender, unbounded};
pub use lt_report::analysis::*;
use lt_report::feedforward::run_feedforward;
pub use lt_report::feedforward::{FeedforwardJob, FeedforwardResult};
use lt_report::verify::run_verify;
pub use lt_report::verify::{VerifyJob, VerifyOutput};
use std::panic::AssertUnwindSafe;

/// Results to the UI.
#[derive(Debug, Clone)]
pub enum AnalysisEvent {
    /// Identification finished.
    Model(Result<Box<ModelResult>, (u64, String)>),
    /// Tuning finished.
    Tune(Result<Box<TuneResult>, (u64, String)>),
    /// Diagnostics finished.
    Health(Result<Box<HealthResult>, (u64, String)>),
    /// Verification finished.
    Verify(Result<Box<VerifyOutput>, (u64, String)>),
    /// Feedforward design finished.
    Feedforward(Result<Box<FeedforwardResult>, (u64, String)>),
}

/// The UI's side of the analysis workers.
#[derive(Debug, Clone)]
pub struct Analysis {
    ident: Sender<IdentJob>,
    tune: Sender<TuneJob>,
    diag: Sender<DiagJob>,
    verify: Sender<VerifyJob>,
    ff: Sender<FeedforwardJob>,
    /// Results.
    pub rx: Receiver<AnalysisEvent>,
}

impl Analysis {
    /// Queues an identification (replacing any queued one).
    pub fn identify(&self, job: IdentJob) {
        let _ = self.ident.send(job);
    }

    /// Queues a tuning evaluation (replacing any queued one).
    pub fn tune(&self, job: TuneJob) {
        let _ = self.tune.send(job);
    }

    /// Queues a diagnostics run (replacing any queued one).
    pub fn diagnose(&self, job: DiagJob) {
        let _ = self.diag.send(job);
    }

    /// Queues a verification (replacing any queued one).
    pub fn verify(&self, job: VerifyJob) {
        let _ = self.verify.send(job);
    }

    /// Queues a feedforward design (replacing any queued one).
    pub fn feedforward(&self, job: FeedforwardJob) {
        let _ = self.ff.send(job);
    }
}

fn worker<J: Send + 'static>(
    name: &str,
    rx: Receiver<J>,
    out: Sender<AnalysisEvent>,
    wake: Wake,
    run: impl Fn(J) -> AnalysisEvent + Send + 'static,
    id_of: impl Fn(&J) -> u64 + Send + 'static,
    fail: impl Fn(u64, String) -> AnalysisEvent + Send + 'static,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while let Ok(mut job) = rx.recv() {
                // Latest wins.
                while let Ok(newer) = rx.try_recv() {
                    job = newer;
                }
                let id = id_of(&job);
                let ev = std::panic::catch_unwind(AssertUnwindSafe(|| run(job)))
                    .unwrap_or_else(|_| fail(id, "internal error in the analysis".into()));
                if out.send(ev).is_err() {
                    break;
                }
                wake();
            }
        })
        .map(|_| ())
        .map_err(|e| format!("cannot start the analysis worker: {e}"))
}

/// Starts the workers.
pub fn spawn(wake: Wake) -> Result<Analysis, String> {
    let (ident_tx, ident_rx) = unbounded::<IdentJob>();
    let (tune_tx, tune_rx) = unbounded::<TuneJob>();
    let (diag_tx, diag_rx) = unbounded::<DiagJob>();
    let (verify_tx, verify_rx) = unbounded::<VerifyJob>();
    let (ff_tx, ff_rx) = unbounded::<FeedforwardJob>();
    let (out_tx, out_rx) = unbounded::<AnalysisEvent>();
    worker(
        "ident-worker",
        ident_rx,
        out_tx.clone(),
        wake.clone(),
        |j| AnalysisEvent::Model(run_identify(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Model(Err((id, e))),
    )?;
    worker(
        "diag-worker",
        diag_rx,
        out_tx.clone(),
        wake.clone(),
        |j| AnalysisEvent::Health(run_diagnose(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Health(Err((id, e))),
    )?;
    worker(
        "verify-worker",
        verify_rx,
        out_tx.clone(),
        wake.clone(),
        |j| AnalysisEvent::Verify(run_verify(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Verify(Err((id, e))),
    )?;
    worker(
        "ff-worker",
        ff_rx,
        out_tx.clone(),
        wake.clone(),
        |j| AnalysisEvent::Feedforward(run_feedforward(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Feedforward(Err((id, e))),
    )?;
    worker(
        "tune-worker",
        tune_rx,
        out_tx,
        wake,
        |j| AnalysisEvent::Tune(run_tune(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Tune(Err((id, e))),
    )?;
    Ok(Analysis {
        ident: ident_tx,
        tune: tune_tx,
        diag: diag_tx,
        verify: verify_tx,
        ff: ff_tx,
        rx: out_rx,
    })
}
