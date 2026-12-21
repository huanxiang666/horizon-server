//! Java-based cross-version gateways that run beside the Horizon server.
//!
//! The panel manages the two gateway processes shipped in `gateways/`:
//! ViaProxy (Java Edition protocol translation) and Geyser (Bedrock entry).
//! They keep their own PID files and logs, so a panel restart can still report
//! and stop processes that were started earlier.

use serde::Serialize;
use std::{
    collections::HashMap,
    env, fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

struct Spec {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    dir: &'static str,
    jar_prefix: &'static str,
    pid_file: &'static str,
    log_file: &'static str,
    config_file: &'static str,
    args: &'static [&'static str],
    xms: &'static str,
    xmx: &'static str,
    frontend_key: &'static str,
    backend_key: Option<&'static str>,
}

const SPECS: &[Spec] = &[
    Spec {
        id: "viaproxy",
        name: "ViaProxy",
        description: "Java 版跨版本代理；让 1.7.2～26.4 的客户端连接到 Horizon 后端。",
        dir: "viaproxy",
        jar_prefix: "ViaProxy-",
        pid_file: "viaproxy.pid",
        log_file: "run.log",
        config_file: "viaproxy.yml",
        args: &["cli"],
        xms: "64M",
        xmx: "512M",
        frontend_key: "bind-address",
        backend_key: Some("address"),
    },
    Spec {
        id: "geyser",
        name: "Geyser",
        description: "基岩版入口；把 Bedrock 客户端转发到 Horizon 后端（UDP 19132）。",
        dir: "geyser",
        jar_prefix: "Geyser-Standalone",
        pid_file: "geyser.pid",
        log_file: "run.log",
        config_file: "config.yml",
        args: &[],
        xms: "64M",
        xmx: "384M",
        frontend_key: "port",
        backend_key: None,
    },
];

#[derive(Clone, Serialize)]
pub struct GatewayStatus {
    pub id: String,
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub running: bool,
    pub pid: Option<u32>,
    pub jar: Option<String>,
    pub config: String,
    pub log: String,
    pub java: Option<String>,
    pub java_version: Option<String>,
    pub bind: Option<String>,
    pub backend: Option<String>,
    pub error: Option<String>,
}

struct Managed {
    child: Child,
    pid: u32,
}

pub struct Manager {
    children: Mutex<HashMap<String, Managed>>,
    java_versions: Mutex<HashMap<String, (Instant, String)>>,
}

impl Manager {
    pub fn new() -> Self {
        Self {
            children: Mutex::new(HashMap::new()),
            java_versions: Mutex::new(HashMap::new()),
        }
    }

    pub fn statuses(&self, dir: &Path) -> Vec<GatewayStatus> {
        self.reap(dir);
        SPECS
            .iter()
            .map(|spec| self.status(dir, spec))
            .filter(|status| status.installed || status.running)
            .collect()
    }

    pub fn logs(&self, dir: &Path, id: &str, lines: usize) -> Result<String, String> {
        let spec = spec(id)?;
        let path = component_dir(dir, spec).join(spec.log_file);
        tail(&path, lines.clamp(1, 500))
    }

    pub fn control(&self, dir: &Path, id: &str, action: &str) -> Result<GatewayStatus, String> {
        let spec = spec(id)?;
        self.reap(dir);
        match action {
            "start" => self.start(dir, spec)?,
            "stop" => self.stop(dir, spec)?,
            "restart" => {
                if self.current_pid(dir, spec).is_some() {
                    self.stop(dir, spec)?;
                }
                self.start(dir, spec)?;
            }
            _ => return Err("未知的跨版本组件操作。".into()),
        }
        self.reap(dir);
        Ok(self.status(dir, spec))
    }

    fn status(&self, dir: &Path, spec: &Spec) -> GatewayStatus {
        let cwd = component_dir(dir, spec);
        let jar = find_jar(&cwd, spec);
        let java = find_java(dir, spec);
        let java_display = java.as_ref().map(|path| display_path(dir, path));
        let java_version = java.as_ref().and_then(|path| self.java_version(path));
        let pid = self.current_pid(dir, spec);
        let config = cwd.join(spec.config_file);
        let config_text = fs::read_to_string(&config).unwrap_or_default();
        let bind = config_value(&config_text, spec.frontend_key);
        let backend = spec.backend_key.and_then(|key| config_value(&config_text, key));
        let error = if jar.is_none() {
            Some(format!("未找到 {} 组件 JAR。", spec.name))
        } else if java.is_none() {
            Some("未找到 Java 运行时；请安装 Java 21，或把 JRE 放到 gateways/java。".into())
        } else {
            None
        };
        GatewayStatus {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            description: spec.description.to_string(),
            installed: jar.is_some(),
            running: pid.is_some(),
            pid,
            jar: jar.and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned())),
            config: format!("gateways/{}/{}", spec.dir, spec.config_file),
            log: format!("gateways/{}/{}", spec.dir, spec.log_file),
            java: java_display,
            java_version,
            bind,
            backend,
            error,
        }
    }

    fn start(&self, dir: &Path, spec: &Spec) -> Result<(), String> {
        if let Some(pid) = self.current_pid(dir, spec) {
            return Err(format!("{} 已在运行（PID {pid}）。", spec.name));
        }
        let cwd = component_dir(dir, spec);
        let jar = find_jar(&cwd, spec).ok_or_else(|| format!("未找到 {} 组件 JAR。", spec.name))?;
        let java = find_java(dir, spec)
            .ok_or_else(|| "未找到 Java 运行时；请安装 Java 21，或把 JRE 放到 gateways/java。".to_string())?;
        let log_path = cwd.join(spec.log_file);
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| format!("无法打开 {} 日志: {e}", spec.name))?;
        let stderr = log.try_clone().map_err(|e| format!("无法复制日志句柄: {e}"))?;
        let jar_name = jar.file_name().ok_or_else(|| "JAR 文件名无效。".to_string())?;
        let mut command = Command::new(&java);
        command
            .arg(format!("-Xms{}", spec.xms))
            .arg(format!("-Xmx{}", spec.xmx))
            .arg("-Dfile.encoding=UTF-8")
            .arg("-jar")
            .arg(jar_name)
            .args(spec.args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("无法启动 {}: {e}", spec.name))?;
        let pid = child.id();
        if let Err(error) = write_pid(&cwd.join(spec.pid_file), pid) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        self.children
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(spec.id.to_string(), Managed { child, pid });
        Ok(())
    }

    fn stop(&self, dir: &Path, spec: &Spec) -> Result<(), String> {
        let mut managed = self
            .children
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(spec.id);
        let jar = find_jar(&component_dir(dir, spec), spec);
        let pid = managed
            .as_ref()
            .map(|m| m.pid)
            .or_else(|| read_pid(&component_dir(dir, spec).join(spec.pid_file)))
            .ok_or_else(|| format!("{} 没有在运行。", spec.name))?;
        if managed.is_none() {
            let matches = jar.as_deref().is_some_and(|jar| process_matches(pid, jar));
            if !matches {
                remove_pid_if_matches(&component_dir(dir, spec).join(spec.pid_file), pid);
                return Err(format!("{} 的 PID 文件已过期或指向其他进程。", spec.name));
            }
        }
        #[cfg(unix)]
        {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
                libc::kill(pid as i32, libc::SIGTERM);
            }
            for _ in 0..50 {
                if let Some(child) = managed.as_mut()
                    && matches!(child.child.try_wait(), Ok(Some(_)))
                {
                    managed = None;
                    break;
                }
                if managed.is_none() && !process_alive(pid) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            if process_alive(pid) {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                    libc::kill(pid as i32, libc::SIGKILL);
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        if let Some(mut child) = managed {
            let _ = child.child.wait();
        }
        remove_pid_if_matches(&component_dir(dir, spec).join(spec.pid_file), pid);
        Ok(())
    }

    fn current_pid(&self, dir: &Path, spec: &Spec) -> Option<u32> {
        if let Some(pid) = self
            .children
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(spec.id)
            .map(|managed| managed.pid)
            && process_alive(pid)
        {
            return Some(pid);
        }
        let jar = find_jar(&component_dir(dir, spec), spec)?;
        let pid = read_pid(&component_dir(dir, spec).join(spec.pid_file))?;
        (process_alive(pid) && process_matches(pid, &jar)).then_some(pid)
    }

    fn reap(&self, dir: &Path) {
        let mut children = self.children.lock().unwrap_or_else(|p| p.into_inner());
        let mut finished = Vec::new();
        for (id, managed) in children.iter_mut() {
            match managed.child.try_wait() {
                Ok(Some(_)) => finished.push(id.clone()),
                Ok(None) => {}
                Err(_) => finished.push(id.clone()),
            }
        }
        for id in finished {
            if let Some(managed) = children.remove(&id)
                && let Some(spec) = SPECS.iter().find(|spec| spec.id == id)
            {
                remove_pid_if_matches(&component_dir(dir, spec).join(spec.pid_file), managed.pid);
            }
        }
    }

    fn java_version(&self, java: &Path) -> Option<String> {
        let key = java.to_string_lossy().into_owned();
        let now = Instant::now();
        if let Some((at, version)) = self
            .java_versions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
            && now.duration_since(at) < Duration::from_secs(60)
        {
            return Some(version);
        }
        let output = Command::new(java).arg("-version").output().ok()?;
        let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
        if !output.status.success() && text.trim().is_empty() {
            text = String::from_utf8_lossy(&output.stdout).into_owned();
        }
        let version = text.lines().find(|line| !line.trim().is_empty())?.trim().to_string();
        self.java_versions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, (now, version.clone()));
        Some(version)
    }
}

fn spec(id: &str) -> Result<&'static Spec, String> {
    SPECS.iter().find(|spec| spec.id == id).ok_or_else(|| "未知的跨版本组件。".to_string())
}

fn component_dir(dir: &Path, spec: &Spec) -> PathBuf {
    dir.join("gateways").join(spec.dir)
}

fn find_jar(cwd: &Path, spec: &Spec) -> Option<PathBuf> {
    let mut jars: Vec<PathBuf> = fs::read_dir(cwd)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
                    name.starts_with(spec.jar_prefix) && name.ends_with(".jar")
                })
        })
        .collect();
    jars.sort();
    jars.pop()
}

fn find_java(dir: &Path, spec: &Spec) -> Option<PathBuf> {
    let mut candidates = vec![
        dir.join("gateways/java/bin/java"),
        component_dir(dir, spec).join("jre/bin/java"),
        component_dir(dir, spec).join("runtime/bin/java"),
    ];
    if let Some(home) = env::var_os("JAVA_HOME") {
        candidates.push(PathBuf::from(home).join("bin/java"));
    }
    #[cfg(windows)]
    for path in &mut candidates {
        if path.file_name().is_some_and(|name| name == "java") {
            path.set_file_name("java.exe");
        }
    }
    if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        return Some(path);
    }
    find_on_path(if cfg!(windows) { "java.exe" } else { "java" })
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn display_path(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .map(|relative| relative.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

fn config_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim() == key {
            let value = value.trim().trim_matches(['"', '\'']);
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn read_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok().filter(|pid: &u32| *pid > 0)
}

fn write_pid(path: &Path, pid: u32) -> Result<(), String> {
    crate::auth::write_private(path, format!("{pid}\n").as_bytes())
}

fn remove_pid_if_matches(path: &Path, pid: u32) {
    if read_pid(path) == Some(pid) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(unix)]
fn process_matches(pid: u32, jar: &Path) -> bool {
    let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let cmdline = String::from_utf8_lossy(&cmdline);
    jar.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| cmdline.split('\0').any(|part| part == name))
}

#[cfg(not(unix))]
fn process_matches(pid: u32, _jar: &Path) -> bool {
    process_alive(pid)
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let result = unsafe { libc::kill(pid as i32, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output();
    output.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u32) -> bool {
    false
}

fn tail(path: &Path, lines: usize) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    let start = length.saturating_sub(512 * 1024);
    file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let mut selected: Vec<&str> = text.lines().rev().take(lines).collect();
    selected.reverse();
    Ok(strip_ansi(&selected.join("\n")))
}

fn strip_ansi(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            output.push(ch);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for code in chars.by_ref() {
                    if ('@'..='~').contains(&code) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(code) = chars.next() {
                    if code == '\u{7}' {
                        break;
                    }
                    if code == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_installed_component_and_tails_logs() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-gateway-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cwd = dir.join("gateways/viaproxy");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join("ViaProxy-3.5.0.jar"), b"not a real jar").unwrap();
        fs::write(cwd.join("viaproxy.yml"), "frontend:\n  bind-address: 0.0.0.0:25567\nbackend:\n  address: 127.0.0.1:25566\n").unwrap();
        fs::write(cwd.join("run.log"), "line-1\nline-2\nline-3\n").unwrap();
        let manager = Manager::new();
        let statuses = manager.statuses(&dir);
        let viaproxy = statuses.iter().find(|item| item.id == "viaproxy").unwrap();
        assert!(viaproxy.installed);
        assert!(!viaproxy.running);
        assert_eq!(viaproxy.jar.as_deref(), Some("ViaProxy-3.5.0.jar"));
        assert_eq!(viaproxy.bind.as_deref(), Some("0.0.0.0:25567"));
        assert_eq!(viaproxy.backend.as_deref(), Some("127.0.0.1:25566"));
        assert_eq!(manager.logs(&dir, "viaproxy", 2).unwrap(), "line-2\nline-3");
        assert_eq!(strip_ansi("\u{1b}[34mINFO\u{1b}[m ok"), "INFO ok");
        let _ = fs::remove_dir_all(&dir);
    }
}
