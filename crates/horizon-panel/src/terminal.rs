//! Managed terminal sessions for the panel.
//!
//! `game` sessions proxy console commands to `horizon-server cmd`; `shell` sessions
//! run a shell or a user supplied program (for example `./frpc -c frpc.toml`) with
//! pipes for stdin/stdout/stderr. Each session keeps a bounded output ring so the
//! browser can poll it without growing memory.

use crate::server;
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

const MAX_LINES: usize = 2000;

#[derive(Clone, Serialize)]
pub struct TerminalInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub command: String,
    pub running: bool,
    pub exit: Option<String>,
}

pub struct Session {
    id: String,
    name: String,
    kind: String,
    command: String,
    cwd: PathBuf,
    output: Arc<Mutex<VecDeque<String>>>,
    running: Arc<AtomicBool>,
    generation: AtomicU64,
    exit: Arc<Mutex<Option<String>>>,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
}

impl Session {
    fn info(&self) -> TerminalInfo {
        TerminalInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind.clone(),
            command: self.command.clone(),
            running: self.running.load(Ordering::Acquire),
            exit: self.exit.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        }
    }

    fn refresh(&self) {
        if self.kind == "game" {
            return;
        }
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let Some(process) = child.as_mut() else {
            return;
        };
        match process.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().map_or_else(|| "信号终止".to_string(), |code| format!("退出码 {code}"));
                *self.exit.lock().unwrap_or_else(|p| p.into_inner()) = Some(code);
                self.running.store(false, Ordering::Release);
                *self.stdin.lock().unwrap_or_else(|p| p.into_inner()) = None;
                *child = None;
            }
            Ok(None) => {}
            Err(error) => {
                *self.exit.lock().unwrap_or_else(|p| p.into_inner()) = Some(format!("状态检查失败: {error}"));
                self.running.store(false, Ordering::Release);
            }
        }
    }

    fn push(&self, line: impl Into<String>) {
        let mut output = self.output.lock().unwrap_or_else(|p| p.into_inner());
        output.push_back(line.into());
        while output.len() > MAX_LINES {
            output.pop_front();
        }
    }

    fn lines(&self, lines: usize) -> Vec<String> {
        let lines = lines.clamp(1, MAX_LINES);
        let output = self.output.lock().unwrap_or_else(|p| p.into_inner());
        output.iter().skip(output.len().saturating_sub(lines)).cloned().collect()
    }

    fn stop(&self) {
        if self.kind == "game" {
            return;
        }
        self.push("— 正在停止进程 —");
        let pid = {
            let child = self.child.lock().unwrap_or_else(|p| p.into_inner());
            child.as_ref().map(Child::id)
        };
        if let Some(pid) = pid {
            #[cfg(unix)]
            {
                // The shell is a process-group leader; negative pid reaches child programs (frp etc.).
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGTERM);
                }
                thread::sleep(Duration::from_millis(250));
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            #[cfg(windows)]
            {
                let _ = Command::new("taskkill")
                    .args(["/T", "/F", "/PID", &pid.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(mut process) = child.take() {
                let _ = process.wait();
            }
        }
        *self.stdin.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.running.store(false, Ordering::Release);
        *self.exit.lock().unwrap_or_else(|p| p.into_inner()) = Some("已停止".into());
    }

    fn start_process(self: &Arc<Self>) -> Result<(), String> {
        if self.kind == "game" {
            return Err("游戏控制台不启动本地进程。".into());
        }
        let mut command = shell_command(&self.command)?;
        command
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("TERM", "xterm-256color")
            .env("COLUMNS", "200")
            .env("LINES", "50");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("无法启动终端进程: {e}"))?;
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        *self.stdin.lock().unwrap_or_else(|p| p.into_inner()) = stdin;
        *self.child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
        self.running.store(true, Ordering::Release);
        *self.exit.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let readers = Arc::new(AtomicU64::new(0));
        if let Some(stdout) = stdout {
            readers.fetch_add(1, Ordering::AcqRel);
            spawn_reader(self.clone(), stdout, readers.clone(), generation);
        }
        if let Some(stderr) = stderr {
            readers.fetch_add(1, Ordering::AcqRel);
            spawn_reader(self.clone(), stderr, readers.clone(), generation);
        }
        if readers.load(Ordering::Acquire) == 0 {
            self.running.store(false, Ordering::Release);
        }
        Ok(())
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    session: Arc<Session>,
    reader: R,
    readers: Arc<AtomicU64>,
    generation: u64,
) {
    let _ = thread::Builder::new()
        .name("panel-terminal".into())
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                match reader.read_until(b'\n', &mut bytes) {
                    Ok(0) => break,
                    Ok(_) => {
                        if session.generation.load(Ordering::Acquire) != generation {
                            break;
                        }
                        let line = String::from_utf8_lossy(&bytes)
                            .trim_end_matches(['\r', '\n'])
                            .to_string();
                        session.push(line);
                    }
                    Err(_) => break,
                }
            }
            if readers.fetch_sub(1, Ordering::AcqRel) == 1
                && session.kind != "game"
                && session.generation.load(Ordering::Acquire) == generation
            {
                session.running.store(false, Ordering::Release);
                let mut exit = session.exit.lock().unwrap_or_else(|p| p.into_inner());
                if exit.is_none() {
                    *exit = Some("进程已结束".into());
                }
            }
        });
}

fn shell_command(command: &str) -> Result<Command, String> {
    let command = command.trim();
    #[cfg(unix)]
    {
        let mut process = Command::new("bash");
        if command.is_empty() {
            process.arg("--noprofile").arg("--norc");
        } else {
            process.arg("-lc").arg(command);
        }
        Ok(process)
    }
    #[cfg(windows)]
    {
        let mut process = Command::new("cmd");
        process.arg("/C");
        if command.is_empty() {
            process.arg("cmd");
        } else {
            process.arg(command);
        }
        Ok(process)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = command;
        Err("当前平台不支持终端进程。".into())
    }
}

pub struct Manager {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    next: AtomicU64,
}

impl Manager {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        }
    }

    pub fn create(&self, dir: &Path, name: &str, kind: &str, command: &str) -> Result<TerminalInfo, String> {
        let kind = match kind {
            "game" | "shell" => kind,
            _ => return Err("终端类型只能是 game 或 shell。".into()),
        };
        let name = if name.trim().is_empty() {
            if kind == "game" { "游戏控制台".to_string() } else { "Shell".to_string() }
        } else {
            name.trim().to_string()
        };
        let id = format!("t{}", self.next.fetch_add(1, Ordering::AcqRel));
        let session = Arc::new(Session {
            id: id.clone(),
            name: name.clone(),
            kind: kind.to_string(),
            command: command.trim().to_string(),
            cwd: dir.to_path_buf(),
            output: Arc::new(Mutex::new(VecDeque::new())),
            running: Arc::new(AtomicBool::new(kind == "game")),
            generation: AtomicU64::new(0),
            exit: Arc::new(Mutex::new(None)),
            stdin: Mutex::new(None),
            child: Mutex::new(None),
        });
        if kind == "shell" {
            if let Err(error) = session.start_process() {
                return Err(error);
            }
        } else {
            session.push("Horizon 游戏控制台：输入命令后回车执行（例如 list、tps、save-all）。");
        }
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, session.clone());
        Ok(session.info())
    }

    pub fn list(&self) -> Vec<TerminalInfo> {
        let sessions: Vec<Arc<Session>> = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        let mut list = Vec::with_capacity(sessions.len());
        for session in sessions {
            session.refresh();
            list.push(session.info());
        }
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    fn get(&self, id: &str) -> Result<Arc<Session>, String> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| "终端不存在或已关闭。".to_string())
    }

    pub fn output(&self, dir: &Path, id: &str, lines: usize) -> Result<(TerminalInfo, Vec<String>), String> {
        let session = self.get(id)?;
        session.refresh();
        let info = session.info();
        let lines = if session.kind == "game" {
            server::logs(dir, lines.clamp(1, 2000))
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .take(lines.clamp(1, 2000))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        } else {
            session.lines(lines)
        };
        Ok((info, lines))
    }

    pub fn input(&self, dir: &Path, id: &str, line: &str) -> Result<String, String> {
        let session = self.get(id)?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return Ok(String::new());
        }
        if session.kind == "game" {
            let (ok, output) = server::command(dir, line);
            session.push(format!("> {line}"));
            for output_line in output.lines() {
                session.push(output_line);
            }
            if ok {
                Ok(output)
            } else {
                Err(output)
            }
        } else {
            session.refresh();
            session.push(format!("$ {line}"));
            let mut stdin = session.stdin.lock().unwrap_or_else(|p| p.into_inner());
            let Some(stdin) = stdin.as_mut() else {
                return Err("终端进程已停止。".into());
            };
            writeln!(stdin, "{line}")
                .and_then(|()| stdin.flush())
                .map_err(|e| format!("写入终端失败: {e}"))?;
            Ok(String::new())
        }
    }

    pub fn stop(&self, id: &str) -> Result<TerminalInfo, String> {
        let session = self.get(id)?;
        session.stop();
        Ok(session.info())
    }

    pub fn restart(&self, id: &str) -> Result<TerminalInfo, String> {
        let session = self.get(id)?;
        if session.kind == "game" {
            return Err("游戏控制台不重启本地进程；请在仪表盘重启服务器。".into());
        }
        session.stop();
        session.push("— 重新启动进程 —");
        session.start_process()?;
        Ok(session.info())
    }

    pub fn close(&self, id: &str) -> Result<(), String> {
        let session = self.get(id)?;
        session.stop();
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_session_runs_a_command_and_remembers_output() {
        let dir = std::env::temp_dir().join(format!("horizon-panel-terminal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manager = Manager::new();
        let info = manager.create(&dir, "test", "shell", "printf 'hello-terminal\\n'").unwrap();
        assert_eq!(info.kind, "shell");
        thread::sleep(Duration::from_millis(300));
        let (_, lines) = manager.output(&dir, &info.id, 100).unwrap();
        assert!(lines.iter().any(|line| line.contains("hello-terminal")), "{lines:?}");
        manager.close(&info.id).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
