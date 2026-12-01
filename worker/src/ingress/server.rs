//! The worker's app ingress (decision D5 in
//! `context/plans/observability-ui.md`): plain HTTP, routed by Host. A
//! request for `<service>.<environment>.<system>.<domain>` goes to the
//! service's HTTP port on the VM that runs it, and is counted for that VM
//! (`Handle::record_request`, path `<service> <path>`), which the heartbeat
//! reports. No TLS yet: terminate it in front.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode, Uri, header::HOST};
use axum::routing::any;
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::config::IngressConfig;
use crate::vmm::{Factory, Handle, Reader, Registry};

/// Longest wait for a VM's answer.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);

struct Ingress<F: Factory> {
    registry: Registry<F, Reader>,
    client: Client<HttpConnector, Body>,
    /// The suffix after the route host, with its leading dot.
    suffix: String,
}

/// Where a request goes.
struct Target {
    vm: String,
    service: String,
    upstream: SocketAddr,
}

/// Serves the ingress on `config`'s address until the listener fails.
///
/// # Errors
///
/// When the address can't be bound or serving fails.
pub async fn serve_ingress<F: Factory>(
    config: IngressConfig,
    registry: Registry<F, Reader>,
) -> std::io::Result<()> {
    let state = Arc::new(Ingress {
        registry,
        client: Client::builder(TokioExecutor::new()).build(HttpConnector::new()),
        suffix: format!(".{}", config.domain().to_ascii_lowercase()),
    });
    let app = Router::new().fallback(any(forward::<F>)).with_state(state);
    let listener = TcpListener::bind(config.listen_addr()).await?;
    info!(addr = %config.listen_addr(), domain = config.domain(), "ingress listening");
    axum::serve(listener, app).await
}

/// The route host of `host` (`api.prod.shop` of `api.prod.shop.apps.local:8100`).
fn route_host<'a>(host: &'a str, suffix: &str) -> Option<&'a str> {
    let host = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            name
        } else {
            host
        }
    });
    let cut = host.len().checked_sub(suffix.len())?;
    (host.get(cut..)?.eq_ignore_ascii_case(suffix)).then(|| &host[..cut])
}

impl<F: Factory> Ingress<F> {
    async fn target(&self, host: &str) -> Option<Target> {
        let vms = self.registry.get().await;
        vms.iter().find_map(|(vm, handle)| {
            let route = handle
                .routes()
                .iter()
                .find(|route| route.host().eq_ignore_ascii_case(host))?;
            let ip = handle.ip().parse().ok()?;
            Some(Target {
                vm: vm.clone(),
                service: route.service().to_owned(),
                upstream: SocketAddr::new(ip, route.port()),
            })
        })
    }

    async fn count(&self, target: &Target, path: &str, status: StatusCode, started: Instant) {
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let vms = self.registry.get().await;
        if let Some(handle) = vms.get(&target.vm) {
            handle.record_request(
                &format!("{} {path}", target.service),
                status.as_u16(),
                latency_ms,
            );
        }
    }
}

fn reply(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(message));
    *response.status_mut() = status;
    response
}

async fn forward<F: Factory>(
    State(ingress): State<Arc<Ingress<F>>>,
    mut request: Request<Body>,
) -> Response<Body> {
    let started = Instant::now();
    let Some(host) = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|host| route_host(host, &ingress.suffix))
    else {
        return reply(StatusCode::NOT_FOUND, "no such service here\n");
    };
    let Some(target) = ingress.target(host).await else {
        return reply(StatusCode::NOT_FOUND, "no such service here\n");
    };
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/", |pq| pq.as_str())
        .to_owned();
    let path = request.uri().path().to_owned();
    let Ok(uri) = Uri::builder()
        .scheme("http")
        .authority(target.upstream.to_string())
        .path_and_query(path_and_query)
        .build()
    else {
        return reply(StatusCode::BAD_REQUEST, "bad request path\n");
    };
    *request.uri_mut() = uri;
    let response = match tokio::time::timeout(UPSTREAM_TIMEOUT, ingress.client.request(request))
        .await
    {
        Ok(Ok(response)) => {
            let (parts, body) = response.into_parts();
            Response::from_parts(parts, Body::new(body))
        }
        Ok(Err(error)) => {
            warn!(vm = %target.vm, service = %target.service, %error, "ingress upstream failed");
            reply(StatusCode::BAD_GATEWAY, "the service did not answer\n")
        }
        Err(_) => reply(StatusCode::GATEWAY_TIMEOUT, "the service timed out\n"),
    };
    ingress
        .count(&target, &path, response.status(), started)
        .await;
    response
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::{route_host, serve_ingress};
    use crate::config::IngressConfig;
    use crate::ingress::IngressRoute;
    use crate::test_support::{FakeFactory, FakeHandle, TempDb};
    use crate::vmm::{Handle as _, Reader, Registry, Writer};

    fn free_addr() -> SocketAddr {
        std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap()
    }

    /// One raw HTTP/1.1 GET with `host`; returns the response text.
    async fn get(addr: SocketAddr, host: &str, path: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn routes_by_host_to_the_vm_and_counts_requests() {
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_port = upstream.local_addr().unwrap().port();
        let app =
            axum::Router::new().route("/health", axum::routing::get(|| async { "ok from the vm" }));
        tokio::spawn(async move { axum::serve(upstream, app).await });

        let (db, _guard) = TempDb::create("ingress").await;
        let (reader, mut writer): (Registry<FakeFactory, Reader>, Registry<FakeFactory, Writer>) =
            Registry::<FakeFactory, _>::new(db).split();
        let route = IngressRoute::new("api.prod.shop", "api", upstream_port);
        writer
            .insert(String::from("all"), FakeHandle::serving("127.0.0.1", route))
            .await;

        let addr = free_addr();
        let config: IngressConfig = serde_json::from_str(&format!(
            r#"{{"listen_addr":"{addr}","domain":"apps.local"}}"#
        ))
        .unwrap();
        tokio::spawn(serve_ingress(config, reader.clone()));
        let mut answer = String::new();
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                answer = get(addr, "api.prod.shop.apps.local:8100", "/health?x=1").await;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.ends_with("ok from the vm"), "{answer}");
        let missing = get(addr, "api.prod.shop.apps.local", "/nope").await;
        assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
        let unknown = get(addr, "web.prod.shop.apps.local", "/").await;
        assert!(unknown.starts_with("HTTP/1.1 404"), "{unknown}");

        let vms = reader.get().await;
        let counted: Vec<_> = vms["all"]
            .requests()
            .into_iter()
            .map(|(path, stats)| (path, stats.requests(), stats.client_errors()))
            .collect();
        assert_eq!(
            counted,
            [
                (String::from("api /health"), 1, 0),
                (String::from("api /nope"), 1, 1)
            ]
        );
    }

    #[test]
    fn strips_the_domain_and_port() {
        let suffix = ".apps.local";
        assert_eq!(
            route_host("api.prod.shop.apps.local", suffix),
            Some("api.prod.shop")
        );
        assert_eq!(
            route_host("API.prod.shop.Apps.Local:8100", suffix),
            Some("API.prod.shop")
        );
        assert_eq!(route_host("api.prod.shop.other", suffix), None);
        assert_eq!(route_host("apps.local", suffix), None);
    }
}
