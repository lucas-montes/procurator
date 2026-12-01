//! The delivery pages with fake CI and cache adapters: the routes merge with
//! repohub's others, every page renders, and private repos stay hidden.

use std::sync::Arc;

use axum::Router;
use repohub::application::delivery::{CacheReads, CiReads, ReadError, Viewer};
use repohub::domain::{
    CachePoint, CheckView, DeploymentView, InsightsConfig, PushView, RunDetail, RunSummary,
    ServiceDecl, Visibility,
};
use repohub::{AccessService, Config, Database, DeliveryState};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

struct FakeCi;

fn summary() -> RunSummary {
    RunSummary::new(
        7,
        String::from("0123456789abcdef0123456789abcdef01234567"),
        String::from("refs/heads/main"),
        String::from("passed"),
        1_000,
    )
    .with_pusher(Some(String::from("dev")))
    .with_times(Some(1_010), Some(1_100))
    .with_checks(vec![
        (String::from("cached"), 2),
        (String::from("passed"), 1),
    ])
}

fn deployment() -> DeploymentView {
    DeploymentView::new(
        3,
        7,
        String::from("delivered"),
        String::from("/nix/store/r-release.json"),
        vec![(String::from("all"), String::from("worker-2"))],
    )
    .with_release(
        String::from("shop"),
        String::from("prod"),
        vec![
            ServiceDecl::new(
                String::from("api"),
                Some(String::from("all")),
                String::from("app"),
                vec![(String::from("http"), 20000)],
                true,
            ),
            ServiceDecl::new(
                String::from("db"),
                Some(String::from("all")),
                String::from("ready-made"),
                vec![(String::from("postgres"), 5432)],
                true,
            ),
        ],
        vec![(String::from("api"), String::from("db"))],
    )
}

#[allow(
    unknown_lints,
    clippy::unused_async_trait_impl,
    reason = "fakes keep the trait's async shape"
)]
impl CiReads for FakeCi {
    async fn runs(
        &self,
        _: Viewer<'_>,
        _: &str,
        _: &str,
        _: u32,
    ) -> Result<Vec<RunSummary>, ReadError> {
        Ok(vec![summary()])
    }

    async fn run(&self, _: Viewer<'_>, id: i64) -> Result<RunDetail, ReadError> {
        if id != 7 {
            return Err(ReadError::NotFound);
        }
        Ok(RunDetail::new(
            summary(),
            vec![CheckView::new(
                String::from("checks.x86_64-linux.api"),
                String::from("x86_64-linux"),
                String::from("passed"),
                Some(String::from("/nix/store/d-api.drv")),
                vec![String::from("/nix/store/o-api")],
            )],
            vec![PushView::new(
                String::from("closure"),
                String::from("public"),
                462,
                None,
                1_100,
            )],
        ))
    }

    async fn deployments(
        &self,
        _: Viewer<'_>,
        _: &str,
        _: &str,
        _: u32,
    ) -> Result<Vec<DeploymentView>, ReadError> {
        Ok(vec![deployment()])
    }
}

struct FakeCache;

#[allow(
    unknown_lints,
    clippy::unused_async_trait_impl,
    reason = "fakes keep the trait's async shape"
)]
impl CacheReads for FakeCache {
    async fn stats(&self, _: &str, _: i64) -> Result<(i64, Vec<CachePoint>), ReadError> {
        Ok((60, vec![CachePoint::new(60, 9, 1, 2, 2048)]))
    }
}

async fn get(addr: std::net::SocketAddr, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn every_page_renders_and_private_repos_stay_hidden() {
    let file = std::env::temp_dir().join(format!("repohub-pages-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let db = Database::new(&format!("sqlite://{}", file.display()))
        .await
        .unwrap();
    let user = db.create_user("dev", None).await.unwrap();
    let project = db.create_project("demo", user, None).await.unwrap();
    db.create_repository(project, "shop", "dev@localhost:dev/shop.git")
        .await
        .unwrap();
    db.create_repository(project, "secret", "dev@localhost:dev/secret.git")
        .await
        .unwrap();
    let access = AccessService::new(db.clone());
    access
        .set_visibility("dev", "shop", Visibility::Public)
        .await
        .unwrap();
    access
        .set_visibility("dev", "secret", Visibility::Private)
        .await
        .unwrap();

    let state = DeliveryState::new(db.clone(), "/nonexistent")
        .with_ci(FakeCi)
        .with_cache(FakeCache)
        .with_insights(Some(InsightsConfig::new(300, 3600, 0.05)));
    let config = Config::default();
    let app: Router = repohub::github_routes()
        .with_state(repohub::GithubAppState::new(db, &config))
        .merge(repohub::delivery_routes().with_state(Arc::new(state)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });

    for (path, expected) in [
        ("/dev/demo/shop/-/runs", "0123456789ab"),
        ("/dev/demo/shop/-/runs/7", "/nix/store/o-api"),
        ("/dev/demo/shop/-/deployments", "postgres:5432"),
        ("/dev/demo/shop/-/services/api", "Health check"),
        ("/dev/demo/shop/-/cache", "90%"),
        ("/dev/demo/-/map", "all @ worker-2"),
        ("/dev/demo/-/insights", "Change failure rate"),
        ("/assets/charts.js", "uPlot"),
        (
            "/-/repos/dev/shop/runs/7",
            "location: /dev/demo/shop/-/runs/7",
        ),
    ] {
        let response = get(addr, path).await;
        let ok = response.starts_with("HTTP/1.1 200") || response.starts_with("HTTP/1.1 303");
        assert!(ok, "{path}: {response}");
        assert!(response.contains(expected), "{path} lacks {expected:?}");
    }
    let hidden = get(addr, "/dev/demo/secret/-/runs").await;
    assert!(hidden.starts_with("HTTP/1.1 404"), "{hidden}");
    let missing = get(addr, "/dev/demo/shop/-/runs/8").await;
    assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
    let _ = std::fs::remove_file(file);
}
