//! Panel administrator authentication: one account (`admin`), Argon2 password hashes,
//! in-memory sessions and the forced first-login password change.

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const PANEL_DIR: &str = ".horizon-panel";
const AUTH_FILE: &str = "auth.json";
pub const USERNAME: &str = "admin";
pub const DEFAULT_PASSWORD: &str = "admin";
const SESSION_IDLE: Duration = Duration::from_secs(12 * 60 * 60);
const SESSION_LIFE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const FAILURES_PER_MINUTE: usize = 10;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AuthFile {
    username: String,
    password_hash: String,
    must_change_password: bool,
}

struct Session {
    username: String,
    signed_in: Instant,
    used: Instant,
}

pub struct Auth {
    path: PathBuf,
    file: Mutex<AuthFile>,
    sessions: Mutex<HashMap<String, Session>>,
    failures: Mutex<Vec<Instant>>,
}

impl Auth {
    pub fn load_or_create(dir: &Path) -> Result<Self, String> {
        let panel_dir = dir.join(PANEL_DIR);
        fs::create_dir_all(&panel_dir).map_err(|e| format!("{}: {e}", panel_dir.display()))?;
        let path = panel_dir.join(AUTH_FILE);
        let file = if path.is_file() {
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            serde_json::from_slice::<AuthFile>(&bytes)
                .map_err(|e| format!("{} is not valid auth JSON: {e}", path.display()))?
        } else {
            let file = AuthFile {
                username: USERNAME.to_string(),
                password_hash: hash_password(DEFAULT_PASSWORD)?,
                must_change_password: true,
            };
            write_private(&path, serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?.as_slice())?;
            file
        };
        Ok(Self {
            path,
            file: Mutex::new(file),
            sessions: Mutex::new(HashMap::new()),
            failures: Mutex::new(Vec::new()),
        })
    }

    /// Restore the documented first-run account: `admin` / `admin`, forced change.
    pub fn reset_password(&self) -> Result<(), String> {
        let mut file = self.file.lock().unwrap_or_else(|p| p.into_inner());
        file.password_hash = hash_password(DEFAULT_PASSWORD)?;
        file.must_change_password = true;
        save_file(&self.path, &file)?;
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).clear();
        Ok(())
    }

    pub fn username(&self) -> String {
        self.file.lock().unwrap_or_else(|p| p.into_inner()).username.clone()
    }

    pub fn must_change(&self) -> bool {
        self.file.lock().unwrap_or_else(|p| p.into_inner()).must_change_password
    }

    /// Verify a login and open a session. Errors are shown to the login form.
    pub fn login(&self, username: &str, password: &str) -> Result<String, String> {
        let mut failures = self.failures.lock().unwrap_or_else(|p| p.into_inner());
        failures.retain(|at| at.elapsed() < Duration::from_secs(60));
        if failures.len() >= FAILURES_PER_MINUTE {
            return Err("登录失败次数过多，请等待一分钟后再试。".into());
        }
        let file = self.file.lock().unwrap_or_else(|p| p.into_inner());
        if username != file.username || !verify_password(password, &file.password_hash) {
            failures.push(Instant::now());
            return Err("用户名或密码错误。".into());
        }
        drop(file);
        failures.clear();
        drop(failures);
        Ok(self.open_session(&self.username()))
    }

    pub fn session(&self, token: &str) -> Option<String> {
        if token.is_empty() {
            return None;
        }
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        sessions.retain(|_, s| {
            now.saturating_duration_since(s.used) < SESSION_IDLE
                && now.saturating_duration_since(s.signed_in) < SESSION_LIFE
        });
        let session = sessions.get_mut(token)?;
        session.used = now;
        Some(session.username.clone())
    }

    pub fn sign_out(&self, token: &str) {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).remove(token);
    }

    pub fn change_password(&self, current: &str, new: &str) -> Result<(), String> {
        let mut file = self.file.lock().unwrap_or_else(|p| p.into_inner());
        if !verify_password(current, &file.password_hash) {
            return Err("当前密码不正确。".into());
        }
        if new.len() < 8 || new.len() > 128 {
            return Err("新密码长度需要 8～128 个字符。".into());
        }
        if new.chars().any(char::is_control) {
            return Err("新密码不能包含控制字符。".into());
        }
        if new == current {
            return Err("新密码不能与当前密码相同。".into());
        }
        file.password_hash = hash_password(new)?;
        file.must_change_password = false;
        save_file(&self.path, &file)
    }

    fn open_session(&self, username: &str) -> String {
        let token = random_hex(32);
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, s| {
            now.saturating_duration_since(s.used) < SESSION_IDLE
                && now.saturating_duration_since(s.signed_in) < SESSION_LIFE
        });
        sessions.insert(
            token.clone(),
            Session {
                username: username.to_string(),
                signed_in: now,
                used: now,
            },
        );
        token
    }
}

fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| format!("生成随机盐失败: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| format!("密码哈希失败: {e}"))
}

fn verify_password(password: &str, encoded: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(encoded) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn random_hex(bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("OS random generator");
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

fn save_file(path: &Path, file: &AuthFile) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    write_private(path, &bytes)
}

/// Write a private file through a same-directory temporary file, mode 0600 on Unix.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| format!("{} has no parent", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let temp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut handle = options.open(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    handle
        .write_all(bytes)
        .and_then(|()| handle.sync_all())
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    drop(handle);
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("{}: {e}", path.display())
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_forces_a_password_change() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-auth-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let auth = Auth::load_or_create(&dir).unwrap();
        assert!(auth.must_change());
        let token = auth.login("admin", "admin").unwrap();
        assert!(auth.session(&token).is_some());
        auth.change_password("admin", "a-new-password").unwrap();
        assert!(!auth.must_change());
        assert!(auth.login("admin", "admin").is_err());
        assert!(auth.login("admin", "a-new-password").is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
