//! What the app remembers between launches: the console's address and your email, in a small
//! JSON file; and the session cookie, in the system's credential store (Keychain, Credential
//! Manager, Secret Service), never in a file. The password isn't kept anywhere.

use rune::credentials::Credentials;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const SERVICE: &str = "chorus-rune session";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub email: String,
}

fn path() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("CHORUS_RUNE_CONFIG") {
        return Some(PathBuf::from(dir).join("settings.json"));
    }
    let home = std::env::home_dir()?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"))
    };
    Some(base.join("chorus-rune").join("settings.json"))
}

pub fn load() -> Saved {
    path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(saved: &Saved) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(saved) {
        let _ = std::fs::write(p, json);
    }
}

/// The cookie kept for this console, if any. Blocks: call it off the UI thread.
pub fn session_cookie(base: &str) -> Option<String> {
    let found = Credentials::system().read(SERVICE).ok().flatten()?;
    if found.account() != base {
        return None;
    }
    String::from_utf8(found.secret().to_vec()).ok()
}

pub fn keep_session_cookie(base: &str, cookie: &str) {
    if let Err(e) = Credentials::system().write(SERVICE, base, cookie.as_bytes()) {
        eprintln!("The session couldn't be kept in the credential store ({e}); you'll sign in again next time.");
    }
}

pub fn forget_session_cookie() {
    let _ = Credentials::system().delete(SERVICE);
}

/// Connection details from the command line and the environment, which win over what was saved.
///
/// `--url <address>`, `--email <email>` or `CHORUS_URL`, `CHORUS_EMAIL`; `CHORUS_PASSWORD` signs in
/// at launch without the form. `--menubar` (or `CHORUS_MENUBAR=1`) runs the app from the menu bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    pub url: Option<String>,
    pub email: Option<String>,
    pub password: Option<String>,
    /// Run from the menu bar: no Dock icon, the room in a panel under the menu bar glyph.
    pub menubar: bool,
}

impl Launch {
    pub fn from(args: &[String], env: impl Fn(&str) -> Option<String>) -> Launch {
        let flag = |name: &str| {
            args.iter().enumerate().find_map(|(i, a)| {
                if let Some(v) = a.strip_prefix(&format!("{name}=")) {
                    Some(v.to_string())
                } else if a == name {
                    args.get(i + 1).cloned()
                } else {
                    None
                }
            })
        };
        let some = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
        Launch {
            url: some(flag("--url")).or_else(|| some(env("CHORUS_URL"))),
            email: some(flag("--email")).or_else(|| some(env("CHORUS_EMAIL"))),
            password: some(env("CHORUS_PASSWORD")),
            menubar: args.iter().any(|a| a == "--menubar")
                || env("CHORUS_MENUBAR").is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_win_over_the_environment() {
        let args: Vec<String> = ["--url", "box:3000", "--email=t@example.com"].iter().map(|s| s.to_string()).collect();
        let env = |k: &str| match k {
            "CHORUS_URL" => Some("other".to_string()),
            "CHORUS_PASSWORD" => Some("secret-pw".to_string()),
            _ => None,
        };
        let l = Launch::from(&args, env);
        assert_eq!(l.url.as_deref(), Some("box:3000"));
        assert_eq!(l.email.as_deref(), Some("t@example.com"));
        assert_eq!(l.password.as_deref(), Some("secret-pw"));
        let l = Launch::from(&[], |k| (k == "CHORUS_URL").then(|| " ".to_string()));
        assert_eq!(l, Launch::default(), "blank is unset");
    }

    #[test]
    fn menubar_from_the_flag_or_the_environment() {
        let args = vec!["--menubar".to_string()];
        assert!(Launch::from(&args, |_| None).menubar);
        assert!(Launch::from(&[], |k| (k == "CHORUS_MENUBAR").then(|| "1".to_string())).menubar);
        assert!(!Launch::from(&[], |k| (k == "CHORUS_MENUBAR").then(|| "0".to_string())).menubar);
        assert!(!Launch::from(&[], |_| None).menubar);
    }
}
