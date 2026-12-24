//! ONNX Runtime, which the search model and the speech model share.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use ort::environment::Environment;
use ort::session::Session;

/// The runtime allows one environment in a process, so it stays.
static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

/// Loads a network that runs on the processor.
pub(crate) fn open(network: &Path) -> ort::Result<Session> {
    // More threads than this take cores away without being faster.
    let cores = std::thread::available_parallelism().map_or(2, usize::from);
    let environment = {
        let mut shared = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
        match &*shared {
            Some(environment) => environment.clone(),
            None => shared
                .insert(ort::init().with_telemetry(false).build()?)
                .clone(),
        }
    };
    Session::builder(&environment)?
        .with_intra_threads((cores / 2).clamp(1, 4))?
        .with_inter_threads(1)?
        // Waiting threads sleep instead of spinning.
        .with_intra_op_spinning(false)?
        .commit_from_file(network)
}
