//! The little of HTTP that the file page needs. Every connection carries one request.

use anyhow::{ensure, Context, Result};
use std::fmt::Write as _;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const LONGEST_HEAD: usize = 16 * 1024;
const PATIENCE: Duration = Duration::from_secs(15);

pub struct Request {
    pub method: String,
    pub parts: Vec<String>,
    pub query: Vec<(String, String)>,
    pub length: Option<u64>,
    /// Start of the body, which came together with the head.
    pub rest: Vec<u8>,
}

impl Request {
    pub async fn read(stream: &mut TcpStream) -> Result<Self> {
        timeout(PATIENCE, async {
            let mut bytes = Vec::with_capacity(2048);
            loop {
                ensure!(stream.read_buf(&mut bytes).await? > 0, "no request came");
                if let Some(request) = Self::parse(&bytes)? {
                    return Ok(request);
                }
                ensure!(bytes.len() < LONGEST_HEAD, "the request is too long");
            }
        })
        .await
        .context("the request took too long")?
    }

    /// `None` while some of the head is missing.
    pub fn parse(bytes: &[u8]) -> Result<Option<Self>> {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut head = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(size) = head.parse(bytes)? else {
            return Ok(None);
        };
        let path = head.path.unwrap_or_default();
        ensure!(path.starts_with('/'), "not a path");
        // Only the path matters. The name in front makes it a complete address.
        let address = reqwest::Url::parse(&format!("http://mirra{path}"))?;
        let length = head
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case("content-length"))
            .map(|header| -> Result<u64> { Ok(std::str::from_utf8(header.value)?.trim().parse()?) })
            .transpose()?;
        Ok(Some(Self {
            method: head.method.unwrap_or_default().to_owned(),
            parts: address
                .path_segments()
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
            query: address.query_pairs().into_owned().collect(),
            length,
            rest: bytes[size..].to_vec(),
        }))
    }
}

pub struct Reply {
    head: String,
    body: String,
}

impl Reply {
    pub fn new(status: &str, kind: &str) -> Self {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close\r\n\
             Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
             Referrer-Policy: no-referrer\r\n"
        );
        Self {
            head,
            body: String::new(),
        }
    }

    pub fn text(status: &str, body: &str) -> Self {
        Self::new(status, "text/plain; charset=utf-8").body(body.to_owned())
    }

    /// `value` must not contain line breaks.
    pub fn with(mut self, name: &str, value: &str) -> Self {
        let _ = write!(self.head, "{name}: {value}\r\n");
        self
    }

    pub fn body(mut self, body: String) -> Self {
        self.body = body;
        self
    }

    pub async fn send_head(&self, stream: &mut TcpStream, length: u64) -> Result<()> {
        let head = format!("{}Content-Length: {length}\r\n\r\n", self.head);
        timeout(PATIENCE, stream.write_all(head.as_bytes())).await??;
        Ok(())
    }

    pub async fn send(self, stream: &mut TcpStream) -> Result<()> {
        self.send_head(stream, self.body.len() as u64).await?;
        timeout(PATIENCE, stream.write_all(self.body.as_bytes())).await??;
        stream.shutdown().await?;
        Ok(())
    }
}

/// Text for a header or an address: everything but plain letters and digits as `%XX`.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}
