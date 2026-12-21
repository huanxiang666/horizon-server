//! The panel's view of the server process and settings, through the existing
//! `horizon-server` CLI. The server keeps its own supervisor, lock and restart
//! policy; the panel only starts/stops it and reads/writes server.toml through it.

use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
};

pub fn binary() -> PathBuf {
    let name = if cfg!(windows) {
        "horizon-server.exe"
    } else {
        "horizon-server"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(name);
        if beside.is_file() {
            return beside;
        }
    }
    PathBuf::from(name)
}

fn run(dir: &Path, args: &[&str]) -> Result<(bool, String), String> {
    let output = Command::new(binary())
        .arg("--dir")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("无法运行 horizon-server: {e}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&stderr);
    }
    Ok((output.status.success(), text))
}

pub fn status(dir: &Path) -> Value {
    match run(dir, &["status", "--json"]) {
        Ok((true, text)) => serde_json::from_str(&text).unwrap_or_else(|_| {
            json!({ "phase": "unknown", "error": "无法解析服务器状态" })
        }),
        Ok((false, text)) => json!({ "phase": "stopped", "error": text.trim() }),
        Err(error) => json!({ "phase": "stopped", "error": error }),
    }
}

pub fn config(dir: &Path) -> Result<Value, String> {
    let (ok, text) = run(dir, &["config", "--json"])?;
    if !ok {
        return Err(text.trim().to_string());
    }
    serde_json::from_str(&text).map_err(|e| format!("无法解析 server.toml: {e}"))
}

pub fn set_config(dir: &Path, changes: &[(String, String)]) -> Result<String, String> {
    if changes.is_empty() {
        return Err("没有要保存的设置。".into());
    }
    let mut args: Vec<String> = vec!["config".into(), "set".into()];
    for (key, value) in changes {
        if key.is_empty()
            || key.chars().any(|c| c.is_whitespace() || c.is_control() || c == '=')
            || value.chars().any(|c| c.is_control())
        {
            return Err(format!("设置 {key:?} 的格式不正确。"));
        }
        if matches!(
            key.split_once('.').map(|(s, _)| s).unwrap_or(key),
            "panel" | "api" | "discord"
        ) {
            return Err(format!("{key} 不能在面板设置页修改；请直接编辑 server.toml。"));
        }
        args.push(format!("{key}={value}"));
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (ok, text) = run(dir, &refs)?;
    if !ok {
        return Err(text.trim().to_string());
    }
    Ok(text)
}

/// Run one command on the game console through `horizon-server cmd`.
pub fn command(dir: &Path, line: &str) -> (bool, String) {
    match run(dir, &["cmd", line]) {
        Ok(result) => result,
        Err(error) => (false, error),
    }
}

pub fn logs(dir: &Path, lines: usize) -> String {
    let lines = lines.clamp(1, 2000);
    for name in ["latest.log", "supervisor.log"] {
        let path = dir.join("logs").join(name);
        if let Ok(text) = tail(&path, lines) {
            if !text.is_empty() {
                return text;
            }
        }
    }
    let n = lines.to_string();
    match run(dir, &["logs", "-n", &n]) {
        Ok((_, text)) if !text.trim().is_empty() => text,
        _ => "暂无日志。".into(),
    }
}

fn tail(path: &Path, lines: usize) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    let start = length.saturating_sub(512 * 1024);
    file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let mut selected: Vec<&str> = text.lines().rev().take(lines).collect();
    selected.reverse();
    Ok(selected.join("\n"))
}

pub fn action(dir: &Path, action: &str) -> (bool, String) {
    match action {
        "start" | "stop" | "restart" => {}
        _ => return (false, "未知的服务器操作".into()),
    }
    match run(dir, &[action]) {
        Ok(result) => result,
        Err(error) => (false, error),
    }
}
