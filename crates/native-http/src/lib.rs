//! HTTP wiring shared by the native gallery and the Base examples.
//!
//! A reqwest transport implementing the selected GPUI backend's `HttpClient`
//! trait, so the native examples fetch images on official GPUI and GPUI Fast
//! without depending on any snapshot crate.
#![cfg(not(target_family = "wasm"))]

#[cfg(not(feature = "gpui-fast"))]
use gpui::http_client;
#[cfg(feature = "gpui-fast")]
use gpui_fast::http_client;

mod reqwest_client;

pub use reqwest_client::ReqwestClient;

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead as _, BufReader, Write as _},
        net::{TcpListener, TcpStream},
        thread,
        time::{Duration, Instant},
    };

    use crate::http_client::{
        AsyncBody, HttpClient as _, HttpRequestExt as _, Request, StatusCode,
    };
    use futures::{AsyncReadExt as _, executor::block_on};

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
        // Windows hands out accepted sockets in the listener's non-blocking mode.
        stream.set_nonblocking(false).unwrap();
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
