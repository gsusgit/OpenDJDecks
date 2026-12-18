//! Spotify: his own library, read through the Web API.
//!
//! Nothing here plays or downloads audio. Liked Songs, the saved albums and
//! the playlists are listed, and a track's search goes to Soulseek written,
//! like a Beatport track.
//!
//! The sign-in is OAuth 2.0 Authorization Code with PKCE and no client
//! secret, against the DJ's own app in Spotify's developer dashboard:
//!
//! 1. [`Login::start`] listens once on [`REDIRECT_URI`] and gives the address
//!    to open in the browser ([`open_in_browser`]).
//! 2. [`Login::wait`] catches the redirect and its `code`.
//! 3. [`Client::exchange`] turns the code into tokens; [`Client::refresh`]
//!    renews them.
//!
//! What is kept is the refresh token, with the access token and its expiry,
//! in a private file ([`Credentials`], mode 0600).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod catalog;

pub use catalog::{Album, Page, Playlist, Track, parse_albums, parse_playlists, parse_tracks, split_mix};

pub const API: &str = "https://api.spotify.com/v1";
pub const ACCOUNTS: &str = "https://accounts.spotify.com";
/// The port the sign-in listens on, once. Not 19872 (cliamp), 8989 or 8000
/// (Omarchy Spotify).
pub const REDIRECT_PORT: u16 = 8970;
/// What his app in the developer dashboard must list, exactly.
pub const REDIRECT_URI: &str = "http://127.0.0.1:8970/login";
/// Reading his lists and his library; nothing else.
pub const SCOPES: &str = "playlist-read-private playlist-read-collaborative user-library-read";

/// Entries asked per page (the most every endpoint used here allows).
const PAGE: usize = 50;
/// A ceiling for one list, so a broken `next` cannot loop for ever.
const MAX_ITEMS: usize = 10_000;

const USER_AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("paste the Client ID of your Spotify app first")]
    NoClientId,
    /// The access token is expired or was revoked, or the refresh token is dead.
    #[error("the Spotify session has expired: connect again")]
    Unauthorized,
    #[error("Spotify only lets this app read lists you own or collaborate on")]
    Forbidden,
    #[error("Spotify is busy: try again in {0} s")]
    RateLimited(u64),
    #[error("Spotify answered {0}")]
    Status(String),
    #[error("Spotify's answer made no sense: {0}")]
    Shape(String),
    #[error("the network: {0}")]
    Network(String),
    #[error("the sign-in: {0}")]
    Login(String),
}

/// An access token, the refresh token that renews it, and how long it lives.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Tokens {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Seconds the access token is good for.
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub scope: String,
}

impl Tokens {
    pub fn lifetime(&self) -> Duration {
        Duration::from_secs(self.expires_in.clamp(1, 86_400))
    }
}

/// Whose session it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub id: String,
    pub name: String,
}

// ── PKCE ─────────────────────────────────────────────────────────────────

/// The verifier stays here; the challenge (its SHA-256, base64url) travels
/// in the address the browser opens.
#[derive(Clone, Debug)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    /// A fresh verifier: 48 random bytes, 64 characters.
    pub fn new() -> Result<Self, Error> {
        Ok(Self::from_verifier(random_text(48)?))
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

/// `n` random bytes as base64url text.
fn random_text(n: usize) -> Result<String, Error> {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).map_err(|e| Error::Login(e.to_string()))?;
    Ok(base64url(&bytes))
}

/// Base64url without padding (RFC 4648 `5), as PKCE wants it.
pub fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(chunk[0]) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

/// The address that asks him, in the browser, to let this app read his
/// library.
pub fn auth_url(accounts: &str, client_id: &str, challenge: &str, state: &str) -> String {
    format!(
        "{}/authorize?client_id={}&response_type=code&redirect_uri={}&code_challenge_method=S256&code_challenge={}&state={}&scope={}",
        accounts.trim_end_matches('/'),
        encode(client_id.trim()),
        encode(REDIRECT_URI),
        encode(challenge),
        encode(state),
        encode(SCOPES)
    )
}

// ── The sign-in ──────────────────────────────────────────────────────────

/// One sign-in: the listener on the redirect's port, the PKCE pair and the
/// state that the answer must carry back.
pub struct Login {
    listener: TcpListener,
    pkce: Pkce,
    state: String,
    /// What to open in the browser.
    pub url: String,
}

impl Login {
    /// Starts listening on [`REDIRECT_PORT`]. Fails at once when the Client ID
    /// is missing or the port is taken.
    pub fn start(client_id: &str) -> Result<Self, Error> {
        Self::start_at(ACCOUNTS, client_id, REDIRECT_PORT)
    }

    /// The same against another sign-in address and port (the tests use port
    /// 0, any free one).
    pub fn start_at(accounts: &str, client_id: &str, port: u16) -> Result<Self, Error> {
        let id = client_id.trim();
        if id.is_empty() {
            return Err(Error::NoClientId);
        }
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| Error::Login(format!("port {port} is in use ({e})")))?;
        let pkce = Pkce::new()?;
        let state = random_text(16)?;
        let url = auth_url(accounts, id, &pkce.challenge, &state);
        Ok(Self {
            listener,
            pkce,
            state,
            url,
        })
    }

    pub fn verifier(&self) -> &str {
        &self.pkce.verifier
    }

    pub fn state(&self) -> &str {
        &self.state
    }

    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// Waits for the browser to come back with the code (other requests, a
    /// favicon, are answered and ignored). Setting `stop` gives up within a
    /// tenth of a second and frees the port.
    pub fn wait(&self, timeout: Duration, stop: &AtomicBool) -> Result<String, Error> {
        self.listener
            .set_nonblocking(true)
            .map_err(|e| Error::Login(e.to_string()))?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(answer) = self.answer(stream) {
                        return answer;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if stop.load(Ordering::Relaxed) {
                        return Err(Error::Login("cancelled".into()));
                    }
                    if Instant::now() >= deadline {
                        return Err(Error::Login(
                            "the browser did not come back in time".into(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(Error::Login(e.to_string())),
            }
        }
    }

    fn answer(&self, mut stream: TcpStream) -> Option<Result<String, Error>> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut first = String::new();
        {
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut first).is_err() {
                return None;
            }
            // The rest of the request, so closing does not cut the answer.
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
        }
        let target = first.split_whitespace().nth(1).unwrap_or("").to_string();
        if !target.starts_with("/login") {
            respond(&mut stream, "404 Not Found", "");
            return None;
        }
        let result = callback_code(&target, &self.state);
        let page = match &result {
            Ok(_) => "<h3>OpenDJDecks is connected to Spotify.</h3><p>You can close this tab.</p>".to_string(),
            Err(e) => format!("<h3>OpenDJDecks could not connect to Spotify.</h3><p>{e}</p>"),
        };
        respond(&mut stream, "200 OK", &page);
        Some(result)
    }
}

/// The code in the redirect `/login?code=…&state=…`, if the state is this
/// sign-in's and Spotify did not answer an error.
pub fn callback_code(target: &str, state: &str) -> Result<String, Error> {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut code = None;
    let mut got_state = None;
    let mut error = None;
    for part in query.split('&') {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let v = percent_decode(v);
        match k {
            "code" => code = Some(v),
            "state" => got_state = Some(v),
            "error" => error = Some(v),
            _ => {}
        }
    }
    if let Some(e) = error {
        return Err(Error::Login(format!("Spotify said {e}")));
    }
    if got_state.as_deref() != Some(state) {
        return Err(Error::Login("the answer does not belong to this sign-in".into()));
    }
    code.filter(|c| !c.is_empty())
        .ok_or_else(|| Error::Login("no code in the answer".into()))
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>OpenDJDecks</title></head><body style=\"font-family:sans-serif\">{body}</body></html>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.flush();
}

/// Opens `url` in his browser (`xdg-open` on Linux).
pub fn open_in_browser(url: &str) -> std::io::Result<()> {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    let mut child = cmd
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // Reaped when it returns, so it does not stay behind as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ── What is kept ─────────────────────────────────────────────────────────

/// The session, in `spotify/credentials.json` in the data folder, readable
/// by him only. The library never holds it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Credentials {
    /// The app the tokens were issued to: another Client ID needs a new
    /// sign-in.
    pub client_id: String,
    pub refresh_token: String,
    pub access_token: String,
    /// When the access token stops working, in seconds since 1970.
    pub expires_at: u64,
    /// His name, for the line in Preferences.
    pub account: String,
}

impl Credentials {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("spotify").join("credentials.json")
    }

    /// The stored session, if there is one with a refresh token.
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<Self>(&text)
            .ok()
            .filter(|c| !c.refresh_token.is_empty())
    }

    /// Writes the file with mode 0600 (its folder 0700), through a temporary
    /// file so a crash never leaves half of it.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            opts.mode(0o600);
            let _ = std::fs::remove_file(&tmp);
            let mut f = opts.open(&tmp)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        #[cfg(not(unix))]
        {
            let mut f = opts.open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)
    }

    /// Removes the file (nothing stored is fine).
    pub fn forget(path: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The stored access token and how long it still works, if at least a
    /// minute.
    pub fn access_left(&self) -> Option<(String, Duration)> {
        let left = self.expires_at.saturating_sub(now_secs());
        (!self.access_token.is_empty() && left > 60)
            .then(|| (self.access_token.clone(), Duration::from_secs(left)))
    }
}

/// Seconds since 1970.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ── The Web API ──────────────────────────────────────────────────────────

/// Talks to Spotify for one app (Client ID). Cheap to build.
#[derive(Debug, Clone)]
pub struct Client {
    api: String,
    accounts: String,
    client_id: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(client_id: &str) -> Self {
        Self::at(API, ACCOUNTS, client_id)
    }

    /// The same client against other addresses (tests on `127.0.0.1`).
    pub fn at(api: &str, accounts: &str, client_id: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            api: api.trim_end_matches('/').to_string(),
            accounts: accounts.trim_end_matches('/').to_string(),
            client_id: client_id.trim().to_string(),
            agent,
        }
    }

    /// The code from the browser becomes tokens.
    pub fn exchange(&self, code: &str, verifier: &str) -> Result<Tokens, Error> {
        let form = format!(
            "grant_type=authorization_code&code={}&redirect_uri={}&client_id={}&code_verifier={}",
            encode(code),
            encode(REDIRECT_URI),
            encode(&self.client_id),
            encode(verifier)
        );
        self.token(&form)
    }

    /// Renews the pair. Spotify may answer without a new refresh token: the
    /// old one goes on working then.
    pub fn refresh(&self, refresh_token: &str) -> Result<Tokens, Error> {
        let form = format!(
            "grant_type=refresh_token&refresh_token={}&client_id={}",
            encode(refresh_token),
            encode(&self.client_id)
        );
        let mut tokens = self.token(&form)?;
        if tokens.refresh_token.is_empty() {
            tokens.refresh_token = refresh_token.to_string();
        }
        Ok(tokens)
    }

    fn token(&self, form: &str) -> Result<Tokens, Error> {
        if self.client_id.is_empty() {
            return Err(Error::NoClientId);
        }
        let resp = self
            .agent
            .post(&format!("{}/api/token", self.accounts))
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(form)
            .map_err(network)?;
        let status = resp.status().as_u16();
        if status == 400 || status == 401 {
            // invalid_grant: the refresh token (or the code) is no good any
            // more; anything else a 400 says is worth showing.
            let body = body_text(resp);
            if body.contains("invalid_grant") {
                return Err(Error::Unauthorized);
            }
            return Err(Error::Status(short(status, &body)));
        }
        if !(200..300).contains(&status) {
            return Err(failure(resp));
        }
        let tokens: Tokens = serde_json::from_value(json_of(resp)?)
            .map_err(|e| Error::Shape(format!("tokens: {e}")))?;
        if tokens.access_token.is_empty() {
            return Err(Error::Shape("tokens without an access token".into()));
        }
        Ok(tokens)
    }

    /// Whose session it is (`GET /me`).
    pub fn me(&self, access: &str) -> Result<Account, Error> {
        let json = self.get_json(access, "/me")?;
        let id = json.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = json
            .get("display_name")
            .and_then(|v| v.as_str())
            .filter(|n| !n.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());
        Ok(Account { id, name })
    }

    /// His playlists, owned and followed.
    pub fn playlists(&self, access: &str) -> Result<Vec<Playlist>, Error> {
        self.pages(access, "/me/playlists", parse_playlists)
    }

    /// His saved albums.
    pub fn albums(&self, access: &str) -> Result<Vec<Album>, Error> {
        self.pages(access, "/me/albums", parse_albums)
    }

    /// Liked Songs.
    pub fn liked(&self, access: &str) -> Result<Vec<Track>, Error> {
        self.pages(access, "/me/tracks", |v| parse_tracks(v, ""))
    }

    /// A playlist's tracks (`/items` since February 2026; a list he neither
    /// owns nor collaborates on answers 403).
    pub fn playlist_tracks(&self, access: &str, id: &str) -> Result<Vec<Track>, Error> {
        self.pages(access, &format!("/playlists/{}/items", encode(id)), |v| {
            parse_tracks(v, "")
        })
    }

    /// An album's tracks; `name` fills their album column.
    pub fn album_tracks(&self, access: &str, id: &str, name: &str) -> Result<Vec<Track>, Error> {
        self.pages(access, &format!("/albums/{}/tracks", encode(id)), |v| {
            parse_tracks(v, name)
        })
    }

    /// Every page of a paged list.
    fn pages<T>(
        &self,
        access: &str,
        path: &str,
        parse: impl Fn(&serde_json::Value) -> Page<T>,
    ) -> Result<Vec<T>, Error> {
        let mut out = Vec::new();
        let mut offset = 0;
        let sep = if path.contains('?') { '&' } else { '?' };
        loop {
            let json = self.get_json(access, &format!("{path}{sep}limit={PAGE}&offset={offset}"))?;
            let page = parse(&json);
            offset += page.seen;
            out.extend(page.items);
            if !page.more || page.seen == 0 || offset >= MAX_ITEMS {
                break;
            }
        }
        Ok(out)
    }

    fn get_json(&self, access: &str, path: &str) -> Result<serde_json::Value, Error> {
        let resp = self
            .agent
            .get(&format!("{}{}", self.api, path))
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {access}"))
            .call()
            .map_err(network)?;
        match resp.status().as_u16() {
            401 => Err(Error::Unauthorized),
            403 => Err(Error::Forbidden),
            429 => {
                let wait = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(30);
                Err(Error::RateLimited(wait))
            }
            s if (200..300).contains(&s) => json_of(resp),
            _ => Err(failure(resp)),
        }
    }
}

fn network(e: ureq::Error) -> Error {
    Error::Network(e.to_string())
}

fn short(status: u16, body: &str) -> String {
    let said = body.trim().chars().take(160).collect::<String>();
    if said.is_empty() {
        status.to_string()
    } else {
        format!("{status}: {said}")
    }
}

fn failure(resp: ureq::http::Response<ureq::Body>) -> Error {
    let status = resp.status().as_u16();
    Error::Status(short(status, &body_text(resp)))
}

fn body_text(resp: ureq::http::Response<ureq::Body>) -> String {
    let mut body = resp.into_body();
    body.read_to_string().unwrap_or_default()
}

fn json_of(resp: ureq::http::Response<ureq::Body>) -> Result<serde_json::Value, Error> {
    let text = body_text(resp);
    serde_json::from_str(&text).map_err(|e| Error::Shape(format!("{e} in {text:.120}")))
}

/// Percent-encodes a value for a query or a form body (a space is `%20`).
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Undoes `%XX` escapes (and a `+` as a space, as forms write it).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn pkce_matches_the_rfc_example() {
        // RFC 7636, appendix B.
        let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn a_fresh_pkce_is_long_random_and_url_safe() {
        let a = Pkce::new().unwrap();
        let b = Pkce::new().unwrap();
        assert_eq!(a.verifier.len(), 64, "43 to 128 characters");
        assert_ne!(a.verifier, b.verifier);
        assert_eq!(a.challenge.len(), 43);
        for c in a.verifier.chars().chain(a.challenge.chars()) {
            assert!(c.is_ascii_alphanumeric() || c == '-' || c == '_', "{c}");
        }
    }

    #[test]
    fn base64url_without_padding() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn the_auth_url_asks_for_code_with_pkce_and_the_three_scopes() {
        let url = auth_url("https://accounts.spotify.com/", "abc123", "CHAL", "st4te");
        assert!(url.starts_with("https://accounts.spotify.com/authorize?"), "{url}");
        for part in [
            "client_id=abc123",
            "response_type=code",
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A8970%2Flogin",
            "code_challenge_method=S256",
            "code_challenge=CHAL",
            "state=st4te",
            "scope=playlist-read-private%20playlist-read-collaborative%20user-library-read",
        ] {
            assert!(url.contains(part), "{part} in {url}");
        }
    }

    #[test]
    fn the_callback_gives_the_code_of_this_sign_in_only() {
        assert_eq!(callback_code("/login?code=a%2Bb&state=s1", "s1").unwrap(), "a+b");
        assert!(matches!(callback_code("/login?code=x&state=other", "s1"), Err(Error::Login(_))));
        assert!(matches!(
            callback_code("/login?error=access_denied&state=s1", "s1"),
            Err(Error::Login(e)) if e.contains("access_denied")
        ));
        assert!(callback_code("/login?state=s1", "s1").is_err());
    }

    #[test]
    fn the_listener_catches_the_redirect() {
        let login = Login::start_at("https://accounts.example", "id", 0).unwrap();
        assert!(login.url.contains("client_id=id"));
        let port = login.port();
        let target = format!("/login?code=c0de&state={}", login.state());
        let browser = std::thread::spawn(move || {
            // A favicon first: answered and ignored.
            for path in ["/favicon.ico".to_string(), target] {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
                let mut answer = String::new();
                let _ = s.read_to_string(&mut answer);
            }
        });
        assert_eq!(login.wait(Duration::from_secs(10), &AtomicBool::new(false)).unwrap(), "c0de");
        browser.join().unwrap();
    }

    #[test]
    fn no_client_id_no_sign_in() {
        assert!(matches!(Login::start_at(ACCOUNTS, "  ", 0), Err(Error::NoClientId)));
    }

    #[test]
    fn credentials_are_private_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = Credentials::path(dir.path());
        let c = Credentials {
            client_id: "id".into(),
            refresh_token: "r".into(),
            access_token: "a".into(),
            expires_at: now_secs() + 3600,
            account: "gsus".into(),
        };
        c.save(&path).unwrap();
        assert_eq!(Credentials::load(&path), Some(c.clone()));
        assert!(c.access_left().is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        Credentials::forget(&path).unwrap();
        assert_eq!(Credentials::load(&path), None);
        Credentials::forget(&path).unwrap();
    }
}
