//! A small HTTP server that shows the report of a data directory.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::Renderer;
use crate::core::Result;

/// The time that a client has for its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest header of a request.
const MAX_REQUEST: usize = 16 * 1024;

/// Serves the report on `host` and `port` until the process ends. Each request
/// renders the files that the data directory has at that time.
pub fn serve(data_dir: &Path, host: &str, port: u16) -> Result<()> {
    let listener = TcpListener::bind((host, port))?;
    let renderer = Arc::new(Renderer::new()?);
    for stream in listener.incoming().flatten() {
        let renderer = Arc::clone(&renderer);
        let data_dir = data_dir.to_path_buf();
        // A client that is slow or silent has its own thread, thus the other
        // clients do not wait for it.
        std::thread::spawn(move || {
            if let Err(error) = answer(stream, &renderer, &data_dir) {
                tracing::debug!(%error, "The connection of a client failed");
            }
        });
    }
    Ok(())
}

fn answer(mut stream: TcpStream, renderer: &Renderer, data_dir: &Path) -> std::io::Result<()> {
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let request = read_request(&mut stream)?;
    let (status, content_type, body) = respond(&request, renderer, data_dir);
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)
}

/// The header of a request.
fn read_request(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while !request.windows(4).any(|end| end == b"\r\n\r\n") && request.len() < MAX_REQUEST {
        match stream.read(&mut buffer)? {
            0 => break,
            count => request.extend_from_slice(&buffer[..count]),
        }
    }
    Ok(String::from_utf8_lossy(&request).into_owned())
}

fn respond(
    request: &str,
    renderer: &Renderer,
    data_dir: &Path,
) -> (&'static str, &'static str, Vec<u8>) {
    let mut words = request.split_whitespace();
    let (method, target) = (words.next(), words.next().unwrap_or_default());
    let path = target.split('?').next().unwrap_or_default();
    if method != Some("GET") || !matches!(path, "/" | "/index.html") {
        return ("404 Not Found", "text/plain", b"Not Found".to_vec());
    }
    match renderer.render_to_bytes(data_dir) {
        Ok(html) => ("200 OK", "text/html", html),
        Err(error) => (
            "500 Internal Server Error",
            "text/plain",
            error.to_string().into_bytes(),
        ),
    }
}
