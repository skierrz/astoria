//! Cancelable, timeout-safe Spotify OAuth 2.0 Authorization Code with PKCE flow.
//!
//! Binds `127.0.0.1:8898` in non-blocking mode so cancelling sign-in, closing the browser tab,
//! or shutting down Astoria immediately frees the local callback port without leaking threads.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const OAUTH_BIND_ADDR: &str = "127.0.0.1:8898";
pub const OAUTH_REDIRECT_URI: &str = "http://127.0.0.1:8898/login";
pub const OAUTH_CALLBACK_PATH: &str = "/login";
pub const OAUTH_AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
pub const OAUTH_TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
pub const DEFAULT_OAUTH_TIMEOUT: Duration = Duration::from_secs(180);

const SUCCESS_HTML: &str = concat!(
    "<html><body style='background:#16181c;color:#e4e8ee;font-family:system-ui;padding:40px'>",
    "<h2>Astoria connected to Spotify</h2>",
    "<p>You can close this tab and return to Astoria.</p>",
    "</body></html>"
);

const CANCELLED_HTML: &str = concat!(
    "<html><body style='background:#16181c;color:#e4e8ee;font-family:system-ui;padding:40px'>",
    "<h2>Spotify sign-in cancelled</h2>",
    "<p>You can close this tab and return to Astoria.</p>",
    "</body></html>"
);

const ERROR_HTML: &str = concat!(
    "<html><body style='background:#16181c;color:#e4e8ee;font-family:system-ui;padding:40px'>",
    "<h2>Spotify sign-in could not be verified</h2>",
    "<p>Please close this tab and try signing in again from Astoria.</p>",
    "</body></html>"
);

#[derive(Debug, Clone)]
pub struct OAuthTokenResult {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthError {
    Cancelled,
    TimedOut,
    PortInUse(String),
    Denied(String),
    Failed(String),
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OAuthError::Cancelled => write!(f, "Spotify sign-in cancelled."),
            OAuthError::TimedOut => write!(
                f,
                "Spotify sign-in timed out (browser tab closed or login did not complete). Click Sign In to retry."
            ),
            OAuthError::PortInUse(msg) => write!(f, "{msg}"),
            OAuthError::Denied(reason) => {
                write!(f, "Spotify sign-in was denied in the browser ({reason}).")
            }
            OAuthError::Failed(msg) => write!(f, "{msg}"),
        }
    }
}

/// Percent-encodes a UTF-8 string for URL query parameters (RFC 3986 unreserved set, space as `+`).
pub fn encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Percent-encodes a UTF-8 string strictly using `%20` for spaces (for OAuth query/form bodies).
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 12);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Computes the RFC 7636 PKCE `S256` code challenge (`BASE64URL-NOPAD(SHA256(verifier))`).
pub fn pkce_code_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn generate_random_token(byte_len: usize) -> Result<String, OAuthError> {
    let mut buf = vec![0u8; byte_len];
    getrandom::fill(&mut buf)
        .map_err(|e| OAuthError::Failed(format!("random entropy error: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// Builds the Spotify OAuth PKCE authorization URL.
pub fn build_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    scopes: &[&str],
    state: &str,
    code_challenge: &str,
) -> String {
    let scope_str = scopes.join(" ");
    format!(
        "{OAUTH_AUTHORIZE_URL}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        percent_encode(client_id),
        percent_encode(redirect_uri),
        percent_encode(&scope_str),
        percent_encode(state),
        percent_encode(code_challenge),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackParseResult {
    Code(String),
    Denied(String),
    IgnorePath,
    Invalid(String),
}

/// Parses the first HTTP request line received on the OAuth loopback callback socket.
pub fn parse_oauth_callback_request_line(
    request_line: &str,
    expected_state: &str,
) -> CallbackParseResult {
    let target = match request_line.split_whitespace().nth(1) {
        Some(t) => t,
        None => return CallbackParseResult::Invalid("malformed HTTP request line".to_string()),
    };

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };

    if path != OAUTH_CALLBACK_PATH {
        return CallbackParseResult::IgnorePath;
    }

    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;

    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = percent_decode(k);
        let dv = percent_decode(v);
        match dk.as_str() {
            "code" if !dv.is_empty() => code = Some(dv),
            "state" => state = Some(dv),
            "error" if !dv.is_empty() => error = Some(dv),
            _ => {}
        }
    }

    if let Some(err) = error {
        return CallbackParseResult::Denied(err);
    }

    if state.as_deref() != Some(expected_state) {
        return CallbackParseResult::Invalid("OAuth CSRF state mismatch".to_string());
    }

    match code {
        Some(c) => CallbackParseResult::Code(c),
        None => CallbackParseResult::Invalid("missing authorization code in callback".to_string()),
    }
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

/// Checks if `addr` can be bound and returns a non-blocking listener with a helpful
/// error message if another application is already holding the port.
pub fn bind_callback_listener(addr: &str) -> Result<TcpListener, OAuthError> {
    let parsed: SocketAddr = addr
        .parse()
        .map_err(|e| OAuthError::Failed(format!("invalid OAuth bind address {addr}: {e}")))?;
    let listener = TcpListener::bind(parsed).map_err(|e| {
        if e.kind() == ErrorKind::AddrInUse {
            OAuthError::PortInUse(format!(
                "Port {addr} is already in use by another process. Close other Spotify login windows and retry."
            ))
        } else {
            OAuthError::Failed(format!("Failed to bind local OAuth callback {addr}: {e}"))
        }
    })?;
    listener
        .set_nonblocking(true)
        .map_err(|e| OAuthError::Failed(format!("Failed to configure OAuth socket: {e}")))?;
    Ok(listener)
}

pub fn wait_for_callback_code(
    listener: TcpListener,
    expected_state: &str,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<String, OAuthError> {
    let deadline = Instant::now() + timeout;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(OAuthError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(OAuthError::TimedOut);
        }

        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

                let mut line = String::new();
                let read_ok = {
                    let mut reader = BufReader::new(&stream);
                    reader.read_line(&mut line).is_ok()
                };
                if !read_ok || line.trim().is_empty() {
                    write_http_response(&mut stream, "400 Bad Request", "text/plain", "Bad Request");
                    continue;
                }

                match parse_oauth_callback_request_line(&line, expected_state) {
                    CallbackParseResult::IgnorePath => {
                        write_http_response(&mut stream, "404 Not Found", "text/plain", "Not Found");
                    }
                    CallbackParseResult::Code(code) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "text/html; charset=utf-8",
                            SUCCESS_HTML,
                        );
                        return Ok(code);
                    }
                    CallbackParseResult::Denied(reason) => {
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "text/html; charset=utf-8",
                            CANCELLED_HTML,
                        );
                        return Err(OAuthError::Denied(reason));
                    }
                    CallbackParseResult::Invalid(msg) => {
                        write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            "text/html; charset=utf-8",
                            ERROR_HTML,
                        );
                        return Err(OAuthError::Failed(msg));
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                return Err(OAuthError::Failed(format!("OAuth callback accept error: {e}")));
            }
        }
    }
}

#[derive(Deserialize)]
struct TokenExchangeResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

/// Runs the complete cancelable, timeout-safe Spotify PKCE OAuth login flow.
pub async fn run_pkce_sign_in(
    client_id: String,
    scopes: &[&str],
    timeout: Duration,
    cancel: Arc<AtomicBool>,
) -> Result<OAuthTokenResult, OAuthError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(OAuthError::Cancelled);
    }

    // Bind port 8898 BEFORE opening the browser so port conflicts fail immediately and cleanly.
    let listener = bind_callback_listener(OAUTH_BIND_ADDR)?;

    let verifier = generate_random_token(48)?;
    let challenge = pkce_code_challenge(&verifier);
    let state = generate_random_token(24)?;
    let auth_url = build_authorize_url(&client_id, OAUTH_REDIRECT_URI, scopes, &state, &challenge);

    // Open system browser in the background without popping a console window on Windows.
    open::that_in_background(&auth_url);

    let cancel_wait = Arc::clone(&cancel);
    let state_wait = state.clone();
    let code = tokio::task::spawn_blocking(move || {
        wait_for_callback_code(listener, &state_wait, timeout, &cancel_wait)
    })
    .await
    .map_err(|e| OAuthError::Failed(format!("OAuth listener task error: {e}")))??;

    if cancel.load(Ordering::Relaxed) {
        return Err(OAuthError::Cancelled);
    }

    // Exchange authorization code + PKCE verifier for access token.
    let form_body = format!(
        "grant_type=authorization_code&code={}&redirect_uri={}&client_id={}&code_verifier={}",
        percent_encode(&code),
        percent_encode(OAUTH_REDIRECT_URI),
        percent_encode(&client_id),
        percent_encode(&verifier),
    );

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| OAuthError::Failed(format!("HTTP client build failed: {e}")))?;

    let resp = http
        .post(OAUTH_TOKEN_URL)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form_body)
        .send()
        .await
        .map_err(|e| OAuthError::Failed(format!("Token exchange network error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(OAuthError::Failed(format!(
            "Spotify token exchange failed (HTTP {status})"
        )));
    }

    let parsed: TokenExchangeResponse = resp
        .json()
        .await
        .map_err(|e| OAuthError::Failed(format!("Token exchange JSON parse error: {e}")))?;

    let expires_secs = parsed.expires_in.unwrap_or(3600);
    Ok(OAuthTokenResult {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token.unwrap_or_default(),
        expires_at: Instant::now() + Duration::from_secs(expires_secs),
    })
}
