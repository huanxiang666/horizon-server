//! Optional engine resource limits through Linux cgroup v2.
//!
//! `server.toml` keeps the settings; this module creates a child cgroup under the
//! delegated user slice, writes `memory.max` and `cpu.max`, and moves the engine
//! process into it. The guard removes the cgroup when the engine exits. Other
//! platforms keep the settings for the panel but cannot enforce them.

use std::path::PathBuf;

pub struct LimitGuard {
    #[cfg(target_os = "linux")]
    dir: PathBuf,
}

#[cfg(target_os = "linux")]
impl Drop for LimitGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[cfg(not(target_os = "linux"))]
impl Drop for LimitGuard {
    fn drop(&mut self) {}
}

/// Apply the configured limits to `pid`. No limits configured is `Ok(None)`.
#[cfg(target_os = "linux")]
pub fn apply(pid: u32, memory_limit_mb: u64, cpu_limit_percent: u32) -> Result<Option<LimitGuard>, String> {
    if memory_limit_mb == 0 && cpu_limit_percent == 0 {
        return Ok(None);
    }
    let root = find_root()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = root.join(format!("horizon-engine-{pid}-{stamp}"));
    std::fs::create_dir(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let result = (|| -> Result<(), String> {
        if memory_limit_mb > 0 {
            let bytes = memory_limit_mb.saturating_mul(1024 * 1024);
            std::fs::write(dir.join("memory.max"), bytes.to_string())
                .map_err(|e| format!("memory.max: {e}"))?;
        }
        if cpu_limit_percent > 0 {
            let quota = cpu_limit_percent.saturating_mul(1000);
            std::fs::write(dir.join("cpu.max"), format!("{quota} 100000"))
                .map_err(|e| format!("cpu.max: {e}"))?;
        }
        std::fs::write(dir.join("cgroup.procs"), pid.to_string())
            .map_err(|e| format!("cgroup.procs: {e}"))?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(Some(LimitGuard { dir })),
        Err(error) => {
            let _ = std::fs::remove_dir(&dir);
            Err(error)
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn apply(
    _pid: u32,
    memory_limit_mb: u64,
    cpu_limit_percent: u32,
) -> Result<Option<LimitGuard>, String> {
    if memory_limit_mb != 0 || cpu_limit_percent != 0 {
        return Err("engine memory/CPU limits need Linux cgroup v2".into());
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn find_root() -> Result<PathBuf, String> {
    let current = std::fs::read_to_string("/proc/self/cgroup")
        .map_err(|e| format!("/proc/self/cgroup: {e}"))?;
    let path = current
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .ok_or_else(|| "cgroup v2 is not mounted".to_string())?;
    let mut dir = PathBuf::from("/sys/fs/cgroup");
    dir.push(path.trim_start_matches('/'));
    loop {
        let controllers = std::fs::read_to_string(dir.join("cgroup.controllers")).unwrap_or_default();
        let subtree = std::fs::read_to_string(dir.join("cgroup.subtree_control")).unwrap_or_default();
        let has = |name: &str| controllers.split_whitespace().any(|c| c == name);
        let enabled = |name: &str| subtree.split_whitespace().any(|c| c == name);
        if has("memory") && has("cpu") && enabled("memory") && enabled("cpu") {
            return Ok(dir);
        }
        if !dir.pop() || dir == std::path::Path::new("/sys/fs/cgroup") {
            return Err("no delegated cgroup with cpu and memory controllers".into());
        }
    }
}
