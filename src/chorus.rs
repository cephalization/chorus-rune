//! The parts of Chorus this app talks to, all through the console's address:
//!
//! - `POST /api/auth/sign-in/email` (better-auth) answers with session cookies.
//! - `GET  /api/auth/get-session` says whether those cookies are still good, and whose they are.
//! - `WS   /api/web/sessions/main/socket` is being in the main room: typed lines, the agent's
//!   clips while you're alone in it, who's there.
//! - `WS   /api/web/sessions/main/voice` is being in its voice call: Opus packets both ways.
//!
//! The console fills in who a socket belongs to from the cookie, so the `participant` and
//! `name` the address carries are only placeholders.

use serde::Deserialize;
use std::time::Duration;

pub const MAIN_SESSION: &str = "main";

/// The console's address, as typed: `https://chorus.example.ts.net` or `localhost:3000`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    /// `scheme://host[:port][/base]`, no trailing slash.
    pub base: String,
}

impl Server {
    pub fn parse(input: &str) -> Result<Server, String> {
        let typed = input.trim();
        if typed.is_empty() {
            return Err("Type the console's address.".into());
        }
        let (scheme, rest) = match typed.split_once("://") {
            Some((scheme @ ("http" | "https"), rest)) => (scheme, rest),
            Some(_) => return Err(format!("{typed} isn't an http or https address.")),
            None if typed.starts_with("localhost") || typed.starts_with("127.") => ("http", typed),
            None => ("https", typed),
        };
        let rest = rest.trim_end_matches('/');
        if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
            return Err(format!("{typed} is not an address."));
        }
        Ok(Server { base: format!("{scheme}://{rest}") })
    }

    /// `scheme://host[:port]`, what a browser would send as the page's Origin.
    pub fn origin(&self) -> String {
        let (scheme, rest) = self.base.split_once("://").unwrap_or(("https", &self.base));
        let host = rest.split('/').next().unwrap_or(rest);
        format!("{scheme}://{host}")
    }

    pub fn http(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// The address of one of a session's sockets: `socket` or `voice`.
    pub fn socket(&self, session: &str, kind: &str) -> String {
        let ws = if let Some(rest) = self.base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.base.clone()
        };
        // The console replaces both with the signed-in account; they only have to be present.
        format!("{ws}/api/web/sessions/{session}/{kind}?participant=me&name=me")
    }
}

/// Who the cookies belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub email: String,
}

/// Signed in: the account and the `Cookie` header that proves it.
#[derive(Clone, Debug)]
pub struct Session {
    pub account: Account,
    pub cookie: String,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into()
}

/// `name=value` of each `Set-Cookie`, joined as a `Cookie` header.
pub fn cookie_header<'a>(set_cookies: impl IntoIterator<Item = &'a str>) -> String {
    set_cookies
        .into_iter()
        .filter_map(|c| c.split(';').next())
        .map(str::trim)
        .filter(|pair| pair.contains('=') && !pair.ends_with('='))
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Deserialize)]
struct UserJson {
    #[serde(default)]
    name: String,
    #[serde(default)]
    email: String,
}

#[derive(Deserialize)]
struct SignInJson {
    user: Option<UserJson>,
}

#[derive(Deserialize)]
struct SessionJson {
    user: Option<UserJson>,
}

#[derive(Deserialize)]
struct ErrorJson {
    message: Option<String>,
}

fn unreachable(server: &Server, error: impl std::fmt::Display) -> String {
    format!("Couldn't reach {}: {error}", server.base)
}

pub fn sign_in(server: &Server, email: &str, password: &str) -> Result<Session, String> {
    let body = serde_json::json!({ "email": email.trim(), "password": password }).to_string();
    let mut answer = agent()
        .post(&server.http("/api/auth/sign-in/email"))
        .header("content-type", "application/json")
        // better-auth trusts a request whose Origin is the address it was sent to.
        .header("origin", &server.origin())
        .send(&body)
        .map_err(|e| unreachable(server, e))?;
    let status = answer.status().as_u16();
    let cookies: Vec<String> =
        answer.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok().map(str::to_string)).collect();
    let text = answer.body_mut().read_to_string().unwrap_or_default();
    if status == 401 || status == 403 {
        let message = serde_json::from_str::<ErrorJson>(&text).ok().and_then(|e| e.message);
        return Err(message.unwrap_or_else(|| "That email and password didn't work.".into()));
    }
    if !(200..300).contains(&status) {
        return Err(format!("Sign-in failed ({status}). Is {} a Chorus console?", server.base));
    }
    let cookie = cookie_header(cookies.iter().map(String::as_str));
    if cookie.is_empty() {
        return Err("Signed in, but the console sent no session cookie.".into());
    }
    let user = serde_json::from_str::<SignInJson>(&text).ok().and_then(|j| j.user);
    let account = match user {
        Some(u) => Account { name: u.name, email: u.email },
        None => Account { name: String::new(), email: email.trim().to_string() },
    };
    Ok(Session { account, cookie })
}

/// The account these cookies belong to, or `Ok(None)` when they no longer sign anyone in.
pub fn check(server: &Server, cookie: &str) -> Result<Option<Account>, String> {
    let mut answer = agent()
        .get(&server.http("/api/auth/get-session"))
        .header("cookie", cookie)
        .call()
        .map_err(|e| unreachable(server, e))?;
    if !answer.status().is_success() {
        return Ok(None);
    }
    let text = answer.body_mut().read_to_string().unwrap_or_default();
    Ok(serde_json::from_str::<Option<SessionJson>>(&text)
        .ok()
        .flatten()
        .and_then(|s| s.user)
        .map(|u| Account { name: u.name, email: u.email }))
}

/// What the room and voice sockets send as JSON text frames.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServerMessage {
    /// The agent's next sentence; its audio is the binary frame that follows.
    Clip {
        id: u64,
        ms: u64,
    },
    /// Stop playback now and drop queued clips.
    Stop,
    Room {
        people: u32,
        #[serde(default)]
        voice: Vec<VoiceCaller>,
    },
    /// One line of the transcript. Not in Chorus yet: see README, "The transcript".
    Line(Line),
    Ended {
        reason: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct VoiceCaller {
    pub id: String,
    pub name: String,
    pub slot: u8,
    #[serde(default)]
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Line {
    /// Who said it, as the transcript names them.
    pub speaker: String,
    pub text: String,
    /// The agent's line rather than a person's.
    #[serde(default)]
    pub agent: bool,
    /// The participant id, for people.
    #[serde(default, rename = "speakerId")]
    pub speaker_id: Option<String>,
}

pub fn parse(text: &str) -> Option<ServerMessage> {
    serde_json::from_str(text).ok()
}

pub fn text_message(text: &str) -> String {
    serde_json::json!({ "type": "text", "text": text }).to_string()
}

pub fn interrupt_message() -> String {
    r#"{"type":"interrupt"}"#.to_string()
}

pub fn mute_message(muted: bool) -> String {
    serde_json::json!({ "type": "mute", "muted": muted }).to_string()
}

/// First byte of a binary frame on the voice socket.
pub const FRAME_CLIP: u8 = 0x01;
pub const FRAME_PEER: u8 = 0x02;
/// The longest line Chorus takes.
pub const MAX_TEXT_LENGTH: usize = 2000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_take_a_scheme_and_lose_trailing_slashes() {
        assert_eq!(Server::parse("chorus.example.ts.net/").unwrap().base, "https://chorus.example.ts.net");
        assert_eq!(Server::parse("localhost:3000").unwrap().base, "http://localhost:3000");
        assert_eq!(Server::parse(" http://box:3000/chorus/ ").unwrap().base, "http://box:3000/chorus");
        assert!(Server::parse("").is_err());
        assert!(Server::parse("https://").is_err());
        assert!(Server::parse("ftp://box").is_err());
    }

    #[test]
    fn origin_and_socket_addresses_follow_the_base() {
        let s = Server::parse("http://box:3000/chorus").unwrap();
        assert_eq!(s.origin(), "http://box:3000");
        assert_eq!(
            s.socket("main", "voice"),
            "ws://box:3000/chorus/api/web/sessions/main/voice?participant=me&name=me"
        );
        let s = Server::parse("chorus.ts.net").unwrap();
        assert!(s.socket("main", "socket").starts_with("wss://chorus.ts.net/api/web/"));
    }

    #[test]
    fn cookies_keep_only_name_and_value() {
        let header = cookie_header([
            "chorus.session_token=abc.def; Path=/; HttpOnly; SameSite=Lax",
            "chorus.session_data=xyz; Max-Age=300",
            "chorus.dont_remember=; Max-Age=0",
        ]);
        assert_eq!(header, "chorus.session_token=abc.def; chorus.session_data=xyz");
    }

    #[test]
    fn server_messages_parse_including_the_proposed_line() {
        assert_eq!(parse(r#"{"type":"clip","id":3,"ms":1200}"#), Some(ServerMessage::Clip { id: 3, ms: 1200 }));
        assert_eq!(parse(r#"{"type":"stop"}"#), Some(ServerMessage::Stop));
        let room = parse(r#"{"type":"room","people":2,"voice":[{"id":"u1","name":"Tony","slot":0,"muted":false}]}"#);
        assert!(matches!(room, Some(ServerMessage::Room { people: 2, ref voice }) if voice[0].name == "Tony"));
        let line = parse(r#"{"type":"line","speaker":"Coral","text":"Hi","agent":true}"#);
        assert!(matches!(line, Some(ServerMessage::Line(Line { agent: true, .. }))));
        assert_eq!(parse(r#"{"type":"something-new"}"#), None);
    }
}
