//! `LineStream`: stdout lines as they arrive, then the exit mapping (for `update`, install progress).

use tokio::sync::mpsc;

use crate::error::ChctlError;
use crate::record::CommandRecord;

/// One item of a [`LineStream`]. `Exit` is always last.
#[derive(Debug)]
pub enum StreamEvent {
    /// One stdout line, without its newline.
    Line(String),
    /// The process finished: `Ok` on exit 0, else the error from the exit table.
    Exit(Box<Result<CommandRecord, ChctlError>>),
}

/// Stdout lines of a running invocation. Dropping it kills the child and records `Cancelled`.
#[derive(Debug)]
pub struct LineStream {
    rx: mpsc::Receiver<StreamEvent>,
}

impl LineStream {
    /// A stream fed by a channel; `FakeChctl` uses this.
    pub fn new(rx: mpsc::Receiver<StreamEvent>) -> Self {
        Self { rx }
    }

    /// A stream that yields `events` and ends.
    pub fn from_events(events: impl IntoIterator<Item = StreamEvent>) -> Self {
        let events: Vec<StreamEvent> = events.into_iter().collect();
        let (tx, rx) = mpsc::channel(events.len().max(1));
        for e in events {
            // Capacity equals the event count, so this never fails.
            let _ = tx.try_send(e);
        }
        Self { rx }
    }

    /// The next event; `None` after `Exit` (or if the producer vanished without one).
    pub async fn next(&mut self) -> Option<StreamEvent> {
        self.rx.recv().await
    }

    /// Reads to the end: every line, then the exit result (`Cancelled` if no `Exit` came).
    pub async fn collect(mut self) -> (Vec<String>, Result<CommandRecord, ChctlError>) {
        let mut lines = Vec::new();
        while let Some(event) = self.next().await {
            match event {
                StreamEvent::Line(l) => lines.push(l),
                StreamEvent::Exit(r) => return (lines, *r),
            }
        }
        (lines, Err(ChctlError::Cancelled))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn from_events_yields_lines_then_exit() {
        let s = LineStream::from_events([
            StreamEvent::Line("a".into()),
            StreamEvent::Line("b".into()),
            StreamEvent::Exit(Box::new(Err(ChctlError::Timeout))),
        ]);
        let (lines, exit) = s.collect().await;
        assert_eq!(lines, ["a", "b"]);
        assert!(matches!(exit, Err(ChctlError::Timeout)));
    }
}
