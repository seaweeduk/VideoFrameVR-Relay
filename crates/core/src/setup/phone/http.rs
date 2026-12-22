//! One HTTP/1.1 request per connection. Keep sockets and the sole body reader
//! inside the transfer's lifetime, even if a browser leaves a request half sent.

use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::Network;
use crate::source::youtube::import::{self, IMPORT_LIMIT, Parsed};
use crate::text::setup::{self as words, DROPPED, PAGE, UNAVAILABLE};

struct Request {
    stream: BufReader<TcpStream>,
    line: String,
    headers: HeaderMap,
}

impl Request {
    async fn read(socket: TcpStream) -> Option<Self> {
        let mut stream = BufReader::new(socket);
        let mut head = String::new();
        let mut limited = (&mut stream).take(8192);
        loop {
            if limited.read_line(&mut head).await.ok()? == 0 {
                return None;
            }
            if head.ends_with("\r\n\r\n") {
                break;
            }
        }
        let mut lines = head.lines();
        let line = lines.next()?.to_owned();
        let mut headers = HeaderMap::new();
        for field in lines.take_while(|s| !s.is_empty()) {
            let (name, value) = field.split_once(':')?;
            let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
            let value = HeaderValue::from_str(value.trim()).ok()?;
            if headers.insert(name, value).is_some() {
                return None;
            }
        }
        Some(Self {
            stream,
            line,
            headers,
        })
    }

    async fn reply(&mut self, status: StatusCode, body: &str) {
        let mime = if body == PAGE {
            "text/html"
        } else {
            "text/plain"
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: {mime}; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; form-action 'none'\r\n\r\n{body}",
            body.len()
        );
        let _ = timeout(
            Duration::from_secs(2),
            self.stream.write_all(response.as_bytes()),
        )
        .await;
    }

    fn size(&self) -> Option<usize> {
        let headers = &self.headers;
        if headers.contains_key(header::TRANSFER_ENCODING)
            || headers.contains_key(header::CONTENT_ENCODING)
            || headers.get(header::CONTENT_TYPE)? != "application/octet-stream"
        {
            return None;
        }
        headers
            .get(header::CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    }
}

pub(super) async fn receive(
    listener: TcpListener,
    network: Network,
    code: String,
) -> Result<Parsed, String> {
    let host = listener.local_addr().map_err(|_| UNAVAILABLE)?.to_string();
    let origin = format!("http://{host}");
    let mut attempts = 5;
    let mut requests = JoinSet::new();
    let (mut upload, size) = loop {
        tokio::select! {
            connection = listener.accept(), if requests.len() < 4 => {
                let (socket, peer) = connection.map_err(|_| UNAVAILABLE)?;
                if let std::net::SocketAddr::V4(peer) = peer && network.contains(*peer.ip()) {
                    requests.spawn(timeout(Duration::from_secs(5), Request::read(socket)));
                }
            }
            result = requests.join_next(), if !requests.is_empty() => {
                let Some(Ok(Ok(Some(mut request)))) = result else { continue };
                let headers = &request.headers;
                if !headers.get(header::HOST).is_some_and(|h| h == host.as_str()) {
                    continue;
                }
                if request.line == "GET / HTTP/1.1" {
                    request.reply(StatusCode::OK, PAGE).await;
                } else if request.line != "POST /upload HTTP/1.1" {
                    request.reply(StatusCode::NOT_FOUND, "").await;
                } else if !headers.get(header::ORIGIN).is_some_and(|h| h == origin.as_str()) {
                    request.reply(StatusCode::FORBIDDEN, "").await;
                } else if !headers.get("x-transfer-code").is_some_and(|h| h == code.as_str()) {
                    attempts -= 1;
                    request.reply(StatusCode::FORBIDDEN, words::WRONG_CODE).await;
                    if attempts == 0 {
                        return Err(words::TOO_MANY_CODES.into());
                    }
                } else if let Some(size @ 1..=IMPORT_LIMIT) = request.size() {
                    break (request, size);
                } else {
                    request.reply(StatusCode::PAYLOAD_TOO_LARGE, words::FILE_LIMIT).await;
                }
            }
        }
    };
    drop(listener);
    drop(requests);
    let mut bytes = vec![0; size];
    timeout(
        Duration::from_secs(30),
        upload.stream.read_exact(&mut bytes),
    )
    .await
    .map_err(|_| DROPPED)?
    .map_err(|_| DROPPED)?;
    let zip = upload.headers.get("x-archive").is_some_and(|h| h == "zip");
    upload.reply(StatusCode::OK, words::SENT).await;
    drop(upload);
    import::parse(bytes, zip).await.map_err(|e| e.message)
}
