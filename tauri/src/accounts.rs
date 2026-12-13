//! Keeps a copy of each account Claude Code has been logged in with, and swaps the active one.
//! The swap is always the user's click: the app never rotates accounts on its own.
//!
//! Claude Code keeps the login in the Keychain on macOS and in `.credentials.json` elsewhere, and
//! the account it shows in `oauthAccount` of `.claude.json`; a switch replaces both.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub const LOGIN_EXPIRED: &str = "Login expired: run claude, then /login as this account";

fn oauth_account(claude_json: &str) -> Option<Value> {
    let root: Value = serde_json::from_str(claude_json).ok()?;
    root.get("oauthAccount").filter(|v| v.is_object()).cloned()
}

fn email_of(account: &Value) -> Option<String> {
    account.get("emailAddress")?.as_str().map(String::from)
}

/// Replaces only `oauthAccount`, keeping every other key (and their order) Claude Code stores in the file.
fn replacing_oauth_account(account: &Value, claude_json: &str) -> Result<String, String> {
    let mut root: Value = serde_json::from_str(claude_json).map_err(|e| e.to_string())?;
    let object = root.as_object_mut().ok_or("~/.claude.json is not a JSON object")?;
    object.insert("oauthAccount".into(), account.clone());
    serde_json::to_string_pretty(&root).map_err(|e| e.to_string())
}

/// Claude Code's own OAuth client and token endpoint: a saved login is renewed exactly as Claude Code renews it.
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// The OAuth access token in the JSON Claude Code stores (Keychain or .credentials.json).
pub fn access_token(credentials: &str) -> Option<String> {
    let value: Value = serde_json::from_str(credentials).ok()?;
    value.get("claudeAiOauth")?.get("accessToken")?.as_str().map(String::from)
}

/// True when the access token runs out within five minutes.
fn expires_soon(credentials: &str, now_ms: i64) -> bool {
    let Ok(root) = serde_json::from_str::<Value>(credentials) else { return false };
    root["claudeAiOauth"]["expiresAt"].as_i64().is_some_and(|at| at - now_ms < 5 * 60 * 1000)
}

fn refresh_token(credentials: &str) -> Option<String> {
    let root: Value = serde_json::from_str(credentials).ok()?;
    Some(root["claudeAiOauth"]["refreshToken"].as_str()?.to_string())
}

/// The JSON body Claude Code posts to TOKEN_URL to renew a login.
fn refresh_request(credentials: &str) -> Option<Value> {
    let root: Value = serde_json::from_str(credentials).ok()?;
    let oauth = root.get("claudeAiOauth")?;
    let mut body = json!({"grant_type": "refresh_token", "refresh_token": oauth.get("refreshToken")?.as_str()?, "client_id": CLIENT_ID});
    if let Some(scopes) = oauth.get("scopes").and_then(Value::as_array) {
        body["scope"] = scopes.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ").into();
    }
    Some(body)
}

/// The credentials with the renewed tokens from TOKEN_URL's answer, every other field kept. The
/// refresh token rotates, so this result must be saved before anything else uses the login.
fn with_refreshed(credentials: &str, response: &str, now_ms: i64) -> Result<String, String> {
    let mut root: Value = serde_json::from_str(credentials).map_err(|e| e.to_string())?;
    let answer: Value = serde_json::from_str(response).map_err(|e| e.to_string())?;
    let access = answer["access_token"].as_str().ok_or("No access_token in the refresh answer")?;
    let oauth = root.get_mut("claudeAiOauth").and_then(Value::as_object_mut).ok_or("No claudeAiOauth in the saved login")?;
    oauth.insert("accessToken".into(), access.into());
    if let Some(refresh) = answer["refresh_token"].as_str() {
        oauth.insert("refreshToken".into(), refresh.into());
    }
    if let Some(seconds) = answer["expires_in"].as_i64() {
        oauth.insert("expiresAt".into(), (now_ms + seconds * 1000).into());
    }
    serde_json::to_string(&root).map_err(|e| e.to_string())
}

/// Renews a login, the same request Claude Code makes.
fn renew(credentials: &str) -> Result<String, String> {
    let body = refresh_request(credentials).ok_or("Saved login has no refresh token: run claude, then /login as this account")?;
    let response = crate::http::agent().post(TOKEN_URL).header("Content-Type", "application/json").send(body.to_string());
    let mut response = response.map_err(|e| format!("Could not renew the login: {e}"))?;
    match response.status().as_u16() {
        200..=299 => {
            let text = response.body_mut().read_to_string().map_err(|e| e.to_string())?;
            with_refreshed(credentials, &text, Utc::now().timestamp_millis())
        }
        400 | 401 => Err(LOGIN_EXPIRED.into()),
        code => Err(format!("Could not renew the login: HTTP {code}")),
    }
}

/// One saved account: Claude Code's raw credentials plus its `oauthAccount`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct SavedAccount {
    credentials: String,
    #[serde(rename = "oauthAccount")]
    oauth_account: Value,
}

#[derive(Clone)]
pub struct Store {
    /// The app's own folder, for saved accounts outside macOS.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    data_dir: PathBuf,
    claude_dir: PathBuf,
    /// Claude Code's settings file with `oauthAccount`.
    claude_json: PathBuf,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    keychain_service: String,
}

impl Store {
    /// Claude Code's files: with `CLAUDE_CONFIG_DIR` set, its folder is that directory and holds
    /// .claude.json too; otherwise they are ~/.claude and ~/.claude.json.
    pub fn new(config_dir: Option<&str>, home: &Path, data_dir: PathBuf) -> Store {
        let config_dir = config_dir.filter(|d| !d.is_empty());
        let (claude_dir, claude_json) = match config_dir {
            Some(dir) => (PathBuf::from(dir), Path::new(dir).join(".claude.json")),
            None => (home.join(".claude"), home.join(".claude.json")),
        };
        Store { data_dir, claude_dir, claude_json, keychain_service: credentials_service(config_dir) }
    }

    fn active(&self) -> Option<SavedAccount> {
        // `/login` writes the credentials and .claude.json apart: skip a snapshot that saw .claude.json change.
        // shortcut: a read that falls wholly between Claude Code's two writes still pairs them wrong; the gap is
        // milliseconds once per /login. Upgrade to checking the token's account with the API if it ever happens.
        let read_account = || oauth_account(&fs::read_to_string(&self.claude_json).ok()?);
        let before = read_account()?;
        let credentials = self.active_credentials()?;
        let after = read_account()?;
        (email_of(&before) == email_of(&after)).then_some(SavedAccount { credentials, oauth_account: after })
    }

    pub fn active_credentials(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        if let Some(data) = keychain::read(&self.keychain_service, None) {
            return Some(data);
        }
        fs::read_to_string(self.claude_dir.join(".credentials.json")).ok().map(|s| s.trim().to_string())
    }

    fn write_active_credentials(&self, credentials: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return keychain::write(&self.keychain_service, &keychain::user(), credentials);
        #[cfg(not(target_os = "macos"))]
        write_private(&self.claude_dir.join(".credentials.json"), credentials)
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn saved_path(&self, email: &str) -> PathBuf {
        let safe: String = email.chars().map(|c| if c.is_alphanumeric() || "@.-_+".contains(c) { c } else { '_' }).collect();
        self.data_dir.join("accounts").join(format!("{safe}.json"))
    }

    fn saved(&self, email: &str) -> Option<SavedAccount> {
        #[cfg(target_os = "macos")]
        let data = keychain::read(keychain::SAVED, Some(email));
        #[cfg(not(target_os = "macos"))]
        let data = fs::read_to_string(self.saved_path(email)).ok();
        serde_json::from_str(&data?).ok()
    }

    fn write_saved(&self, email: &str, account: &SavedAccount) -> Result<(), String> {
        let data = serde_json::to_string(account).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        return keychain::write(keychain::SAVED, email, &data);
        #[cfg(not(target_os = "macos"))]
        write_private(&self.saved_path(email), &data)
    }

    /// Snapshots the active account, so its latest refresh token is what a later switch restores.
    /// Returns its e-mail.
    pub fn save_active(&self) -> Option<String> {
        let active = self.active()?;
        let email = email_of(&active.oauth_account)?;
        if self.saved(&email).as_ref() != Some(&active) {
            self.write_saved(&email, &active).ok()?;
        }
        Some(email)
    }

    /// A saved account's login, renewed first when `force` or when it runs out soon. None when it
    /// is Claude Code's own login: renewing that one would sign Claude Code out.
    pub fn usable_login(&self, email: &str, force: bool) -> Option<Result<String, String>> {
        let Some(saved) = self.saved(email) else { return Some(Err(format!("No saved login for {email}"))) };
        if !force && !expires_soon(&saved.credentials, Utc::now().timestamp_millis()) {
            return Some(Ok(saved.credentials));
        }
        // The e-mails can be wrong for a moment (a switch, a half-written .claude.json); the token cannot.
        let token = refresh_token(&saved.credentials);
        if token.is_some() && self.active_credentials().and_then(|c| refresh_token(&c)) == token {
            return None;
        }
        let renewed = match renew(&saved.credentials) {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        // The old refresh token is dead now: losing the new one loses the login, so try the write twice.
        let account = SavedAccount { credentials: renewed.clone(), ..saved };
        Some(self.write_saved(email, &account).or_else(|_| self.write_saved(email, &account)).map(|()| renewed))
    }

    /// Makes `email` Claude Code's account. Returns the e-mail of the account it replaced, saved first.
    pub fn switch_to(&self, email: &str) -> Result<String, String> {
        let previous_email = self.save_active().ok_or("Could not save the current account first")?;
        let target = self.saved(email).ok_or_else(|| format!("No saved login for {email}"))?;
        let json = fs::read_to_string(&self.claude_json).map_err(|e| format!("Could not read {}: {e}", self.claude_json.display()))?;
        let updated = replacing_oauth_account(&target.oauth_account, &json)?;
        let previous = self.active_credentials();
        self.write_active_credentials(&target.credentials)?;
        if let Err(e) = write_private(&self.claude_json, &updated) {
            // Keep the credentials and .claude.json on the same account.
            if let Some(previous) = previous {
                let _ = self.write_active_credentials(&previous);
            }
            return Err(format!("Could not update {}: {e}", self.claude_json.display()));
        }
        Ok(previous_email)
    }

    pub fn forget(&self, email: &str) {
        #[cfg(target_os = "macos")]
        keychain::delete(keychain::SAVED, email);
        #[cfg(not(target_os = "macos"))]
        let _ = fs::remove_file(self.saved_path(email));
    }
}

/// Writes through a temp file and a rename, readable only by the user on Unix.
pub fn write_private(path: &Path, data: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("bad path")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("tmp-claude-usage-bar");
    // A stale temp file would keep its old mode, so always create it fresh.
    let _ = fs::remove_file(&tmp);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        // Created 0600 from the start, so the secret is never readable by others, even after a crash.
        let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
        file.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    fs::write(&tmp, data).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Claude Code's Keychain item: a `CLAUDE_CONFIG_DIR` gets its own, named after the SHA-256 of
/// the raw value as Claude Code does (no path resolving, a trailing slash counts).
// shortcut: Claude Code NFC-normalizes the value first; differs only for non-ASCII paths typed decomposed.
fn credentials_service(config_dir: Option<&str>) -> String {
    match config_dir {
        Some(dir) => format!("Claude Code-credentials-{}", &hex(&Sha256::digest(dir.as_bytes()))[..8]),
        None => "Claude Code-credentials".into(),
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

/// `security find-generic-password -w` prints the data as text, or as hex when it is not
/// printable. Everything stored here is JSON, which starts with "{".
#[cfg(any(target_os = "macos", test))]
fn keychain_output(output: &str) -> String {
    let text = output.trim();
    if text.starts_with('{') || !text.len().is_multiple_of(2) {
        return text.to_string();
    }
    let bytes: Option<Vec<u8>> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect();
    bytes.and_then(|b| String::from_utf8(b).ok()).unwrap_or_else(|| text.to_string())
}

#[cfg(target_os = "macos")]
mod keychain {
    use std::io::Write;
    use std::process::{Command, Stdio};

    pub const SAVED: &str = "Claude Usage Bar account";

    /// The account Claude Code writes its item under, or `-U` would add a second item beside it.
    pub fn user() -> String {
        let user = std::env::var("USER").unwrap_or_default();
        let valid = !user.is_empty() && user.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if valid { user } else { "claude-code-user".into() }
    }

    /// /usr/bin/security reuses the item's existing ACL, so there is no extra Keychain prompt.
    pub fn read(service: &str, account: Option<&str>) -> Option<String> {
        let mut cmd = Command::new("/usr/bin/security");
        cmd.args(["find-generic-password", "-s", service]);
        if let Some(account) = account {
            cmd.args(["-a", account]);
        }
        let out = cmd.arg("-w").stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| super::keychain_output(&String::from_utf8_lossy(&out.stdout)))
    }

    /// The secret goes through stdin (`security -i`) so `ps` does not show it. That stdin caps a
    /// line near 4 KB, and an OAuth login is bigger, so past it the hex goes in argv, as Claude Code does.
    pub fn write(service: &str, account: &str, data: &str) -> Result<(), String> {
        let hex = super::hex(data.as_bytes());
        let command = format!("add-generic-password -U -a \"{account}\" -s \"{service}\" -X {hex}\n");
        if command.len() < 4000 {
            let mut child = Command::new("/usr/bin/security")
                .arg("-i")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            child.stdin.take().ok_or("no stdin")?.write_all(command.as_bytes()).map_err(|e| e.to_string())?;
            child.wait().map_err(|e| e.to_string())?;
        } else {
            Command::new("/usr/bin/security")
                .args(["add-generic-password", "-U", "-a", account, "-s", service, "-X", &hex])
                .stderr(Stdio::null())
                .status()
                .map_err(|e| e.to_string())?;
        }
        // `security -i` exits 0 even when a command fails, so read the item back.
        if read(service, Some(account)).as_deref() == Some(data.trim()) {
            Ok(())
        } else {
            Err(format!("Could not write the Keychain item {service}"))
        }
    }

    pub fn delete(service: &str, account: &str) {
        let _ = Command::new("/usr/bin/security")
            .args(["delete-generic-password", "-s", service, "-a", account])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CLAUDE_JSON: &str = r#"{"numStartups": 3, "oauthAccount": {"emailAddress": "a@x.com", "accountUuid": "1"}, "z": 1}"#;

    #[test]
    fn reads_active_email() {
        assert_eq!(oauth_account(CLAUDE_JSON).as_ref().and_then(email_of).as_deref(), Some("a@x.com"));
        assert_eq!(oauth_account("{}"), None);
    }

    #[test]
    fn replaces_only_oauth_account_keeping_order() {
        let updated = replacing_oauth_account(&json!({"emailAddress": "b@x.com"}), CLAUDE_JSON).unwrap();
        let root: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(root["numStartups"], 3);
        assert_eq!(email_of(&root["oauthAccount"]).as_deref(), Some("b@x.com"));
        assert!(updated.find("numStartups").unwrap() < updated.find("\"z\"").unwrap());
        assert!(replacing_oauth_account(&json!({}), "[]").is_err());
    }

    #[test]
    fn claude_code_files_per_config_dir() {
        let home = Path::new("/home/u");
        for unset in [None, Some("")] {
            let store = Store::new(unset, home, PathBuf::new());
            assert_eq!((store.claude_dir, store.claude_json), (home.join(".claude"), home.join(".claude.json")));
            assert_eq!(store.keychain_service, "Claude Code-credentials");
        }
        let store = Store::new(Some("/tmp/cfg"), home, PathBuf::new());
        assert_eq!((store.claude_dir, store.claude_json), (PathBuf::from("/tmp/cfg"), PathBuf::from("/tmp/cfg/.claude.json")));
        // printf /tmp/cfg | shasum -a 256
        assert_eq!(store.keychain_service, "Claude Code-credentials-519e587f");
    }

    #[test]
    fn reads_the_access_token() {
        assert_eq!(access_token(r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-x"}}"#).as_deref(), Some("sk-ant-oat01-x"));
        assert_eq!(access_token("{}"), None);
        assert_eq!(access_token("not json"), None);
    }

    #[test]
    fn renews_a_saved_login_keeping_the_rest() {
        let creds = r#"{"mcpOAuth":{"x":1},"claudeAiOauth":{"accessToken":"A","refreshToken":"R","expiresAt":1000,"scopes":["user:inference","user:profile"],"subscriptionType":"max"}}"#;
        assert!(expires_soon(creds, 1000 - 60_000));
        assert!(!expires_soon(creds, 1000 - 600_000));
        assert!(!expires_soon("{}", 0));
        assert_eq!(refresh_token(creds).as_deref(), Some("R"));
        assert!(refresh_token("{}").is_none());
        let body = refresh_request(creds).unwrap();
        assert_eq!(body["refresh_token"], "R");
        assert_eq!(body["scope"], "user:inference user:profile");
        assert_eq!(body["client_id"], CLIENT_ID);
        assert!(refresh_request(r#"{"claudeAiOauth":{}}"#).is_none());
        let renewed: Value = serde_json::from_str(&with_refreshed(creds, r#"{"access_token":"B","refresh_token":"S","expires_in":3600}"#, 5000).unwrap()).unwrap();
        assert_eq!(renewed["claudeAiOauth"]["accessToken"], "B");
        assert_eq!(renewed["claudeAiOauth"]["refreshToken"], "S");
        assert_eq!(renewed["claudeAiOauth"]["expiresAt"], 5000 + 3_600_000);
        assert_eq!(renewed["claudeAiOauth"]["subscriptionType"], "max");
        assert_eq!(renewed["mcpOAuth"]["x"], 1);
        assert!(with_refreshed(creds, r#"{"error":"invalid_grant"}"#, 0).is_err());
    }

    #[test]
    fn keychain_output_as_text_or_hex() {
        assert_eq!(keychain_output("{\"a\":\"b\"}\n"), "{\"a\":\"b\"}");
        assert_eq!(keychain_output(&(hex(b"{\"a\":\"b\"}") + "\n")), "{\"a\":\"b\"}");
        assert_eq!(hex(&[0x00, 0xab]), "00ab");
    }

    #[test]
    fn switch_on_files_round_trip() {
        // Outside macOS the whole store is files, so a full switch runs here; on macOS only the file helpers do.
        let dir = std::env::temp_dir().join(format!("cub-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store { data_dir: dir.join("data"), claude_dir: dir.join(".claude"), claude_json: dir.join(".claude.json"), keychain_service: String::new() };
        write_private(&store.claude_json, CLAUDE_JSON).unwrap();
        write_private(&store.claude_dir.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"A"}}"#).unwrap();
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(store.save_active().as_deref(), Some("a@x.com"));
            // Log in as b, as `/login` would.
            write_private(&store.claude_json, &replacing_oauth_account(&json!({"emailAddress": "b@x.com"}), CLAUDE_JSON).unwrap()).unwrap();
            write_private(&store.claude_dir.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"B"}}"#).unwrap();
            assert_eq!(store.switch_to("a@x.com").as_deref(), Ok("b@x.com"));
            assert_eq!(store.save_active().as_deref(), Some("a@x.com"));
            assert_eq!(access_token(&store.active_credentials().unwrap()).as_deref(), Some("A"));
            // The account switched away from keeps its login.
            assert_eq!(store.usable_login("b@x.com", false), Some(Ok(r#"{"claudeAiOauth":{"accessToken":"B"}}"#.into())));
            store.forget("b@x.com");
            assert!(store.saved("b@x.com").is_none());
            // A failed .claude.json write puts back the credentials from before the switch.
            write_private(&store.claude_json, &replacing_oauth_account(&json!({"emailAddress": "b@x.com"}), CLAUDE_JSON).unwrap()).unwrap();
            write_private(&store.claude_dir.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"C"}}"#).unwrap();
            fs::create_dir(store.claude_json.with_extension("tmp-claude-usage-bar")).unwrap();
            assert!(store.switch_to("a@x.com").is_err());
            assert_eq!(access_token(&store.active_credentials().unwrap()).as_deref(), Some("C"));
            assert_eq!(store.active().and_then(|a| email_of(&a.oauth_account)).as_deref(), Some("b@x.com"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&store.claude_json).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
