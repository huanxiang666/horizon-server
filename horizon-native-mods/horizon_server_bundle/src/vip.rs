//! Player-selected colored chat prefix (`[花式]`). The source server exposed a
//! VIP-style chat prefix through LuckPerms; here every logged-in player can
//! choose a color from the menu or `/prefix <color>`.

use crate::auth::{self, AuthState};
use mod_api::text::TextStyle;
use mod_api::{
    Command, ConfigFileError, ConfigPath, Flow, RegisteredPlayerCommandEvent, ServerChatEvent,
    ServerHost, Text,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;

const VIP_FILE: &str = "vip.json";
const COLORS: [&str; 8] = [
    "gold", "aqua", "red", "green", "blue", "purple", "yellow", "white",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct VipFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    colors: BTreeMap<String, String>,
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

fn load(host: &mut dyn ServerHost) -> Result<VipFile, String> {
    let path = ConfigPath::new(VIP_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("前缀配置格式错误: {error}"))
        }
        Err(ConfigFileError::NotFound) => Ok(VipFile::default()),
        Err(error) => Err(format!("读取前缀配置失败: {error}")),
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
        return Err("前缀配置未加载".to_string());
    };
    let path = ConfigPath::new(VIP_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存前缀配置失败: {error}"))
}

fn current(state: &VipState, name: &str) -> String {
    state
        .file
        .as_ref()
        .and_then(|file| file.colors.get(&normalize(name)).cloned())
        .unwrap_or_else(|| "gold".to_string())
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
    let now = current(&state, name);
    let index = COLORS.iter().position(|color| *color == now).unwrap_or(0);
    let next = COLORS[(index + 1) % COLORS.len()].to_string();
    let Some(file) = state.file.as_mut() else {
        return Err("前缀配置未加载".to_string());
    };
    file.colors.insert(normalize(name), next.clone());
    save(&mut state, host)?;
    Ok(next)
}

fn set_color(
    state: &Mutex<VipState>,
    host: &mut dyn ServerHost,
    name: &str,
    color: &str,
) -> Result<(), String> {
    let color = color.trim().to_ascii_lowercase();
    if !COLORS.contains(&color.as_str()) {
        return Err(format!("可选颜色：{}", COLORS.join("/")));
    }
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    let Some(file) = state.file.as_mut() else {
        return Err("前缀配置未加载".to_string());
    };
    file.colors.insert(normalize(name), color);
    save(&mut state, host)
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("prefix <color:word>"));
}

pub fn registered_player_command(
    state: &Mutex<VipState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let root = event
        .raw
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("");
    if root != "prefix" {
        return Flow::Continue;
    }
    event.cancelled = true;
    let player = event.player;
    if !auth::is_authenticated(auth, player.uuid()) {
        let _ = player.tell(host, Text::literal("请先登录后再设置聊天前缀。"));
        return Flow::Cancel;
    }
    let args: Vec<&str> = event
        .raw
        .trim_start_matches('/')
        .split_whitespace()
        .skip(1)
        .collect();
    let name = player.name(host).unwrap_or_default();
    if args.len() != 1 {
        let _ = player.tell(
            host,
            Text::literal(format!("用法：/prefix <颜色>；可选 {}", COLORS.join("/"))),
        );
        return Flow::Cancel;
    }
    match set_color(state, host, &name, args[0]) {
        Ok(()) => {
            let _ = player.tell(
                host,
                Text::literal(format!("聊天前缀颜色已设置为 {}", args[0])),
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
    let color = {
        let mut state = lock(state);
        ensure(&mut state, host);
        current(&state, event.username)
    };
    let mut style = TextStyle::default();
    style.color = Some(color);
    style.bold = Some(true);
    let prefix = Text::literal("[花式] ").with_style(style);
    *event.message = prefix.append((*event.message).clone());
}
