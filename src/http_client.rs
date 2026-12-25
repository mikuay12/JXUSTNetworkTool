//! Direct HTTP/1.1 client over raw TCP sockets.
//!
//! Never reads system or environment proxy settings, and optionally binds to a
//! specific Windows network interface via source IPv4 + `IP_UNICAST_IF`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs};
use std::os::windows::io::AsRawSocket;
use std::time::Duration;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use url::Url;
use windows_sys::Win32::Networking::WinSock::{IPPROTO_IP, IP_UNICAST_IF, SOCKET, SOCKET_ERROR, setsockopt};

use crate::settings::decode_http_body;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, Copy)]
pub struct InterfaceBinding {
    pub index: u32,
    pub ip: Ipv4Addr,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        decode_http_body(&self.body, self.header("content-type"))
    }
}

pub struct DirectSession {
    binding: Option<InterfaceBinding>,
    default_headers: Vec<(String, String)>,
    cookies: HashMap<String, String>,
}

impl DirectSession {
    pub fn new(binding: Option<InterfaceBinding>) -> Self {
        Self {
            binding,
            default_headers: Vec::new(),
            cookies: HashMap::new(),
        }
    }

    pub fn set_default_header(&mut self, name: &str, value: &str) {
        if let Some(existing) = self
            .default_headers
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            existing.1 = value.to_owned();
        } else {
            self.default_headers.push((name.to_owned(), value.to_owned()));
        }
    }

    pub fn get(
        &mut self,
        url: &str,
        extra_headers: &[(&str, &str)],
        timeout: Duration,
        allow_redirects: bool,
    ) -> io::Result<HttpResponse> {
        self.request("GET", url, extra_headers, None, timeout, allow_redirects)
    }

    pub fn post_form(
        &mut self,
        url: &str,
        form: &[(&str, &str)],
        extra_headers: &[(&str, &str)],
        timeout: Duration,
        allow_redirects: bool,
    ) -> io::Result<HttpResponse> {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in form {
            serializer.append_pair(k, v);
        }
        let body = serializer.finish().into_bytes();
        let mut headers = Vec::with_capacity(extra_headers.len() + 1);
        headers.push((
            "Content-Type",
            "application/x-www-form-urlencoded; charset=UTF-8",
        ));
        headers.extend_from_slice(extra_headers);
        self.request("POST", url, &headers, Some(&body), timeout, allow_redirects)
    }

    fn request(
        &mut self,
        initial_method: &str,
        initial_url: &str,
        extra_headers: &[(&str, &str)],
        initial_body: Option<&[u8]>,
        timeout: Duration,
        allow_redirects: bool,
    ) -> io::Result<HttpResponse> {
        let mut current_url = Url::parse(initial_url)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let mut method = initial_method.to_owned();
        let mut body = initial_body.map(|b| b.to_vec());

        for _ in 0..=MAX_REDIRECTS {
            let response = self.send_once(
                &method,
                &current_url,
                extra_headers,
                body.as_deref(),
                timeout,
            )?;

            if allow_redirects
                && matches!(response.status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = response.header("location")
            {
                let next_url = current_url
                    .join(location.trim())
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if matches!(response.status, 301 | 302 | 303) && method == "POST" {
                    method = "GET".to_owned();
                    body = None;
                }
                current_url = next_url;
                continue;
            }
            return Ok(response);
        }

        Err(io::Error::other("Too many HTTP redirects"))
    }

    fn send_once(
        &mut self,
        method: &str,
        url: &Url,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> io::Result<HttpResponse> {
        if url.scheme() != "http" {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("Unsupported scheme: {}", url.scheme()),
            ));
        }

        let host = url
            .host_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing URL host"))?;
        let port = url.port().unwrap_or(80);
        let mut stream = connect_direct(host, port, timeout, self.binding)?;

        let mut target = url.path().to_owned();
        if target.is_empty() {
            target.push('/');
        }
        if let Some(query) = url.query() {
            target.push('?');
            target.push_str(query);
        }

        let host_header = if port == 80 {
            host.to_owned()
        } else {
            format!("{host}:{port}")
        };

        let mut request_bytes = Vec::with_capacity(512);
        write!(
            request_bytes,
            "{method} {target} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nAccept-Encoding: identity\r\n"
        )?;

        let mut sent_headers = Vec::<String>::new();
        for (k, v) in extra_headers {
            write!(request_bytes, "{k}: {v}\r\n")?;
            sent_headers.push(k.to_ascii_lowercase());
        }
        for (k, v) in &self.default_headers {
            if !sent_headers.contains(&k.to_ascii_lowercase()) {
                write!(request_bytes, "{k}: {v}\r\n")?;
            }
        }
        if !self.cookies.is_empty() && !sent_headers.iter().any(|k| k == "cookie") {
            let cookie_header: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            write!(request_bytes, "Cookie: {}\r\n", cookie_header.join("; "))?;
        }
        if let Some(payload) = body {
            write!(request_bytes, "Content-Length: {}\r\n", payload.len())?;
        }
        request_bytes.extend_from_slice(b"\r\n");
        if let Some(payload) = body {
            request_bytes.extend_from_slice(payload);
        }

        stream.write_all(&request_bytes)?;
        stream.flush()?;

        let response = read_http_response(&mut stream)?;
        self.capture_cookies(&response.headers);
        Ok(response)
    }

    fn capture_cookies(&mut self, headers: &[(String, String)]) {
        for (name, value) in headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            if let Some(pair) = value.split(';').next()
                && let Some((cookie_name, cookie_value)) = pair.split_once('=')
            {
                let key = cookie_name.trim();
                if !key.is_empty() {
                    self.cookies
                        .insert(key.to_owned(), cookie_value.trim().to_owned());
                }
            }
        }
    }
}

pub fn build_url_with_query(base: &str, params: &[(&str, &str)]) -> io::Result<String> {
    let mut url =
        Url::parse(base).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in params {
            pairs.append_pair(key, value);
        }
    }
    Ok(url.into())
}

fn connect_direct(
    host: &str,
    port: u16,
    timeout: Duration,
    binding: Option<InterfaceBinding>,
) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "Unable to resolve host",
        ));
    }

    let mut last_error = None;
    for addr in addrs {
        if binding.is_some() && !addr.is_ipv4() {
            continue;
        }
        let domain = match addr {
            SocketAddr::V4(_) => Domain::IPV4,
            SocketAddr::V6(_) => Domain::IPV6,
        };
        let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
        if let Some(iface) = binding {
            apply_unicast_if(&socket, iface.index)?;
            let bind_addr = SockAddr::from(SocketAddrV4::new(iface.ip, 0));
            socket.bind(&bind_addr)?;
        }
        match socket.connect_timeout(&SockAddr::from(addr), timeout) {
            Ok(()) => {
                let stream: TcpStream = socket.into();
                stream.set_read_timeout(Some(timeout))?;
                stream.set_write_timeout(Some(timeout))?;
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }

    Err(last_error.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::AddrNotAvailable, "No suitable IPv4 address")
    }))
}

fn apply_unicast_if(socket: &Socket, interface_index: u32) -> io::Result<()> {
    // Windows expects IP_UNICAST_IF in network byte order (big-endian u32).
    let index_be = interface_index.to_be_bytes();
    let result = unsafe {
        setsockopt(
            socket.as_raw_socket() as SOCKET,
            IPPROTO_IP,
            IP_UNICAST_IF,
            index_be.as_ptr(),
            index_be.len() as i32,
        )
    };
    if result == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read_http_response(stream: &mut TcpStream) -> io::Result<HttpResponse> {
    let mut buffer = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end;

    loop {
        if let Some(pos) = find_header_end(&buffer) {
            header_end = pos;
            break;
        }
        if buffer.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP response headers too large",
            ));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Connection closed before HTTP headers completed",
            ));
        }
        buffer.extend_from_slice(&chunk[..n]);
    }

    let mut header_slots = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Response::new(&mut header_slots);
    let status_parse = parsed
        .parse(&buffer[..header_end])
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let body_offset = match status_parse {
        httparse::Status::Complete(offset) => offset,
        httparse::Status::Partial => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Incomplete HTTP response headers",
            ));
        }
    };

    let status = parsed.code.unwrap_or(0);
    let headers: Vec<(String, String)> = parsed
        .headers
        .iter()
        .map(|h| {
            (
                h.name.to_owned(),
                String::from_utf8_lossy(h.value).trim().to_owned(),
            )
        })
        .collect();

    let mut remaining = buffer[body_offset..].to_vec();

    if matches!(status, 100..=199 | 204 | 304) {
        return Ok(HttpResponse {
            status,
            headers,
            body: Vec::new(),
        });
    }

    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let content_length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok());

    let body = if is_chunked {
        read_chunked_body(stream, remaining)?
    } else if let Some(expected) = content_length {
        while remaining.len() < expected {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            remaining.extend_from_slice(&chunk[..n]);
        }
        remaining.truncate(expected);
        remaining
    } else {
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => remaining.extend_from_slice(&chunk[..n]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        remaining
    };

    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn read_chunked_body(stream: &mut TcpStream, mut raw: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut chunk = [0u8; 4096];
    let mut output = Vec::new();
    let mut cursor = 0usize;

    loop {
        let line_end = loop {
            if let Some(rel) = raw[cursor..].windows(2).position(|w| w == b"\r\n") {
                break cursor + rel;
            }
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Ok(output);
            }
            raw.extend_from_slice(&chunk[..n]);
        };

        let size_line = std::str::from_utf8(&raw[cursor..line_end])
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        cursor = line_end + 2;

        if size == 0 {
            break;
        }

        let needed = cursor + size + 2;
        while raw.len() < needed {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                let avail = raw.len().saturating_sub(cursor).min(size);
                output.extend_from_slice(&raw[cursor..cursor + avail]);
                return Ok(output);
            }
            raw.extend_from_slice(&chunk[..n]);
        }

        output.extend_from_slice(&raw[cursor..cursor + size]);
        cursor += size + 2;
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn direct_session_ignores_env_proxies_and_preserves_cookies() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = [0u8; 2048];
                let n = stream.read(&mut req).unwrap();
                let text = String::from_utf8_lossy(&req[..n]);
                if idx == 0 {
                    let resp = "HTTP/1.1 200 OK\r\nSet-Cookie: JSESSIONID=abc123; Path=/\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
                    stream.write_all(resp.as_bytes()).unwrap();
                } else {
                    assert!(text.contains("Cookie: JSESSIONID=abc123"));
                    let body = "ok".as_bytes();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                    stream.write_all(body).unwrap();
                }
            }
        });

        let mut session = DirectSession::new(None);
        let r1 = session
            .get(
                &format!("http://127.0.0.1:{port}/first"),
                &[],
                Duration::from_secs(3),
                false,
            )
            .unwrap();
        assert_eq!(r1.status, 200);
        assert_eq!(r1.text(), "hello");

        let r2 = session
            .get(
                &format!("http://127.0.0.1:{port}/second"),
                &[],
                Duration::from_secs(3),
                false,
            )
            .unwrap();
        assert_eq!(r2.status, 200);
        assert_eq!(r2.text(), "ok");
        handle.join().unwrap();
    }
}
