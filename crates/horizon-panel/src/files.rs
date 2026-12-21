//! Safe file browsing/editing inside the server folder.
//!
//! Every relative path is normalized before use, symlinks are refused, and the
//! panel's own private folders (`.horizon`, `.horizon-panel`, `.horizon-cache`)
//! are not exposed.

use serde::Serialize;
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MAX_EDIT_BYTES: usize = 2_000_000;
const PROTECTED: [&str; 3] = [".horizon", ".horizon-panel", ".horizon-cache"];
const MAX_ARCHIVE_FILES: usize = 200_000;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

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

fn single_name(name: &str) -> Result<String, String> {
    let normalized = normalize(name)?;
    let mut parts = normalized.components();
    let Some(Component::Normal(part)) = parts.next() else {
        return Err("请提供单个文件名。".into());
    };
    if parts.next().is_some() {
        return Err("文件名不能包含目录。".into());
    }
    Ok(part.to_string_lossy().into_owned())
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
            "文件超过 {} MB，无法在线编辑；请下载后编辑再上传。",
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

fn write_atomic(target: &Path, bytes: &[u8], preserve_permissions: bool) -> Result<(), String> {
    let parent = target.parent().ok_or_else(|| "目标没有父目录。".to_string())?;
    let temp = parent.join(format!(
        ".{}.panel-tmp-{}-{}",
        target.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<(), String> {
        let mut handle = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temp)
            .map_err(|e| format!("{}: {e}", temp.display()))?;
        handle
            .write_all(bytes)
            .and_then(|()| handle.sync_all())
            .map_err(|e| format!("{}: {e}", temp.display()))?;
        drop(handle);
        if preserve_permissions {
            if let Ok(metadata) = fs::metadata(target) {
                fs::set_permissions(&temp, metadata.permissions())
                    .map_err(|e| format!("{}: {e}", temp.display()))?;
            }
        }
        fs::rename(&temp, target).map_err(|e| format!("{}: {e}", target.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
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
    write_atomic(&target, content.as_bytes(), true)?;
    Ok(shown)
}

pub fn create_dir(root_path: &Path, rel: &str) -> Result<String, String> {
    let root = canonical_root(root_path)?;
    let rel_path = normalize(rel)?;
    let (parent_rel, name) = match rel_path.parent() {
        Some(parent) => (parent.to_path_buf(), rel_path.file_name().ok_or_else(|| "缺少目录名。".to_string())?),
        None => (PathBuf::new(), rel_path.file_name().ok_or_else(|| "缺少目录名。".to_string())?),
    };
    let parent = fs::canonicalize(root.join(parent_rel)).map_err(|e| format!("父目录不存在: {e}"))?;
    if !parent.starts_with(&root) {
        return Err("路径不能离开服务器目录。".into());
    }
    let target = parent.join(name);
    if target.exists() {
        return Err("同名文件或目录已存在。".into());
    }
    fs::create_dir(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(relative(&target, &root))
}

pub fn upload(root_path: &Path, dir_rel: &str, name: &str, bytes: &[u8], overwrite: bool) -> Result<String, String> {
    let name = single_name(name)?;
    let (_root, dir, shown_dir) = resolve_existing(root_path, dir_rel)?;
    if !dir.is_dir() {
        return Err("上传目标不是目录。".into());
    }
    let target = dir.join(&name);
    if let Ok(metadata) = fs::symlink_metadata(&target) {
        if metadata.file_type().is_symlink() {
            return Err("不能覆盖符号链接。".into());
        }
        if metadata.is_dir() {
            return Err("目标是目录，不能用同名文件覆盖。".into());
        }
        if !overwrite {
            return Err("同名文件已存在；确认覆盖后再上传。".into());
        }
    }
    write_atomic(&target, bytes, true)?;
    Ok(if shown_dir.is_empty() { name } else { format!("{shown_dir}/{name}") })
}

pub fn rename(root_path: &Path, rel: &str, new_name: &str) -> Result<String, String> {
    let (root, target, shown) = resolve_existing(root_path, rel)?;
    if shown.is_empty() {
        return Err("不能重命名服务器根目录。".into());
    }
    let new_name = single_name(new_name)?;
    let parent = target.parent().ok_or_else(|| "目标没有父目录。".to_string())?;
    let dest = parent.join(&new_name);
    if dest == target {
        return Ok(shown);
    }
    if dest.exists() {
        return Err("目标名称已存在。".into());
    }
    fs::rename(&target, &dest).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(relative(&dest, &root))
}

pub fn delete(root_path: &Path, rel: &str) -> Result<String, String> {
    let (_root, target, shown) = resolve_existing(root_path, rel)?;
    if shown.is_empty() {
        return Err("不能删除服务器根目录。".into());
    }
    let metadata = fs::symlink_metadata(&target).map_err(|e| e.to_string())?;
    if metadata.file_type().is_symlink() {
        return Err("不能删除符号链接。".into());
    }
    if metadata.is_dir() {
        fs::remove_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    } else {
        fs::remove_file(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    Ok(shown)
}

pub fn download_path(root_path: &Path, rel: &str) -> Result<(PathBuf, String), String> {
    let (_, target, shown) = resolve_existing(root_path, rel)?;
    let metadata = fs::metadata(&target).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("目标不是文件。".into());
    }
    if shown.is_empty() {
        return Err("请选择文件。".into());
    }
    Ok((target, shown))
}

fn read_entries(path: &Path) -> Result<Vec<fs::DirEntry>, String> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))? {
        entries.push(entry.map_err(|e| format!("{}: {e}", path.display()))?);
    }
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries)
}

fn add_archive_path<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    path: &Path,
    prefix: &str,
    count: &mut usize,
    options: SimpleFileOptions,
) -> Result<(), String> {
    if *count >= MAX_ARCHIVE_FILES {
        return Err(format!("目录内文件超过 {MAX_ARCHIVE_FILES} 个，无法打包。"));
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    if protected(name) {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    let inner = if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    };
    if metadata.is_dir() {
        for entry in read_entries(path)? {
            add_archive_path(zip, &entry.path(), &inner, count, options)?;
        }
    } else if metadata.is_file() {
        *count += 1;
        zip.start_file(inner.as_str(), options.large_file(metadata.len() > u32::MAX as u64))
            .map_err(|e| format!("{}: {e}", inner))?;
        let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::io::copy(&mut file, zip).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Build a zip archive of one file or directory into the panel's private temp folder.
/// Returns the temporary path and the suggested download name.
pub fn archive(root_path: &Path, rel: &str) -> Result<(PathBuf, String), String> {
    let (root, target, shown) = resolve_existing(root_path, rel)?;
    let temp_dir = root.join(".horizon-panel").join("tmp");
    fs::create_dir_all(&temp_dir).map_err(|e| format!("{}: {e}", temp_dir.display()))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let temp = temp_dir.join(format!("panel-archive-{}-{}.zip", std::process::id(), now.as_nanos()));
    let file = fs::File::create(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let mut count = 0;
    if target.is_dir() {
        let base = if shown.is_empty() {
            String::new()
        } else {
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("folder")
                .to_string()
        };
        for entry in read_entries(&target)? {
            add_archive_path(&mut zip, &entry.path(), &base, &mut count, options)?;
        }
    } else if target.is_file() {
        add_archive_path(&mut zip, &target, "", &mut count, options)?;
    } else {
        return Err("目标不是普通文件或目录。".into());
    }
    zip.finish().map_err(|e| format!("压缩失败: {e}"))?;
    let base = if shown.is_empty() {
        "server".to_string()
    } else {
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string()
    };
    let safe_base: String = base
        .chars()
        .map(|c| if c.is_control() || c == '/' || c == '\\' || c == ':' { '_' } else { c })
        .collect();
    let name = format!("{safe_base}-{}.zip", now.as_secs());
    Ok((temp, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-panel-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn traversal_and_private_folders_are_refused() {
        let dir = temp_dir("traversal");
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

    #[test]
    fn upload_rename_mkdir_and_delete_stay_inside_the_root() {
        let dir = temp_dir("ops");
        fs::create_dir_all(dir.join("sub")).unwrap();
        assert_eq!(upload(&dir, "sub", "a.txt", b"hello", false).unwrap(), "sub/a.txt");
        assert!(upload(&dir, "sub", "a.txt", b"again", false).is_err());
        assert_eq!(upload(&dir, "sub", "a.txt", b"again", true).unwrap(), "sub/a.txt");
        assert_eq!(fs::read_to_string(dir.join("sub/a.txt")).unwrap(), "again");
        assert_eq!(rename(&dir, "sub/a.txt", "b.txt").unwrap(), "sub/b.txt");
        assert!(create_dir(&dir, "sub/child").is_ok());
        assert!(create_dir(&dir, "sub/../bad").is_err());
        assert!(delete(&dir, "sub/b.txt").is_ok());
        assert!(delete(&dir, "sub").is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_contains_files_and_skips_protected() {
        let dir = temp_dir("archive");
        fs::create_dir_all(dir.join("world/region")).unwrap();
        fs::write(dir.join("world/level.dat"), b"level").unwrap();
        fs::write(dir.join("world/region/a.mca"), b"chunk").unwrap();
        fs::create_dir_all(dir.join("world/.horizon")).unwrap();
        fs::write(dir.join("world/.horizon/secret"), b"x").unwrap();
        let (archive, name) = archive(&dir, "world").unwrap();
        assert!(name.ends_with(".zip"));
        let file = fs::File::open(&archive).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let names: Vec<_> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        assert!(names.iter().any(|n| n == "world/level.dat"));
        assert!(names.iter().any(|n| n == "world/region/a.mca"));
        assert!(!names.iter().any(|n| n.contains(".horizon")));
        let _ = fs::remove_dir_all(&dir);
    }
}
