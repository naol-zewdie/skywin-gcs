//! Accounts, roles and sessions (SE-01).
//!
//! Users live in a YAML file with Argon2id password hashes. A session is bound to the station
//! it logged in from; the core checks roles on every request, never the client.

use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use serde::{Deserialize, Serialize};
use skywin_proto::api::{Role, SessionInfo};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("cannot read users file {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("users file {0} is invalid: {1}")]
    Parse(PathBuf, serde_yaml::Error),
    #[error("cannot write users file: {0}")]
    Write(std::io::Error),
    #[error("user {0} already exists")]
    Exists(String),
    #[error("invalid user: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub username: String,
    pub display_name: String,
    pub roles: Vec<Role>,
    pub password_hash: String,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsersFile {
    users: Vec<User>,
}

#[derive(Debug, Default)]
pub struct UserStore {
    path: Option<PathBuf>,
    users: Vec<User>,
}

pub fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 hashing with default params cannot fail")
        .to_string()
}

fn check_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
        .unwrap_or(false)
}

/// Used when the user does not exist, so a wrong username costs the same time as a wrong password.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2t5d2luZHVtbXlzYWx0$2Qyu9cDvJ5k4aZk6Hq1nQm8x0b9A3l2K0uYd1o7Qb0E";

impl UserStore {
    /// Load the users file; a missing file is an empty store.
    pub fn load(path: &Path) -> Result<Self, AuthError> {
        let users = match std::fs::read_to_string(path) {
            Ok(s) => serde_yaml::from_str::<UsersFile>(&s)
                .map_err(|e| AuthError::Parse(path.into(), e))?
                .users,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(AuthError::Read(path.into(), e)),
        };
        Ok(Self { path: Some(path.into()), users })
    }

    pub fn in_memory(users: Vec<User>) -> Self {
        Self { path: None, users }
    }

    pub fn users(&self) -> &[User] {
        &self.users
    }

    pub fn add(&mut self, username: &str, display_name: &str, roles: Vec<Role>, password: &str) -> Result<(), AuthError> {
        if username.is_empty() || !username.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') {
            return Err(AuthError::Invalid("username must be letters, digits, '-', '_' or '.'".into()));
        }
        if roles.is_empty() {
            return Err(AuthError::Invalid("a user needs at least one role".into()));
        }
        if password.len() < 8 {
            return Err(AuthError::Invalid("password must be at least 8 characters".into()));
        }
        if roles.contains(&Role::Admin) && roles.iter().any(|r| matches!(r, Role::Pilot | Role::Commander)) {
            // Section 2: admins do not fly; an admin who also flies uses a separate account.
            return Err(AuthError::Invalid("admin accounts cannot also hold pilot or commander".into()));
        }
        if self.users.iter().any(|u| u.username == username) {
            return Err(AuthError::Exists(username.into()));
        }
        self.users.push(User {
            username: username.into(),
            display_name: display_name.into(),
            roles,
            password_hash: hash_password(password),
            disabled: false,
        });
        self.save()
    }

    fn save(&self) -> Result<(), AuthError> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(AuthError::Write)?;
        }
        let body = serde_yaml::to_string(&UsersFile { users: self.users.clone() }).expect("serialisable");
        let tmp = path.with_extension("yaml.tmp");
        std::fs::write(&tmp, format!("# Skywin GCS users. Edit with `skywin-core users`.\n{body}"))
            .map_err(AuthError::Write)?;
        std::fs::rename(&tmp, path).map_err(AuthError::Write)
    }

    /// Check credentials. Disabled users cannot log in.
    pub fn verify(&self, username: &str, password: &str) -> Option<&User> {
        match self.users.iter().find(|u| u.username == username) {
            Some(u) => (check_password(password, &u.password_hash) && !u.disabled).then_some(u),
            None => {
                let _ = check_password(password, DUMMY_HASH);
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub token: String,
    pub username: String,
    pub display_name: String,
    pub roles: Vec<Role>,
    pub station: String,
    pub created_utc_ms: u64,
}

impl Session {
    pub fn info(&self) -> SessionInfo {
        SessionInfo {
            token: self.token.clone(),
            username: self.username.clone(),
            display_name: self.display_name.clone(),
            roles: self.roles.clone(),
            station: self.station.clone(),
        }
    }

    pub fn has(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }

    pub fn roles_label(&self) -> String {
        self.roles.iter().map(|r| format!("{r:?}").to_lowercase()).collect::<Vec<_>>().join("+")
    }
}

fn random_token() -> String {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("OS random source");
    hex::encode(b)
}

#[derive(Debug, Default)]
pub struct Sessions {
    by_token: HashMap<String, Session>,
}

impl Sessions {
    pub fn create(&mut self, user: &User, station: &str) -> Session {
        let s = Session {
            token: random_token(),
            username: user.username.clone(),
            display_name: user.display_name.clone(),
            roles: user.roles.clone(),
            station: station.to_string(),
            created_utc_ms: skywin_proto::time::utc_ms(),
        };
        self.by_token.insert(s.token.clone(), s.clone());
        s
    }

    pub fn get(&self, token: &str) -> Option<&Session> {
        self.by_token.get(token)
    }

    pub fn remove(&mut self, token: &str) -> Option<Session> {
        self.by_token.remove(token)
    }
}

/// Valid station names: short, printable, no spaces.
pub fn valid_station(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_verify_and_reload() {
        let dir = std::env::temp_dir().join(format!("skywin-auth-{}", random_token()));
        let path = dir.join("users.yaml");
        let mut s = UserStore::load(&path).unwrap();
        s.add("pilot1", "Pilot One", vec![Role::Pilot], "correct horse").unwrap();
        assert!(s.verify("pilot1", "correct horse").is_some());
        assert!(s.verify("pilot1", "wrong").is_none());
        assert!(s.verify("nobody", "correct horse").is_none());
        let again = UserStore::load(&path).unwrap();
        assert_eq!(again.users()[0].roles, vec![Role::Pilot]);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("correct horse"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rules_for_new_users() {
        let mut s = UserStore::in_memory(vec![]);
        assert!(s.add("a", "A", vec![], "longenough").is_err(), "no roles");
        assert!(s.add("a", "A", vec![Role::Pilot], "short").is_err());
        assert!(s.add("a b", "A", vec![Role::Pilot], "longenough").is_err());
        assert!(s.add("adm", "A", vec![Role::Admin, Role::Pilot], "longenough").is_err());
        s.add("a", "A", vec![Role::Pilot, Role::Payload], "longenough").unwrap();
        assert!(matches!(s.add("a", "A", vec![Role::Pilot], "longenough"), Err(AuthError::Exists(_))));
    }

    #[test]
    fn disabled_users_cannot_log_in() {
        let mut s = UserStore::in_memory(vec![]);
        s.add("p", "P", vec![Role::Pilot], "longenough").unwrap();
        s.users[0].disabled = true;
        assert!(s.verify("p", "longenough").is_none());
    }

    #[test]
    fn sessions_are_unique_and_station_bound() {
        let u = User {
            username: "p".into(),
            display_name: "P".into(),
            roles: vec![Role::Pilot],
            password_hash: String::new(),
            disabled: false,
        };
        let mut s = Sessions::default();
        let a = s.create(&u, "pilot-1");
        let b = s.create(&u, "pilot-2");
        assert_ne!(a.token, b.token);
        assert_eq!(s.get(&a.token).unwrap().station, "pilot-1");
        assert!(s.remove(&a.token).is_some() && s.get(&a.token).is_none());
        assert!(valid_station("pilot-1") && !valid_station("") && !valid_station("a b"));
    }
}
