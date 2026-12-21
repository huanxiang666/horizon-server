//! Safe file browsing/editing inside the server folder.
//!
//! Every relative path is normalized before use, symlinks are refused, and the
//! panel's own private folders (`.horizon` and `.horizon-panel`) are not exposed.

use serde::Serialize;
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

const MAX_EDIT_BYTES: usize = 2_000_000;
const PROTECTED: [&str; 2] = [".horizon", ".horizon-panel"];

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

fn protected(name: &str) -> bool {
    PROTECTED.contains(&name)
}

fn canonical_root(root: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))
}

/// Normalize a user-supplied relative path and reject traversal/protected names.
fn normalize(rel: &str) -> Result<PathBuf, String> {
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\0') {
        return Err("路径必须是服务器目录内的相对路径。".into());
    }
    let mut out = PathBuf::new();
    for part in Path::new(rel).components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if protected(&name) {
                    return Err("该目录受保护，不在面板中显示。".into());
                }
                out.push(name.as_ref());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("路径不能离开服务器目录。".into());
            }
        }
    }
    Ok(out)
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn resolve_existing(root: &Path, rel: &str) -> Result<(PathBuf, PathBuf, String), String> {
    let root = canonical_root(root)?;
    let rel = normalize(rel)?;
    let target = root.join(&rel);
    let target = fs::canonicalize(&target).map_err(|e| format!("找不到 {}: {e}", rel.display()))?;
    if !target.starts_with(&root) {
        return Err("路径不能离开服务器目录。".into());
    }
    let shown = relative(&target, &root);
    Ok((root, target, shown))
}

pub fn list(root_path: &Path, rel: &str) -> Result<(String, Vec<Entry>), String> {
    let (_root, target, shown) = resolve_existing(root_path, rel)?;
    if !target.is_dir() {
        return Err("目标不是目录。".into());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(&target).map_err(|e| format!("{}: {e}", target.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if protected(&name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        let metadata = entry.metadata().map_err(|e| e.to_string())?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs());
        entries.push(Entry {
            name: name.clone(),
            path: if shown.is_empty() {
                name
            } else {
                format!("{shown}/{name}")
            },
            is_dir: metadata.is_dir(),
            size: if metadata.is_dir() { 0 } else { metadata.len() },
            modified,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok((shown, entries))
}

pub fn read(root_path: &Path, rel: &str) -> Result<(String, String), String> {
    let (_, target, shown) = resolve_existing(root_path, rel)?;
    let metadata = fs::metadata(&target).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("目标不是文件。".into());
    }
    if metadata.len() > MAX_EDIT_BYTES as u64 {
        return Err(format!(
            "文件超过 {} MB，无法在线编辑。",
            MAX_EDIT_BYTES / 1_000_000
        ));
    }
    let bytes = fs::read(&target).map_err(|e| e.to_string())?;
    if bytes.contains(&0) {
        return Err("二进制文件不支持在线编辑。".into());
    }
    let content = String::from_utf8(bytes).map_err(|_| "文件不是 UTF-8 文本，无法在线编辑。".to_string())?;
    Ok((shown, content))
}

pub fn write(root_path: &Path, rel: &str, content: &str) -> Result<String, String> {
    if content.len() > MAX_EDIT_BYTES {
        return Err(format!(
            "内容超过 {} MB，无法通过面板保存。",
            MAX_EDIT_BYTES / 1_000_000
        ));
    }
    let root = canonical_root(root_path)?;
    let rel_path = normalize(rel)?;
    if rel_path.as_os_str().is_empty() {
        return Err("请指定文件名。".into());
    }
    let target = root.join(&rel_path);
    let parent = target.parent().ok_or_else(|| "目标没有父目录。".to_string())?;
    let parent = fs::canonicalize(parent).map_err(|e| format!("父目录不存在: {e}"))?;
    if !parent.starts_with(&root) {
        return Err("路径不能离开服务器目录。".into());
    }
    let target = parent.join(target.file_name().ok_or_else(|| "缺少文件名。".to_string())?);
    if let Ok(metadata) = fs::symlink_metadata(&target) {
        if metadata.file_type().is_symlink() {
            return Err("不能写入符号链接。".into());
        }
        if metadata.is_dir() {
            return Err("目标是目录，不能当文件写入。".into());
        }
    }
    let shown = relative(&target, &root);
    let temp = parent.join(format!(
        ".{}.panel-tmp-{}",
        target.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    let mut handle = options
        .open(&temp)
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    handle
        .write_all(content.as_bytes())
        .and_then(|()| handle.sync_all())
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    drop(handle);
    if let Ok(metadata) = fs::metadata(&target) {
        let _ = fs::set_permissions(&temp, metadata.permissions());
    }
    fs::rename(&temp, &target).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("{}: {e}", target.display())
    })?;
    Ok(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_and_private_folders_are_refused() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".horizon")).unwrap();
        fs::write(dir.join("server.toml"), "port = 25565\n").unwrap();
        assert!(list(&dir, "").is_ok());
        assert!(list(&dir, ".horizon").is_err());
        assert!(list(&dir, "../").is_err());
        assert!(read(&dir, "server.toml").is_ok());
        assert!(write(&dir, "new.toml", "x = 1\n").is_ok());
        assert_eq!(fs::read_to_string(dir.join("new.toml")).unwrap(), "x = 1\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
