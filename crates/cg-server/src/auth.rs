//! Who makes a request.
//!
//! The accounts, their groups and the sign-in are those of Strata Core: the
//! Core checks the person and says who it is in its headers (`X-Strata-*`),
//! with the rights its groups have in Graphics (`X-Strata-Rights`, declared
//! in `strata-app.toml`). The plugin listens on the machine only, behind
//! the Core, so these headers come from the Core.
//!
//! Each right is one gesture (`crate::rights`): none holds another one. An
//! admin of the servers has them all.
//!
//! Automation (Companion, a newsroom plugin, scripts) uses API keys
//! (`pcg_…`, as `Authorization: Bearer` or `?key=`), made in Graphics
//! (`graphics.keys`), each with its level (`KeyRole`), on the paths the Core
//! leaves public.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};

use crate::rights;

/// What an API key may do: one of the levels the keys always had (people
/// have rights, one by one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyRole {
    /// Everything: channels, API keys, the settings of Graphics.
    Admin,
    /// Creates and edits projects (templates); can operate channels.
    Designer,
    /// Runs channels: loads projects, takes graphics, edits rundown data.
    Operator,
    /// Read-only: sees the program and the projects.
    Viewer,
}

impl KeyRole {
    /// Les droits du niveau : ce que ses clés ont toujours pu faire.
    pub fn rights(self) -> Vec<String> {
        const VIEWER: &[&str] = &[rights::ACCESS, rights::ASRUN, rights::EXPORT];
        const OPERATOR: &[&str] = &[
            rights::OPERATE,
            rights::LOAD,
            rights::SCHEDULE,
            rights::RUNDOWN,
            rights::UPLOAD,
            rights::RENDER,
            rights::SOCIAL,
            rights::SOCIAL_RULES,
        ];
        const DESIGNER: &[&str] = &[
            rights::DESIGN,
            rights::PUBLISH,
            rights::PROJECTS,
            rights::PROJECTS_DELETE,
            rights::SHARED,
            rights::DATA,
            rights::SOCIAL_ACCOUNTS,
        ];
        let lists: &[&[&str]] = match self {
            KeyRole::Admin => return rights::all(),
            KeyRole::Designer => &[VIEWER, OPERATOR, DESIGNER],
            KeyRole::Operator => &[VIEWER, OPERATOR],
            KeyRole::Viewer => &[VIEWER],
        };
        lists.concat().iter().map(|r| r.to_string()).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub display_name: String,
    /// What they may do (`crate::rights`; an admin: all of them).
    #[serde(default)]
    pub rights: Vec<String>,
    /// Projects the user may access; `None` = all.
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    /// Channels the user may access; `None` = all.
    #[serde(default)]
    pub channels: Option<Vec<String>>,
    #[serde(default)]
    pub disabled: bool,
    /// Language of the interface ("en", "fr"); empty = the browser's.
    #[serde(default)]
    pub lang: String,
    /// Colour theme of the interface ("dark", "light", "system"); empty = dark.
    #[serde(default)]
    pub theme: String,
    /// May see Graphics at all (`graphics.access`).
    #[serde(default)]
    pub access: bool,
}

/// A user as sent to clients.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicUser {
    pub id: String,
    pub username: String,
    pub display_name: String,
    /// The pages show what these rights allow, gesture by gesture.
    pub rights: Vec<String>,
    pub projects: Option<Vec<String>>,
    pub channels: Option<Vec<String>>,
    pub disabled: bool,
    pub lang: String,
    pub theme: String,
    pub sso: bool,
}

impl From<&User> for PublicUser {
    fn from(u: &User) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            rights: u.rights.clone(),
            projects: u.projects.clone(),
            channels: u.channels.clone(),
            disabled: u.disabled,
            lang: u.lang.clone(),
            theme: u.theme.clone(),
            sso: false,
        }
    }
}

fn in_scope(scope: &Option<Vec<String>>, id: &str) -> bool {
    scope.as_ref().is_none_or(|ids| ids.iter().any(|i| i == id))
}

/// A header the Core percent-encodes (names with accents).
pub(crate) fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn header_of(h: &HeaderMap, k: &str) -> Option<String> {
    h.get(k).and_then(|v| v.to_str().ok()).map(str::to_string)
}

impl User {
    /// Whether they have this right (`crate::rights`).
    pub fn has(&self, right: &str) -> bool {
        self.rights.iter().any(|r| r == right)
    }
    /// Régler le système ; voit aussi les conducteurs personnels des autres.
    pub fn is_admin(&self) -> bool {
        self.has(rights::ADMIN)
    }
    pub fn sees_project(&self, id: &str) -> bool {
        self.is_admin() || in_scope(&self.projects, id)
    }
    pub fn sees_channel(&self, id: &str) -> bool {
        self.is_admin() || in_scope(&self.channels, id)
    }
    /// Whether they have this right on a project they see.
    pub fn may(&self, right: &str, project: &str) -> bool {
        self.has(right) && self.sees_project(project)
    }
    /// What every project shares (palettes, shared files): those who see
    /// every project.
    pub fn can_edit_shared(&self) -> bool {
        self.has(rights::SHARED) && (self.is_admin() || self.projects.is_none())
    }
    /// Envoyer ou relire la valeur d'une source : les textes du conducteur,
    /// ou la gestion des sources.
    pub fn can_feed_data(&self) -> bool {
        self.has(rights::RUNDOWN) || self.has(rights::DATA)
    }

    /// The person the Core says (None: no headers, not through the Core).
    pub fn from_headers(h: &HeaderMap) -> Option<User> {
        let id = header_of(h, "x-strata-user-id").filter(|v| !v.is_empty())?;
        let admin = matches!(
            header_of(h, "x-strata-admin").as_deref(),
            Some("1" | "true")
        );
        let given: Option<Vec<String>> = header_of(h, "x-strata-rights").map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        });
        let rights = match given {
            _ if admin => rights::all(),
            Some(l) => l,
            // A Core that does not say the rights: everyone may look.
            None => KeyRole::Viewer.rights(),
        };
        let access = rights.iter().any(|r| r == rights::ACCESS);
        Some(User {
            id,
            username: decode(&header_of(h, "x-strata-user").unwrap_or_default()),
            display_name: decode(&header_of(h, "x-strata-user-name").unwrap_or_default()),
            rights,
            projects: None,
            channels: None,
            disabled: false,
            lang: header_of(h, "x-strata-lang").unwrap_or_default(),
            theme: header_of(h, "x-strata-theme").unwrap_or_default(),
            access,
        })
    }

    /// Graphics started alone, to develop it (`STRATA_GRAPHICS_DEV=1`): an admin.
    fn dev() -> Option<User> {
        std::env::var("STRATA_GRAPHICS_DEV")
            .is_ok_and(|v| v == "1")
            .then(|| User {
                id: "dev".into(),
                username: "dev".into(),
                display_name: "Développement".into(),
                rights: rights::all(),
                projects: None,
                channels: None,
                disabled: false,
                lang: String::new(),
                theme: String::new(),
                access: true,
            })
    }
}

/// An API key: a secret an automation sends instead of a person, acting with
/// its level. Only a SHA-256 of it is kept: it is shown once, when made.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    /// What it may do.
    #[serde(default = "operator")]
    pub role: KeyRole,
    /// Who made it (an account of the Core).
    #[serde(default)]
    pub user_id: String,
    /// First characters, to recognise a key in lists.
    pub prefix: String,
    pub created_at: i64,
    hash: String,
}

fn operator() -> KeyRole {
    KeyRole::Operator
}

/// An API key as listed to clients (never the secret).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicApiKey {
    pub id: String,
    pub name: String,
    pub role: KeyRole,
    pub user_id: String,
    pub prefix: String,
    pub created_at: i64,
    pub last_used: Option<i64>,
}

pub const API_KEY_PREFIX: &str = "pcg_";

fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct Auth {
    keys_path: PathBuf,
    keys: RwLock<Vec<ApiKey>>,
    /// Key id -> last use (ms), kept in memory.
    key_use: Mutex<HashMap<String, i64>>,
    /// Sessions closed (never, now: kept for the live pages that listen).
    ended: tokio::sync::broadcast::Sender<String>,
    /// What people may do changed (the Core said so): live pages reconnect
    /// and see what they are now allowed.
    changed: tokio::sync::broadcast::Sender<String>,
    /// One plugin key made at a time.
    plugin_key: Mutex<()>,
}

impl Auth {
    pub fn load(data_dir: &Path) -> Self {
        let keys_path = data_dir.join("api_keys.json");
        let keys = std::fs::read(&keys_path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<ApiKey>>(&b).ok())
            .unwrap_or_default();
        Auth {
            keys_path,
            keys: RwLock::new(keys),
            key_use: Mutex::new(HashMap::new()),
            ended: tokio::sync::broadcast::channel(16).0,
            changed: tokio::sync::broadcast::channel(64).0,
            plugin_key: Mutex::new(()),
        }
    }

    fn save_keys(&self, list: &[ApiKey]) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
        let tmp = self.keys_path.with_extension("json.tmp");
        std::fs::write(&tmp, json)
            .and_then(|()| std::fs::rename(&tmp, &self.keys_path))
            .map_err(|e| e.to_string())
    }

    pub fn api_keys(&self) -> Vec<PublicApiKey> {
        let used = self.key_use.lock().map(|m| m.clone()).unwrap_or_default();
        self.keys
            .read()
            .map(|l| l.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|k| PublicApiKey {
                last_used: used.get(&k.id).copied(),
                id: k.id,
                name: k.name,
                role: k.role,
                user_id: k.user_id,
                prefix: k.prefix,
                created_at: k.created_at,
            })
            .collect()
    }

    /// Makes a key: its secret (shown once) and what is kept of it.
    pub fn create_api_key(
        &self,
        user_id: &str,
        name: &str,
        role: KeyRole,
    ) -> Result<(String, PublicApiKey), String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 80 {
            return Err("give the key a name (80 characters at most)".into());
        }
        let secret = format!(
            "{API_KEY_PREFIX}{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let key = ApiKey {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_string(),
            role,
            user_id: user_id.to_string(),
            prefix: secret[..API_KEY_PREFIX.len() + 6].to_string(),
            created_at: crate::state::now_ms(),
            hash: sha256_hex(&secret),
        };
        let mut list = self.keys.write().map_err(|e| e.to_string())?;
        let mut next = list.clone();
        next.push(key.clone());
        self.save_keys(&next)?;
        *list = next;
        let public = PublicApiKey {
            id: key.id,
            name: key.name,
            role: key.role,
            user_id: key.user_id,
            prefix: key.prefix,
            created_at: key.created_at,
            last_used: None,
        };
        Ok((secret, public))
    }

    pub fn delete_api_key(&self, id: &str) -> Result<ApiKey, String> {
        let mut list = self.keys.write().map_err(|e| e.to_string())?;
        let at = list
            .iter()
            .position(|k| k.id == id)
            .ok_or("no such API key")?;
        let mut next = list.clone();
        let gone = next.remove(at);
        self.save_keys(&next)?;
        *list = next;
        Ok(gone)
    }

    /// The key of the HTML5 MOS plugin, for a newsroom system of another
    /// server (no session of this one there): a Viewer key the Core adds to
    /// the plugin's address (`GET /strata/mos/key`). Made once and kept, its
    /// secret beside the keys (readable by the server only); deleted from
    /// the API keys by an admin, a new one is made.
    pub fn plugin_key(&self) -> Result<String, String> {
        let _one = self.plugin_key.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.keys_path.with_file_name("mos-plugin.key");
        if let Ok(k) = std::fs::read_to_string(&path) {
            let k = k.trim().to_string();
            let hash = sha256_hex(&k);
            let known = self
                .keys
                .read()
                .map(|l| l.iter().any(|x| x.hash == hash))
                .unwrap_or(false);
            if k.starts_with(API_KEY_PREFIX) && known {
                return Ok(k);
            }
        }
        let (secret, _) = self.create_api_key("", "MOS plugin (Strata Core)", KeyRole::Viewer)?;
        let tmp = path.with_extension("key.tmp");
        std::fs::write(&tmp, &secret).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(secret)
    }

    fn key_of(&self, secret: &str) -> Option<ApiKey> {
        let hash = sha256_hex(secret);
        let key = self
            .keys
            .read()
            .ok()?
            .iter()
            .find(|k| k.hash == hash)
            .cloned()?;
        if let Ok(mut m) = self.key_use.lock() {
            m.insert(key.id.clone(), crate::state::now_ms());
        }
        Some(key)
    }

    fn user_of_key(key: &ApiKey) -> User {
        User {
            id: format!("key:{}", key.id),
            username: key.name.clone(),
            display_name: key.name.clone(),
            rights: key.role.rights(),
            projects: None,
            channels: None,
            disabled: false,
            lang: String::new(),
            theme: String::new(),
            access: true,
        }
    }

    /// The automation a key stands for, and who it acts as on air.
    pub fn actor_for_token(&self, token: &str) -> Option<(User, crate::antenna::Actor)> {
        let key = self.key_of(token.strip_prefix(API_KEY_PREFIX).map(|_| token)?)?;
        let actor = crate::antenna::Actor {
            kind: crate::antenna::ActorKind::Api,
            id: key.id.clone(),
            name: key.name.clone(),
        };
        Some((Self::user_of_key(&key), actor))
    }

    /// The automation an API key stands for.
    pub fn user_for_token(&self, token: &str) -> Option<User> {
        if !token.starts_with(API_KEY_PREFIX) {
            return None;
        }
        self.key_of(token).map(|k| Self::user_of_key(&k))
    }

    /// Projects and channels are seen by everyone Graphics lets in: nothing
    /// to grant or forget.
    pub fn grant_project(&self, _id: &str, _project: &str) -> Result<(), String> {
        Ok(())
    }
    pub fn forget_channels(&self, _gone: &[String]) -> Result<(), String> {
        Ok(())
    }

    pub fn ended(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.ended.subscribe()
    }

    /// What people may do changed: their live pages reconnect.
    pub fn users_changed(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.changed.subscribe()
    }

    /// The Core changed rights or groups: every live page reconnects.
    pub fn everyone_changed(&self) {
        let _ = self.changed.send("*".into());
    }
}

/// An API key from `?key=pcg_…` (pages embedded in other applications) or
/// `Authorization: Bearer`.
pub fn token_from(parts: &Parts) -> Option<String> {
    if let Some(q) = parts.uri.query() {
        if let Some(k) = q.split('&').find_map(|kv| kv.strip_prefix("key=")) {
            if k.starts_with(API_KEY_PREFIX) {
                return Some(k.to_string());
            }
        }
    }
    parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())
        .filter(|t| t.starts_with(API_KEY_PREFIX))
}

/// The key an automation sends, whatever it is (`?key=` or
/// `Authorization: Bearer`): one of Graphics or the one of the Core.
pub fn bearer(parts: &Parts) -> Option<String> {
    if let Some(q) = parts.uri.query() {
        if let Some(k) = q.split('&').find_map(|kv| kv.strip_prefix("key=")) {
            return Some(k.to_string());
        }
    }
    parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// An automation that drives the channels (the Core's API key, a surface
/// let in without a key): what an operator's key may do.
pub fn automation(id: &str, name: &str) -> User {
    User {
        id: format!("api:{id}"),
        username: name.to_string(),
        display_name: name.to_string(),
        rights: KeyRole::Operator.rights(),
        projects: None,
        channels: None,
        disabled: false,
        lang: String::new(),
        theme: String::new(),
        access: true,
    }
}

/// The person (as the Core says) or the automation (its API key).
fn who(parts: &Parts, s: &crate::state::Shared) -> Option<(User, crate::antenna::Actor)> {
    if let Some(u) = User::from_headers(&parts.headers).or_else(User::dev) {
        if !u.access {
            return None;
        }
        let actor = crate::antenna::Actor::user(&u);
        return Some((u, actor));
    }
    token_from(parts).and_then(|t| s.auth.actor_for_token(&t))
}

/// The signed-in user (401 otherwise).
pub struct CurrentUser(pub User);

/// The signed-in user, if any.
pub struct MaybeUser(pub Option<User>);

impl FromRequestParts<crate::state::Shared> for MaybeUser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        s: &crate::state::Shared,
    ) -> Result<Self, Self::Rejection> {
        Ok(MaybeUser(who(parts, s).map(|(u, _)| u)))
    }
}

/// The user and who they act as on air (themselves, or the API key).
pub struct Acting(pub User, pub crate::antenna::Actor);

const OPEN_FROM_CORE: &str = "open Strata Graphics from Strata Core";

impl FromRequestParts<crate::state::Shared> for Acting {
    type Rejection = (StatusCode, String);

    async fn from_request_parts(
        parts: &mut Parts,
        s: &crate::state::Shared,
    ) -> Result<Self, Self::Rejection> {
        who(parts, s)
            .map(|(u, a)| Acting(u, a))
            .ok_or((StatusCode::UNAUTHORIZED, OPEN_FROM_CORE.into()))
    }
}

impl FromRequestParts<crate::state::Shared> for CurrentUser {
    type Rejection = (StatusCode, String);

    async fn from_request_parts(
        parts: &mut Parts,
        s: &crate::state::Shared,
    ) -> Result<Self, Self::Rejection> {
        who(parts, s)
            .map(|(u, _)| CurrentUser(u))
            .ok_or((StatusCode::UNAUTHORIZED, OPEN_FROM_CORE.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_says_who_and_their_rights() {
        let mut h = HeaderMap::new();
        assert!(User::from_headers(&h).is_none());
        h.insert("x-strata-user-id", "u1".parse().unwrap());
        h.insert("x-strata-user", "ann".parse().unwrap());
        h.insert("x-strata-user-name", "Ann%20L%C3%A9vy".parse().unwrap());
        // No rights said (an older Core): they may look.
        let u = User::from_headers(&h).unwrap();
        assert!(u.access && u.has(rights::EXPORT) && !u.has(rights::OPERATE));
        h.insert(
            "x-strata-rights",
            "graphics.access, graphics.operate".parse().unwrap(),
        );
        let u = User::from_headers(&h).unwrap();
        assert_eq!((u.display_name.as_str(), u.access), ("Ann Lévy", true));
        assert!(u.has(rights::OPERATE) && !u.may(rights::DESIGN, "p"));
        // No right gives another one, not even `graphics.admin`.
        h.insert(
            "x-strata-rights",
            "graphics.access,graphics.design,graphics.admin"
                .parse()
                .unwrap(),
        );
        let u = User::from_headers(&h).unwrap();
        assert!(u.may(rights::DESIGN, "p") && u.is_admin());
        assert!(!u.has(rights::OPERATE) && !u.has(rights::PUBLISH) && !u.has(rights::KEYS));
        h.insert("x-strata-rights", "".parse().unwrap());
        let u = User::from_headers(&h).unwrap();
        assert_eq!((u.rights.len(), u.access), (0, false));
        // An admin of the servers: all of them.
        h.insert("x-strata-admin", "1".parse().unwrap());
        let u = User::from_headers(&h).unwrap();
        assert!(u.access && rights::RIGHTS.iter().all(|(_, r)| u.has(r)));
    }

    #[test]
    fn api_keys_act_with_their_level() {
        let dir = std::env::temp_dir().join(format!("cg-auth-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let auth = Auth::load(&dir);
        let (secret, key) = auth
            .create_api_key("u1", "Companion", KeyRole::Operator)
            .unwrap();
        assert!(secret.starts_with(API_KEY_PREFIX) && secret.starts_with(&key.prefix));
        let u = auth.user_for_token(&secret).unwrap();
        assert!(u.has(rights::OPERATE) && u.has(rights::ASRUN) && !u.has(rights::DESIGN));
        assert!(auth.user_for_token("pcg_wrong").is_none());
        assert!(!std::fs::read_to_string(dir.join("api_keys.json"))
            .unwrap()
            .contains(&secret));
        assert_eq!(Auth::load(&dir).api_keys().len(), 1);
        auth.delete_api_key(&key.id).unwrap();
        assert!(auth.user_for_token(&secret).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_plugin_key_is_made_once() {
        let dir = std::env::temp_dir().join(format!("cg-auth-plugin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let auth = Auth::load(&dir);
        let k = auth.plugin_key().unwrap();
        assert!(!auth.user_for_token(&k).unwrap().has(rights::OPERATE));
        assert_eq!(Auth::load(&dir).plugin_key().unwrap(), k, "kept");
        assert_eq!(auth.api_keys().len(), 1);
        // Deleted by an admin: another one.
        let id = auth.api_keys()[0].id.clone();
        auth.delete_api_key(&id).unwrap();
        let again = auth.plugin_key().unwrap();
        assert!(again != k && auth.user_for_token(&again).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
