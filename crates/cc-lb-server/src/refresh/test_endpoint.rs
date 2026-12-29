//! Token endpoints that fail at the connection, for the tests of both senders of
//! refresh requests.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

async fn bind() -> (TcpListener, Url) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind token endpoint");
    let address = listener.local_addr().expect("token endpoint address");
    let url = format!("http://{address}/oauth/token");
    (listener, url.parse().expect("token URL"))
}

/// Refuses every connection.
pub(crate) async fn refuses_connections() -> Url {
    let (_listener, url) = bind().await;
    url
}

/// Accepts one connection and refuses every later one. Answers `answered`
/// requests with a rejection that leaves the refresh token valid, reads one more
/// request, and closes the connection. Returns the number of requests it read.
pub(crate) async fn closes_after_reading(answered: usize) -> (Url, Arc<AtomicUsize>) {
    let (listener, url) = bind().await;
    let received = Arc::new(AtomicUsize::new(0));
    let requests = Arc::clone(&received);
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept token request");
        drop(listener);
        for _ in 0..answered {
            assert!(read_request(&mut stream).await);
            requests.fetch_add(1, Ordering::SeqCst);
            let body = r#"{"error":"try_later"}"#;
            let response = format!(
                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("answer token request");
        }
        if read_request(&mut stream).await {
            requests.fetch_add(1, Ordering::SeqCst);
        }
    });
    (url, received)
}

/// Reads one request to the end of its body. False when the client is gone.
async fn read_request(stream: &mut TcpStream) -> bool {
    let mut request = Vec::new();
    loop {
        if let Some(head) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&request[..head]).to_ascii_lowercase();
            let length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse().ok())
                .expect("token request has a length");
            if request.len() >= head + 4 + length {
                return true;
            }
        }
        if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
            return false;
        }
    }
}
