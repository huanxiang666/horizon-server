//! Persistent panel listener settings.
//!
//! The bind address lives in `.horizon-panel/bind` so the web UI can change
//! the listening port without editing the launch script. The CLI `--bind`
//! flag still wins for one run; a panel restart picks up the saved value.

use crate::auth;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

const PANEL_DIR: &str = ".horizon-panel";
const BIND_FILE: &str = "bind";

fn bind_path(dir: &Path) -> PathBuf {
    dir.join(PANEL_DIR).join(BIND_FILE)
}

pub fn load_bind(dir: &Path) -> Result<Option<SocketAddr>, String> {
    let path = bind_path(dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<SocketAddr>()
        .map(Some)
        .map_err(|_| format!("{} 格式错误，应为 0.0.0.0:8005 或 [::]:8005", path.display()))
}

pub fn save_bind(dir: &Path, bind: SocketAddr) -> Result<(), String> {
    let path = bind_path(dir);
    auth::write_private(&path, format!("{bind}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_bind_round_trips_and_invalid_files_fail() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-bind-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(load_bind(&dir).unwrap().is_none());
        let bind: SocketAddr = "0.0.0.0:8005".parse().unwrap();
        save_bind(&dir, bind).unwrap();
        assert_eq!(load_bind(&dir).unwrap(), Some(bind));
        fs::write(bind_path(&dir), "not-an-address\n").unwrap();
        assert!(load_bind(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
