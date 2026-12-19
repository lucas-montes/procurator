//! [`CiReads`] over the CI's HTTP API, for a repohub running apart from it
//! (`ci_url` in repohub's TOML).

use std::collections::BTreeMap;

use serde::Deserialize;

use super::http_json::HttpJson;
use crate::application::delivery::{CiReads, ReadError, Viewer};
use crate::domain::{CheckView, DeploymentView, PushView, RunDetail, RunSummary};

/// The CI at a base URL.
#[derive(Debug, Clone)]
pub struct HttpCi {
    http: HttpJson,
}

impl HttpCi {
    #[must_use]
    pub fn new(base: &str) -> Self {
        Self {
            http: HttpJson::new(base),
        }
    }
}

#[derive(Deserialize)]
struct RunsBody {
    runs: Vec<RunBody>,
}

#[derive(Deserialize)]
struct RunBody {
    id: i64,
    commit: String,
    #[serde(rename = "ref")]
    git_ref: String,
    pusher: Option<String>,
    status: String,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    #[serde(default)]
    checks: BTreeMap<String, u32>,
}

impl RunBody {
    fn into_summary(self) -> RunSummary {
        RunSummary::new(
            self.id,
            self.commit,
            self.git_ref,
            self.status,
            self.created_at,
        )
        .with_pusher(self.pusher)
        .with_times(self.started_at, self.finished_at)
        .with_checks(self.checks.into_iter().collect())
    }
}

#[derive(Deserialize)]
struct ChecksBody {
    checks: Vec<CheckBody>,
}

#[derive(Deserialize)]
struct CheckBody {
    attr: String,
    system: String,
    status: String,
    drv_path: Option<String>,
    #[serde(default)]
    outputs: Vec<String>,
}

#[derive(Deserialize)]
struct PushesBody {
    pushes: Vec<PushBody>,
}

#[derive(Deserialize)]
struct PushBody {
    kind: String,
    cache: String,
    paths: u64,
    error: Option<String>,
    at: i64,
}

#[derive(Deserialize)]
struct DeploymentsBody {
    deployments: Vec<DeploymentRecordBody>,
}

#[derive(Deserialize)]
struct DeploymentRecordBody {
    id: i64,
    run: i64,
    state: String,
    deployment: DeploymentBody,
}

#[derive(Deserialize)]
struct DeploymentBody {
    path: String,
    project: String,
    environment: String,
    revision: String,
}

impl DeploymentRecordBody {
    fn into_view(self) -> DeploymentView {
        let deployment = self.deployment;
        DeploymentView::new(self.id, self.run, self.state, deployment.path).with_scope(
            deployment.project,
            deployment.environment,
            deployment.revision,
        )
    }
}

impl CiReads for HttpCi {
    async fn runs(
        &self,
        viewer: Viewer<'_>,
        owner: &str,
        repo: &str,
        limit: u32,
    ) -> Result<Vec<RunSummary>, ReadError> {
        let body: RunsBody = self
            .http
            .get(
                &format!("/api/repos/{owner}/{repo}/runs?limit={limit}"),
                viewer.token(),
            )
            .await?;
        Ok(body.runs.into_iter().map(RunBody::into_summary).collect())
    }

    async fn run(&self, viewer: Viewer<'_>, id: i64) -> Result<RunDetail, ReadError> {
        let run: RunBody = self
            .http
            .get(&format!("/api/runs/{id}"), viewer.token())
            .await?;
        let checks: ChecksBody = self
            .http
            .get(&format!("/api/runs/{id}/checks"), viewer.token())
            .await?;
        let pushes: PushesBody = self
            .http
            .get(&format!("/api/runs/{id}/pushes"), viewer.token())
            .await?;
        let mut counts: BTreeMap<String, u32> = BTreeMap::new();
        for check in &checks.checks {
            match counts.get_mut(check.status.as_str()) {
                Some(count) => *count += 1,
                None => {
                    counts.insert(check.status.clone(), 1);
                }
            }
        }
        Ok(RunDetail::new(
            run.into_summary().with_checks(counts.into_iter().collect()),
            checks
                .checks
                .into_iter()
                .map(|c| CheckView::new(c.attr, c.system, c.status, c.drv_path, c.outputs))
                .collect(),
            pushes
                .pushes
                .into_iter()
                .map(|p| PushView::new(p.kind, p.cache, p.paths, p.error, p.at))
                .collect(),
        ))
    }

    async fn deployments(
        &self,
        viewer: Viewer<'_>,
        owner: &str,
        repo: &str,
        limit: u32,
    ) -> Result<Vec<DeploymentView>, ReadError> {
        let body: DeploymentsBody = self
            .http
            .get(
                &format!("/api/repos/{owner}/{repo}/deployments?limit={limit}"),
                viewer.token(),
            )
            .await?;
        Ok(body
            .deployments
            .into_iter()
            .map(DeploymentRecordBody::into_view)
            .collect())
    }
}
