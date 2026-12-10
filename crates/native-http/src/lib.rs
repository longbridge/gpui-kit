//! HTTP wiring shared by the native gallery and the Base examples.
//!
//! Official GPUI and GPUI Fast use different HTTP trait identities. Reuse the
//! native transport in both lanes without linking a second GPUI runtime.
#![cfg(not(target_family = "wasm"))]

#[cfg(feature = "gpui-fast")]
pub use reqwest_client::ReqwestClient;

#[cfg(not(feature = "gpui-fast"))]
mod official {
    use futures::{FutureExt as _, future::BoxFuture};
    use http_client_official as gpui_http;
    use http_client_snapshot::{self as snapshot_http, HttpClient as _};

    pub struct ReqwestClient {
        transport: reqwest_client::ReqwestClient,
        user_agent: gpui_http::http::HeaderValue,
    }

    impl ReqwestClient {
        pub fn user_agent(agent: &str) -> anyhow::Result<Self> {
            Ok(Self {
                transport: reqwest_client::ReqwestClient::user_agent(agent)?,
                user_agent: gpui_http::http::HeaderValue::from_str(agent)?,
            })
        }
    }

    impl gpui_http::HttpClient for ReqwestClient {
        fn proxy(&self) -> Option<&gpui_http::Url> {
            self.transport.proxy()
        }

        fn user_agent(&self) -> Option<&gpui_http::http::HeaderValue> {
            Some(&self.user_agent)
        }

        fn send(
            &self,
            request: gpui_http::Request<gpui_http::AsyncBody>,
        ) -> BoxFuture<'static, anyhow::Result<gpui_http::Response<gpui_http::AsyncBody>>> {
            let (mut parts, body) = request.into_parts();
            if let Some(policy) = parts.extensions.remove::<gpui_http::RedirectPolicy>() {
                parts.extensions.insert(match policy {
                    gpui_http::RedirectPolicy::NoFollow => snapshot_http::RedirectPolicy::NoFollow,
                    gpui_http::RedirectPolicy::FollowLimit(limit) => {
                        snapshot_http::RedirectPolicy::FollowLimit(limit)
                    }
                    gpui_http::RedirectPolicy::FollowAll => {
                        snapshot_http::RedirectPolicy::FollowAll
                    }
                });
            }
            if let Some(timeout) = parts.extensions.remove::<gpui_http::RequestTimeout>() {
                parts
                    .extensions
                    .insert(snapshot_http::RequestTimeout(timeout.0));
            }
            // Both crates expose the same AsyncRead wire representation. Preserve
            // streaming and cursor position rather than buffering the request.
            let body = snapshot_http::AsyncBody(match body.0 {
                gpui_http::Inner::Empty => snapshot_http::Inner::Empty,
                gpui_http::Inner::Bytes(bytes) if bytes.position() == 0 => {
                    snapshot_http::Inner::Bytes(bytes)
                }
                gpui_http::Inner::Bytes(bytes) => {
                    let offset = (bytes.position() as usize).min(bytes.get_ref().len());
                    snapshot_http::Inner::Bytes(std::io::Cursor::new(
                        bytes.into_inner().slice(offset..),
                    ))
                }
                gpui_http::Inner::AsyncReader(reader) => snapshot_http::Inner::AsyncReader(reader),
            });
            let response = self
                .transport
                .send(snapshot_http::Request::from_parts(parts, body));
            async move {
                let (parts, body) = response.await?.into_parts();
                let body = gpui_http::AsyncBody(match body.0 {
                    snapshot_http::Inner::Empty => gpui_http::Inner::Empty,
                    snapshot_http::Inner::Bytes(bytes) => gpui_http::Inner::Bytes(bytes),
                    snapshot_http::Inner::AsyncReader(reader) => {
                        gpui_http::Inner::AsyncReader(reader)
                    }
                });
                Ok(gpui_http::Response::from_parts(parts, body))
            }
            .boxed()
        }
    }
}

#[cfg(not(feature = "gpui-fast"))]
pub use official::ReqwestClient;

#[cfg(all(test, not(feature = "gpui-fast")))]
mod tests {
    use std::{
        io::{BufRead as _, BufReader, Write as _},
        net::{TcpListener, TcpStream},
        thread,
        time::{Duration, Instant},
    };

    use futures::{AsyncReadExt as _, executor::block_on};
    use http_client_official::{
        AsyncBody, HttpClient as _, HttpRequestExt as _, Request, StatusCode,
    };

    use super::ReqwestClient;

    fn receive(listener: &TcpListener) -> (TcpStream, String) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "HTTP request did not arrive");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("failed to accept HTTP request: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut headers = String::new();
        let mut reader = BufReader::new(&mut stream);
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        (stream, headers)
    }

    #[test]
    fn preserves_redirect_policy_and_streams_response() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, request) = receive(&listener);
                assert!(request.starts_with("GET /start "));
                assert!(request.to_lowercase().contains("user-agent: kit-http-test"));
                stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ).unwrap();
            }
            let (mut stream, request) = receive(&listener);
            assert!(request.starts_with("GET /stream "));
            stream.write_all(
                b"HTTP/1.1 409 Conflict\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n",
            ).unwrap();
            stream.write_all(b"6\r\n world\r\n0\r\n\r\n").unwrap();
        });

        block_on(async {
            let client = ReqwestClient::user_agent("kit-http-test").unwrap();
            let start = format!("{base}/start");
            let response = client.get(&start, AsyncBody::empty(), false).await.unwrap();
            assert_eq!(response.status(), StatusCode::FOUND);
            assert_eq!(response.headers()["location"], "/stream");
            let response = client.get(&start, AsyncBody::empty(), true).await.unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert_eq!(response.headers()["content-type"], "text/plain");
            let mut body = String::new();
            response
                .into_body()
                .read_to_string(&mut body)
                .await
                .unwrap();
            assert_eq!(body, "hello world");
        });
        server.join().unwrap();
    }

    #[test]
    fn preserves_timeout_during_response_read() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = receive(&listener);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nh")
                .unwrap();
            thread::sleep(Duration::from_millis(600));
            let _ = stream.write_all(b"ello");
        });
        block_on(async {
            let client = ReqwestClient::user_agent("kit-http-test").unwrap();
            let response = client
                .send(
                    Request::builder()
                        .uri(base)
                        .timeout(Duration::from_millis(300))
                        .body(AsyncBody::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let mut body = Vec::new();
            assert!(response.into_body().read_to_end(&mut body).await.is_err());
        });
        server.join().unwrap();
    }
}
