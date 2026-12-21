//! VIP membership and color font for chat.
//!
//! VIP is a time-limited grant (`/vip <player> <days>`, permission 2+). VIP
//! players pick a chat color from beautiful presets or any `#RRGGBB` value.
//! There is deliberately no `[花式]` prefix: the user asked for colored text,
//! not a prefix.

use crate::auth::{self, AuthState};
use mod_api::text::TextStyle;
use mod_api::{
    Command, ConfigFileError, ConfigPath, Flow, RegisteredPlayerCommandEvent, ServerChatEvent,
    ServerHost, Text,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const VIP_FILE: &str = "vip.json";
const PRESETS: [&str; 10] = [
    "#FFB3BA", "#FFDFBA", "#BAFFC9", "#BAE1FF", "#FF6B8A", "#FFD166", "#C792EA", "#7FDBFF",
    "#FF8E72", "#FFFFFF",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct VipFile {
    #[serde(default)]
    version: u32,
    /// lower-case name -> VIP expiry as unix seconds
    #[serde(default)]
    vips: BTreeMap<String, u64>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    titles: BTreeMap<String, String>,
    #[serde(default)]
    title_enabled: BTreeMap<String, bool>,
}

#[derive(Debug, Default)]
pub struct VipState {
    file: Option<VipFile>,
    load_error: Option<String>,
}

fn lock(state: &Mutex<VipState>) -> std::sync::MutexGuard<'_, VipState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn normalize(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

fn load(host: &mut dyn ServerHost) -> Result<VipFile, String> {
    let path = ConfigPath::new(VIP_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("VIP 配置格式错误: {error}"))
        }
        Err(ConfigFileError::NotFound) => Ok(VipFile::default()),
        Err(error) => Err(format!("读取 VIP 配置失败: {error}")),
    }
}

fn ensure(state: &mut VipState, host: &mut dyn ServerHost) {
    if state.file.is_some() || state.load_error.is_some() {
        return;
    }
    match load(host) {
        Ok(mut file) => {
            if file.version == 0 {
                file.version = 1;
            }
            state.file = Some(file);
        }
        Err(error) => {
            log::error!("vip: {error}");
            state.load_error = Some(error);
        }
    }
}

fn save(state: &mut VipState, host: &mut dyn ServerHost) -> Result<(), String> {
    let Some(file) = state.file.as_ref() else {
        return Err("VIP 配置未加载".to_string());
    };
    let path = ConfigPath::new(VIP_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存 VIP 配置失败: {error}"))
}

fn color_to_hex(value: &str) -> Result<String, String> {
    let raw = value.trim();
    let named = match raw.to_ascii_lowercase().as_str() {
        "gold" => "#FFD700",
        "aqua" | "cyan" => "#00FFFF",
        "red" => "#FF5555",
        "green" => "#55FF55",
        "blue" => "#5555FF",
        "purple" | "lavender" => "#C792EA",
        "yellow" => "#FFFF55",
        "white" => "#FFFFFF",
        "pink" => "#FFB3BA",
        "peach" => "#FFDFBA",
        "mint" => "#BAFFC9",
        "sky" => "#BAE1FF",
        "rose" => "#FF6B8A",
        "coral" => "#FF8E72",
        _ => raw,
    };
    if named.len() == 7
        && named.starts_with('#')
        && named[1..].chars().all(|c| c.is_ascii_hexdigit())
    {
        Ok(named.to_ascii_uppercase())
    } else {
        Err(format!(
            "颜色格式错误，可用 #RRGGBB 或预设：{}",
            PRESETS.join(" ")
        ))
    }
}

pub fn grant(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
    days: u64,
) -> Result<u64, String> {
    if days == 0 || days > 3650 {
        return Err("VIP 天数必须在 1～3650 之间".to_string());
    }
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    let now = now();
    let Some(file) = state.file.as_mut() else {
        return Err("VIP 配置未加载".to_string());
    };
    let key = normalize(name);
    let base = file.vips.get(&key).copied().unwrap_or(now).max(now);
    let expires = base.saturating_add(days.saturating_mul(86_400));
    file.vips.insert(key, expires);
    save(&mut state, host)?;
    Ok(expires)
}

pub fn revoke(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<(), String> {
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    let Some(file) = state.file.as_mut() else {
        return Err("VIP 配置未加载".to_string());
    };
    file.vips.remove(&normalize(name));
    save(&mut state, host)
}

fn color_for(state: &VipState, name: &str) -> String {
    state
        .file
        .as_ref()
        .and_then(|file| file.colors.get(&normalize(name)).cloned())
        .unwrap_or_else(|| "#FFD166".to_string())
}

pub fn set_color(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
    color: &str,
) -> Result<String, String> {
    let color = color_to_hex(color)?;
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    if !state
        .file
        .as_ref()
        .and_then(|file| file.vips.get(&normalize(name)))
        .is_some_and(|expires| *expires > now())
    {
        return Err("只有 VIP 玩家可以设置字体颜色，请先让 OP 使用 /vip <玩家> <天数>".to_string());
    }
    let Some(file) = state.file.as_mut() else {
        return Err("VIP 配置未加载".to_string());
    };
    file.colors.insert(normalize(name), color.clone());
    save(&mut state, host)?;
    Ok(color)
}

pub fn cycle_color(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<String, String> {
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    if !state
        .file
        .as_ref()
        .and_then(|file| file.vips.get(&normalize(name)))
        .is_some_and(|expires| *expires > now())
    {
        return Err("只有 VIP 玩家可以设置字体颜色，请先让 OP 使用 /vip <玩家> <天数>".to_string());
    }
    let current = color_for(&state, name);
    let index = PRESETS
        .iter()
        .position(|color| *color == current)
        .unwrap_or(0);
    let next = PRESETS[(index + 1) % PRESETS.len()].to_string();
    if let Some(file) = state.file.as_mut() {
        file.colors.insert(normalize(name), next.clone());
    }
    save(&mut state, host)?;
    Ok(next)
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.extend([
        Command::new("color <color:word>"),
        Command::new("prefix <color:word>"),
        Command::new("vtitle <title:word>"),
        Command::op("vip <player:word> <days:integer>", 2),
        Command::op("vip remove <player:word>", 2),
    ]);
}

pub fn registered_player_command(
    state: &Mutex<VipState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let parts: Vec<&str> = event
        .raw
        .trim_start_matches('/')
        .split_whitespace()
        .collect();
    let Some(root) = parts.first().copied() else {
        return Flow::Continue;
    };
    if !matches!(root, "color" | "prefix" | "vtitle" | "vip") {
        return Flow::Continue;
    }
    event.cancelled = true;
    let player = event.player;
    if !auth::is_authenticated(auth, player.uuid()) {
        let _ = player.tell(host, Text::literal("请先登录后再使用该命令。"));
        return Flow::Cancel;
    }
    if root == "vtitle" {
        let name = player.name(host).unwrap_or_default();
        if parts.len() == 2 && (parts[1].eq_ignore_ascii_case("off") || parts[1].eq_ignore_ascii_case("on")) {
            let want = parts[1].eq_ignore_ascii_case("on");
            match set_title_enabled(state, host, &name, want) {
                Ok(()) => {
                    let _ = player.tell(host, Text::literal(if want { "头衔已启用。" } else { "头衔已关闭。" }));
                }
                Err(error) => {
                    let _ = player.tell(host, Text::literal(error));
                }
            }
            return Flow::Cancel;
        }
        if parts.len() != 2 {
            let _ = player.tell(host, Text::literal("用法：/vtitle <头衔，最多5个字> | /vtitle on | /vtitle off"));
            return Flow::Cancel;
        }
        match set_title(state, host, &name, parts[1]) {
            Ok(title) => {
                let _ = player.tell(host, Text::literal(format!("头衔已设置为 [{title}] 并启用。")));
            }
            Err(error) => {
                let _ = player.tell(host, Text::literal(error));
            }
        }
        return Flow::Cancel;
    }
    if root == "color" || root == "prefix" {
        if parts.len() != 2 {
            let _ = player.tell(
                host,
                Text::literal(format!(
                    "用法：/color <颜色>；预设 {}；也支持 #RRGGBB",
                    PRESETS.join(" ")
                )),
            );
            return Flow::Cancel;
        }
        let name = player.name(host).unwrap_or_default();
        match set_color(state, host, &name, parts[1]) {
            Ok(color) => {
                let _ = player.tell(host, Text::literal(format!("字体颜色已设置为 {color}")));
            }
            Err(error) => {
                let _ = player.tell(host, Text::literal(error));
            }
        }
        return Flow::Cancel;
    }
    if event.permission < 2 {
        let _ = player.tell(host, Text::literal("只有 OP 可以使用 VIP 授权指令。"));
        return Flow::Cancel;
    }
    if parts.len() == 3 && parts[1] == "remove" {
        match revoke(state, host, parts[2]) {
            Ok(()) => {
                let _ = player.tell(host, Text::literal(format!("已移除 {} 的 VIP。", parts[2])));
            }
            Err(error) => {
                let _ = player.tell(host, Text::literal(error));
            }
        }
        return Flow::Cancel;
    }
    if parts.len() != 3 {
        let _ = player.tell(
            host,
            Text::literal("用法：/vip <玩家> <天数> 或 /vip remove <玩家>"),
        );
        return Flow::Cancel;
    }
    let days = parts[2].parse::<u64>().ok();
    let Some(days) = days else {
        let _ = player.tell(host, Text::literal("天数必须是正整数。"));
        return Flow::Cancel;
    };
    match grant(state, host, parts[1], days) {
        Ok(expires) => {
            let remaining = expires.saturating_sub(now()) / 86_400;
            let _ = player.tell(
                host,
                Text::literal(format!(
                    "已授予 {} VIP {} 天，当前到期约 {remaining} 天后。",
                    parts[1], days
                )),
            );
        }
        Err(error) => {
            let _ = player.tell(host, Text::literal(error));
        }
    }
    Flow::Cancel
}

pub fn server_chat(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    event: &mut ServerChatEvent<'_>,
) {
    let mut state = lock(state);
    ensure(&mut state, host);
    if !state
        .file
        .as_ref()
        .and_then(|file| file.vips.get(&normalize(event.username)))
        .is_some_and(|expires| *expires > now())
    {
        return;
    }
    let color = color_for(&state, event.username);
    let mut style = TextStyle::default();
    style.color = Some(color);
    let original = (*event.message).clone();
    let colored = original.with_style(style);
    if let Some(title) = active_title(&state, event.username) {
        let mut title_style = TextStyle::default();
        title_style.color = Some("#FFD166".to_string());
        title_style.bold = Some(true);
        let prefix = Text::literal(format!("[{title}] ")).with_style(title_style);
        *event.message = prefix.append(colored);
    } else {
        *event.message = colored;
    }
}

fn active_vip(state: &VipState, name: &str) -> bool {
    state
        .file
        .as_ref()
        .and_then(|file| file.vips.get(&normalize(name)))
        .is_some_and(|expires| *expires > now())
}

fn active_title(state: &VipState, name: &str) -> Option<String> {
    if !active_vip(state, name) {
        return None;
    }
    let file = state.file.as_ref()?;
    let key = normalize(name);
    if file.title_enabled.get(&key) == Some(&false) {
        return None;
    }
    Some(file.titles.get(&key).cloned().unwrap_or_else(|| "VIP".to_string()))
}

pub fn set_title(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
    title: &str,
) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 5 {
        return Err("头衔长度必须为 1～5 个字。".to_string());
    }
    if title.chars().any(|ch| ch == '§' || ch == '\n' || ch == '\r') {
        return Err("头衔不能包含控制字符。".to_string());
    }
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    if !active_vip(&state, name) {
        return Err("只有 VIP 玩家可以设置头衔。".to_string());
    }
    let Some(file) = state.file.as_mut() else {
        return Err("VIP 配置未加载".to_string());
    };
    let key = normalize(name);
    file.titles.insert(key.clone(), title.to_string());
    file.title_enabled.insert(key, true);
    save(&mut state, host)?;
    Ok(title.to_string())
}

pub fn set_title_enabled(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
    enabled: bool,
) -> Result<(), String> {
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    if !active_vip(&state, name) {
        return Err("只有 VIP 玩家可以使用头衔。".to_string());
    }
    let Some(file) = state.file.as_mut() else {
        return Err("VIP 配置未加载".to_string());
    };
    file.title_enabled.insert(normalize(name), enabled);
    save(&mut state, host)
}

pub fn toggle_title(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<bool, String> {
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    if !active_vip(&state, name) {
        return Err("只有 VIP 玩家可以使用头衔。".to_string());
    }
    let current = active_title(&state, name).is_some();
    let next = !current;
    if let Some(file) = state.file.as_mut() {
        file.title_enabled.insert(normalize(name), next);
    }
    save(&mut state, host)?;
    Ok(next)
}

/// Tab-list display name with the player's enabled VIP title, or the plain
/// name when the player is not an active VIP.
pub fn tab_display_name(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> String {
    let mut state = lock(state);
    ensure(&mut state, host);
    match active_title(&state, name) {
        Some(title) => format!("[{title}] {name}"),
        None => name.to_string(),
    }
}
