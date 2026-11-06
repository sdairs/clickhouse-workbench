//! `AuthAware<C: Chctl>`: wraps the `Chctl` other features use for one-off Cloud invocations
//! (dialogs, reads outside the scheduler), so an exit 4 from any of them reaches this feature
//! once, as an [`AuthSignal`], instead of each caller toasting its own "auth required".
//!
//! Refresh failures and jobs need no wrapper: the inventory already sets
//! `ScopeHealth::AuthRequired` and pauses Cloud kinds, and jobs fail with `auth_required`; the
//! feature's `poll` observes both.

use std::sync::{Arc, Mutex, PoisonError};

use wb_chctl::{Chctl, ChctlError, Invocation, LineStream, Output};

/// One exit 4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthSignal {
    /// The invocation was a write.
    pub mutating: bool,
    /// chctl's envelope message.
    pub message: String,
}

/// Exit 4s waiting for the feature's `poll`.
#[derive(Default)]
pub struct AuthSignals(Mutex<Vec<AuthSignal>>);

impl AuthSignals {
    pub fn push(&self, s: AuthSignal) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(s);
    }

    pub fn drain(&self) -> Vec<AuthSignal> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// A `Chctl` that reports exit 4 to [`AuthSignals`] and otherwise behaves exactly like `C`.
pub struct AuthAware<C: Chctl> {
    inner: C,
    signals: Arc<AuthSignals>,
}

impl<C: Chctl> AuthAware<C> {
    pub fn new(inner: C, signals: Arc<AuthSignals>) -> Self {
        Self { inner, signals }
    }

    fn note(&self, mutating: bool, e: &ChctlError) {
        if let ChctlError::AuthRequired { message, .. } = e {
            self.signals.push(AuthSignal {
                mutating,
                message: message.clone(),
            });
        }
    }
}

#[async_trait::async_trait]
impl<C: Chctl> Chctl for AuthAware<C> {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        let mutating = inv.mutating;
        let r = self.inner.run(inv).await;
        if let Err(e) = &r {
            self.note(mutating, e);
        }
        r
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        let mutating = inv.mutating;
        let r = self.inner.stream_lines(inv).await;
        if let Err(e) = &r {
            self.note(mutating, e);
        }
        r
    }

    fn version(&self) -> &semver::Version {
        self.inner.version()
    }
}

/// `Arc<dyn Chctl>` is a `Chctl` too, so the app can wrap whichever chctl it runs on.
pub struct Shared(pub Arc<dyn Chctl>);

#[async_trait::async_trait]
impl Chctl for Shared {
    async fn run(&self, inv: Invocation) -> Result<Output, ChctlError> {
        self.0.run(inv).await
    }

    async fn stream_lines(&self, inv: Invocation) -> Result<LineStream, ChctlError> {
        self.0.stream_lines(inv).await
    }

    fn version(&self) -> &semver::Version {
        self.0.version()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use wb_chctl::VecSink;
    use wb_chctl::fake::{FakeChctl, Scenario, scenarios_dir};

    use super::*;

    #[test]
    fn exit_4_is_signalled_once_with_its_write_flag() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let sc = Scenario::load(&scenarios_dir().join("cloud-auth-exit4-write.toml")).unwrap();
        let signals = Arc::new(AuthSignals::default());
        let aware = AuthAware::new(FakeChctl::new(sc, VecSink::new()), signals.clone());
        rt.block_on(async {
            let start = Invocation::new(["cloud", "service", "start", "svc-1"])
                .json()
                .mutating();
            assert!(matches!(
                aware.run(start).await,
                Err(ChctlError::AuthRequired { .. })
            ));
            let ok = Invocation::new(["cloud", "auth", "status"]).json();
            assert!(aware.run(ok).await.is_ok());
        });
        let got = signals.drain();
        assert_eq!(got.len(), 1);
        assert!(got[0].mutating);
        assert!(
            got[0].message.contains("No credentials"),
            "{}",
            got[0].message
        );
        assert!(signals.drain().is_empty());
    }
}
