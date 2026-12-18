//! Right-side scoreboard: server name, latency, memory, TPS and coins.

use crate::economy::{self, EconomyState};
use mod_api::text::TextStyle;
use mod_api::{
    ConfigFileError, ConfigPath, ServerHost, ServerTickEvent, ServerTickPhase, Sidebar,
    SidebarLine, Text,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SIDEBAR_FILE: &str = "scoreboard.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SidebarFile {
    #[serde(default)]
    server_name: Option<String>,
}

#[derive(Debug)]
pub struct ScoreboardState {
    last_tick: Instant,
    ticks: u32,
    tps: f64,
    last_emit: Instant,
    custom_name: Option<String>,
    file_loaded: bool,
}

impl Default for ScoreboardState {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            last_tick: now,
            ticks: 0,
            tps: 20.0,
            last_emit: now,
            custom_name: None,
            file_loaded: false,
        }
    }
}

fn lock(state: &Mutex<ScoreboardState>) -> std::sync::MutexGuard<'_, ScoreboardState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn load_file(host: &mut dyn ServerHost) -> Result<SidebarFile, String> {
    let path = ConfigPath::new(SIDEBAR_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("计分板配置格式错误: {error}"))
        }
        Err(ConfigFileError::NotFound) => Ok(SidebarFile::default()),
        Err(error) => Err(format!("读取计分板配置失败: {error}")),
    }
}

fn save_file(host: &mut dyn ServerHost, file: &SidebarFile) -> Result<(), String> {
    let path = ConfigPath::new(SIDEBAR_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存计分板配置失败: {error}"))
}

fn memory_mb() -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
            {
                return kb / 1024;
            }
        }
    }
    0
}

fn styled(value: impl Into<String>, color: &str) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    Text::literal(value).with_style(style)
}

/// Read `/servername` value once per tick; the command persists it below.
fn current_server_name(state: &mut ScoreboardState, host: &mut dyn ServerHost) -> String {
    if !state.file_loaded {
        state.file_loaded = true;
        match load_file(host) {
            Ok(file) => state.custom_name = file.server_name,
            Err(error) => log::warn!("scoreboard: {error}"),
        }
    }
    state
        .custom_name
        .clone()
        .unwrap_or_else(|| "花式生存".to_string())
}

pub fn set_server_name(
    state: &Mutex<ScoreboardState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 48 {
        return Err("服务器名称长度必须为 1～48 个字符".to_string());
    }
    save_file(
        host,
        &SidebarFile {
            server_name: Some(name.to_string()),
        },
    )?;
    let mut state = lock(state);
    state.custom_name = Some(name.to_string());
    state.file_loaded = true;
    Ok(())
}

pub fn tick(
    scoreboard: &Mutex<ScoreboardState>,
    economy_state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    event: &mut ServerTickEvent<'_>,
) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let (should_emit, tps, server_name) = {
        let mut state = lock(scoreboard);
        state.ticks += 1;
        let now = Instant::now();
        let elapsed = now.duration_since(state.last_tick);
        if elapsed >= Duration::from_secs(1) {
            state.tps = f64::from(state.ticks) / elapsed.as_secs_f64();
            state.ticks = 0;
            state.last_tick = now;
        }
        let emit = now.duration_since(state.last_emit) >= Duration::from_secs(1);
        if emit {
            state.last_emit = now;
        }
        (emit, state.tps, current_server_name(&mut state, host))
    };
    if !should_emit {
        return;
    }
    let balances = economy::snapshot(economy_state, host);
    let start = economy::start_balance(economy_state, host);
    let memory = memory_mb();
    let players = host.players().server_players();
    let online = players.len();
    for player in players {
        let Some(player_name) = player.name(host) else {
            continue;
        };
        let latency = player.latency(host).unwrap_or(0);
        let balance = economy::display_balance(&balances, start, &player_name);
        let sidebar = Sidebar::new(
            styled(server_name.clone(), "gold"),
            vec![
                SidebarLine::new(styled("────────────────", "dark_gray"), None),
                SidebarLine::new(styled(format!("◆ 玩家 {player_name}"), "white"), None),
                SidebarLine::new(styled(format!("◆ 延迟 {latency} ms"), "aqua"), None),
                SidebarLine::new(styled(format!("◆ 金币 {balance}"), "gold"), None),
                SidebarLine::new(styled(format!("◆ 内存 {memory} MB"), "green"), None),
                SidebarLine::new(styled(format!("◆ TPS {tps:.1}"), "yellow"), None),
                SidebarLine::new(styled(format!("◆ 在线 {online}/20"), "light_purple"), None),
                SidebarLine::new(styled("────────────────", "dark_gray"), None),
                SidebarLine::new(styled("花式生存 · 双平台互通", "gray"), None),
            ],
        );
        let header = styled("花式生存 · Horizon", "gold")
            .append(Text::literal("\n"))
            .append(styled("Java / 基岩互通", "aqua"));
        let footer = styled(format!("延迟 {latency} ms  |  金币 {balance}"), "gray")
            .append(Text::literal("\n"))
            .append(styled(
                format!("在线 {online} 人  |  QQ群 661473263"),
                "gray",
            ));
        if let Err(error) = player.tab_list(host, &header, &footer) {
            log::warn!(
                "scoreboard: could not set tab list for {}: {error}",
                player.uuid()
            );
        }
        if let Err(error) = player.set_list_name(host, Some(styled(player_name.clone(), "white"))) {
            log::warn!(
                "scoreboard: could not set tab name for {}: {error}",
                player.uuid()
            );
        }
        if let Err(error) = player.set_sidebar(host, Some(sidebar)) {
            log::warn!("scoreboard: could not update {}: {error}", player.uuid());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_text_keeps_plain_value() {
        let text = styled("延迟 12 ms", "aqua");
        assert_eq!(text.plain(), "延迟 12 ms");
    }
}
