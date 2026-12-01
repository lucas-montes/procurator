//! The CI's deploy target in the monolith: the embedded control plane,
//! called directly instead of over HTTP.
//! Why: `ci_service` and `control_plane` never depend on each other; this
//! composition root is the only place that knows both.

use std::future::Future;
use std::time::Duration;

use ci_service::application::ports::{DeliveryError, Notifier};
use ci_service::domain::event::{EventPayload, Target};
use control_plane::{DesiredVm, ImageDisk, IngressRoute, Publisher, VmImage};

/// Bytes per MiB.
const MIB: u64 = 1024 * 1024;
/// The port name the worker's ingress routes: a service declaring
/// `ports.http` is reachable at `<service>.<environment>.<system>.<domain>`.
const INGRESS_PORT: &str = "http";
/// Waits between deploy attempts; the last repeats forever.
/// Why: a lost deploy means the cluster never converges.
const BACKOFF: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
    Duration::from_mins(30),
];

/// Publishes each `run.succeeded` deployment as the control plane's next
/// generation. `deploy.url` is not used.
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
            let vms = deployment
                .vms()
                .iter()
                .map(|vm| {
                    let memory = vm.memory_mib().saturating_mul(MIB);
                    if let Some(disk) = vm.disk() {
                        let image = VmImage::new(vm.kernel(), vm.initramfs(), vm.cmdline(), disk)
                            .with_resources(vm.cpus(), memory);
                        return DesiredVm::new(vm.id(), vm.worker(), &image);
                    }
                    // A release VM (format 2): its store image and volumes.
                    let disks: Vec<ImageDisk<'_>> = vm
                        .disks()
                        .iter()
                        .map(|d| {
                            ImageDisk::new(
                                d.role().as_str(),
                                d.source(),
                                d.readonly(),
                                d.serial(),
                                d.size_mib(),
                            )
                        })
                        .collect();
                    // Its services' HTTP ports, for the worker's ingress.
                    let served: Vec<(String, &str, u16)> =
                        deployment.release().map_or_else(Vec::new, |release| {
                            release
                                .model()
                                .services()
                                .iter()
                                .filter(|service| service.vm() == Some(vm.id()))
                                .filter_map(|service| {
                                    let port = *service.ports().get(INGRESS_PORT)?;
                                    let host = format!(
                                        "{}.{}.{}",
                                        service.name(),
                                        release.environment(),
                                        release.system()
                                    );
                                    Some((host, service.name(), port))
                                })
                                .collect()
                        });
                    let routes: Vec<IngressRoute<'_>> = served
                        .iter()
                        .map(|(host, service, port)| IngressRoute::new(host, service, *port))
                        .collect();
                    let image =
                        VmImage::with_disks(vm.kernel(), vm.initramfs(), vm.cmdline(), &disks)
                            .with_resources(vm.cpus(), memory)
                            .with_routes(&routes);
                    DesiredVm::new(vm.id(), vm.worker(), &image)
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(DeliveryError::new)?;
            let generation = self
                .publisher
                .deploy(
                    payload.repo(),
                    payload.run(),
                    payload.commit(),
                    deployment.path(),
                    vms,
                )
                .await
                .map_err(DeliveryError::new)?;
            tracing::info!(
                run = payload.run(),
                generation,
                vms = deployment.vms().len(),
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
