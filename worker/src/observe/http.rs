//! Plain HTTP GETs to a service on its VM: health checks and app metrics.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;

#[derive(Debug, Clone)]
pub struct Http {
    client: Client<HttpConnector, Empty<Bytes>>,
}

/// What a GET answered.
#[derive(Debug)]
pub struct Answer {
    status: u16,
    body: String,
}

impl Answer {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn into_body(self) -> String {
        self.body
    }
}

impl Http {
    pub fn new() -> Self {
        Self {
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    /// GETs `http://<ip>:<port><path>` within `timeout`, reading at most
    /// `limit` bytes of the body (the rest is cut).
    ///
    /// # Errors
    ///
    /// What failed, as text: the URL, the connection, the timeout or the body.
    pub async fn get(
        &self,
        ip: &str,
        port: u16,
        path: &str,
        timeout: Duration,
        limit: usize,
    ) -> Result<Answer, String> {
        let uri: hyper::Uri = format!("http://{ip}:{port}{path}")
            .parse()
            .map_err(|error| format!("bad url: {error}"))?;
        let exchange = async {
            let response = self
                .client
                .get(uri)
                .await
                .map_err(|error| format!("{error}"))?;
            let status = response.status().as_u16();
            let body = match Limited::new(response.into_body(), limit).collect().await {
                Ok(body) => String::from_utf8_lossy(&body.to_bytes()).into_owned(),
                Err(error) => format!("(body: {error})"),
            };
            Ok(Answer { status, body })
        };
        tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| format!("no answer within {}ms", timeout.as_millis()))?
    }
}
