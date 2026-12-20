//! The worker's app ingress: plain HTTP, routed by Host. No TLS yet:
//! terminate it in front.
//!
//! - **From outside:** a request for `<service>.<environment>.<project>.<domain>`
//!   goes to the routed port on the VM that runs the service, counted for
//!   that VM as `<service> <path>` (`Handle::record_request`).
//! - **From a VM of this worker** (its source address is the VM's IP): only
//!   the hosts its services declare in `calls` (with or without the domain)
//!   are served, on the called port, even when the service has no route;
//!   anything else gets 403. Counted for the called VM as
//!   `<service> <- <caller vm>`, so each call has its own series.
//! - **Across workers:** a declared call whose service runs on another
//!   worker goes to that worker's ingress (asked of the control plane,
//!   `Locator`) with the cluster's peer secret, the port name and the
//!   caller. The other ingress serves it on that port, routed or not, and
//!   counts it as a call. Without the secret a request is an outside one.

use std::borrow::Cow;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{
    HeaderMap, HeaderValue, Request, Response, StatusCode, Uri,
    header::{HOST, HeaderName},
};
use axum::routing::any;
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::config::IngressConfig;
use crate::ingress::locate::Location;
use crate::ingress::{Locator, Reach, Refusal};
use crate::vmm::{Factory, Handle, Reader, Registry};

/// Longest wait for a VM's answer.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);

/// The cluster's peer secret: the request is a call another worker forwards.
const PEER: HeaderName = HeaderName::from_static("x-procurator-peer");
/// The called port's name, on a forwarded call.
const PORT: HeaderName = HeaderName::from_static("x-procurator-port");
/// The calling VM's key, on a forwarded call.
const CALLER: HeaderName = HeaderName::from_static("x-procurator-caller");

struct Ingress<F: Factory> {
    registry: Registry<F, Reader>,
    reach: Reach,
    client: Client<HttpConnector, Body>,
    /// The suffix after the route host, with its leading dot.
    suffix: String,
    /// Calls across workers; none without a peer secret.
    peers: Option<Peers>,
}

/// What calls across workers need.
struct Peers {
    secret: HeaderValue,
    locator: Locator,
}

/// A VM of this worker a request goes to, and the path it is counted under.
struct Target {
    vm: String,
    service: String,
    upstream: SocketAddr,
    /// The calling VM, for a call.
    caller: Option<String>,
}

/// Where a request goes.
enum Destination {
    Local(Target),
    /// Another worker's ingress, for a declared call from `caller`.
    Peer {
        location: Arc<Location>,
        host: String,
        port: String,
        caller: String,
    },
}

/// A refused request: its status and message.
struct Refused(StatusCode, Cow<'static, str>);

impl Refused {
    const fn fixed(status: StatusCode, message: &'static str) -> Self {
        Self(status, Cow::Borrowed(message))
    }
}

/// Serves the ingress on `config`'s address until the listener fails.
/// `locator` finds the worker of a called service that is not here; calls
/// across workers also need `config`'s peer secret.
///
/// # Errors
///
/// When the address can't be bound or serving fails.
pub async fn serve_ingress<F: Factory>(
    config: IngressConfig,
    registry: Registry<F, Reader>,
    reach: Reach,
    locator: Option<Locator>,
) -> std::io::Result<()> {
    let peers = match (config.peer_secret(), locator) {
        (Some(secret), Some(locator)) => {
            let secret = HeaderValue::from_str(secret).ok();
            if secret.is_none() {
                warn!("ingress peer_secret is not a header value: no calls across workers");
            }
            secret.map(|secret| Peers { secret, locator })
        }
        _ => None,
    };
    let state = Arc::new(Ingress {
        registry,
        reach,
        client: Client::builder(TokioExecutor::new()).build(HttpConnector::new()),
        suffix: format!(".{}", config.domain().to_ascii_lowercase()),
        peers,
    });
    let app = Router::new().fallback(any(forward::<F>)).with_state(state);
    let listener = TcpListener::bind(config.listen_addr()).await?;
    info!(addr = %config.listen_addr(), domain = config.domain(), "ingress listening");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// `host` without a trailing `:<port>`.
fn strip_port(host: &str) -> &str {
    host.rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(name, _)| name)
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

/// Whether `given` is `secret`, compared in constant time.
fn same(given: &[u8], secret: &[u8]) -> bool {
    given.len() == secret.len()
        && given
            .iter()
            .zip(secret)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

impl<F: Factory> Ingress<F> {
    /// A routed service, for a request from outside.
    async fn target(&self, host: &str) -> Option<Target> {
        let vms = self.registry.get().await;
        vms.iter().find_map(|(vm, handle)| {
            let route = handle.route(host)?;
            let ip = handle.ip().parse().ok()?;
            Some(Target {
                vm: vm.clone(),
                service: route.service().to_owned(),
                upstream: SocketAddr::new(ip, route.port()),
                caller: None,
            })
        })
    }

    /// The VM of this worker whose address is `peer`, if any.
    async fn caller(&self, peer: IpAddr) -> Option<String> {
        let vms = self.registry.get().await;
        vms.iter()
            .find(|(_, handle)| handle.ip().parse::<IpAddr>().is_ok_and(|ip| ip == peer))
            .map(|(vm, _)| vm.clone())
    }

    /// Whether `headers` carry the cluster's peer secret.
    fn forwarded_by_peer(&self, headers: &HeaderMap) -> bool {
        self.peers.as_ref().is_some_and(|peers| {
            headers
                .get(PEER)
                .is_some_and(|given| same(given.as_bytes(), peers.secret.as_bytes()))
        })
    }

    /// Where a request with Host `header` from `peer` goes, or why not.
    async fn resolve(
        &self,
        peer: IpAddr,
        header: &str,
        headers: &HeaderMap,
    ) -> Result<Destination, Refused> {
        if let Some(caller) = self.caller(peer).await {
            // Why: a VM may name the host with or without the domain.
            let host = route_host(header, &self.suffix).unwrap_or_else(|| strip_port(header));
            return match self.reach.resolve(&caller, host) {
                Ok(called) => self
                    .local(called.vm(), called.service(), called.port(), caller)
                    .await
                    .map(Destination::Local),
                Err(Refusal::Undeclared) => Err(Refused::fixed(
                    StatusCode::FORBIDDEN,
                    "this VM does not declare a call to that host\n",
                )),
                Err(Refusal::Elsewhere { host, port }) => self.elsewhere(caller, host, port).await,
            };
        }
        let host = route_host(header, &self.suffix).ok_or(Refused::fixed(
            StatusCode::NOT_FOUND,
            "no such service here\n",
        ))?;
        if self.forwarded_by_peer(headers) {
            return self.forwarded(host, headers).await.map(Destination::Local);
        }
        self.target(host)
            .await
            .map(Destination::Local)
            .ok_or(Refused::fixed(
                StatusCode::NOT_FOUND,
                "no such service here\n",
            ))
    }

    /// The called service's VM on this worker, for `caller`.
    async fn local(
        &self,
        vm: &str,
        service: &str,
        port: u16,
        caller: String,
    ) -> Result<Target, Refused> {
        let vms = self.registry.get().await;
        let ip = vms
            .get(vm)
            .and_then(|handle| handle.ip().parse::<IpAddr>().ok())
            .ok_or(Refused::fixed(
                StatusCode::BAD_GATEWAY,
                "the called service has no address yet\n",
            ))?;
        Ok(Target {
            vm: vm.to_owned(),
            service: service.to_owned(),
            upstream: SocketAddr::new(ip, port),
            caller: Some(caller),
        })
    }

    /// A declared call to a service that is not on this worker: to the
    /// ingress of the worker that runs it.
    async fn elsewhere(
        &self,
        caller: String,
        host: String,
        port: String,
    ) -> Result<Destination, Refused> {
        let Some(peers) = &self.peers else {
            return Err(Refused::fixed(
                StatusCode::BAD_GATEWAY,
                "the called service does not run on this worker (no calls across workers: no peer secret)\n",
            ));
        };
        let location = peers.locator.locate(&host).await.map_err(|reason| {
            Refused(
                StatusCode::BAD_GATEWAY,
                Cow::Owned(format!("cannot find {host}: {reason}\n")),
            )
        })?;
        Ok(Destination::Peer {
            location,
            host,
            port,
            caller,
        })
    }

    /// A call another worker forwarded: the named port of `host` here,
    /// routed or not.
    async fn forwarded(&self, host: &str, headers: &HeaderMap) -> Result<Target, Refused> {
        let text = |name| {
            headers
                .get(name)
                .and_then(|value: &HeaderValue| value.to_str().ok())
        };
        let port = text(PORT).ok_or(Refused::fixed(
            StatusCode::BAD_REQUEST,
            "a forwarded call names no port\n",
        ))?;
        let caller = text(CALLER).unwrap_or("another worker");
        let found = self.reach.serve(host, port).ok_or(Refused::fixed(
            StatusCode::NOT_FOUND,
            "no such service here\n",
        ))?;
        self.local(found.vm(), found.service(), found.port(), caller.to_owned())
            .await
    }

    async fn count(&self, target: &Target, path: &str, status: StatusCode, started: Instant) {
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let vms = self.registry.get().await;
        if let Some(handle) = vms.get(&target.vm) {
            let key = match &target.caller {
                Some(caller) => format!("{} <- {caller}", target.service),
                None => format!("{} {path}", target.service),
            };
            handle.record_request(&key, status.as_u16(), latency_ms);
        }
    }
}

fn reply(status: StatusCode, message: impl Into<Body>) -> Response<Body> {
    let mut response = Response::new(message.into());
    *response.status_mut() = status;
    response
}

/// Points `request` at the other worker's ingress, as the forwarded call
/// to `host`'s port `port` from `caller`.
fn to_peer(
    request: &mut Request<Body>,
    secret: &HeaderValue,
    (host, port, caller): (&str, &str, &str),
    suffix: &str,
) -> Result<(), Refused> {
    let invalid = |_| Refused::fixed(StatusCode::BAD_REQUEST, "not a header value\n");
    let headers = request.headers_mut();
    headers.insert(
        HOST,
        HeaderValue::from_str(&format!("{host}{suffix}")).map_err(invalid)?,
    );
    headers.insert(PEER, secret.clone());
    headers.insert(PORT, HeaderValue::from_str(port).map_err(invalid)?);
    headers.insert(CALLER, HeaderValue::from_str(caller).map_err(invalid)?);
    Ok(())
}

async fn forward<F: Factory>(
    State(ingress): State<Arc<Ingress<F>>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request<Body>,
) -> Response<Body> {
    let started = Instant::now();
    let Some(header) = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return reply(StatusCode::NOT_FOUND, "no such service here\n");
    };
    let destination = match ingress.resolve(peer.ip(), header, request.headers()).await {
        Ok(destination) => destination,
        Err(Refused(status, message)) => return reply(status, message),
    };
    // Why: only a worker sets these, never a VM or a client.
    for name in [PEER, PORT, CALLER] {
        request.headers_mut().remove(name);
    }
    let authority = match &destination {
        Destination::Local(target) => Cow::Owned(target.upstream.to_string()),
        Destination::Peer {
            location,
            host,
            port,
            caller,
        } => {
            let Some(peers) = &ingress.peers else {
                return reply(StatusCode::BAD_GATEWAY, "no calls across workers\n");
            };
            if let Err(Refused(status, message)) = to_peer(
                &mut request,
                &peers.secret,
                (host, port, caller),
                &ingress.suffix,
            ) {
                return reply(status, message);
            }
            Cow::Borrowed(location.ingress())
        }
    };
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/", |pq| pq.as_str())
        .to_owned();
    let path = request.uri().path().to_owned();
    let Ok(uri) = Uri::builder()
        .scheme("http")
        .authority(authority.as_ref())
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
            match &destination {
                Destination::Local(target) => {
                    warn!(vm = %target.vm, service = %target.service, %error, "ingress upstream failed");
                }
                Destination::Peer { location, host, .. } => {
                    warn!(worker = location.worker(), ingress = location.ingress(), %host, %error, "forwarded call failed");
                }
            }
            reply(StatusCode::BAD_GATEWAY, "the service did not answer\n")
        }
        Err(_) => reply(StatusCode::GATEWAY_TIMEOUT, "the service timed out\n"),
    };
    // Why only here: a forwarded call is counted by the worker that serves it.
    if let Destination::Local(target) = &destination {
        ingress
            .count(target, &path, response.status(), started)
            .await;
    }
    response
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::{route_host, serve_ingress};
    use crate::config::IngressConfig;
    use crate::ingress::{IngressRoute, Reach};
    use crate::test_support::{FakeFactory, FakeHandle, TempDb};
    use crate::vmm::{Handle as _, Reader, Registry, Writer};

    fn free_addr() -> SocketAddr {
        std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap()
    }

    /// One raw HTTP/1.1 GET with `host`, from 127.0.0.2 (not a VM's
    /// address); returns the response text.
    async fn get(addr: SocketAddr, host: &str, path: &str) -> String {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.2:0".parse().unwrap()).unwrap();
        let mut stream = socket.connect(addr).await.unwrap();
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
        tokio::spawn(serve_ingress(
            config,
            reader.clone(),
            Reach::default(),
            None,
        ));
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
