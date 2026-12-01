//! GET a JSON document from a service's HTTP API.

use bytes::Bytes;
use http_body_util::{BodyExt as _, Empty};
use hyper::Request;
use hyper::header::{ACCEPT, AUTHORIZATION};
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use serde::de::DeserializeOwned;

use crate::application::delivery::ReadError;

/// Largest answer read.
const MAX_BODY: usize = 8 << 20;

/// A plain HTTP client of one service.
#[derive(Debug, Clone)]
pub struct HttpJson {
    base: String,
    client: Client<HttpConnector, Empty<Bytes>>,
}

impl HttpJson {
    /// A client of the service at `base` (`http://127.0.0.1:8082`).
    #[must_use]
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    /// GETs `path` (from `/`) with `token` as bearer, and reads the JSON.
    ///
    /// # Errors
    ///
    /// 404 is [`ReadError::NotFound`], 401 and 403 [`ReadError::Forbidden`],
    /// anything else that fails [`ReadError::Unavailable`].
    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&str>,
    ) -> Result<T, ReadError> {
        let unavailable = |e: &dyn std::fmt::Display| ReadError::Unavailable(e.to_string());
        let mut request =
            Request::get(format!("{}{path}", self.base)).header(ACCEPT, "application/json");
        if let Some(token) = token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request.body(Empty::new()).map_err(|e| unavailable(&e))?;
        let response = self
            .client
            .request(request)
            .await
            .map_err(|e| unavailable(&e))?;
        match response.status().as_u16() {
            200..=299 => {}
            404 => return Err(ReadError::NotFound),
            401 | 403 => return Err(ReadError::Forbidden),
            status => return Err(ReadError::Unavailable(format!("HTTP {status} from {path}"))),
        }
        let body = http_body_util::Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await
            .map_err(|e| unavailable(&e))?
            .to_bytes();
        serde_json::from_slice(&body).map_err(|e| unavailable(&e))
    }
}
