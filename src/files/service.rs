//! The file service: loads files in the background and reports to the event loop.

use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::load::load;
use crate::core::buffer::BufferId;
use crate::core::event::{LoadFailure, LoadFailureKind, ServiceMessage};
use crate::core::location::Location;
use crate::env::EnvResolver;

/// A request to the file service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRequest {
    /// Read a file into a buffer.
    Load {
        /// The buffer to fill.
        buffer: BufferId,
        /// The file.
        location: Location,
    },
}

/// Runs the file service until `cancel` fires or the request channel closes.
///
/// Each load runs as its own task, so a slow file never delays another. Results go to
/// `results`, which the event loop always drains; progress reports are dropped when that
/// channel is full, because a newer report will follow. Files larger than `max_file_size`
/// bytes are refused.
pub async fn run(
    mut requests: mpsc::Receiver<FileRequest>,
    results: mpsc::Sender<ServiceMessage>,
    envs: Arc<dyn EnvResolver>,
    max_file_size: u64,
    cancel: CancellationToken,
) {
    let mut loads = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            request = requests.recv() => {
                let Some(FileRequest::Load { buffer, location }) = request else { break };
                let results = results.clone();
                let envs = Arc::clone(&envs);
                let cancel = cancel.child_token();
                loads.spawn(async move {
                    let message = load_one(
                        buffer,
                        &location,
                        &results,
                        envs.as_ref(),
                        max_file_size,
                        &cancel,
                    )
                    .await;
                    if let Some(message) = message {
                        // The loop always drains this channel, so waiting here is safe.
                        let _ = results.send(message).await;
                    }
                });
            }
            Some(_) = loads.join_next(), if !loads.is_empty() => {}
        }
    }
    loads.abort_all();
}

async fn load_one(
    buffer: BufferId,
    location: &Location,
    results: &mpsc::Sender<ServiceMessage>,
    envs: &dyn EnvResolver,
    max_file_size: u64,
    cancel: &CancellationToken,
) -> Option<ServiceMessage> {
    let Some(env) = envs.resolve(location.env) else {
        return Some(ServiceMessage::FileLoaded {
            buffer,
            result: Err(LoadFailure {
                kind: LoadFailureKind::Other,
                detail: format!("environment {} is not available", location.env),
            }),
        });
    };
    let progress = |bytes: u64, total: Option<u64>| {
        let _ = results.try_send(ServiceMessage::LoadProgress {
            buffer,
            bytes,
            total,
        });
    };
    match load(&env, &location.path, max_file_size, &progress, cancel).await {
        Ok(file) => Some(ServiceMessage::FileLoaded {
            buffer,
            result: Ok(file),
        }),
        Err(super::LoadError::Cancelled) => None,
        Err(error) => {
            tracing::info!(path = %location, %error, "could not load file");
            Some(ServiceMessage::FileLoaded {
                buffer,
                result: Err(error.to_failure()),
            })
        }
    }
}
