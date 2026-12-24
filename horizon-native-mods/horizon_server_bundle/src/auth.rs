//! Java offline authentication backed by a captcha map before password entry.

use crate::theme;
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use mod_api::{
    AttackEntityEvent, BreakBlockEvent, BroadcastMessageEvent, Command, Component, ConfigFileError,
    ConfigPath, EntityInteractEvent, Flow, HostSide, Identifier, InteractionResult, ItemStack,
    LeftClickBlockEvent, PlayerAbilities, PlayerCommandEvent, PlayerLeavingEvent,
    PlayerLoggedInEvent, PlayerLoggedOutEvent, PlayerMoveEvent, PlayerRef,
    PlayerSwitchHotbarSlotPreEvent, RegisteredPlayerCommandEvent, RightClickBlockEvent,
    ServerChatEvent, ServerHost, ServerTickEvent, ServerTickPhase, Tag, Text, UseItemOnBlockEvent,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ACCOUNTS_FILE: &str = "accounts.json";
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
const CAPTCHA_FAIL_LIMIT: u8 = 5;
const PASSWORD_FAIL_LIMIT: u8 = 5;
const PASSWORD_MIN_LEN: usize = 8;
const PASSWORD_MAX_LEN: usize = 64;
const MAP_SLOT: u32 = 8;
const MAP_ID_BASE: i32 = 1_000_000_000;
const CAPTCHA_CHARSET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CAPTCHA_LEN: usize = 2;
/// Two-letter command roots already in the server tree: never generate these
/// as captcha codes, and never consume them as `/1A` captcha shortcuts.
const RESERVED_CAPTCHA_COMMANDS: &[&str] = &["OP", "TP", "ME", "XP", "TM", "CP", "GM", "IP"];
const CHAT_BLOCK_AFTER_LOGIN: Duration = Duration::from_secs(3);
const CHAT_SPAM_WINDOW: Duration = Duration::from_secs(10);
const CHAT_SPAM_LIMIT: usize = 5;
const CHAT_LONG_WINDOW: Duration = Duration::from_secs(30);
const CHAT_LONG_LIMIT: usize = 3;
const CHAT_LONG_LEN: usize = 80;
const MAP_SIZE: usize = 128;
const MAP_LEN: usize = MAP_SIZE * MAP_SIZE;
const MAP_BORDER: u8 = 28 * 4 + 1;
// Strawberry palette for the captcha map: pink paper, red border, white glyphs.
const MAP_BACKGROUND: u8 = 20 * 4 + 1;
const MAP_FOREGROUND: u8 = 8 * 4 + 2;
// Per-IP authentication guards (in memory, reset on restart).
const IP_FAIL_WINDOW: Duration = Duration::from_secs(300);
const IP_FAIL_LIMIT: usize = 8;
const IP_BLOCK: Duration = Duration::from_secs(600);
const IP_REG_WINDOW: Duration = Duration::from_secs(3600);
const IP_REG_LIMIT: usize = 3;
const GLOBAL_REG_WINDOW: Duration = Duration::from_secs(3600);
const GLOBAL_REG_LIMIT: usize = 30;
const MAX_ACCOUNTS: usize = 5000;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Account {
    username: String,
    password_hash: String,
    registered_at: u64,
    last_login_at: u64,
    last_captcha_at: u64,
    #[serde(default = "default_language")]
    language: String,
}

fn default_language() -> String {
    "zh".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AccountsFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    accounts: BTreeMap<String, Account>,
    #[serde(default)]
    captcha_ips: BTreeMap<String, u64>,
    /// Names whose last successful login came from this exact real IP. Rejoining
    /// from the same address skips the password prompt; a changed IP falls back
    /// to captcha + password.
    #[serde(default)]
    auto_login_ips: BTreeMap<String, String>,
}

impl Default for AccountsFile {
    fn default() -> Self {
        Self {
            version: 1,
            accounts: BTreeMap::new(),
            captcha_ips: BTreeMap::new(),
            auto_login_ips: BTreeMap::new(),
        }
    }
}

fn default_version() -> u32 {
    1
}

#[derive(Clone, Debug)]
enum CaptchaNext {
    Register,
    Login,
}

#[derive(Clone, Debug)]
enum Phase {
    CaptchaPending { next: CaptchaNext },
    RegisterPending,
    LoginPending,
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
    saved_abilities: Option<PlayerAbilities>,
    saved_location: Option<SavedLocation>,
    captcha_failures: u8,
    password_failures: u8,
    real_ip: String,
    username: String,
    last_bar: Instant,
    bar_english: bool,
    chat_block_until: Option<Instant>,
}

#[derive(Clone, Debug)]
struct SavedLocation {
    dimension: String,
    pos: [f64; 3],
    rotation: Option<[f32; 2]>,
}

#[derive(Debug, Default)]
struct IpGuard {
    failures: Vec<Instant>,
    registrations: Vec<Instant>,
    blocked_until: Option<Instant>,
}

#[derive(Debug, Default)]
struct ChatGuard {
    recent: Vec<Instant>,
    long_recent: Vec<Instant>,
}

#[derive(Debug)]
pub struct AuthState {
    accounts: Option<AccountsFile>,
    load_error: Option<String>,
    sessions: HashMap<u128, Session>,
    next_map_id: i32,
    ip_guards: HashMap<String, IpGuard>,
    global_registrations: Vec<Instant>,
    chat_guard: HashMap<u128, ChatGuard>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            accounts: None,
            load_error: None,
            sessions: HashMap::new(),
            next_map_id: MAP_ID_BASE,
            ip_guards: HashMap::new(),
            global_registrations: Vec::new(),
            chat_guard: HashMap::new(),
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

    fn blocked_seconds(&self, ip: &str, now: Instant) -> Option<u64> {
        self.ip_guards
            .get(ip)
            .and_then(|guard| guard.blocked_until)
            .and_then(|until| (until > now).then(|| (until - now).as_secs().max(1)))
    }

    fn record_failure(&mut self, ip: &str, now: Instant) -> Option<u64> {
        let guard = self.ip_guards.entry(ip.to_string()).or_default();
        guard
            .failures
            .retain(|time| now.duration_since(*time) < IP_FAIL_WINDOW);
        guard.failures.push(now);
        if guard.failures.len() >= IP_FAIL_LIMIT {
            guard.failures.clear();
            guard.blocked_until = Some(now + IP_BLOCK);
            return Some(IP_BLOCK.as_secs());
        }
        None
    }

    fn clear_failures(&mut self, ip: &str) {
        if let Some(guard) = self.ip_guards.get_mut(ip) {
            guard.failures.clear();
            guard.blocked_until = None;
        }
    }

    fn check_registration(&mut self, ip: &str, now: Instant) -> Result<(), String> {
        self.global_registrations
            .retain(|time| now.duration_since(*time) < GLOBAL_REG_WINDOW);
        if self.global_registrations.len() >= GLOBAL_REG_LIMIT {
            return Err("当前注册人数过多，请稍后再试。".to_string());
        }
        let guard = self.ip_guards.entry(ip.to_string()).or_default();
        guard
            .registrations
            .retain(|time| now.duration_since(*time) < IP_REG_WINDOW);
        if guard.registrations.len() >= IP_REG_LIMIT {
            return Err("同一 IP 注册过于频繁，请稍后再试。".to_string());
        }
        Ok(())
    }

    fn record_registration(&mut self, ip: &str, now: Instant) {
        let guard = self.ip_guards.entry(ip.to_string()).or_default();
        guard.registrations.push(now);
        self.global_registrations.push(now);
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

fn lock(state: &Mutex<AuthState>) -> std::sync::MutexGuard<'_, AuthState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn style_line(line: &str) -> Text {
    let lower = line.to_ascii_lowercase();
    let bad = [
        "失败",
        "错误",
        "不对",
        "不可用",
        "请先",
        "不存在",
        "过多",
        "超时",
        "已存在",
        "不一致",
    ]
    .iter()
    .any(|word| lower.contains(word));
    let good = ["成功", "正确", "通过", "欢迎回来", "已识别"]
        .iter()
        .any(|word| lower.contains(word));
    // Each kind of auth feedback gets its own colour so a glance tells them apart.
    let (color, bold) = if line.starts_with("❌") || bad {
        (theme::RED, true)
    } else if line.starts_with("✅") || good {
        (theme::GREEN, true)
    } else if line.starts_with("⚠") {
        (theme::ORANGE, true)
    } else if line.starts_with("🍓") {
        (theme::PINK, true)
    } else {
        (theme::CYAN, bold_hint(line))
    };
    theme::t(line, color, bold)
}

fn bold_hint(line: &str) -> bool {
    line.contains("步骤") || line.contains("请输入")
}

fn send(player: PlayerRef, host: &mut dyn ServerHost, line: impl Into<String>) {
    send_styled(player, host, style_line(&line.into()));
}

fn send_styled(player: PlayerRef, host: &mut dyn ServerHost, text: Text) {
    match player.tell(host, text) {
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
            let today = unix_now() / 86_400;
            file.captcha_ips.retain(|_, day| *day + 2 >= today);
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

fn verify_password(password: &str, encoded: &str, username: &str) -> bool {
    if encoded.starts_with("$argon2") {
        let Ok(parsed) = PasswordHash::new(encoded) else {
            return false;
        };
        return Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
    }
    if encoded.starts_with("$2a$") || encoded.starts_with("$2b$") || encoded.starts_with("$2y$") {
        return bcrypt::verify(password, encoded).unwrap_or(false);
    }
    if encoded.len() == 128 && encoded.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        // CatSeedLogin's legacy Crypt.encrypt: a fixed pepper, username and password.
        return catseed_legacy_hash(username, password) == encoded.to_ascii_lowercase();
    }
    false
}

fn catseed_legacy_hash(username: &str, password: &str) -> String {
    let material = format!("ÜÄaeut//&/=I {password}7421€547{username}__+IÄIH§%NK {password}");
    let digest = Sha512::digest(material.as_bytes());
    let mut hex = String::with_capacity(128);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn needs_password_upgrade(encoded: &str) -> bool {
    !encoded.starts_with("$argon2")
}

fn is_reserved_captcha_code(code: &str) -> bool {
    RESERVED_CAPTCHA_COMMANDS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(code))
}

fn generate_captcha() -> Result<String, String> {
    for _ in 0..64 {
        let mut bytes = [0u8; CAPTCHA_LEN];
        getrandom::fill(&mut bytes).map_err(|error| format!("生成验证码失败: {error}"))?;
        let code: String = bytes
            .into_iter()
            .map(|byte| CAPTCHA_CHARSET[usize::from(byte & 31)] as char)
            .collect();
        if !is_reserved_captcha_code(&code) {
            return Ok(code);
        }
    }
    Err("生成验证码失败：可用验证码不足".to_string())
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

fn draw_captcha(code: &str, noise: &[u8; 128]) -> Vec<u8> {
    let mut seed = 0x9E37_79B9u32;
    for byte in noise {
        seed = seed.rotate_left(5) ^ u32::from(*byte);
    }
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut pixels = vec![MAP_BACKGROUND; MAP_LEN];
    let backgrounds = [20 * 4, 20 * 4 + 1, 20 * 4 + 2, 28 * 4 + 1, 29 * 4 + 1, 12 * 4 + 1];
    let decoys = [28 * 4 + 1, 12 * 4 + 1, 22 * 4 + 1, 19 * 4 + 1, 29 * 4 + 1, 14 * 4 + 1];
    let foregrounds = [MAP_FOREGROUND, 8 * 4 + 3, 4 * 4 + 2, 18 * 4 + 2];
    // Noisy, non-uniform background: blocks, stripes and random speckles make
    // the map much harder to OCR while keeping the two bright glyphs legible.
    for y in 0..MAP_SIZE {
        for x in 0..MAP_SIZE {
            let value = next();
            if x < 3 || y < 3 || x >= MAP_SIZE - 3 || y >= MAP_SIZE - 3 {
                pixels[y * MAP_SIZE + x] = if (x + y + (value as usize)) % 3 == 0 {
                    backgrounds[(value as usize >> 3) % backgrounds.len()]
                } else {
                    MAP_BORDER
                };
            } else if value % 5 == 0 {
                pixels[y * MAP_SIZE + x] = backgrounds[(value as usize >> 5) % backgrounds.len()];
            } else if value % 17 == 0 {
                pixels[y * MAP_SIZE + x] = MAP_BORDER;
            }
        }
    }
    // Random stripes and blocks.
    for _ in 0..28 {
        let value = next();
        let color = decoys[(value as usize >> 7) % decoys.len()];
        if value & 1 == 0 {
            let y = 4 + (value as usize >> 9) % (MAP_SIZE - 8);
            let start = (value as usize >> 16) % (MAP_SIZE / 2);
            let len = 18 + ((value as usize >> 20) % 70);
            for x in start..(start + len).min(MAP_SIZE - 4) {
                if x >= 4 {
                    pixels[y * MAP_SIZE + x] = color;
                }
            }
        } else {
            let x = 4 + (value as usize >> 9) % (MAP_SIZE - 8);
            let start = (value as usize >> 16) % (MAP_SIZE / 2);
            let len = 16 + ((value as usize >> 20) % 64);
            for y in start..(start + len).min(MAP_SIZE - 4) {
                if y >= 4 {
                    pixels[y * MAP_SIZE + x] = color;
                }
            }
        }
    }
    for _ in 0..18 {
        let value = next();
        let color = decoys[(value as usize >> 5) % decoys.len()];
        let x = 5 + (value as usize >> 9) % (MAP_SIZE - 16);
        let y = 5 + (value as usize >> 17) % (MAP_SIZE - 16);
        let size = 2 + (value as usize >> 25) % 6;
        for dy in 0..size {
            for dx in 0..size {
                if x + dx < MAP_SIZE - 3 && y + dy < MAP_SIZE - 3 {
                    pixels[(y + dy) * MAP_SIZE + x + dx] = color;
                }
            }
        }
    }
    // Scattered decoy glyphs in low-contrast colours.
    for index in 0..7 {
        let value = next();
        let ch = CAPTCHA_CHARSET[(value as usize >> 4) % CAPTCHA_CHARSET.len()] as char;
        let scale = 4 + ((value as usize >> 12) % 3);
        let origin_x = 6 + ((value as usize >> 16) % (MAP_SIZE - 6 * scale - 12));
        let origin_y = 6 + ((value as usize >> 22) % (MAP_SIZE - 7 * scale - 12));
        draw_glyph(
            &mut pixels,
            ch,
            origin_x,
            origin_y,
            scale,
            decoys[(index + (value as usize >> 8)) % decoys.len()],
            0,
        );
    }
    // The real code: larger, brighter, slightly jittered and sheared.
    let count = code.chars().count().max(1);
    let glyph_width = 5 * 9;
    let gap = 8usize;
    let total_width = glyph_width * count + gap * count.saturating_sub(1);
    let start_x = MAP_SIZE.saturating_sub(total_width) / 2;
    let start_y = (MAP_SIZE.saturating_sub(7 * 9)) / 2;
    for (index, ch) in code.chars().enumerate() {
        let value = next();
        let scale = 8 + (value as usize % 3);
        let origin_x = start_x + index * (glyph_width + gap) + (value as usize >> 5) % 3;
        let origin_y = start_y + ((value as usize >> 9) % 7).saturating_sub(3);
        let color = foregrounds[(value as usize >> 14) % foregrounds.len()];
        let shear = ((value as usize >> 18) % 5).saturating_sub(2);
        draw_glyph(&mut pixels, ch, origin_x, origin_y, scale, color, shear);
    }
    // Fine interference over the glyphs: thin dashed lines and sparse dots.
    for _ in 0..24 {
        let value = next();
        let _color = backgrounds[(value as usize >> 6) % backgrounds.len()];
        let x0 = 4 + (value as usize >> 10) % (MAP_SIZE - 8);
        let y0 = 4 + (value as usize >> 16) % (MAP_SIZE - 8);
        let len = 10 + ((value as usize >> 22) % 36);
        for step in 0..len {
            let x = x0 + step;
            let y = y0 + (step / 3) % 3;
            if x < MAP_SIZE - 3 && y < MAP_SIZE - 3 {
                if (value as usize + step) % 4 == 0 {
                    pixels[y * MAP_SIZE + x] = MAP_BORDER;
                }
            }
        }
    }
    for _ in 0..700 {
        let value = next();
        let x = 3 + (value as usize >> 7) % (MAP_SIZE - 6);
        let y = 3 + (value as usize >> 15) % (MAP_SIZE - 6);
        pixels[y * MAP_SIZE + x] = decoys[(value as usize >> 24) % decoys.len()];
    }
    pixels
}

fn draw_glyph(
    pixels: &mut [u8],
    ch: char,
    origin_x: usize,
    origin_y: usize,
    scale: usize,
    color: u8,
    shear: usize,
) {
    let rows = glyph(ch);
    for (row_index, row) in rows.iter().enumerate() {
        let shift = if shear == 0 {
            0
        } else {
            ((row_index as isize - 3) * shear as isize / 2).max(0) as usize
        };
        for col in 0..5 {
            if row & (1 << (4 - col)) != 0 {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = origin_x + shift + col * scale + dx;
                        let y = origin_y + row_index * scale + dy;
                        if x < MAP_SIZE - 3 && y < MAP_SIZE - 3 && x >= 3 && y >= 3 {
                            pixels[y * MAP_SIZE + x] = color;
                        }
                    }
                }
            }
        }
    }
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
    let mut noise = [0u8; 128];
    getrandom::fill(&mut noise).map_err(|error| format!("生成噪声失败: {error}"))?;
    let colors = draw_captcha(&code, &noise);
    let map_id = state.allocate_map_id();
    let mut stack = map_stack(host, map_id)?;
    let map_name = theme::t("🍓 花式生存 · 地图", theme::PINK, true);
    let map_lore = [theme::t(
        "看地图上的 2 位字符 · 输入 /c <字符> 或 /1A",
        theme::CYAN,
        false,
    )];
    if let Err(error) = stack.set_display(host, Some(&map_name), &map_lore) {
        log::warn!(
            "auth: could not name captcha map for {}: {error:?}",
            player.uuid()
        );
    }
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
    if !player.send_map(host, map_id, &colors) {
        let _ = player.set_inventory_slot(host, MAP_SLOT, None);
        return Err("发送验证码地图失败".to_string());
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

fn restore_abilities(host: &mut dyn ServerHost, player: PlayerRef, saved: Option<PlayerAbilities>) {
    if let Some(abilities) = saved {
        if !player.set_abilities(host, abilities) {
            log::warn!("auth: could not restore abilities for {}", player.uuid());
        }
        let _ = player
            .entity()
            .set_invulnerable(host, abilities.invulnerable);
    }
}

fn grant_flight(host: &mut dyn ServerHost, player: PlayerRef, saved: Option<PlayerAbilities>) {
    let Some(mut abilities) = saved.or_else(|| player.abilities(host)) else {
        return;
    };
    abilities.may_fly = true;
    abilities.flying = true;
    if !player.set_abilities(host, abilities) {
        log::warn!("auth: could not grant flight to {}", player.uuid());
    }
    let _ = player
        .entity()
        .set_invulnerable(host, abilities.invulnerable);
}

fn lock_unauthenticated(host: &mut dyn ServerHost, player: PlayerRef) {
    let _ = player.entity().set_invulnerable(host, true);
    if let Some(mut abilities) = player.abilities(host) {
        abilities.invulnerable = true;
        abilities.may_fly = false;
        abilities.flying = false;
        if !player.set_abilities(host, abilities) {
            log::warn!("auth: could not lock abilities for {}", player.uuid());
        }
    }
}

fn spawn_position(host: &mut dyn ServerHost, player: PlayerRef) -> Option<([f64; 3], [f32; 2])> {
    let level = player.level(host)?;
    let data = level.respawn_data(host)?;
    Some((
        [
            f64::from(data.pos[0]) + 0.5,
            f64::from(data.pos[1]),
            f64::from(data.pos[2]) + 0.5,
        ],
        [data.yaw, data.pitch],
    ))
}

fn teleport_to_spawn(host: &mut dyn ServerHost, player: PlayerRef) -> bool {
    let Some((pos, rotation)) = spawn_position(host, player) else {
        return false;
    };
    player
        .entity()
        .teleport_to_level(host, "minecraft:overworld", pos, Some(rotation))
}

fn restore_location(host: &mut dyn ServerHost, player: PlayerRef, saved: Option<SavedLocation>) {
    if let Some(saved) = saved {
        if !player
            .entity()
            .teleport_to_level(host, &saved.dimension, saved.pos, saved.rotation)
        {
            log::warn!("auth: could not restore location for {}", player.uuid());
        }
    }
}

fn take_restore_parts(
    session: &mut Session,
) -> (
    Option<Vec<(u32, ItemStack)>>,
    Option<Option<ItemStack>>,
    Option<usize>,
    Option<PlayerAbilities>,
    Option<SavedLocation>,
) {
    session.map_id = None;
    session.code = None;
    (
        session.saved_inventory.take(),
        session.saved_slot.take(),
        session.saved_selected.take(),
        session.saved_abilities.take(),
        session.saved_location.take(),
    )
}

/// The player's saved interface language ("zh" or "en"); unknown names default to Chinese.
pub(crate) fn language_of(state: &Mutex<AuthState>, name: &str) -> String {
    let state = lock(state);
    state
        .accounts
        .as_ref()
        .and_then(|accounts| accounts.accounts.get(&normalize_name(name)))
        .map(|account| account.language.clone())
        .filter(|language| language == "en" || language == "zh")
        .unwrap_or_else(|| "zh".to_string())
}

/// Toggle a registered player's menu language and persist it in accounts.json.
pub(crate) fn toggle_language(
    state: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<String, String> {
    let mut state = lock(state);
    ensure_accounts(host, &mut state);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    let Some(mut next) = state.accounts.clone() else {
        return Err("账号数据不可用 / Account data is unavailable".to_string());
    };
    let Some(account) = next.accounts.get_mut(&normalize_name(name)) else {
        return Err("账号数据不存在 / Account not found".to_string());
    };
    account.language = if account.language == "en" {
        "zh".to_string()
    } else {
        "en".to_string()
    };
    let language = account.language.clone();
    save_accounts(host, &next)?;
    state.accounts = Some(next);
    Ok(language)
}

pub(crate) fn is_authenticated(state: &Mutex<AuthState>, uuid: u128) -> bool {
    let state = lock(state);
    state
        .sessions
        .get(&uuid)
        .is_some_and(|session| matches!(session.phase, Phase::Authenticated))
}

pub fn player_logged_in(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut PlayerLoggedInEvent<'_>,
    trusted_ip: Option<String>,
) {
    let Some(player) = host.player(event.player) else {
        log::warn!("auth: player {} is unavailable during login", event.name);
        return;
    };
    let address = player.address(host).unwrap_or_default();
    let real_ip = trusted_ip
        .clone()
        .unwrap_or_else(|| crate::real_ip::viaproxy_ip(event.name, &address));
    let trusted_bedrock = trusted_ip.is_some();
    let key = normalize_name(event.name);

    if trusted_bedrock {
        let mut state = lock(auth);
        ensure_accounts(host, &mut state);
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
                restore_abilities(host, player, old.saved_abilities);
                restore_location(host, player, old.saved_location);
                state = lock(auth);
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
                    saved_abilities: None,
                    saved_location: None,
                    captcha_failures: 0,
                    password_failures: 0,
                    real_ip,
                    username: event.name.to_string(),
                last_bar: Instant::now(),
                bar_english: false,
                chat_block_until: Some(Instant::now() + CHAT_BLOCK_AFTER_LOGIN),
                },
            );
            drop(state);
            grant_flight(host, player, None);
            crate::menu::give_clock(host, player);
            announce_join(host, player);
            send(player, host, "Floodgate 身份验证通过，欢迎进入服务器。");
            return;
        }
    }

    let mut state = lock(auth);
    ensure_accounts(host, &mut state);
    if let Some(seconds) = state.blocked_seconds(&real_ip, Instant::now()) {
        drop(state);
        let _ = player.disconnect(
            host,
            theme::t(
                format!("🍓 尝试次数过多，请 {} 分钟后再试", (seconds + 59) / 60),
                theme::RED,
                true,
            ),
        );
        return;
    }
    if let Some(old) = state.sessions.remove(&event.player) {
        drop(state);
        restore_inventory(
            host,
            player,
            old.saved_inventory,
            old.saved_slot,
            old.saved_selected,
        );
        restore_abilities(host, player, old.saved_abilities);
        restore_location(host, player, old.saved_location);
        state = lock(auth);
    }
    let previous_ip = state
        .accounts
        .as_ref()
        .and_then(|accounts| accounts.auto_login_ips.get(&key).cloned());
    let auto_login = state.accounts.as_ref().is_some_and(|accounts| {
        accounts.accounts.contains_key(&key)
            && accounts
                .auto_login_ips
                .get(&key)
                .is_some_and(|ip| ip == &real_ip)
    });
    let ip_changed = previous_ip.as_ref().is_some_and(|ip| ip != &real_ip);
    if auto_login {
        if let Some(old) = state.sessions.remove(&event.player) {
            drop(state);
            restore_inventory(
                host,
                player,
                old.saved_inventory,
                old.saved_slot,
                old.saved_selected,
            );
            restore_abilities(host, player, old.saved_abilities);
            restore_location(host, player, old.saved_location);
            state = lock(auth);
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
                saved_abilities: None,
                saved_location: None,
                captcha_failures: 0,
                password_failures: 0,
                real_ip,
                username: event.name.to_string(),
            last_bar: Instant::now(),
            bar_english: false,
            chat_block_until: Some(Instant::now() + CHAT_BLOCK_AFTER_LOGIN),
            },
        );
        drop(state);
        grant_flight(host, player, None);
        crate::menu::give_clock(host, player);
        announce_join(host, player);
        send(
            player,
            host,
            "✅ 已识别本机登录会话（IP 未变），自动登录成功。",
        );
        return;
    }
    let saved_location = player
        .dimension(host)
        .zip(player.entity().position(host))
        .map(|(dimension, pos)| SavedLocation {
            dimension: dimension.to_string(),
            pos,
            rotation: player.entity().rotation(host),
        });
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
    let saved_abilities = player.abilities(host);
    let today = unix_now() / 86_400;
    let account_exists = state
        .accounts
        .as_ref()
        .is_some_and(|accounts| accounts.accounts.contains_key(&key));
    let captcha_done_today = state
        .accounts
        .as_ref()
        .is_some_and(|accounts| accounts.captcha_ips.get(&real_ip) == Some(&today));
    let phase = if captcha_done_today {
        if account_exists {
            Phase::LoginPending
        } else {
            Phase::RegisterPending
        }
    } else {
        Phase::CaptchaPending {
            next: if account_exists {
                CaptchaNext::Login
            } else {
                CaptchaNext::Register
            },
        }
    };
    state.sessions.insert(
        event.player,
        Session {
            phase: phase.clone(),
            deadline: Instant::now() + SESSION_TIMEOUT,
            map_id: None,
            code: None,
            saved_inventory,
            saved_slot: None,
            saved_selected,
            saved_abilities,
            saved_location,
            captcha_failures: 0,
            password_failures: 0,
            real_ip: real_ip.clone(),
            username: event.name.to_string(),
        last_bar: Instant::now(),
        bar_english: false,
        chat_block_until: None,
        },
    );
    let load_error = state.load_error.clone();
    drop(state);

    lock_unauthenticated(host, player);
    let _ = teleport_to_spawn(host, player);

    if ip_changed {
        send_styled(
            player,
            host,
            theme::t("⚠ 检测到异地登录，已验证后自动返回原先位置。", theme::ORANGE, true),
        );
    }

    if let Some(error) = load_error {
        send(
            player,
            host,
            format!("账号数据不可用，请联系管理员：{error}"),
        );
        return;
    }
    let prompt = step_prompt(&phase, false);
    match phase {
        Phase::CaptchaPending { next: _ } => {
            let mut state = lock(auth);
            if let Err(error) = issue_captcha(host, player, &mut state, event.player) {
                log::error!("auth: {error}");
                tell(player, host, "❌ 发送验证码地图失败，请稍后重试。");
            } else {
                drop(state);
                let _ = player.title_times(host, 10, 180, 20);
                let _ = player.title(host, theme::t("🍓 花式生存", theme::PINK, true));
                let _ = player.subtitle(
                    host,
                    theme::t("看第 9 格地图 · 输入 2 位验证码", theme::GOLD, true),
                );
                if let Some(text) = prompt {
                    actionbar(player, host, text);
                }
            }
        }
        Phase::RegisterPending | Phase::LoginPending => {
            if let Some(text) = prompt {
                actionbar(player, host, text);
            }
        }
        Phase::Authenticated => {}
    }
}

pub fn player_logged_out(
    auth: &Mutex<AuthState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerLoggedOutEvent<'_>,
) {
    let mut state = lock(auth);
    state.sessions.remove(&event.player);
}

pub fn player_leaving(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut PlayerLeavingEvent<'_>,
) {
    let authenticated = lock(auth)
        .sessions
        .get(&event.player)
        .is_some_and(|session| matches!(session.phase, Phase::Authenticated));
    if authenticated {
        let line = theme::t("[-] ", theme::RED, true)
            .append(theme::t(event.name, theme::WHITE, false));
        if let Err(error) = host.messages().broadcast(line) {
            log::warn!("auth: leave broadcast failed: {error}");
        }
    }
    let (saved_inventory, saved_slot, saved_selected, saved_abilities, saved_location) = {
        let mut state = lock(auth);
        state.chat_guard.remove(&event.player);
        let Some(session) = state.sessions.get_mut(&event.player) else {
            return;
        };
        take_restore_parts(session)
    };
    if let Some(player) = host.player(event.player) {
        restore_location(host, player, saved_location);
        restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
        restore_abilities(host, player, saved_abilities);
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
        let state = lock(auth);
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
        let (saved_inventory, saved_slot, saved_selected, saved_abilities, saved_location) = {
            let mut state = lock(auth);
            let Some(session) = state.sessions.remove(&uuid) else {
                continue;
            };
            let mut session = session;
            take_restore_parts(&mut session)
        };
        if let Some(player) = host.player(uuid) {
            restore_location(host, player, saved_location);
            restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
            restore_abilities(host, player, saved_abilities);
            match player.disconnect(
                host,
                theme::t("🍓 登录超时，请重新连接完成验证", theme::RED, true),
            ) {
                Ok(true) => {}
                Ok(false) => log::warn!("auth: timeout disconnect returned false for {uuid}"),
                Err(error) => log::warn!("auth: timeout disconnect failed for {uuid}: {error}"),
            }
        }
    }
    // Keep the current login step visible in the action bar (the client fades it).
    let due_prompts: Vec<(u128, Text)> = {
        let mut state = lock(auth);
        let now = Instant::now();
        state
            .sessions
            .iter_mut()
            .filter_map(|(uuid, session)| {
                if now.duration_since(session.last_bar) < Duration::from_secs(6) {
                    return None;
                }
                session.bar_english = !session.bar_english;
                let text = step_prompt(&session.phase, session.bar_english)?;
                session.last_bar = now;
                Some((*uuid, text))
            })
            .collect()
    };
    for (uuid, text) in due_prompts {
        if let Some(player) = host.player(uuid) {
            actionbar(player, host, text);
        }
    }
    // Do not re-teleport pending players every tick: a server position packet
    // resets the client camera, which made the captcha map impossible to turn
    // toward. They are teleported once on join and kept invulnerable/locked in
    // the login handler; rotation and movement stay under the client's control.
}

pub fn player_move(
    auth: &Mutex<AuthState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerMoveEvent,
) -> Flow {
    if is_authenticated(auth, event.player) {
        return Flow::Continue;
    }
    // Freeze position but let the client turn its head, so the held captcha map stays readable.
    event.to = event.from;
    Flow::Continue
}

fn is_captcha_phase(auth: &Mutex<AuthState>, uuid: u128) -> bool {
    let state = lock(auth);
    state
        .sessions
        .get(&uuid)
        .is_some_and(|session| matches!(session.phase, Phase::CaptchaPending { .. }))
}

fn announce_join(host: &mut dyn ServerHost, player: PlayerRef) {
    if let Some(name) = player.name(host) {
        let line = theme::t("[+] ", theme::GREEN, true)
            .append(theme::t(name, theme::WHITE, false));
        if let Err(error) = host.messages().broadcast(line) {
            log::warn!("auth: join broadcast failed: {error}");
        }
    }
}

/// Replace the engine's English join/leave chat with the bundle's `[+]`/`[-]` lines.
/// Those are broadcast only after a successful login, so pending players never leak out.
pub fn broadcast_message(_auth: &Mutex<AuthState>, event: &mut BroadcastMessageEvent<'_>) -> Flow {
    let line = event.line.plain();
    if line.ends_with(" joined the game") || line.ends_with(" left the game") {
        event.cancelled = true;
        return Flow::Cancel;
    }
    Flow::Continue
}

fn contains_blocked_link(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("http://") || lower.contains("https://") || lower.contains("www.") {
        return true;
    }
    let suffixes = [
        "com", "net", "org", "cn", "xyz", "top", "io", "gg", "me", "cc", "tv", "shop",
        "vip", "link", "site", "online", "club", "ru", "su", "tk", "ml", "ga", "cf", "gq",
        "dev", "app", "live", "fun", "icu", "buzz", "info", "biz", "pro", "mobi", "asia",
        "name", "wang", "xin", "ltd", "store", "tech", "space", "website", "host", "cloud",
    ];
    for token in lower.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ',' | '，'
                    | '。'
                    | ';'
                    | '；'
                    | '!'
                    | '！'
                    | '?'
                    | '？'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | '|'
                    | '/'
                    | '\\'
                    | '"'
                    | '\''
            )
    }) {
        let token = token.trim_matches(|c: char| matches!(c, '.' | '-' | '_'));
        let Some(dot) = token.rfind('.') else {
            continue;
        };
        let suffix = &token[dot + 1..];
        if suffixes.contains(&suffix) {
            return true;
        }
    }
    false
}

fn contains_ascii_word(haystack: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(found) = haystack[start..].find(word) {
        let index = start + found;
        let before_ok = haystack[..index]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = index + word.len();
        let after_ok = haystack[after..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = index + word.len();
    }
    false
}

fn contains_abuse(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const ZH: &[&str] = &[
        "傻逼", "傻b", "煞笔", "操你妈", "草泥马", "你妈死了", "去死", "脑残", "智障",
        "狗东西", "畜生", "杂种", "贱人", "婊子", "强奸", "色情", "约炮", "代练", "卖挂",
        "出售外挂", "低价出", "加群", "加qq", "加微信", "vx", "v信", "刷金币", "免费领",
        "点击链接",
    ];
    const EN: &[&str] = &[
        "fuck", "shit", "bitch", "asshole", "cunt", "nigger", "nigga", "retard", "whore",
        "slut", "motherfucker", "faggot", "dick",
    ];
    ZH.iter().any(|word| lower.contains(word))
        || EN.iter().any(|word| contains_ascii_word(&lower, word))
}

pub fn server_chat(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut ServerChatEvent<'_>,
) -> Flow {
    if is_authenticated(auth, event.player) {
        let blocked_until = lock(auth)
            .sessions
            .get(&event.player)
            .and_then(|session| session.chat_block_until);
        if blocked_until.is_some_and(|until| Instant::now() < until) {
            event.cancelled = true;
            if let Some(player) = host.player(event.player) {
                tell(player, host, "登录后 3 秒内暂不能聊天，请稍候。");
            }
            return Flow::Cancel;
        }
        let raw = event.raw_text.trim().to_string();
        let blocked = {
            let mut state = lock(auth);
            let now = Instant::now();
            let guard = state.chat_guard.entry(event.player).or_default();
            guard
                .recent
                .retain(|at| now.duration_since(*at) <= CHAT_SPAM_WINDOW);
            guard
                .long_recent
                .retain(|at| now.duration_since(*at) <= CHAT_LONG_WINDOW);
            guard.recent.push(now);
            if raw.chars().count() >= CHAT_LONG_LEN {
                guard.long_recent.push(now);
            }
            guard.recent.len() > CHAT_SPAM_LIMIT
                || guard.long_recent.len() > CHAT_LONG_LIMIT
                || contains_blocked_link(&raw)
                || contains_abuse(&raw)
        };
        if blocked {
            event.cancelled = true;
            if let Some(player) = host.player(event.player) {
                let name = player.name(host).unwrap_or_default();
                let line = theme::t("[仅自己可见] ", theme::ORANGE, true)
                    .append(theme::t(format!("<{name}> {raw}"), theme::WHITE, false));
                let _ = player.tell(host, line);
            }
            return Flow::Cancel;
        }
        return Flow::Continue;
    }
    event.cancelled = true;
    if is_captcha_phase(auth, event.player) {
        if let Some(player) = host.player(event.player) {
            let raw = event.raw_text.trim();
            let lowered = raw.to_ascii_lowercase();
            let input = if let Some(rest) = lowered.strip_prefix("c ") {
                &raw[raw.len() - rest.len()..]
            } else if let Some(rest) = lowered.strip_prefix("captcha ") {
                &raw[raw.len() - rest.len()..]
            } else if raw.len() == CAPTCHA_LEN + 1 && raw.as_bytes()[0].eq_ignore_ascii_case(&b'c')
            {
                &raw[1..]
            } else {
                raw
            };
            handle_captcha_input(auth, host, player, input);
        }
    } else {
        // Keep chat completely quiet: the action bar already carries the current step.
        event.cancelled = true;
    }
    Flow::Cancel
}

fn command_root(command: &str) -> &str {
    command
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("")
}

fn is_auth_command(root: &str) -> bool {
    matches!(
        root,
        "login"
            | "l"
            | "register"
            | "reg"
            | "r"
            | "captcha"
            | "c"
            | "cp"
            | "changepassword"
            | "unregister"
            | "delaccount"
    )
}

fn chat_block_active(auth: &Mutex<AuthState>, uuid: u128) -> bool {
    lock(auth)
        .sessions
        .get(&uuid)
        .and_then(|session| session.chat_block_until)
        .is_some_and(|until| Instant::now() < until)
}

fn is_chat_output_command(root: &str) -> bool {
    matches!(
        root,
        "say" | "me" | "msg" | "tell" | "w" | "teammsg" | "tm" | "tellraw"
    )
}

pub fn player_command(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut PlayerCommandEvent<'_>,
) -> Flow {
    let root = command_root(event.command);
    if is_authenticated(auth, event.player) {
        if is_chat_output_command(root) && chat_block_active(auth, event.player) {
            event.cancelled = true;
            event
                .replies
                .push(Text::literal("登录后 3 秒内暂不能聊天，请稍候。"));
            return Flow::Cancel;
        }
        return Flow::Continue;
    }
    if is_auth_command(root) {
        return Flow::Continue;
    }
    if is_captcha_phase(auth, event.player)
        && root.chars().count() == CAPTCHA_LEN
        && root.chars().all(|c| c.is_ascii_alphanumeric())
        && !is_reserved_captcha_code(root)
    {
        if let Some(player) = host.player(event.player) {
            handle_captcha_input(auth, host, player, root);
        }
        event.cancelled = true;
        return Flow::Cancel;
    }
    event.cancelled = true;
    event.replies.push(Text::literal(
        "请先输入图片验证码，然后使用 /reg <密码> 或 /login <密码>。",
    ));
    Flow::Cancel
}

/// Delete a registered account by game name. Shared by the OP command and the
/// panel/console `unregister` shortcut; the account and its same-IP auto-login
/// entry are removed atomically.
fn remove_account(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    target: &str,
) -> Result<String, String> {
    let mut state = lock(auth);
    ensure_accounts(host, &mut state);
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    let Some(mut next) = state.accounts.clone() else {
        return Err("账号数据不可用 / Account data is unavailable".to_string());
    };
    let key = normalize_name(target);
    let Some(account) = next.accounts.remove(&key) else {
        return Err(format!("未找到账号 / Account not found: {target}"));
    };
    next.auto_login_ips.remove(&key);
    save_accounts(host, &next)?;
    state.accounts = Some(next);
    Ok(account.username)
}

fn handle_unregister(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
    permission: u8,
) {
    if permission < 2 {
        tell(player, host, "只有 OP 可以取消玩家注册。 / Only OPs can unregister players.");
        return;
    }
    if args.len() != 1 {
        tell(player, host, "用法：/unregister <玩家> / Usage: /unregister <player>");
        return;
    }
    match remove_account(auth, host, args[0]) {
        Ok(name) => send(player, host, &format!("✅ 已取消注册 / Unregistered: {name}")),
        Err(error) => tell(player, host, &format!("❌ {error}")),
    }
}

/// Panel console shortcut: `unregister <player>` and `delaccount <player>`.
/// Console/RCON runs at permission 4; the normal player command path cannot be
/// used from the panel because it is not a player command.
pub fn console_command(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut mod_api::ConsoleCommandEvent<'_>,
) -> Flow {
    let line = event.line.trim();
    let mut parts = line.split_whitespace();
    let root = parts.next().unwrap_or("");
    if !matches!(root, "unregister" | "delaccount") {
        return Flow::Continue;
    }
    event.cancelled = true;
    let args: Vec<&str> = parts.collect();
    if args.len() != 1 {
        log::warn!("[accounts] 用法 / usage: {root} <player>");
        return Flow::Cancel;
    }
    match remove_account(auth, host, args[0]) {
        Ok(name) => log::info!("[accounts] 已取消注册 / unregistered: {name}"),
        Err(error) => log::warn!("[accounts] {error}"),
    }
    Flow::Cancel
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.extend([
        Command::new("login <password:word>"),
        Command::new("l <password:word>"),
        Command::new("register <password:word> [confirm:word]"),
        Command::new("reg <password:word> [confirm:word]"),
        Command::new("r <password:word> [confirm:word]"),
        Command::new("captcha <code:word>"),
        Command::new("c <code:word>"),
        Command::new("cp <old:word> <new:word>"),
        Command::new("changepassword <old:word> <new:word>"),
        Command::op("unregister <player:word>", 2),
        Command::op("delaccount <player:word>", 2),
    ]);
}

fn actionbar(player: PlayerRef, host: &mut dyn ServerHost, text: Text) {
    match player.action_bar(host, text) {
        Ok(true) => {}
        Ok(false) => log::warn!(
            "auth: player {} was offline while sending an action bar",
            player.uuid()
        ),
        Err(error) => log::warn!(
            "auth: could not send action bar to {}: {error}",
            player.uuid()
        ),
    }
}

fn tell(player: PlayerRef, host: &mut dyn ServerHost, message: &str) {
    // Auth errors and prompts go to the action bar instead of flooding chat.
    actionbar(player, host, style_line(message));
}

fn step_prompt(phase: &Phase, english: bool) -> Option<Text> {
    let (label, command) = match phase {
        Phase::CaptchaPending { .. } => {
            if english {
                ("Step 1/2 · Captcha: map slot 9 · ", "/c <code> or /1A")
            } else {
                ("步骤 1/2 · 验证码：看第9格地图 · ", "/c <字符> 或 /1A")
            }
        }
        Phase::LoginPending => {
            if english {
                ("Step 2/2 · Login: ", "/login <password>")
            } else {
                ("步骤 2/2 · 登录：", "/login <密码>")
            }
        }
        Phase::RegisterPending => {
            if english {
                ("Step 2/2 · Register: ", "/reg <password>")
            } else {
                ("步骤 2/2 · 注册：", "/reg <密码>")
            }
        }
        Phase::Authenticated => return None,
    };
    Some(
        theme::t(label, theme::CYAN, true)
            .append(theme::t(command, theme::GOLD, true)),
    )
}

fn handle_login(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 1 {
        tell(player, host, "用法：/login <密码> 或 /l <密码>");
        return;
    }
    let uuid = player.uuid();
    let name = player.name(host).unwrap_or_default();
    let key = normalize_name(&name);
    let now = unix_now();
    let password_hash = {
        let state = lock(auth);
        let Some(session) = state.sessions.get(&uuid) else {
            tell(player, host, "登录会话已失效，请重新连接。");
            return;
        };
        match session.phase {
            Phase::Authenticated => {
                tell(player, host, "你已经登录。");
                return;
            }
            Phase::CaptchaPending { .. } => {
                tell(
                    player,
                    host,
                    "⚠ 请先看地图并输入 2 位验证码（直接输入或 /c <字符>），然后再登录。",
                );
                return;
            }
            Phase::RegisterPending => {
                tell(
                    player,
                    host,
                    "⚠ 该账户尚未注册，请改用 /reg <密码> 或 /r <密码>。",
                );
                return;
            }
            Phase::LoginPending => {}
        }
        let Some(accounts) = &state.accounts else {
            tell(player, host, "账号数据不可用，请联系管理员。");
            return;
        };
        let Some(account) = accounts.accounts.get(&key) else {
            tell(player, host, "账号数据不存在，请重新连接。");
            return;
        };
        account.password_hash.clone()
    };

    if !verify_password(args[0], &password_hash, &name) {
        let mut state = lock(auth);
        let (ip, remaining) = {
            let Some(session) = state.sessions.get_mut(&uuid) else {
                return;
            };
            session.password_failures = session.password_failures.saturating_add(1);
            (
                session.real_ip.clone(),
                PASSWORD_FAIL_LIMIT.saturating_sub(session.password_failures),
            )
        };
        let blocked = state.record_failure(&ip, Instant::now());
        if let Some(seconds) = blocked {
            drop(state);
            let _ = player.disconnect(
                host,
                theme::t(
                    format!("🍓 尝试次数过多，请 {} 分钟后再试", (seconds + 59) / 60),
                    theme::RED,
                    true,
                ),
            );
        } else if remaining == 0 {
            drop(state);
            let _ = player.disconnect(
                host,
                theme::t("🍓 密码错误次数过多，请重新连接后再试", theme::RED, true),
            );
        } else {
            drop(state);
            tell(
                player,
                host,
                &format!("❌ 密码不对，还可尝试 {remaining} 次"),
            );
        }
        return;
    }

    let mut state = lock(auth);
    let Some(mut next) = state.accounts.clone() else {
        tell(player, host, "账号数据不可用，请联系管理员。");
        return;
    };
    let Some(real_ip) = state
        .sessions
        .get(&uuid)
        .map(|session| session.real_ip.clone())
    else {
        return;
    };
    let today = now / 86_400;
    if let Some(entry) = next.accounts.get_mut(&key) {
        entry.last_login_at = now;
        entry.last_captcha_at = now;
        if needs_password_upgrade(&entry.password_hash) {
            match hash_password(args[0]) {
                Ok(upgraded) => entry.password_hash = upgraded,
                Err(error) => log::warn!("auth: could not upgrade legacy password hash: {error}"),
            }
        }
    } else {
        tell(player, host, "账号数据不存在，请重新连接。");
        return;
    }
    next.auto_login_ips.insert(key.clone(), real_ip.clone());
    next.captcha_ips.insert(real_ip.clone(), today);
    if let Err(error) = save_accounts(host, &next) {
        log::error!("auth: {error}");
        tell(player, host, "保存登录状态失败，请稍后重试。");
        return;
    }
    state.accounts = Some(next);
    state.clear_failures(&real_ip);
    let Some(session) = state.sessions.get_mut(&uuid) else {
        return;
    };
    if !matches!(session.phase, Phase::LoginPending) {
        return;
    }
    let saved_inventory = session.saved_inventory.take();
    let saved_slot = session.saved_slot.take();
    let saved_selected = session.saved_selected.take();
    let saved_abilities = session.saved_abilities.take();
    let saved_location = session.saved_location.take();
    session.phase = Phase::Authenticated;
    session.password_failures = 0;
    session.captcha_failures = 0;
    session.code = None;
    session.map_id = None;
    session.chat_block_until = Some(Instant::now() + CHAT_BLOCK_AFTER_LOGIN);
    drop(state);
    restore_location(host, player, saved_location);
    restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
    grant_flight(host, player, saved_abilities);
    crate::menu::give_clock(host, player);
    announce_join(host, player);
    let msg = theme::t(format!("✅ 登录成功 · 欢迎回来，{name}"), theme::GREEN, true)
        .append(Text::literal("\n"))
        .append(theme::footer());
    send_styled(player, host, msg);
}

fn handle_register(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.is_empty() || args.len() > 2 {
        tell(
            player,
            host,
            "用法：/reg <密码> 或 /r <密码>（也可再带一次确认密码）",
        );
        return;
    }
    if args.len() == 2 && args[0] != args[1] {
        tell(player, host, "两次输入的密码不一致。");
        return;
    }
    let password = args[0].to_string();
    let uuid = player.uuid();
    let name = player.name(host).unwrap_or_default();
    let key = normalize_name(&name);
    let now = unix_now();
    let real_ip = {
        let mut state = lock(auth);
        if state.load_error.is_some() {
            tell(player, host, "账号数据不可用，请联系管理员。");
            return;
        }
        let Some(session) = state.sessions.get(&uuid) else {
            tell(player, host, "登录会话已失效，请重新连接。");
            return;
        };
        match session.phase {
            Phase::CaptchaPending { .. } => {
                tell(
                    player,
                    host,
                    "⚠ 请先看地图并输入 2 位验证码（直接输入或 /c <字符>），然后再注册。",
                );
                return;
            }
            Phase::LoginPending => {
                tell(
                    player,
                    host,
                    "⚠ 账户已注册 / Account exists：/login <密码/password> 或 /l；换名请换游戏名 / or change your game name.",
                );
                return;
            }
            Phase::Authenticated => {
                tell(player, host, "你已经登录。");
                return;
            }
            Phase::RegisterPending => {}
        }
        if state
            .accounts
            .as_ref()
            .is_some_and(|accounts| accounts.accounts.contains_key(&key))
        {
            tell(player, host, "⚠ 账户已注册 / Account exists：/login <密码/password>；换名请换游戏名 / or change your game name.");
            return;
        }
        if state
            .accounts
            .as_ref()
            .is_some_and(|accounts| accounts.accounts.len() >= MAX_ACCOUNTS)
        {
            tell(player, host, "服务器账号数量已达上限，请联系管理员。");
            return;
        }
        let ip = session.real_ip.clone();
        if let Err(error) = state.check_registration(&ip, Instant::now()) {
            tell(player, host, &error);
            return;
        }
        ip
    };
    let hash = match hash_password(&password) {
        Ok(hash) => hash,
        Err(error) => {
            tell(player, host, &error);
            return;
        }
    };
    let mut state = lock(auth);
    let Some(mut next) = state.accounts.clone() else {
        tell(player, host, "账号数据不可用，请联系管理员。");
        return;
    };
    if next.accounts.contains_key(&key) {
        tell(player, host, "⚠ 账户已注册 / Account exists：/login <密码/password>；换名请换游戏名 / or change your game name.");
        return;
    }
    if next.accounts.len() >= MAX_ACCOUNTS {
        tell(player, host, "服务器账号数量已达上限，请联系管理员。");
        return;
    }
    {
        let Some(session) = state.sessions.get(&uuid) else {
            return;
        };
        if !matches!(session.phase, Phase::RegisterPending) {
            return;
        }
    }
    if let Err(error) = state.check_registration(&real_ip, Instant::now()) {
        tell(player, host, &error);
        return;
    }
    let today = now / 86_400;
    next.auto_login_ips.insert(key.clone(), real_ip.clone());
    next.captcha_ips.insert(real_ip.clone(), today);
    next.accounts.insert(
        key.clone(),
        Account {
            username: name.clone(),
            password_hash: hash,
            registered_at: now,
            last_login_at: now,
            last_captcha_at: now,
            language: "zh".to_string(),
        },
    );
    if let Err(error) = save_accounts(host, &next) {
        log::error!("auth: {error}");
        tell(player, host, "保存账号失败，请稍后重试。");
        return;
    }
    state.accounts = Some(next);
    state.record_registration(&real_ip, Instant::now());
    state.clear_failures(&real_ip);
    let Some(session) = state.sessions.get_mut(&uuid) else {
        return;
    };
    let saved_inventory = session.saved_inventory.take();
    let saved_slot = session.saved_slot.take();
    let saved_selected = session.saved_selected.take();
    let saved_abilities = session.saved_abilities.take();
    let saved_location = session.saved_location.take();
    session.phase = Phase::Authenticated;
    session.password_failures = 0;
    session.captcha_failures = 0;
    session.code = None;
    session.map_id = None;
    session.chat_block_until = Some(Instant::now() + CHAT_BLOCK_AFTER_LOGIN);
    drop(state);
    restore_location(host, player, saved_location);
    restore_inventory(host, player, saved_inventory, saved_slot, saved_selected);
    grant_flight(host, player, saved_abilities);
    crate::menu::give_clock(host, player);
    announce_join(host, player);
    let mut msg = theme::t("✅ 注册成功 · 欢迎加入花式生存！", theme::GREEN, true);
    msg = msg
        .append(Text::literal("\n"))
        .append(theme::t("✅ Registered · Welcome to Fancy Survival!", theme::CYAN, true));
    msg = msg.append(Text::literal("\n")).append(theme::t(
        "下次登录 / Next login: /login <密码/password> 或 /l",
        theme::CYAN,
        false,
    ));
    msg = msg.append(Text::literal("\n")).append(theme::footer());
    send_styled(player, host, msg);
}

fn handle_captcha_input(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    input: &str,
) {
    let uuid = player.uuid();
    let input = input.trim().to_ascii_uppercase();
    if input.is_empty() || input.len() > CAPTCHA_LEN {
        tell(player, host, "请直接输入地图上的 2 位字母或数字。");
        return;
    }
    let mut state = lock(auth);
    let (next, code, ip, saved_slot, saved_selected) = {
        let Some(session) = state.sessions.get(&uuid) else {
            drop(state);
            tell(player, host, "登录会话已失效，请重新连接。");
            return;
        };
        let next = match &session.phase {
            Phase::CaptchaPending { next } => next.clone(),
            _ => {
                drop(state);
                tell(player, host, "当前没有等待输入的验证码。");
                return;
            }
        };
        (
            next,
            session.code.clone().unwrap_or_default(),
            session.real_ip.clone(),
            session.saved_slot.clone(),
            session.saved_selected,
        )
    };
    if code != input {
        let blocked = state.record_failure(&ip, Instant::now());
        let (failures, remaining) = {
            let Some(session) = state.sessions.get_mut(&uuid) else {
                return;
            };
            session.captcha_failures = session.captcha_failures.saturating_add(1);
            (
                session.captcha_failures,
                CAPTCHA_FAIL_LIMIT.saturating_sub(session.captcha_failures),
            )
        };
        if let Some(seconds) = blocked {
            drop(state);
            let _ = player.disconnect(
                host,
                theme::t(
                    format!("🍓 尝试次数过多，请 {} 分钟后再试", (seconds + 59) / 60),
                    theme::RED,
                    true,
                ),
            );
            return;
        }
        if failures >= CAPTCHA_FAIL_LIMIT {
            if let Err(error) = issue_captcha(host, player, &mut state, uuid) {
                log::error!("auth: {error}");
                drop(state);
                tell(player, host, "验证码错误，且更换验证码失败，请重新连接。");
                return;
            }
            drop(state);
            tell(
                player,
                host,
                "❌ 验证码连续错误 5 次，已更换新地图，请重新查看并输入 /c <字符>",
            );
        } else {
            drop(state);
            tell(
                player,
                host,
                &format!("❌ 验证码不对，还可尝试 {remaining} 次"),
            );
        }
        return;
    }
    let Some(session) = state.sessions.get_mut(&uuid) else {
        return;
    };
    session.phase = match next.clone() {
        CaptchaNext::Register => Phase::RegisterPending,
        CaptchaNext::Login => Phase::LoginPending,
    };
    session.code = None;
    session.map_id = None;
    session.captcha_failures = 0;
    drop(state);
    // The map has done its job: remove it from the hand immediately and put
    // back whatever occupied slot 9 before the challenge.
    if let Err(error) = player.set_inventory_slot(host, MAP_SLOT, saved_slot.flatten()) {
        log::warn!("auth: could not restore map slot after captcha: {error:?}");
    }
    if let Some(selected) = saved_selected {
        let _ = player.set_selected_slot(host, selected);
    }
    let (subtitle_label, command, action_label) = match next {
        CaptchaNext::Register => (
            "Captcha OK · 输入 ",
            "/reg <密码/password>",
            " 注册",
        ),
        CaptchaNext::Login => (
            "Captcha OK · 输入 ",
            "/login <密码/password>",
            " 登录",
        ),
    };
    let _ = player.title_times(host, 10, 180, 20);
    let _ = player.title(host, theme::t("✅ 验证通过", theme::GREEN, true));
    let _ = player.subtitle(
        host,
        theme::t(subtitle_label, theme::CYAN, true)
            .append(theme::t(command, theme::GOLD, true))
            .append(theme::t(action_label, theme::CYAN, true)),
    );
    let phase = match next {
        CaptchaNext::Register => Phase::RegisterPending,
        CaptchaNext::Login => Phase::LoginPending,
    };
    if let Some(prompt) = step_prompt(&phase, false) {
        actionbar(player, host, prompt);
    }
}

fn handle_change_password(
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 2 {
        tell(
            player,
            host,
            "用法：/cp <旧密码> <新密码>（新密码至少 8 位）",
        );
        return;
    }
    if !is_authenticated(auth, player.uuid()) {
        tell(player, host, "请先登录后再修改密码。");
        return;
    }
    let name = player.name(host).unwrap_or_default();
    let key = normalize_name(&name);
    let mut state = lock(auth);
    let Some(mut next) = state.accounts.clone() else {
        tell(player, host, "账号数据不可用，请联系管理员。");
        return;
    };
    let Some(account) = next.accounts.get(&key).cloned() else {
        tell(player, host, "账号数据不存在。");
        return;
    };
    if !verify_password(args[0], &account.password_hash, &name) {
        tell(player, host, "旧密码错误。");
        return;
    }
    let new_hash = match hash_password(args[1]) {
        Ok(hash) => hash,
        Err(error) => {
            tell(player, host, &error);
            return;
        }
    };
    if let Some(entry) = next.accounts.get_mut(&key) {
        entry.password_hash = new_hash;
    }
    if let Err(error) = save_accounts(host, &next) {
        log::error!("auth: {error}");
        tell(player, host, "保存新密码失败，请稍后重试。");
        return;
    }
    state.accounts = Some(next);
    drop(state);
    tell(player, host, "密码修改成功，下次登录请使用新密码。");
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
        "login" | "l" => handle_login(auth, host, event.player, &args),
        "register" | "reg" | "r" => handle_register(auth, host, event.player, &args),
        "captcha" | "c" => {
            if args.len() == 1 {
                handle_captcha_input(auth, host, event.player, args[0]);
            } else {
                tell(
                    event.player,
                    host,
                    "用法：/c <字符>（或 /captcha <字符>），也可直接输入验证码。",
                );
            }
        }
        "cp" | "changepassword" => handle_change_password(auth, host, event.player, &args),
        "unregister" | "delaccount" => {
            handle_unregister(auth, host, event.player, &args, event.permission)
        }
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
        return Flow::Continue;
    }
    Flow::Continue
}

pub fn real_ip_of(auth: &Mutex<AuthState>, player: u128) -> Option<String> {
    let state = lock(auth);
    state
        .sessions
        .get(&player)
        .map(|session| session.real_ip.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_step_prompts_distinguish_registered_and_new_accounts() {
        let login = step_prompt(&Phase::LoginPending, false).expect("login prompt").plain();
        assert!(login.contains("登录"), "{login}");
        assert!(login.contains("/login"), "{login}");
        let login_en = step_prompt(&Phase::LoginPending, true).expect("login prompt").plain();
        assert!(login_en.contains("Login"), "{login_en}");
        assert!(login_en.contains("/login"), "{login_en}");
        let register = step_prompt(&Phase::RegisterPending, false).expect("register prompt").plain();
        assert!(register.contains("注册"), "{register}");
        assert!(register.contains("/reg"), "{register}");
        let captcha_login = step_prompt(&Phase::CaptchaPending {
            next: CaptchaNext::Login,
        }, false)
        .expect("captcha prompt")
        .plain();
        assert!(captcha_login.contains("验证码"), "{captcha_login}");
        assert!(captcha_login.contains("/c"), "{captcha_login}");
        assert!(captcha_login.contains("/1A"), "{captcha_login}");
        let captcha_en = step_prompt(&Phase::CaptchaPending {
            next: CaptchaNext::Login,
        }, true).expect("captcha prompt").plain();
        assert!(captcha_en.contains("Captcha"), "{captcha_en}");
        assert!(captcha_en.contains("/c"), "{captcha_en}");
    }

    #[test]
    fn captcha_never_uses_reserved_two_letter_commands() {
        for _ in 0..200 {
            let code = generate_captcha().unwrap();
            assert!(!is_reserved_captcha_code(&code), "{code}");
        }
    }

    #[test]
    fn chat_filter_catches_links_and_abuse() {
        assert!(contains_blocked_link("join example.com now"));
        assert!(contains_blocked_link("https://example.org/x"));
        assert!(contains_blocked_link("discord.gg/abc"));
        assert!(!contains_blocked_link("normal chat 1.2"));
        assert!(contains_abuse("you are a bitch"));
        assert!(contains_abuse("加群领福利"));
        assert!(!contains_abuse("hello everyone"));
    }

    #[test]
    fn captcha_uses_two_unambiguous_characters() {
        let code = generate_captcha().unwrap();
        assert_eq!(code.chars().count(), CAPTCHA_LEN);
        assert!(code.chars().all(|c| CAPTCHA_CHARSET.contains(&(c as u8))));
    }

    #[test]
    fn captcha_image_has_noise_and_contrast() {
        let pixels = draw_captcha("AB", &[0x55; 128]);
        assert_eq!(pixels.len(), MAP_LEN);
        assert!(pixels.iter().any(|pixel| *pixel == MAP_BACKGROUND));
        assert!(pixels.iter().any(|pixel| *pixel == MAP_BORDER));
        assert!(pixels
            .iter()
            .any(|pixel| *pixel != MAP_BACKGROUND && *pixel != MAP_BORDER));
    }

    #[test]
    fn password_hash_round_trips() {
        let hash = hash_password("correct horse battery staple").unwrap();
        assert!(verify_password(
            "correct horse battery staple",
            &hash,
            "tester"
        ));
        assert!(!verify_password("wrong password", &hash, "tester"));
    }

    #[test]
    fn catseed_legacy_hash_round_trips() {
        let hash = catseed_legacy_hash("TestUser", "secret123");
        assert!(verify_password("secret123", &hash, "TestUser"));
        assert!(!verify_password("wrong", &hash, "TestUser"));
    }

    #[test]
    fn short_passwords_are_refused() {
        assert!(hash_password("short").is_err());
    }

    #[test]
    fn ip_guard_blocks_after_repeated_failures() {
        let mut state = AuthState::default();
        let now = Instant::now();
        for _ in 0..IP_FAIL_LIMIT - 1 {
            assert!(state.record_failure("203.0.113.5", now).is_none());
        }
        assert!(state.record_failure("203.0.113.5", now).is_some());
        assert!(state.blocked_seconds("203.0.113.5", now).is_some());
        assert!(state.blocked_seconds("203.0.113.6", now).is_none());
        state.clear_failures("203.0.113.5");
        assert!(state.blocked_seconds("203.0.113.5", now).is_none());
    }

    #[test]
    fn ip_guard_caps_registrations() {
        let mut state = AuthState::default();
        let now = Instant::now();
        for _ in 0..IP_REG_LIMIT {
            assert!(state.check_registration("203.0.113.9", now).is_ok());
            state.record_registration("203.0.113.9", now);
        }
        assert!(state.check_registration("203.0.113.9", now).is_err());
        assert!(state.check_registration("203.0.113.10", now).is_ok());
    }
}
