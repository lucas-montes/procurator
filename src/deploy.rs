//! The CI's deploy target in the monolith: the embedded control plane,
//! called directly instead of over HTTP.
//! Why: `ci_service` and `control_plane` never depend on each other; this
//! composition root is the only place that knows both.

use std::future::Future;
use std::time::Duration;

use ci_service::application::ports::{DeliveryError, Notifier};
use ci_service::domain::event::{EventPayload, Target};
use control_plane::Publisher;

/// Waits between deploy attempts; the last repeats forever.
/// Why: a lost deploy means the cluster never converges.
const BACKOFF: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
    Duration::from_mins(30),
];

/// Publishes each `run.succeeded` deployment file to the embedded control
/// plane, as its scope's next generation. `deploy.url` is not used.
#[derive(Debug)]
pub struct ControlPlaneDeploy {
    publisher: Publisher,
}

impl ControlPlaneDeploy {
    /// Deploy through `publisher`.
    pub fn new(publisher: Publisher) -> Self {
        Self { publisher }
    }
}

impl Notifier for ControlPlaneDeploy {
    fn deliver(
        &self,
        _target: &Target,
        payload: &EventPayload,
    ) -> impl Future<Output = Result<(), DeliveryError>> + Send {
        async move {
            let Some(deployment) = payload.deployment() else {
                return Err(DeliveryError::new("no deployment in the event"));
            };
            let published = self
                .publisher
                .publish(deployment.path())
                .await
                .map_err(DeliveryError::new)?;
            tracing::info!(
                run = payload.run(),
                project = published.project(),
                environment = published.environment(),
                generation = published.generation(),
                changed = published.changed(),
                "deployed"
            );
            Ok(())
        }
    }

    fn retry_delay(&self, _target: &Target, attempts: u32) -> Option<Duration> {
        let last = BACKOFF.len() - 1;
        let index = usize::try_from(attempts.saturating_sub(1)).map_or(last, |i| i.min(last));
        BACKOFF.get(index).copied()
    }
}

/// Where the CI's deploys go: the embedded control plane, or each repo's
/// `deploy.url` over HTTP. One type for both, so the CI runtime has one type.
#[derive(Debug)]
pub enum Deploys {
    ControlPlane(ControlPlaneDeploy),
    Http(ci_service::adapters::webhook::HttpDeploy),
}

impl Notifier for Deploys {
    fn deliver(
        &self,
        target: &Target,
        payload: &EventPayload,
    ) -> impl Future<Output = Result<(), DeliveryError>> + Send {
        async move {
            match self {
                Self::ControlPlane(deploys) => deploys.deliver(target, payload).await,
                Self::Http(deploys) => deploys.deliver(target, payload).await,
            }
        }
    }

    fn retry_delay(&self, target: &Target, attempts: u32) -> Option<Duration> {
        match self {
            Self::ControlPlane(deploys) => deploys.retry_delay(target, attempts),
            Self::Http(deploys) => deploys.retry_delay(target, attempts),
        }
    }
}
