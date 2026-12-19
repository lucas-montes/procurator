//! The health prober: every `health.interval`, a GET to the health endpoint
//! of each service that declares one, on its VM's IP. A 2xx answer within
//! `health.timeout` passes; `health.retries` failures in a row make it
//! failing (see [`super::Observer::probed`]).

use std::time::Duration;

use futures::future::join_all;
use tokio::time::{MissedTickBehavior, interval};

use super::http::Http;
use super::services;
use crate::config::HealthConfig;
use crate::executor::Executor;
use crate::vmm::{Factory, Handle as _};

/// Most bytes of a health answer read.
const MAX_BODY: usize = 4096;

/// One endpoint to check.
#[derive(Debug)]
struct Target {
    vm: String,
    ip: String,
    service: String,
    port: u16,
    path: String,
}

/// Probes until the worker stops.
pub async fn probe<F: Factory>(executor: Executor<F>, config: HealthConfig) {
    let http = Http::new();
    let mut ticker = interval(config.interval());
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let targets = targets(&executor).await;
        let checks = targets
            .iter()
            .map(|target| check(&http, target, config.timeout()));
        let results = join_all(checks).await;
        for (target, result) in targets.iter().zip(results) {
            executor
                .observer()
                .probed(&target.vm, &target.service, result, config.retries());
        }
    }
}

/// Every declared health endpoint of a running VM whose spec is applied.
async fn targets<F: Factory>(executor: &Executor<F>) -> Vec<Target> {
    let running: Vec<(String, String)> = {
        let vms = executor.state().get().await;
        vms.iter()
            .map(|(key, handle)| (key.clone(), handle.ip().to_owned()))
            .collect()
    };
    let mut targets = Vec::new();
    for (vm, ip) in running {
        let Some(spec) = services::applied(executor.applied(), &vm) else {
            continue;
        };
        let Ok(message) = services::read(&spec) else {
            continue;
        };
        let _ = services::each_of::<F>(&message, |service| {
            if let Some(health) = service.health() {
                targets.push(Target {
                    vm: vm.clone(),
                    ip: ip.clone(),
                    service: service.name().to_owned(),
                    port: health.port(),
                    path: health.path().to_owned(),
                });
            }
        });
    }
    targets
}

/// One check: `Ok` with the body on 2xx, `Err` with what went wrong.
async fn check(http: &Http, target: &Target, timeout: Duration) -> Result<String, String> {
    let answer = http
        .get(&target.ip, target.port, &target.path, timeout, MAX_BODY)
        .await?;
    if answer.ok() {
        Ok(answer.into_body())
    } else {
        let status = answer.status();
        Err(format!("HTTP {status}: {}", answer.into_body()))
    }
}
