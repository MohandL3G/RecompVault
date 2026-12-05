//! Pure-Rust AWS SigV4 path-style S3 client for RustFS.

use bytes::Bytes;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::{Client, Method, Response, StatusCode};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::S3Config;

type HmacSha256 = Hmac<Sha256>;

/// Errors returned by [`S3Client`].
#[derive(Debug, Error)]
pub enum S3Error {
    #[error("invalid S3 endpoint `{0}`")]
    InvalidEndpoint(String),
    #[error("HTTP transport error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("object or bucket not found: {0}")]
    NotFound(String),
    #[error("S3 returned unexpected status {status}: {body}")]
    UnexpectedStatus { status: StatusCode, body: String },
}

/// Signed AWS SigV4 headers produced for a single S3 request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigV4Headers {
    pub host: String,
    pub amz_date: String,
    pub content_sha256: String,
    pub authorization: String,
    pub canonical_request: String,
    pub string_to_sign: String,
}

/// Pure-Rust AWS SigV4 path-style client targeting RustFS or any S3-compatible server.
#[derive(Debug, Clone)]
pub struct S3Client {
    http: Client,
    endpoint: String,
    host_header: String,
    base_path: String,
    bucket: String,
    region: String,
    access_key: String,
    secret_key: String,
}

impl S3Client {
    /// Builds a new [`S3Client`] from [`S3Config`].
    pub fn new(config: &S3Config) -> Result<Self, S3Error> {
        let endpoint = config.endpoint.trim().trim_end_matches('/').to_string();
        let (host_header, base_path) = parse_endpoint_host_and_path(&endpoint)?;
        let http = Client::builder().build()?;

        Ok(Self {
            http,
            endpoint,
            host_header,
            base_path,
            bucket: config.bucket.trim().trim_matches('/').to_string(),
            region: config.region.trim().to_string(),
            access_key: config.access_key.clone(),
            secret_key: config.secret_key.clone(),
        })
    }

    /// Returns the configured bucket name.
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// Ensures the configured bucket exists (`HeadBucket` -> 404 -> `CreateBucket`).
    pub async fn ensure_bucket(&self) -> Result<(), S3Error> {
        let resp = self
            .send_signed(Method::HEAD, None, &[], None)
            .await?;

        match resp.status() {
            s if s.is_success() => Ok(()),
            StatusCode::NOT_FOUND => {
                let body = if self.region == "us-east-1" {
                    Vec::new()
                } else {
                    format!(
                        "<CreateBucketConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><LocationConstraint>{}</LocationConstraint></CreateBucketConfiguration>",
                        self.region
                    )
                    .into_bytes()
                };
                let create_resp = self
                    .send_signed(Method::PUT, None, &body, Some("application/xml"))
                    .await?;
                match create_resp.status() {
                    s if s.is_success() || s == StatusCode::CONFLICT => Ok(()),
                    status => {
                        let text = create_resp.text().await.unwrap_or_default();
                        Err(S3Error::UnexpectedStatus { status, body: text })
                    }
                }
            }
            status => {
                let text = resp.text().await.unwrap_or_default();
                Err(S3Error::UnexpectedStatus { status, body: text })
            }
        }
    }

    /// Uploads an object payload under `object_key`.
    pub async fn put_object(
        &self,
        object_key: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<(), S3Error> {
        let resp = self
            .send_signed(Method::PUT, Some(object_key), bytes, Some(content_type))
            .await?;
        if resp.status().is_success() {
            Ok(())
        } else {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            Err(S3Error::UnexpectedStatus { status, body })
        }
    }

    /// Streams an object response from RustFS.
    pub async fn get_object_response(&self, object_key: &str) -> Result<Response, S3Error> {
        let resp = self
            .send_signed(Method::GET, Some(object_key), &[], None)
            .await?;
        if resp.status().is_success() {
            Ok(resp)
        } else if resp.status() == StatusCode::NOT_FOUND {
            Err(S3Error::NotFound(object_key.to_string()))
        } else {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            Err(S3Error::UnexpectedStatus { status, body })
        }
    }

    /// Downloads an object fully into [`Bytes`].
    pub async fn get_object_bytes(&self, object_key: &str) -> Result<Bytes, S3Error> {
        let resp = self.get_object_response(object_key).await?;
        Ok(resp.bytes().await?)
    }

    /// Deletes an object under `object_key` (treats 404 as already absent).
    pub async fn delete_object(&self, object_key: &str) -> Result<(), S3Error> {
        let resp = self
            .send_signed(Method::DELETE, Some(object_key), &[], None)
            .await?;
        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            Err(S3Error::UnexpectedStatus { status, body })
        }
    }

    async fn send_signed(
        &self,
        method: Method,
        object_key: Option<&str>,
        payload: &[u8],
        content_type: Option<&str>,
    ) -> Result<Response, S3Error> {
        let raw_path = match object_key {
            Some(key) => {
                let clean_key = key.trim_start_matches('/');
                if self.base_path.is_empty() {
                    format!("/{}/{}", self.bucket, clean_key)
                } else {
                    format!("{}/{}/{}", self.base_path, self.bucket, clean_key)
                }
            }
            None => {
                if self.base_path.is_empty() {
                    format!("/{}", self.bucket)
                } else {
                    format!("{}/{}", self.base_path, self.bucket)
                }
            }
        };

        let encoded_path = uri_encode(&raw_path, false);
        let url = format!("{}{}", self.endpoint_origin(), encoded_path);
        let sig = sign_sigv4(
            method.as_str(),
            &encoded_path,
            "",
            &self.host_header,
            &self.region,
            &self.access_key,
            &self.secret_key,
            payload,
            Utc::now(),
        );

        let mut req = self
            .http
            .request(method, &url)
            .header("host", &sig.host)
            .header("x-amz-date", &sig.amz_date)
            .header("x-amz-content-sha256", &sig.content_sha256)
            .header("authorization", &sig.authorization);

        if let Some(ct) = content_type {
            req = req.header("content-type", ct);
        }

        if !payload.is_empty() {
            req = req.body(payload.to_vec());
        }

        Ok(req.send().await?)
    }

    fn endpoint_origin(&self) -> &str {
        if self.base_path.is_empty() {
            &self.endpoint
        } else {
            self.endpoint
                .strip_suffix(&self.base_path)
                .unwrap_or(&self.endpoint)
        }
    }
}

/// Computes AWS Signature Version 4 headers for an S3 path-style request.
#[allow(clippy::too_many_arguments)]
pub fn sign_sigv4(
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    host_header: &str,
    region: &str,
    access_key: &str,
    secret_key: &str,
    payload: &[u8],
    timestamp: DateTime<Utc>,
) -> SigV4Headers {
    let amz_date = timestamp.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = timestamp.format("%Y%m%d").to_string();
    let payload_hash = hex::encode(Sha256::digest(payload));

    let canonical_headers = format!(
        "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
        host_header.trim(),
        payload_hash,
        amz_date
    );
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";

    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        canonical_uri,
        canonical_query,
        canonical_headers,
        signed_headers,
        payload_hash
    );

    let credential_scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let hashed_canonical_request = hex::encode(Sha256::digest(canonical_request.as_bytes()));
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{hashed_canonical_request}"
    );

    let k_secret = format!("AWS4{secret_key}");
    let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    SigV4Headers {
        host: host_header.trim().to_string(),
        amz_date,
        content_sha256: payload_hash,
        authorization,
        canonical_request,
        string_to_sign,
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// RFC 3986 / AWS SigV4 URI encoding.
pub fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let is_unreserved = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && byte == b'/');
        if is_unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn parse_endpoint_host_and_path(endpoint: &str) -> Result<(String, String), S3Error> {
    let rest = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))
        .ok_or_else(|| S3Error::InvalidEndpoint(endpoint.to_string()))?;

    if rest.is_empty() {
        return Err(S3Error::InvalidEndpoint(endpoint.to_string()));
    }

    match rest.split_once('/') {
        Some((host, path)) => {
            if host.is_empty() {
                return Err(S3Error::InvalidEndpoint(endpoint.to_string()));
            }
            let base = if path.is_empty() {
                String::new()
            } else {
                format!("/{}", path.trim_matches('/'))
            };
            Ok((host.to_string(), base))
        }
        None => Ok((rest.to_string(), String::new())),
    }
}
