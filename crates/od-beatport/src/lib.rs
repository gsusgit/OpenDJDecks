//! Beatport: the catalogue behind `api.beatport.com/v4`.
//!
//! Beatport's website sits behind a bot check, so the only door is its own
//! API, and every call needs a bearer token. A token is obtained with the
//! DJ's own account and no client secret:
//!
//! 1. `POST /auth/login/` with the user and password answers session cookies
//!    (the password is used here and nowhere else).
//! 2. `GET /auth/o/authorize/?client_id=…&response_type=code&redirect_uri=…`
//!    with those cookies answers a `302` whose `Location` carries `?code=`.
//! 3. `POST /auth/o/token/` with `grant_type=authorization_code` turns that
//!    code into an access token (10 minutes) and a refresh token.
//!
//! The refresh token is the only thing worth keeping; [`Client::refresh`]
//! renews the pair when the access token ages out.
//!
//! The application identifier is the one Beatport's own v4 documentation page
//! declares. It is not a key issued to this app, so it may stop working
//! without notice: it is a setting ([`Client::with_client_id`]) and the value
//! here is only the default.

use serde::Deserialize;
use std::time::Duration;

mod catalog;

pub use catalog::{
    Artist, Chart, Genre, Key, Named, Order, Person, Playlist, Price, Range, Record, Release, Track,
};

pub const API: &str = "https://api.beatport.com/v4";

/// The identifier Beatport's v4 documentation page declares (its public
/// client, no secret). Shipped as the default; a key issued to the DJ takes
/// its place from Settings.
pub const CLIENT_ID: &str = "0GIvkCltVIuPkkwSJHp6NDb3s0potTjLBQr388Dd";

/// Where the authorization code is delivered. It belongs to Beatport, so the
/// code is read from the redirect instead of being received.
const REDIRECT: &str = "https://api.beatport.com/v4/auth/o/post-message/";

const USER_AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The API refused the user and password.
    #[error("Beatport did not accept that user and password")]
    Credentials,
    /// The access token is expired or was revoked.
    #[error("the Beatport session has expired: sign in again")]
    Unauthorized,
    /// Any other answer, with its code and the first of what it said.
    #[error("Beatport answered {0}")]
    Status(String),
    /// An answer that cannot be what the API documents.
    #[error("Beatport's answer made no sense: {0}")]
    Shape(String),
    /// The request never completed.
    #[error("the network: {0}")]
    Network(String),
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
    /// An access token that was just issued, or one without an expiry.
    pub fn lifetime(&self) -> Duration {
        Duration::from_secs(self.expires_in.clamp(1, 86_400))
    }
}

/// The account a token belongs to, as `/my/account/` describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub id: i64,
    pub username: String,
}

/// Talks to Beatport. Cheap to build: one per call is fine.
#[derive(Debug, Clone)]
pub struct Client {
    base: String,
    client_id: String,
    agent: ureq::Agent,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        Self::at(API)
    }

    /// The same client against another address (the tests point it at a
    /// server on `127.0.0.1`).
    pub fn at(base: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .http_status_as_error(false)
            // A redirect is data here, not a step: the code lives in its
            // `Location` and the request must not follow it.
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_string(),
            client_id: CLIENT_ID.to_string(),
            agent,
        }
    }

    /// Declares another application identifier. Empty keeps the shipped one.
    pub fn with_client_id(mut self, id: &str) -> Self {
        let id = id.trim();
        if !id.is_empty() {
            self.client_id = id.to_string();
        }
        self
    }

    /// Signs in with the DJ's own account and returns the pair of tokens.
    /// The password is sent once, to Beatport, and kept nowhere.
    pub fn login(&self, user: &str, password: &str) -> Result<Tokens, Error> {
        let body = serde_json::json!({
            "username": user.trim(),
            "password": password,
        })
        .to_string();
        let resp = self
            .agent
            .post(&format!("{}/auth/login/", self.base))
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("Origin", "https://api.beatport.com")
            .header("Referer", "https://api.beatport.com/v4/docs/")
            .send(body)
            .map_err(network)?;
        let status = resp.status().as_u16();
        if status == 403 {
            return Err(Error::Credentials);
        }
        if !(200..300).contains(&status) {
            return Err(failure(resp));
        }
        // The session cookies the authorize step needs. They live for this
        // call only: nothing about the sign-in is kept beyond the tokens.
        let cookies = cookies(resp.headers());
        let code = self.authorize(&cookies)?;
        self.exchange(&code)
    }

    /// Renews the pair with a refresh token.
    pub fn refresh(&self, refresh_token: &str) -> Result<Tokens, Error> {
        let form = format!(
            "grant_type=refresh_token&refresh_token={}&client_id={}",
            form_encode(refresh_token),
            form_encode(&self.client_id)
        );
        self.token(&form)
    }

    /// Reads the account the access token belongs to.
    pub fn account(&self, access_token: &str) -> Result<Account, Error> {
        let resp = self
            .agent
            .get(&format!("{}/my/account/", self.base))
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {access_token}"))
            .call()
            .map_err(network)?;
        let status = resp.status().as_u16();
        if status == 401 {
            return Err(Error::Unauthorized);
        }
        if !(200..300).contains(&status) {
            return Err(failure(resp));
        }
        let json = json_of(resp)?;
        Ok(Account {
            id: json.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
            username: account_name(&json),
        })
    }

    /// Step 2: the session cookies buy a code, which arrives in a redirect.
    fn authorize(&self, cookies: &str) -> Result<String, Error> {
        let url = format!(
            "{}/auth/o/authorize/?client_id={}&response_type=code&redirect_uri={}",
            self.base,
            form_encode(&self.client_id),
            form_encode(REDIRECT)
        );
        let mut req = self.agent.get(&url).header("Accept", "application/json");
        if !cookies.is_empty() {
            req = req.header("Cookie", cookies);
        }
        let resp = req.call().map_err(network)?;
        let status = resp.status().as_u16();
        if !(300..400).contains(&status) {
            return Err(failure(resp));
        }
        let location = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        code_from(&location).ok_or_else(|| Error::Shape(format!("no code in {location:?}")))
    }

    /// Step 3: the code becomes tokens.
    fn exchange(&self, code: &str) -> Result<Tokens, Error> {
        let form = format!(
            "grant_type=authorization_code&code={}&client_id={}&redirect_uri={}",
            form_encode(code),
            form_encode(&self.client_id),
            form_encode(REDIRECT)
        );
        self.token(&form)
    }

    fn token(&self, form: &str) -> Result<Tokens, Error> {
        let resp = self
            .agent
            .post(&format!("{}/auth/o/token/", self.base))
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(form)
            .map_err(network)?;
        let status = resp.status().as_u16();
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
}

fn network(e: ureq::Error) -> Error {
    Error::Network(e.to_string())
}

/// `status code: the first of the body`, small enough to put on a line.
fn failure(resp: ureq::http::Response<ureq::Body>) -> Error {
    let status = resp.status().as_u16();
    let body = body_text(resp);
    let said = body.trim().chars().take(160).collect::<String>();
    Error::Status(if said.is_empty() {
        status.to_string()
    } else {
        format!("{status}: {said}")
    })
}

fn body_text(resp: ureq::http::Response<ureq::Body>) -> String {
    let mut body = resp.into_body();
    body.read_to_string().unwrap_or_default()
}

fn json_of(resp: ureq::http::Response<ureq::Body>) -> Result<serde_json::Value, Error> {
    let text = body_text(resp);
    serde_json::from_str(&text).map_err(|e| Error::Shape(format!("{e} in {text:.120}")))
}

/// The `name=value` pairs of every `Set-Cookie` in the answer, ready to send
/// back as one `Cookie` header.
fn cookies(headers: &ureq::http::HeaderMap) -> String {
    let mut out: Vec<&str> = Vec::new();
    for value in headers.get_all("set-cookie").iter() {
        let Ok(text) = value.to_str() else { continue };
        // A cookie ends at the first `;`; what follows is attributes.
        let pair = text.split(';').next().unwrap_or("").trim();
        if pair.is_empty() || !pair.contains('=') {
            continue;
        }
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    out.join("; ")
}

/// The `code` query parameter of a redirect, decoded: the token endpoint
/// expects the value Beatport issued, and the body encodes it again.
fn code_from(location: &str) -> Option<String> {
    let query = location.split_once('?')?.1;
    for part in query.split(['&', '#']) {
        if let Some(code) = part.strip_prefix("code=") {
            let code = code.split('#').next().unwrap_or(code);
            let code = percent_decode(code);
            if !code.is_empty() {
                return Some(code);
            }
        }
    }
    None
}

/// Undoes `%XX` escapes. A `+` stays a `+`: an authorization code is opaque,
/// so a space in it would have arrived as `%20`.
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
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The account's name, whatever the API calls it this year.
fn account_name(json: &serde_json::Value) -> String {
    for key in ["username", "name", "display_name", "email"] {
        if let Some(name) = json.get(key).and_then(|v| v.as_str()) {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    String::new()
}

/// Percent-encodes a value for an `application/x-www-form-urlencoded` body.
fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    struct Reply {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: &'static str,
    }

    fn ok(body: &'static str) -> Reply {
        Reply {
            status: 200,
            headers: vec![("Content-Type", "application/json")],
            body,
        }
    }

    /// A server on `127.0.0.1` that answers one reply per connection and
    /// records what it was asked (request line, headers and body).
    fn server(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0u8; length];
                if length > 0 {
                    let _ = reader.read_exact(&mut body);
                }
                log.lock().unwrap().push(format!(
                    "{head}{}",
                    String::from_utf8_lossy(&body).replace("\r\n", "\n")
                ));
                let mut out = format!(
                    "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (k, v) in &reply.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                out.push_str(reply.body);
                let _ = stream.write_all(out.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}"), seen)
    }

    const TOKENS: &str = r#"{"access_token":"ACCESS1","refresh_token":"REFRESH1","expires_in":600,"scope":"app:docs user:dj"}"#;

    #[test]
    fn signs_in_with_the_account_and_reads_it_back() {
        let (base, seen) = server(vec![
            Reply {
                status: 200,
                headers: vec![
                    ("Content-Type", "application/json"),
                    (
                        "Set-Cookie",
                        "sessionid=SESSION1; Path=/; HttpOnly; Secure; SameSite=Lax",
                    ),
                    ("Set-Cookie", "csrftoken=CSRF1; Path=/; SameSite=Lax"),
                ],
                body: r#"{"id":42,"username":"gsus"}"#,
            },
            Reply {
                status: 302,
                headers: vec![(
                    "Location",
                    "/v4/auth/o/post-message/?state=&code=CODE%2F1&scope=app%3Adocs+user%3Adj",
                )],
                body: "",
            },
            ok(TOKENS),
            ok(r#"{"id":42,"username":"gsus","email":"a@b.c"}"#),
        ]);
        let client = Client::at(&base);
        let tokens = client.login(" gsus ", "se cret").expect("sign in");
        assert_eq!(tokens.access_token, "ACCESS1");
        assert_eq!(tokens.refresh_token, "REFRESH1");
        assert_eq!(tokens.lifetime(), Duration::from_secs(600));

        let account = client.account(&tokens.access_token).expect("account");
        assert_eq!(account.username, "gsus");
        assert_eq!(account.id, 42);

        let asked = seen.lock().unwrap().clone();
        assert_eq!(asked.len(), 4, "{asked:#?}");
        // The password goes to the login endpoint, once.
        assert!(asked[0].starts_with("POST /auth/login/"), "{}", asked[0]);
        assert!(
            asked[0].contains(r#"{"password":"se cret","username":"gsus"}"#),
            "{}",
            asked[0]
        );
        // The session cookies travel to the authorize step, and the code is
        // read from the redirect instead of being followed.
        assert!(
            asked[1].starts_with("GET /auth/o/authorize/?"),
            "{}",
            asked[1]
        );
        assert!(
            asked[1]
                .to_ascii_lowercase()
                .contains("cookie: sessionid=session1; csrftoken=csrf1"),
            "{}",
            asked[1]
        );
        assert!(asked[1].contains("response_type=code"), "{}", asked[1]);
        assert!(
            asked[1].contains(&form_encode(REDIRECT)),
            "the redirect is encoded: {}",
            asked[1]
        );
        // The code is exchanged as it arrived, still encoded, with no secret.
        assert!(asked[2].starts_with("POST /auth/o/token/"), "{}", asked[2]);
        assert!(
            asked[2].contains("grant_type=authorization_code"),
            "{}",
            asked[2]
        );
        assert!(asked[2].contains("code=CODE%2F1"), "{}", asked[2]);
        assert!(
            !asked[2].to_ascii_lowercase().contains("client_secret"),
            "{}",
            asked[2]
        );
        // And the account read carries the bearer token.
        assert!(asked[3].starts_with("GET /my/account/"), "{}", asked[3]);
        assert!(
            asked[3]
                .to_ascii_lowercase()
                .contains("authorization: bearer access1"),
            "{}",
            asked[3]
        );
    }

    #[test]
    fn a_wrong_password_is_a_credentials_error() {
        let (base, _seen) = server(vec![Reply {
            status: 403,
            headers: vec![("Content-Type", "application/json")],
            body: r#""Incorrect username or password.""#,
        }]);
        let err = Client::at(&base).login("gsus", "nope").unwrap_err();
        assert!(matches!(err, Error::Credentials), "{err:?}");
    }

    #[test]
    fn a_redirect_without_a_code_says_so() {
        let (base, _seen) = server(vec![
            Reply {
                status: 200,
                headers: vec![],
                body: "",
            },
            Reply {
                status: 302,
                headers: vec![("Location", "/v4/auth/login/?next=/v4/auth/o/authorize/")],
                body: "",
            },
        ]);
        let err = Client::at(&base).login("gsus", "x").unwrap_err();
        assert!(matches!(err, Error::Shape(_)), "{err:?}");
    }

    #[test]
    fn a_catalogue_call_without_a_good_token_is_unauthorized() {
        let (base, _seen) = server(vec![Reply {
            status: 401,
            headers: vec![("Content-Type", "application/json")],
            body: r#"{"detail":"Authentication credentials were not provided."}"#,
        }]);
        let err = Client::at(&base).account("stale").unwrap_err();
        assert!(matches!(err, Error::Unauthorized), "{err:?}");
    }

    #[test]
    fn the_redirect_carries_the_code() {
        assert_eq!(
            code_from("https://api.beatport.com/v4/auth/o/post-message/?state=&code=abc123#x"),
            Some("abc123".into())
        );
        assert_eq!(
            code_from("/v4/auth/o/post-message/?code=ab%2Fcd&scope=x"),
            Some("ab/cd".into())
        );
        assert_eq!(
            code_from("https://account.beatport.com/o/post-message/"),
            None
        );
        assert_eq!(code_from("?code="), None);
    }

    #[test]
    fn form_values_are_encoded() {
        assert_eq!(form_encode("app:docs user:dj"), "app%3Adocs+user%3Adj");
        assert_eq!(
            form_encode(REDIRECT),
            "https%3A%2F%2Fapi.beatport.com%2Fv4%2Fauth%2Fo%2Fpost-message%2F"
        );
        assert_eq!(form_encode("ab-._~1"), "ab-._~1");
    }

    #[test]
    fn the_account_name_is_whatever_the_api_calls_it() {
        let name = |json: &str| account_name(&serde_json::from_str(json).unwrap());
        assert_eq!(name(r#"{"username":"gsus"}"#), "gsus");
        assert_eq!(name(r#"{"name":"Jesús"}"#), "Jesús");
        assert_eq!(name(r#"{"email":"a@b.c"}"#), "a@b.c");
        assert_eq!(name(r#"{"id":1}"#), "");
    }
}
