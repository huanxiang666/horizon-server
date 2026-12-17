//! Java offline authentication MVP: password login/register and map captchas.

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use mod_api::{
    AttackEntityEvent, BreakBlockEvent, Command, Component, ConfigFileError, ConfigPath,
    EntityInteractEvent, Flow, HostSide, Identifier, InteractionResult, ItemStack,
    LeftClickBlockEvent, PlayerCommandEvent, PlayerLeavingEvent, PlayerLoggedInEvent,
    PlayerLoggedOutEvent, PlayerMoveEvent, PlayerRef, PlayerSwitchHotbarSlotPreEvent,
    RegisteredPlayerCommandEvent, RightClickBlockEvent, ServerChatEvent, ServerHost,
    ServerTickEvent, ServerTickPhase, Tag, Text, UseItemOnBlockEvent,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ACCOUNTS_FILE: &str = "accounts.json";
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
const CAPTCHA_VALID_FOR: u64 = 24 * 60 * 60;
const CAPTCHA_FAIL_LIMIT: u8 = 5;
const PASSWORD_FAIL_LIMIT: u8 = 5;
const PASSWORD_MIN_LEN: usize = 8;
const PASSWORD_MAX_LEN: usize = 64;
const MAP_SLOT: u32 = 8;
const MAP_ID_BASE: i32 = 1_000_000_000;
const CAPTCHA_CHARSET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const MAP_SIZE: usize = 128;
const MAP_LEN: usize = MAP_SIZE * MAP_SIZE;
const MAP_BACKGROUND: u8 = 29 * 4 + 1;
const MAP_FOREGROUND: u8 = 8 * 4 + 2;
const MAP_BORDER: u8 = 8 * 4 + 0;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Account {
    username: String,
    password_hash: String,
    registered_at: u64,
    last_login_at: u64,
    last_captcha_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AccountsFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    accounts: BTreeMap<String, Account>,
}

impl Default for AccountsFile {
    fn default() -> Self {
        Self {
            version: 1,
            accounts: BTreeMap::new(),
        }
    }
}

fn default_version() -> u32 {
    1
}

#[derive(Clone, Debug)]
enum Phase {
    RegisterPending,
    RegisterCaptchaPending { pending_hash: String },
    LoginPending,
    DailyCaptchaPending,
    Authenticated,
}

#[derive(Clone, Debug)]
struct Session {
    phase: Phase,
    deadline: Instant,
    map_id: Option<i32>,
    code: Option<String>,
    saved_inventory: Option<Vec<(u32, ItemStack)>>,
    saved_slot: Option<Option<ItemStack>>,
    saved_selected: Option<usize>,
    captcha_failures: u8,
    password_failures: u8,
}

#[derive(Debug)]
pub struct AuthState {
    accounts: Option<AccountsFile>,
    load_error: Option<String>,
    sessions: HashMap<u128, Session>,
    next_map_id: i32,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            accounts: None,
            load_error: None,
            sessions: HashMap::new(),
            next_map_id: MAP_ID_BASE,
        }
    }
}

impl AuthState {
    fn allocate_map_id(&mut self) -> i32 {
        let id = self.next_map_id;
        self.next_map_id = self.next_map_id.wrapping_add(1);
        if self.next_map_id < MAP_ID_BASE {
            self.next_map_id = MAP_ID_BASE;
        }
        id
    }
}

struct MapIdComponent;

impl Component for MapIdComponent {
    type Value = i32;

    fn id(&self) -> &str {
        "minecraft:map_id"
    }

    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(value) => Some(*value),
            _ => None,
        }
    }

    fn encode(&self, value: i32) -> Tag {
        Tag::Int(value)
    }
}

fn normalize_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn send(player: PlayerRef, host: &mut dyn ServerHost, line: impl Into<String>) {
    match player.tell(host, Text::literal(line)) {
        Ok(true) => {}
        Ok(false) => log::warn!(
            "auth: player {} was offline while sending a message",
            player.uuid()
        ),
        Err(error) => log::warn!("auth: could not send message to {}: {error}", player.uuid()),
    }
}

fn load_accounts(host: &mut dyn ServerHost) -> Result<AccountsFile, String> {
    let path = ConfigPath::new(ACCOUNTS_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            let mut file: AccountsFile = serde_json::from_slice(&bytes)
                .map_err(|error| format!("账号数据格式错误: {error}"))?;
            if file.version == 0 {
                file.version = 1;
            }
            if file.version != 1 {
                return Err(format!("不支持的账号数据版本: {}", file.version));
            }
            Ok(file)
        }
        Err(ConfigFileError::NotFound) => Ok(AccountsFile::default()),
        Err(error) => Err(format!("读取账号数据失败: {error}")),
    }
}

fn save_accounts(host: &mut dyn ServerHost, file: &AccountsFile) -> Result<(), String> {
    let path = ConfigPath::new(ACCOUNTS_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存账号数据失败: {error}"))
}

fn ensure_accounts(host: &mut dyn ServerHost, state: &mut AuthState) {
    if state.accounts.is_some() || state.load_error.is_some() {
        return;
    }
    match load_accounts(host) {
        Ok(file) => state.accounts = Some(file),
        Err(error) => {
            log::error!("auth: {error}");
            state.load_error = Some(error);
        }
    }
}

fn hash_password(password: &str) -> Result<String, String> {
    if password.len() < PASSWORD_MIN_LEN || password.len() > PASSWORD_MAX_LEN {
        return Err(format!(
            "密码长度必须为 {PASSWORD_MIN_LEN}～{PASSWORD_MAX_LEN} 个字符"
        ));
    }
    if password.chars().any(|c| c.is_control()) {
        return Err("密码不能包含控制字符".to_string());
    }
    let mut salt_bytes = [0u8; 16];
    getrandom::fill(&mut salt_bytes).map_err(|error| format!("生成随机盐失败: {error}"))?;
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|error| error.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| format!("密码哈希失败: {error}"))
}

fn verify_password(password: &str, encoded: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(encoded) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn generate_captcha() -> Result<String, String> {
    let mut bytes = [0u8; 5];
    getrandom::fill(&mut bytes).map_err(|error| format!("生成验证码失败: {error}"))?;
    Ok(bytes
        .into_iter()
        .map(|byte| CAPTCHA_CHARSET[usize::from(byte & 31)] as char)
        .collect())
}

fn glyph(c: char) -> [u8; 7] {
    match c {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        _ => [0; 7],
    }
}

fn draw_captcha(code: &str, noise: &[u8; 16]) -> Vec<u8> {
    let mut pixels = vec![MAP_BACKGROUND; MAP_LEN];
    for y in 0..MAP_SIZE {
        for x in 0..MAP_SIZE {
            if x < 2 || y < 2 || x >= MAP_SIZE - 2 || y >= MAP_SIZE - 2 {
                pixels[y * MAP_SIZE + x] = MAP_BORDER;
            } else if noise[(x / 8 + y / 8) % noise.len()] & 0x07 == 0 {
                pixels[y * MAP_SIZE + x] = 29 * 4 + 0;
            }
        }
    }
    let scale = 3usize;
    let glyph_width = 5 * scale;
    let gap = 3usize;
    let total_width =
        glyph_width * code.chars().count() + gap * code.chars().count().saturating_sub(1);
    let start_x = (MAP_SIZE.saturating_sub(total_width)) / 2;
    let start_y = (MAP_SIZE.saturating_sub(7 * scale)) / 2;
    for (index, ch) in code.chars().enumerate() {
        let rows = glyph(ch);
        let origin_x = start_x + index * (glyph_width + gap);
        for (row_index, row) in rows.iter().enumerate() {
            for col in 0..5 {
                if row & (1 << (4 - col)) != 0 {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = origin_x + col * scale + dx;
                            let y = start_y + row_index * scale + dy;
                            if x < MAP_SIZE && y < MAP_SIZE {
                                pixels[y * MAP_SIZE + x] = MAP_FOREGROUND;
                            }
                        }
                    }
                }
            }
        }
    }
    pixels
}

fn map_stack(host: &dyn ServerHost, map_id: i32) -> Result<ItemStack, String> {
    let identifier =
        Identifier::parse("minecraft:filled_map").map_err(|error| format!("{error:?}"))?;
    let key = host
        .item_key(&identifier)
        .ok_or_else(|| "当前世界缺少 filled_map 物品".to_string())?;
    let mut stack = ItemStack::of(key);
    stack
        .set(&MapIdComponent, map_id)
        .map_err(|error| format!("设置地图组件失败: {error:?}"))?;
    Ok(stack)
}

fn issue_captcha(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    state: &mut AuthState,
    uuid: u128,
) -> Result<(), String> {
    let code = generate_captcha()?;
    let mut noise = [0u8; 16];
    getrandom::fill(&mut noise).map_err(|error| format!("生成噪声失败: {error}"))?;
    let colors = draw_captcha(&code, &noise);
    let map_id = state.allocate_map_id();
    if !player.send_map(host, map_id, &colors) {
        return Err("发送验证码地图失败".to_string());
    }
    let stack = map_stack(host, map_id)?;
    let session = state
        .sessions
        .get(&uuid)
        .ok_or_else(|| "登录会话已结束".to_string())?;
    let (saved_slot, saved_selected) =
        if session.saved_inventory.is_some() || session.saved_slot.is_some() {
            (session.saved_slot.clone(), session.saved_selected)
        } else {
            let previous = player.inventory_slots(host).and_then(|slots| {
                slots
                    .into_iter()
                    .find(|(slot, _)| *slot == MAP_SLOT)
                    .map(|(_, stack)| stack)
            });
            (Some(previous), player.selected_slot(host))
        };
    player
        .set_inventory_slot(host, MAP_SLOT, Some(stack))
        .map_err(|error| format!("发放验证码地图物品失败: {error:?}"))?;
    if !player.set_selected_slot(host, MAP_SLOT as usize) {
        log::warn!("auth: could not select map slot for {}", player.uuid());
    }
    if let Some(session) = state.sessions.get_mut(&uuid) {
        session.map_id = Some(map_id);
        session.code = Some(code);
        session.captcha_failures = 0;
        session.saved_slot = saved_slot;
        session.saved_selected = saved_selected;
    }
    Ok(())
}

fn restore_inventory(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    saved_inventory: Option<Vec<(u32, ItemStack)>>,
    saved_slot: Option<Option<ItemStack>>,
    saved_selected: Option<usize>,
) {
    if let Some(items) = saved_inventory {
        if let Err(error) = player.set_inventory_slot(host, MAP_SLOT, None) {
            log::warn!(
                "auth: could not clear temporary map for {}: {error:?}",
                player.uuid()
            );
        }
        for (slot, stack) in items {
            if let Err(error) = player.set_inventory_slot(host, slot, Some(stack)) {
                log::warn!(
                    "auth: could not restore inventory slot {slot} for {}: {error:?}",
                    player.uuid()
                );
            }
        }
    } else if let Some(stack) = saved_slot
        && let Err(error) = player.set_inventory_slot(host, MAP_SLOT, stack)
    {
        log::warn!(
            "auth: could not restore inventory slot for {}: {error:?}",
            player.uuid()
        );
    }
    if let Some(slot) = saved_selected
        && !player.set_selected_slot(host, slot)
    {
        log::warn!(
            "auth: could not restore selected slot for {}",
            player.uuid()
        );
    }
}

pub(crate) fn is_authenticated(state: &Mutex<AuthState>, uuid: u128) -> bool {
    let state = state.lock().unwrap_or_else(|poison| poison.into_inner());
    state
        .sessions
        .get(&uuid)
        .is_some_and(|session| matches!(session.phase, Phase::Authenticated))
}

pub fn player_logged_in(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut PlayerLoggedInEvent<'_>,
    trusted_bedrock: bool,
) {
    let Some(player) = host.player(event.player) else {
        log::warn!("auth: player {} is unavailable during login", event.name);
        return;
    };
    if trusted_bedrock {
        let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        ensure_accounts(host, &mut state);
        let key = normalize_name(event.name);
        let collides_with_local_account = state.load_error.is_some()
            || state
                .accounts
                .as_ref()
                .is_some_and(|accounts| accounts.accounts.contains_key(&key));
        if !collides_with_local_account {
            if let Some(old) = state.sessions.remove(&event.player) {
                drop(state);
                restore_inventory(
                    host,
                    player,
                    old.saved_inventory,
                    old.saved_slot,
                    old.saved_selected,
                );
                state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
            }
            state.sessions.insert(
                event.player,
                Session {
                    phase: Phase::Authenticated,
                    deadline: Instant::now() + SESSION_TIMEOUT,
                    map_id: None,
                    code: None,
                    saved_inventory: None,
                    saved_slot: None,
                    saved_selected: None,
                    captcha_failures: 0,
                    password_failures: 0,
                },
            );
            drop(state);
            send(player, host, "Floodgate 身份验证通过，欢迎进入服务器。");
            return;
        }
    }
    let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
    ensure_accounts(host, &mut state);
    if let Some(old) = state.sessions.remove(&event.player) {
        drop(state);
        restore_inventory(
            host,
            player,
            old.saved_inventory,
            old.saved_slot,
            old.saved_selected,
        );
        state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
    }
    let saved_inventory = match player.take_inventory(host) {
        Ok(items) => Some(items),
        Err(error) => {
            log::warn!(
                "auth: could not take inventory for {}: {error:?}",
                player.uuid()
            );
            None
        }
    };
    let saved_selected = player.selected_slot(host);
    let key = normalize_name(event.name);
    let phase = if state.load_error.is_some() {
        Phase::RegisterPending
    } else if state
        .accounts
        .as_ref()
        .is_some_and(|accounts| accounts.accounts.contains_key(&key))
    {
        Phase::LoginPending
    } else {
        Phase::RegisterPending
    };
    let session = Session {
        phase: phase.clone(),
        deadline: Instant::now() + SESSION_TIMEOUT,
        map_id: None,
        code: None,
        saved_inventory,
        saved_slot: None,
        saved_selected,
        captcha_failures: 0,
        password_failures: 0,
    };
    state.sessions.insert(event.player, session);
    let load_error = state.load_error.clone();
    drop(state);

    if let Some(error) = load_error {
        send(
            player,
            host,
            format!("账号数据不可用，请联系管理员：{error}"),
        );
        return;
    }
    match phase {
        Phase::LoginPending => {
            send(player, host, "请在 60 秒内输入：/login <密码>");
        }
        _ => {
            send(
                player,
                host,
                "请先注册：/register <密码> <确认密码>（密码 8～64 个字符）",
            );
        }
    }
}

pub fn player_logged_out(
    auth: &Mutex<AuthState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerLoggedOutEvent<'_>,
) {
    let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
    state.sessions.remove(&event.player);
}

pub fn player_leaving(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut PlayerLeavingEvent<'_>,
) {
    let (saved_inventory, saved_slot, saved_selected) = {
        let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = state.sessions.get_mut(&event.player) else {
            return;
        };
        session.map_id = None;
        session.code = None;
        (
            session.saved_inventory.take(),
            session.saved_slot.take(),
            session.saved_selected.take(),
        )
    };
    if let Some(player) = host.player(event.player) {
        restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
    }
}

pub fn server_tick(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut ServerTickEvent<'_>,
) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let expired: Vec<u128> = {
        let state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        state
            .sessions
            .iter()
            .filter(|(_, session)| {
                !matches!(session.phase, Phase::Authenticated) && Instant::now() >= session.deadline
            })
            .map(|(uuid, _)| *uuid)
            .collect()
    };
    for uuid in expired {
        let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = state.sessions.remove(&uuid) else {
            continue;
        };
        let saved_inventory = session.saved_inventory;
        let saved_slot = session.saved_slot;
        let saved_selected = session.saved_selected;
        drop(state);
        if let Some(player) = host.player(uuid) {
            restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
            match player.disconnect(
                host,
                Text::literal("登录超时（60 秒），请重新连接并完成登录。"),
            ) {
                Ok(true) => {}
                Ok(false) => log::warn!("auth: timeout disconnect returned false for {uuid}"),
                Err(error) => log::warn!("auth: timeout disconnect failed for {uuid}: {error}"),
            }
        }
    }
}

pub fn player_move(
    auth: &Mutex<AuthState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerMoveEvent,
) -> Flow {
    if !is_authenticated(auth, event.player) {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn server_chat(
    auth: &Mutex<AuthState>,
    _host: &mut dyn ServerHost,
    event: &mut ServerChatEvent<'_>,
) -> Flow {
    if is_authenticated(auth, event.player) {
        Flow::Continue
    } else {
        event.cancelled = true;
        event.replies.push(Text::literal("请先完成登录后再聊天。"));
        Flow::Cancel
    }
}

fn command_root(command: &str) -> &str {
    command
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("")
}

fn is_auth_command(root: &str) -> bool {
    matches!(root, "login" | "register" | "captcha")
}

pub fn player_command(
    auth: &Mutex<AuthState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerCommandEvent<'_>,
) -> Flow {
    let root = command_root(event.command);
    if is_authenticated(auth, event.player) || is_auth_command(root) {
        return Flow::Continue;
    }
    event.cancelled = true;
    event.replies.push(Text::literal(
        "请先完成登录：/login <密码> 或 /register <密码> <确认密码>。",
    ));
    Flow::Cancel
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.extend([
        Command::new("login <password:word>"),
        Command::new("register <password:word> <confirm:word>"),
        Command::new("captcha <code:word>"),
    ]);
}

fn tell_usage(player: PlayerRef, host: &mut dyn ServerHost, message: &str) {
    send(player, host, message);
}

fn handle_login(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 1 {
        tell_usage(player, host, "用法：/login <密码>");
        return;
    }
    let uuid = player.uuid();
    let name = player.name(host).unwrap_or_default();
    let key = normalize_name(&name);
    let now = unix_now();
    let password_hash = {
        let state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = state.sessions.get(&uuid) else {
            tell_usage(player, host, "登录会话已失效，请重新连接。");
            return;
        };
        match session.phase {
            Phase::Authenticated => {
                tell_usage(player, host, "你已经登录。");
                return;
            }
            Phase::RegisterPending => {
                tell_usage(
                    player,
                    host,
                    "该账号尚未注册，请使用 /register <密码> <确认密码>。",
                );
                return;
            }
            Phase::RegisterCaptchaPending { .. } | Phase::DailyCaptchaPending => {
                tell_usage(player, host, "请先完成当前验证码：/captcha <图中字符>。");
                return;
            }
            Phase::LoginPending => {}
        }
        let Some(accounts) = &state.accounts else {
            tell_usage(player, host, "账号数据不可用，请联系管理员。");
            return;
        };
        let Some(account) = accounts.accounts.get(&key) else {
            tell_usage(player, host, "账号数据不存在，请重新连接。");
            return;
        };
        account.password_hash.clone()
    };

    if !verify_password(args[0], &password_hash) {
        let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = state.sessions.get_mut(&uuid) else {
            return;
        };
        session.password_failures = session.password_failures.saturating_add(1);
        if session.password_failures >= PASSWORD_FAIL_LIMIT {
            drop(state);
            let _ = player.disconnect(host, Text::literal("密码错误次数过多，请重新连接后再试。"));
        } else {
            drop(state);
            send(player, host, "密码错误，请重试。");
        }
        return;
    }

    let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
    let (accounts, recent_captcha) = {
        let Some(session) = state.sessions.get(&uuid) else {
            return;
        };
        if !matches!(session.phase, Phase::LoginPending) {
            return;
        }
        let Some(accounts) = state.accounts.clone() else {
            tell_usage(player, host, "账号数据不可用，请联系管理员。");
            return;
        };
        let Some(account) = accounts.accounts.get(&key).cloned() else {
            tell_usage(player, host, "账号数据不存在，请重新连接。");
            return;
        };
        let recent_captcha = account.last_captcha_at > 0
            && now >= account.last_captcha_at
            && now - account.last_captcha_at < CAPTCHA_VALID_FOR;
        (accounts, recent_captcha)
    };
    if recent_captcha {
        let mut next = accounts;
        if let Some(entry) = next.accounts.get_mut(&key) {
            entry.last_login_at = now;
        }
        if let Err(error) = save_accounts(host, &next) {
            log::error!("auth: {error}");
            tell_usage(player, host, "保存登录状态失败，请稍后重试。");
            return;
        }
        state.accounts = Some(next);
        let Some(session) = state.sessions.get_mut(&uuid) else {
            return;
        };
        let saved_inventory = session.saved_inventory.take();
        let saved_slot = session.saved_slot.take();
        let saved_selected = session.saved_selected.take();
        session.phase = Phase::Authenticated;
        session.password_failures = 0;
        session.captcha_failures = 0;
        session.code = None;
        session.map_id = None;
        drop(state);
        restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
        send(player, host, "登录成功，欢迎回来。");
    } else {
        let Some(session) = state.sessions.get_mut(&uuid) else {
            return;
        };
        session.phase = Phase::DailyCaptchaPending;
        session.password_failures = 0;
        if let Err(error) = issue_captcha(host, player, &mut state, uuid) {
            log::error!("auth: {error}");
            if let Some(session) = state.sessions.get_mut(&uuid) {
                session.phase = Phase::LoginPending;
            }
            drop(state);
            tell_usage(player, host, "发送验证码地图失败，请稍后重试。");
            return;
        }
        drop(state);
        send(
            player,
            host,
            "密码正确。请输入 /captcha <地图中的字符> 完成本次登录。",
        );
    }
}

fn handle_register(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 2 {
        tell_usage(player, host, "用法：/register <密码> <确认密码>");
        return;
    }
    if args[0] != args[1] {
        tell_usage(player, host, "两次输入的密码不一致。");
        return;
    }
    let uuid = player.uuid();
    {
        let state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(session) = state.sessions.get(&uuid) else {
            tell_usage(player, host, "登录会话已失效，请重新连接。");
            return;
        };
        if state.load_error.is_some() {
            tell_usage(player, host, "账号数据不可用，请联系管理员。");
            return;
        }
        match session.phase {
            Phase::RegisterPending => {}
            Phase::LoginPending => {
                tell_usage(player, host, "该账号已注册，请使用 /login <密码>。");
                return;
            }
            _ => {
                tell_usage(player, host, "当前阶段不能注册，请先完成登录或验证码。");
                return;
            }
        }
    }
    let hash = match hash_password(args[0]) {
        Ok(hash) => hash,
        Err(error) => {
            tell_usage(player, host, &error);
            return;
        }
    };
    let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(session) = state.sessions.get_mut(&uuid) else {
        return;
    };
    if !matches!(session.phase, Phase::RegisterPending) {
        return;
    }
    session.phase = Phase::RegisterCaptchaPending { pending_hash: hash };
    if let Err(error) = issue_captcha(host, player, &mut state, uuid) {
        log::error!("auth: {error}");
        if let Some(session) = state.sessions.get_mut(&uuid) {
            session.phase = Phase::RegisterPending;
        }
        drop(state);
        tell_usage(player, host, "发送注册验证码失败，请稍后重试。");
        return;
    }
    drop(state);
    send(player, host, "请输入 /captcha <地图中的字符> 完成注册。");
}

fn handle_captcha(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 1 {
        tell_usage(player, host, "用法：/captcha <地图中的字符>");
        return;
    }
    let uuid = player.uuid();
    let name = player.name(host).unwrap_or_default();
    let key = normalize_name(&name);
    let now = unix_now();
    let input = args[0].to_ascii_uppercase();
    let mut state = auth.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(session) = state.sessions.get_mut(&uuid) else {
        tell_usage(player, host, "登录会话已失效，请重新连接。");
        return;
    };
    let pending_hash = match &session.phase {
        Phase::RegisterCaptchaPending { pending_hash } => Some(pending_hash.clone()),
        Phase::DailyCaptchaPending => None,
        _ => {
            tell_usage(player, host, "当前没有等待输入的验证码。");
            return;
        }
    };
    if session.code.as_deref() != Some(input.as_str()) {
        session.captcha_failures = session.captcha_failures.saturating_add(1);
        if session.captcha_failures >= CAPTCHA_FAIL_LIMIT {
            if let Err(error) = issue_captcha(host, player, &mut state, uuid) {
                log::error!("auth: {error}");
                tell_usage(player, host, "验证码错误，且更换验证码失败，请重新连接。");
                return;
            }
            drop(state);
            send(
                player,
                host,
                "验证码连续错误 5 次，已更换新地图，请重新查看并输入 /captcha <字符>。",
            );
        } else {
            let remaining = CAPTCHA_FAIL_LIMIT - session.captcha_failures;
            drop(state);
            send(
                player,
                host,
                format!("验证码错误，还可尝试 {remaining} 次。"),
            );
        }
        return;
    }

    let mut next = match state.accounts.clone() {
        Some(accounts) => accounts,
        None => {
            tell_usage(player, host, "账号数据不可用，请联系管理员。");
            return;
        }
    };
    let result = if let Some(hash) = pending_hash {
        if next.accounts.contains_key(&key) {
            Err("该账号已存在，请使用 /login <密码>。".to_string())
        } else {
            next.accounts.insert(
                key.clone(),
                Account {
                    username: name.clone(),
                    password_hash: hash,
                    registered_at: now,
                    last_login_at: now,
                    last_captcha_at: now,
                },
            );
            save_accounts(host, &next)
        }
    } else {
        match next.accounts.get_mut(&key) {
            Some(account) => {
                account.last_captcha_at = now;
                account.last_login_at = now;
                save_accounts(host, &next)
            }
            None => Err("账号数据不存在，请重新连接。".to_string()),
        }
    };
    if let Err(error) = result {
        log::error!("auth: {error}");
        tell_usage(player, host, &error);
        return;
    }
    state.accounts = Some(next);
    let Some(session) = state.sessions.get_mut(&uuid) else {
        return;
    };
    let saved_inventory = session.saved_inventory.take();
    let saved_slot = session.saved_slot.take();
    let saved_selected = session.saved_selected.take();
    session.phase = Phase::Authenticated;
    session.code = None;
    session.map_id = None;
    session.captcha_failures = 0;
    session.password_failures = 0;
    drop(state);
    restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
    send(
        player,
        host,
        "验证成功，登录完成。欢迎进入 Horizon 服务器！",
    );
}

pub fn registered_player_command(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let raw = event.raw.trim_start_matches('/');
    let mut parts = raw.split_whitespace();
    let Some(root) = parts.next() else {
        return Flow::Continue;
    };
    if !is_auth_command(root) {
        return Flow::Continue;
    }
    let args: Vec<&str> = parts.collect();
    match root {
        "login" => handle_login(auth, host, event.player, &args),
        "register" => handle_register(auth, host, event.player, &args),
        "captcha" => handle_captcha(auth, host, event.player, &args),
        _ => {}
    }
    event.cancelled = true;
    Flow::Cancel
}

pub fn break_block(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut BreakBlockEvent<'_>,
) -> Flow {
    let Some(player) = host.players().acting_player() else {
        return Flow::Continue;
    };
    if is_authenticated(auth, player.uuid()) {
        Flow::Continue
    } else {
        event.cancelled = true;
        Flow::Cancel
    }
}

pub fn attack_entity(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut AttackEntityEvent<'_>,
) -> Flow {
    let Some(player) = host.players().acting_player() else {
        return Flow::Continue;
    };
    if is_authenticated(auth, player.uuid()) {
        Flow::Continue
    } else {
        event.cancelled = true;
        Flow::Cancel
    }
}

pub fn right_click_block(auth: &Mutex<AuthState>, event: &mut RightClickBlockEvent<'_>) -> Flow {
    if is_authenticated(auth, event.click.player) {
        Flow::Continue
    } else {
        event.cancelled = true;
        Flow::Cancel
    }
}

pub fn use_item_on_block(auth: &Mutex<AuthState>, event: &mut UseItemOnBlockEvent<'_>) -> Flow {
    if is_authenticated(auth, event.click.player) {
        Flow::Continue
    } else {
        event.cancelled = true;
        Flow::Cancel
    }
}

pub fn left_click_block(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut LeftClickBlockEvent,
) -> Flow {
    let Some(player) = host.players().acting_player() else {
        return Flow::Continue;
    };
    if is_authenticated(auth, player.uuid()) {
        Flow::Continue
    } else {
        event.cancelled = true;
        Flow::Cancel
    }
}

pub fn entity_interact(
    auth: &Mutex<AuthState>,
    host: HostSide<'_>,
    _event: &mut EntityInteractEvent<'_>,
) -> Option<InteractionResult> {
    if let HostSide::Server(host) = host
        && let Some(player) = host.players().acting_player()
        && !is_authenticated(auth, player.uuid())
    {
        return Some(InteractionResult::Fail);
    }
    None
}

pub fn player_switch_hotbar_slot_pre(
    auth: &Mutex<AuthState>,
    event: &mut PlayerSwitchHotbarSlotPreEvent,
) -> Flow {
    if is_authenticated(auth, event.player) {
        Flow::Continue
    } else {
        event.cancelled = true;
        Flow::Cancel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captcha_uses_only_unambiguous_characters() {
        let code = generate_captcha().unwrap();
        assert_eq!(code.len(), 5);
        assert!(code.chars().all(|c| CAPTCHA_CHARSET.contains(&(c as u8))));
    }

    #[test]
    fn captcha_image_has_the_map_size_and_contrast() {
        let pixels = draw_captcha("AB234", &[0x55; 16]);
        assert_eq!(pixels.len(), MAP_LEN);
        assert!(pixels.iter().any(|pixel| *pixel == MAP_FOREGROUND));
        assert!(pixels.iter().any(|pixel| *pixel == MAP_BACKGROUND));
    }

    #[test]
    fn password_hash_round_trips() {
        let hash = hash_password("correct horse battery staple").unwrap();
        assert!(verify_password("correct horse battery staple", &hash));
        assert!(!verify_password("wrong password", &hash));
    }

    #[test]
    fn short_passwords_are_refused() {
        assert!(hash_password("short").is_err());
    }
}
