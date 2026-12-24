//! Player land claims: a 50×50 area beyond 10,000 blocks, 30 days, members
//! and action-bar notices when another player enters. Claims live in
//! `claims.json` inside the world's mod data.

use crate::auth::{self, AuthState};
use mod_api::{
    BlockSpreadEvent, BreakBlockEvent, Command, ConfigFileError, ConfigPath, EntityPlaceEvent,
    ExplosionDetonateEvent, ExplosionStartEvent, Flow, Holder, HostSide, InteractionResult,
    LevelDimension, LevelHost, LevelRandomHost, LivingIncomingDamageEvent, MenuClickedEvent,
    MenuClosedEvent, MenuReplace, PlayerRef, RegisteredPlayerCommandEvent, RightClickBlockEvent,
    RightClickItemEvent, ServerHost, ServerTickEvent, ServerTickPhase, Text, UseItemOnBlockEvent,
};
use mod_api::text::TextStyle;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const CLAIM_FILE: &str = "claims.json";
const CLAIM_TIME: u64 = 30 * 86_400;
const CLAIM_HALF: f64 = 25.0;
const CLAIM_NAME_MAX: usize = 16;

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Claim {
    id: u64,
    owner_uuid: String,
    owner_name: String,
    dimension: String,
    home: [f64; 3],
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    expires_at: u64,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    name: String,
    #[serde(default = "default_true")]
    block_protection: bool,
    #[serde(default = "default_true")]
    container_protection: bool,
    #[serde(default = "default_true")]
    explosion_protection: bool,
    #[serde(default)]
    pvp: bool,
    #[serde(default = "default_true")]
    actionbar: bool,
}

impl Claim {
    fn contains(&self, x: f64, z: f64) -> bool {
        x >= f64::from(self.min_x)
            && x <= f64::from(self.max_x) + 1.0
            && z >= f64::from(self.min_z)
            && z <= f64::from(self.max_z) + 1.0
    }

    fn is_owner(&self, name: &str) -> bool {
        self.owner_name.eq_ignore_ascii_case(name)
    }

    fn is_member(&self, name: &str) -> bool {
        self.members
            .iter()
            .any(|member| member.eq_ignore_ascii_case(name))
    }

    fn label(&self) -> String {
        if self.name.is_empty() {
            format!("#{}", self.id)
        } else {
            format!("{} (#{})", self.name, self.id)
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ClaimsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    claims: Vec<Claim>,
    #[serde(default)]
    next_id: u64,
}

#[derive(Clone, Debug)]
struct MemberMenu {
    window: i32,
    add: bool,
    names: Vec<String>,
}

#[derive(Debug, Default)]
pub struct ClaimState {
    file: Option<ClaimsFile>,
    load_error: Option<String>,
    last_claim: BTreeMap<u128, u64>,
    menus: HashMap<u128, MemberMenu>,
}

fn lock(state: &Mutex<ClaimState>) -> std::sync::MutexGuard<'_, ClaimState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

fn format_utc(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rem = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rem / 3600, (rem % 3600) / 60)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

fn expiry_text(claim: &Claim) -> String {
    let left = claim.expires_at.saturating_sub(now());
    format!("到期时间 {}（剩余约 {} 天）", format_utc(claim.expires_at), left / 86_400)
}

fn styled(value: &str, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style.bold = Some(bold);
    Text::literal(value).with_style(style)
}

fn normalize(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn player_key(player: PlayerRef) -> String {
    format!("{:032x}", player.uuid())
}

fn load(host: &mut dyn ServerHost) -> Result<ClaimsFile, String> {
    let path = ConfigPath::new(CLAIM_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("领地数据格式错误: {error}"))
        }
        Err(ConfigFileError::NotFound) => Ok(ClaimsFile::default()),
        Err(error) => Err(format!("读取领地数据失败: {error}")),
    }
}

fn ensure(state: &mut ClaimState, host: &mut dyn ServerHost) {
    if state.file.is_some() || state.load_error.is_some() {
        return;
    }
    match load(host) {
        Ok(mut file) => {
            if file.version == 0 {
                file.version = 1;
            }
            let current = now();
            let max_id = file.claims.iter().map(|claim| claim.id).max().unwrap_or(0);
            file.next_id = file.next_id.max(max_id + 1);
            file.claims.retain(|claim| claim.expires_at > current);
            state.file = Some(file);
        }
        Err(error) => {
            log::error!("claims: {error}");
            state.load_error = Some(error);
        }
    }
}

fn save(state: &mut ClaimState, host: &mut dyn ServerHost) -> Result<(), String> {
    let Some(file) = state.file.as_ref() else {
        return Err("领地数据未加载".to_string());
    };
    let path = ConfigPath::new(CLAIM_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存领地数据失败: {error}"))
}

fn tell(player: PlayerRef, host: &mut dyn ServerHost, message: impl Into<String>) {
    let text = styled("【领地】", "gold", true).append(styled(&message.into(), "aqua", false));
    if let Err(error) = player.tell(host, text) {
        log::warn!("claims: message failed: {error}");
    }
}

fn current_claim<'a>(
    file: &'a ClaimsFile,
    dimension: &str,
    x: f64,
    z: f64,
) -> Option<&'a Claim> {
    let current = now();
    file.claims.iter().find(|claim| {
        claim.expires_at > current && claim.dimension == dimension && claim.contains(x, z)
    })
}

fn position(player: PlayerRef, host: &dyn ServerHost) -> Option<[f64; 3]> {
    player.entity().position(host)
}

fn teleport_home(claim: &Claim, host: &mut dyn ServerHost, player: PlayerRef) -> bool {
    let ok = player
        .entity()
        .teleport_to_level(host, &claim.dimension, claim.home, None);
    if ok {
        player.entity().set_fall_distance(host, 0.0);
        player.entity().set_invulnerable_time(host, 100);
    }
    ok
}

fn create_or_renew(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let name = player.name(host).unwrap_or_default();
    let Some(pos) = position(player, host) else {
        tell(player, host, "无法读取当前位置。");
        return;
    };
    if pos[0].abs() < 10_000.0 && pos[2].abs() < 10_000.0 {
        tell(player, host, "只能在 |X| 或 |Z| ≥ 10000 的远郊圈地。");
        return;
    }
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = &state.load_error {
        tell(player, host, format!("领地数据不可用：{error}"));
        return;
    }
    let expires = now() + CLAIM_TIME;
    let owner = player_key(player);
    let Some(file) = state.file.as_mut() else {
        return;
    };
    if let Some(existing) = file
        .claims
        .iter_mut()
        .find(|claim| claim.owner_uuid == owner && claim.expires_at > now())
    {
        existing.expires_at = expires;
        existing.home = pos;
        let id = existing.id;
        let expiry = expiry_text(existing);
        if let Err(error) = save(&mut state, host) {
            tell(player, host, error);
            return;
        }
        tell(player, host, format!("领地 #{id} 已续期 30 天，{expiry}。"));
        return;
    }
    let min_x = pos[0].floor() as i32 - CLAIM_HALF as i32;
    let min_z = pos[2].floor() as i32 - CLAIM_HALF as i32;
    let dimension = player
        .dimension(host)
        .map(|value| value.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_string());
    let overlaps = file.claims.iter().any(|claim| {
        claim.dimension == dimension
            && claim.expires_at > now()
            && claim.min_x <= min_x + 49
            && claim.max_x >= min_x
            && claim.min_z <= min_z + 49
            && claim.max_z >= min_z
    });
    if overlaps {
        tell(player, host, "这里与其他玩家的领地重叠，请换一个位置圈地。");
        return;
    }
    let claim = Claim {
        id: file.next_id,
        owner_uuid: owner,
        owner_name: name,
        dimension: player
            .dimension(host)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "minecraft:overworld".to_string()),
        home: pos,
        min_x,
        max_x: min_x + 49,
        min_z,
        max_z: min_z + 49,
        expires_at: expires,
        members: Vec::new(),
        name: String::new(),
        block_protection: true,
        container_protection: true,
        explosion_protection: true,
        pvp: false,
        actionbar: true,
    };
    file.next_id += 1;
    let id = claim.id;
    file.claims.push(claim);
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    tell(player, host, format!("已圈地 #{id}：50×50，有效期 30 天。"));
}

fn add_member_name(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    target: &str,
) -> Result<String, String> {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        return Err("领地数据未加载".to_string());
    };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        return Err("你还没有有效领地，请先 /claim 圈地。".to_string());
    };
    if claim.owner_name.eq_ignore_ascii_case(target) {
        return Err("不能把自己添加为同伙。".to_string());
    }
    if !claim.members.iter().any(|member| member.eq_ignore_ascii_case(target)) {
        claim.members.push(normalize(target));
    }
    save(&mut state, host)?;
    Ok(format!("已添加同伙 {target}。"))
}

fn remove_member_name(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    target: &str,
) -> Result<String, String> {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        return Err("领地数据未加载".to_string());
    };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        return Err("你还没有有效领地。".to_string());
    };
    let before = claim.members.len();
    claim.members.retain(|member| !member.eq_ignore_ascii_case(target));
    if claim.members.len() == before {
        return Err(format!("{target} 不是领地同伙。"));
    }
    save(&mut state, host)?;
    Ok(format!("已移除同伙 {target}。"))
}

fn add_member(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 1 {
        tell(player, host, "用法：/claim add <玩家>");
        return;
    }
    let name = player.name(host).unwrap_or_default();
    let target = args[0];
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        return;
    };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        tell(player, host, "你还没有有效领地，请先 /claim 圈地。");
        return;
    };
    if claim.owner_name.eq_ignore_ascii_case(target) {
        tell(player, host, "不能把自己添加为同伙。");
        return;
    }
    if !claim
        .members
        .iter()
        .any(|member| member.eq_ignore_ascii_case(target))
    {
        claim.members.push(normalize(target));
    }
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    tell(player, host, format!("已添加同伙 {target}。"));
}

fn remove_member(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 1 {
        tell(player, host, "用法：/claim remove <玩家>");
        return;
    }
    let name = player.name(host).unwrap_or_default();
    let target = args[0];
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        return;
    };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        tell(player, host, "你还没有有效领地。");
        return;
    };
    let before = claim.members.len();
    claim
        .members
        .retain(|member| !member.eq_ignore_ascii_case(target));
    if claim.members.len() == before {
        tell(player, host, format!("{target} 不是领地同伙。"));
        return;
    }
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    tell(player, host, format!("已移除同伙 {target}。"));
}

fn home(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let claim = state
        .file
        .as_ref()
        .and_then(|file| {
            file.claims
                .iter()
                .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
        })
        .cloned();
    drop(state);
    match claim {
        Some(claim) => {
            if teleport_home(&claim, host, player) {
                tell(player, host, "已传送到你的领地中心。");
            } else {
                tell(player, host, "领地传送失败；该维度或位置当前不可用。");
            }
        }
        None => tell(player, host, "你还没有有效领地，请先 /claim 圈地。"),
    }
}

fn info(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let claim = state.file.as_ref().and_then(|file| {
        file.claims
            .iter()
            .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    });
    match claim {
        Some(claim) => {
                    tell(
                player,
                host,
                format!(
                    "领地 {}：X {}..{} Z {}..{}，{}，同伙：{}；方块{} 容器{} 爆炸{} PvP{} Actionbar{}",
                    claim.label(),
                    claim.min_x,
                    claim.max_x,
                    claim.min_z,
                    claim.max_z,
                    expiry_text(claim),
                    if claim.members.is_empty() {
                        "无".to_string()
                    } else {
                        claim.members.join("、")
                    },
                    if claim.block_protection { "开" } else { "关" },
                    if claim.container_protection { "开" } else { "关" },
                    if claim.explosion_protection { "开" } else { "关" },
                    if claim.pvp { "开" } else { "关" },
                    if claim.actionbar { "开" } else { "关" },
                ),
            );
        }
        None => tell(player, host, "你还没有有效领地。"),
    }
}

fn delete(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        return;
    };
    let before = file.claims.len();
    file.claims
        .retain(|claim| !(claim.is_owner(&name) && claim.expires_at > now()));
    if file.claims.len() == before {
        tell(player, host, "你还没有有效领地。");
        return;
    }
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    tell(player, host, "领地已删除。");
}

fn toggle_setting(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        tell(player, host, "领地数据未加载。");
        return;
    };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        tell(player, host, "你还没有有效领地，请先 /claim 圈地。");
        return;
    };
    let Some(kind) = args.first().map(|value| value.to_ascii_lowercase()) else {
        tell(
            player,
            host,
            format!(
                "方块保护{} · 容器保护{} · 爆炸保护{} · PvP{} · Actionbar{}",
                if claim.block_protection { "开" } else { "关" },
                if claim.container_protection { "开" } else { "关" },
                if claim.explosion_protection { "开" } else { "关" },
                if claim.pvp { "开" } else { "关" },
                if claim.actionbar { "开" } else { "关" },
            ),
        );
        return;
    };
    let current = match kind.as_str() {
        "block" | "方块" => claim.block_protection,
        "container" | "容器" => claim.container_protection,
        "explosion" | "爆炸" => claim.explosion_protection,
        "pvp" => claim.pvp,
        "actionbar" | "提示" => claim.actionbar,
        _ => {
            tell(
                player,
                host,
                "用法：/claim toggle <block|container|explosion|pvp|actionbar> [on|off]",
            );
            return;
        }
    };
    let explicit = args.get(1).and_then(|value| match value.to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "开" | "开启" => Some(true),
        "off" | "false" | "0" | "关" | "关闭" => Some(false),
        _ => None,
    });
    if args.get(1).is_some() && explicit.is_none() {
        tell(player, host, "开关值只能是 on / off。");
        return;
    }
    let value = explicit.unwrap_or(!current);
    match kind.as_str() {
        "block" | "方块" => claim.block_protection = value,
        "container" | "容器" => claim.container_protection = value,
        "explosion" | "爆炸" => claim.explosion_protection = value,
        "pvp" => claim.pvp = value,
        "actionbar" | "提示" => claim.actionbar = value,
        _ => unreachable!(),
    }
    let label = claim.label();
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    tell(
        player,
        host,
        format!(
            "领地 {} 的 {} 已{}。",
            label,
            kind,
            if value { "开启" } else { "关闭" }
        ),
    );
}

fn rename_claim(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    let name = player.name(host).unwrap_or_default();
    let raw = args.join(" ");
    let cleaned = raw.replace('§', "").trim().to_string();
    if cleaned.chars().count() > CLAIM_NAME_MAX {
        tell(player, host, format!("领地名字最多 {CLAIM_NAME_MAX} 个字符。"));
        return;
    }
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        tell(player, host, "领地数据未加载。");
        return;
    };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        tell(player, host, "你还没有有效领地，请先 /claim 圈地。");
        return;
    };
    claim.name = cleaned.clone();
    let label = claim.label();
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    if cleaned.is_empty() {
        tell(player, host, format!("已清除领地名字，当前为 {label}。"));
    } else {
        tell(player, host, format!("领地名字已设为 {label}。"));
    }
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("claim"));
}

pub fn registered_player_command(
    state: &Mutex<ClaimState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let parts: Vec<&str> = event
        .raw
        .trim_start_matches('/')
        .split_whitespace()
        .collect();
    if parts.first().copied() != Some("claim") {
        return Flow::Continue;
    }
    event.cancelled = true;
    let player = event.player;
    if !auth::is_authenticated(auth, player.uuid()) {
        tell(player, host, "请先登录后再管理领地。");
        return Flow::Cancel;
    }
    match parts.get(1).copied() {
        None => create_or_renew(state, host, player),
        Some("add") => add_member(state, host, player, &parts[2..]),
        Some("remove") => remove_member(state, host, player, &parts[2..]),
        Some("home") | Some("tp") => home(state, host, player),
        Some("info") => info(state, host, player),
        Some("delete") | Some("del") => delete(state, host, player),
        Some("toggle") => toggle_setting(state, host, player, &parts[2..]),
        Some("name") | Some("rename") => rename_claim(state, host, player, &parts[2..]),
        _ => tell(
            player,
            host,
            "用法：/claim | /claim add <玩家> | /claim remove <玩家> | /claim home | /claim info | /claim delete | /claim name <名字> | /claim toggle <block|container|explosion|pvp|actionbar> [on|off]",
        ),
    }
    Flow::Cancel
}

pub fn menu_claim_home(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    home(state, host, player);
}

pub fn menu_claim_create(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    create_or_renew(state, host, player);
}

pub fn menu_claim_info(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    info(state, host, player);
}

pub fn menu_claim_renew(state: &Mutex<ClaimState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else { return };
    let Some(claim) = file
        .claims
        .iter_mut()
        .find(|claim| claim.is_owner(&name) && claim.expires_at > now())
    else {
        tell(player, host, "你还没有有效领地；请到 |X| 或 |Z| ≥ 10000 处 /claim 圈地。");
        return;
    };
    claim.expires_at = claim.expires_at.max(now()) + CLAIM_TIME;
    let expiry = expiry_text(claim);
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    tell(player, host, format!("领地已续期 30 天，{expiry}。"));
}

pub fn open_member_menu(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    add: bool,
) {
    let name = player.name(host).unwrap_or_default();
    let mut state_lock = lock(state);
    ensure(&mut state_lock, host);
    let Some(file) = state_lock.file.as_ref() else { return };
    let Some(claim) = file.claims.iter().find(|claim| claim.is_owner(&name) && claim.expires_at > now()) else {
        tell(player, host, "你还没有有效领地，请先 /claim 圈地。");
        return;
    };
    let names: Vec<String> = if add {
        let members = claim.members.clone();
        host.players()
            .server_players()
            .into_iter()
            .filter_map(|online| online.name(host))
            .filter(|online| !online.eq_ignore_ascii_case(&name) && !members.iter().any(|m| m.eq_ignore_ascii_case(online)))
            .collect()
    } else {
        claim.members.clone()
    };
    drop(state_lock);
    if names.is_empty() {
        tell(
            player,
            host,
            if add { "没有可邀请的在线玩家（同伙需在线）。" } else { "领地还没有同伙。" },
        );
        return;
    }
    let mut items = vec![None; 54];
    for (slot, target) in names.iter().take(45).enumerate() {
        items[slot] = crate::menu::item(
            host,
            "minecraft:player_head",
            target,
            "aqua",
            &[if add { "点击添加为同伙" } else { "点击移除同伙" }],
        );
    }
    items[53] = crate::menu::item(host, "minecraft:barrier", "关闭", "red", &["关闭菜单"]);
    let title = Text::literal(if add { "领地 · 邀请同伙" } else { "领地 · 移除同伙" });
    match host.open_menu(player.uuid(), 6, title, items, MenuReplace::CloseFirst) {
        Ok(Some(window)) => {
            lock(state).menus.insert(
                player.uuid(),
                MemberMenu { window, add, names },
            );
        }
        Ok(None) => tell(player, host, "菜单打开失败。"),
        Err(error) => log::warn!("claims: menu open failed: {error:?}"),
    }
}

pub fn claim_bounds_for_owner(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) -> Option<(i32, i32, i32, i32)> {
    let name = player.name(host).unwrap_or_default();
    let dimension = player.dimension(host).map(|value| value.to_string()).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let file = state.file.as_ref()?;
    file.claims
        .iter()
        .find(|claim| {
            claim.is_owner(&name) && claim.dimension == dimension && claim.expires_at > now()
        })
        .map(|claim| (claim.min_x, claim.max_x, claim.min_z, claim.max_z))
}

pub fn menu_clicked(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &MenuClickedEvent,
) -> bool {
    let menu = {
        let state = lock(state);
        state.menus.get(&event.uuid).cloned()
    };
    let Some(menu) = menu else { return false };
    if menu.window != event.window {
        return false;
    }
    let Some(player) = host.player(event.uuid) else { return true };
    if event.slot == 53 {
        host.close_menu(event.uuid);
        return true;
    }
    let Some(target) = menu.names.get(event.slot as usize).cloned() else { return true };
    let result = if menu.add {
        add_member_name(state, host, player, &target)
    } else {
        remove_member_name(state, host, player, &target)
    };
    match result {
        Ok(message) => tell(player, host, message),
        Err(error) => tell(player, host, error),
    }
    host.close_menu(event.uuid);
    true
}

pub fn menu_closed(state: &Mutex<ClaimState>, event: &MenuClosedEvent) {
    let mut state = lock(state);
    if state.menus.get(&event.uuid).map(|menu| menu.window) == Some(event.window) {
        state.menus.remove(&event.uuid);
    }
}

pub fn owns_claim_at(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    x: i32,
    z: i32,
) -> bool {
    let name = player.name(host).unwrap_or_default();
    let dimension = player.dimension(host).map(|value| value.to_string()).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_ref() else { return false };
    file.claims.iter().any(|claim| {
        claim.is_owner(&name)
            && claim.dimension == dimension
            && claim.expires_at > now()
            && claim.contains(f64::from(x), f64::from(z))
    })
}

fn can_edit(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    x: i32,
    z: i32,
) -> bool {
    let name = player.name(host).unwrap_or_default();
    let dimension = player
        .dimension(host)
        .map(|value| value.to_string())
        .unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_ref() else {
        return true;
    };
    let Some(claim) = current_claim(file, &dimension, f64::from(x), f64::from(z)) else {
        return true;
    };
    if !claim.block_protection {
        return true;
    }
    if claim.is_owner(&name) || claim.is_member(&name) {
        return true;
    }
    player
        .permission_level(host)
        .is_some_and(|level| level >= 2)
}

fn is_container_block(id: &str) -> bool {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    matches!(
        name,
        "chest"
            | "trapped_chest"
            | "barrel"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "brewing_stand"
            | "hopper"
            | "dispenser"
            | "dropper"
            | "crafter"
            | "chiseled_bookshelf"
            | "lectern"
            | "decorated_pot"
    ) || name.ends_with("shulker_box")
}

fn block_id_at(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    pos: [i32; 3],
) -> Option<String> {
    let level = player.level(host)?;
    let key = level.block(host, pos)?;
    Some(key.id(host))
}

/// Other players cannot open containers inside a claim unless it is their own
/// claim, they are a member, they are an operator, or the owner turned
/// container protection off.
pub fn right_click_block(
    state: &Mutex<ClaimState>,
    host: HostSide<'_>,
    event: &mut RightClickBlockEvent<'_>,
) -> Flow {
    let HostSide::Server(server) = host else {
        return Flow::Continue;
    };
    let Some(player) = server.player(event.click.player) else {
        return Flow::Continue;
    };
    let name = player.name(server).unwrap_or_default();
    let dimension = player
        .dimension(server)
        .map(|value| value.to_string())
        .unwrap_or_default();
    let claim = {
        let mut state = lock(state);
        ensure(&mut state, server);
        state.file.as_ref().and_then(|file| {
            current_claim(
                file,
                &dimension,
                f64::from(event.click.pos[0]),
                f64::from(event.click.pos[2]),
            )
            .cloned()
        })
    };
    let Some(claim) = claim else {
        return Flow::Continue;
    };
    if !claim.container_protection
        || claim.is_owner(&name)
        || claim.is_member(&name)
        || player
            .permission_level(server)
            .is_some_and(|level| level >= 2)
    {
        return Flow::Continue;
    }
    let Some(id) = block_id_at(server, player, event.click.pos) else {
        return Flow::Continue;
    };
    if !is_container_block(&id) {
        return Flow::Continue;
    }
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

/// Buckets, fire tools and other block-targeted griefing items cannot be used
/// by visitors while block protection is enabled.
pub fn use_item_on_block(
    state: &Mutex<ClaimState>,
    host: HostSide<'_>,
    event: &mut UseItemOnBlockEvent<'_>,
) -> Flow {
    let HostSide::Server(server) = host else {
        return Flow::Continue;
    };
    let Some(player) = server.player(event.click.player) else {
        return Flow::Continue;
    };
    let name = player.name(server).unwrap_or_default();
    let dimension = player
        .dimension(server)
        .map(|value| value.to_string())
        .unwrap_or_default();
    let claim = {
        let mut state = lock(state);
        ensure(&mut state, server);
        state.file.as_ref().and_then(|file| {
            current_claim(
                file,
                &dimension,
                f64::from(event.click.pos[0]),
                f64::from(event.click.pos[2]),
            )
            .cloned()
        })
    };
    let Some(claim) = claim else {
        return Flow::Continue;
    };
    if !claim.block_protection
        || claim.is_owner(&name)
        || claim.is_member(&name)
        || player
            .permission_level(server)
            .is_some_and(|level| level >= 2)
    {
        return Flow::Continue;
    }
    let Some(stack) = event.click.stack else {
        return Flow::Continue;
    };
    let id = stack.item().id(server);
    if id == "minecraft:bucket"
        || id.ends_with("_bucket")
        || matches!(id.as_str(), "minecraft:flint_and_steel" | "minecraft:fire_charge")
    {
        event.cancelled = true;
        *event.cancellation_result = InteractionResult::SuccessServer;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// PvP inside a claim follows the owner's toggle. The damage hook carries no
/// dimension, so this is coordinate based like the city PvP check.
fn harmful_item(id: &str) -> bool {
    id == "minecraft:bucket"
        || id.ends_with("_bucket")
        || matches!(
            id,
            "minecraft:flint_and_steel" | "minecraft:fire_charge"
        )
}

/// Same item-use path for claims: a visitor standing inside a protected claim
/// cannot use buckets, lava buckets, fish buckets, flint and steel or fire
/// charges there.
pub fn right_click_item(
    state: &Mutex<ClaimState>,
    host: HostSide<'_>,
    event: &mut RightClickItemEvent<'_>,
) -> Flow {
    let HostSide::Server(server) = host else {
        return Flow::Continue;
    };
    let Some(player) = server.player(event.click.player) else {
        return Flow::Continue;
    };
    let name = player.name(server).unwrap_or_default();
    let dimension = dimension_name(event.click.dimension);
    let claim = {
        let mut state = lock(state);
        ensure(&mut state, server);
        state.file.as_ref().and_then(|file| {
            current_claim(
                file,
                dimension,
                f64::from(event.click.pos[0]),
                f64::from(event.click.pos[2]),
            )
            .cloned()
        })
    };
    let Some(claim) = claim else {
        return Flow::Continue;
    };
    if !claim.block_protection
        || claim.is_owner(&name)
        || claim.is_member(&name)
        || player
            .permission_level(server)
            .is_some_and(|level| level >= 2)
    {
        return Flow::Continue;
    }
    let id = event.click.stack.item().id(server);
    if harmful_item(&id) {
        event.cancelled = true;
        *event.cancellation_result = InteractionResult::SuccessServer;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn living_incoming_damage(
    state: &Mutex<ClaimState>,
    level: &mut dyn LevelRandomHost,
    event: &mut LivingIncomingDamageEvent<'_>,
) -> Flow {
    if event.kind != "minecraft:player" {
        return Flow::Continue;
    }
    let attacker_is_player = level
        .hit()
        .and_then(|hit| hit.causing())
        .is_some_and(|view| matches!(view.holder(), Holder::Player(_)));
    if !attacker_is_player {
        return Flow::Continue;
    }
    let pos = event.victim.position;
    let x = pos[0];
    let z = pos[2];
    let protected = {
        let state = lock(state);
        state.file.as_ref().is_some_and(|file| {
            file.claims.iter().any(|claim| {
                claim.expires_at > now() && !claim.pvp && claim.contains(x, z)
            })
        })
    };
    if protected {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

fn dimension_name(dimension: LevelDimension) -> &'static str {
    match dimension {
        LevelDimension::Overworld => "minecraft:overworld",
        LevelDimension::Nether => "minecraft:the_nether",
        LevelDimension::End => "minecraft:the_end",
        LevelDimension::Custom(key) => key.id(),
    }
}

/// Fluid and fire cannot spread into a claim while block protection is on.
pub fn block_spread(state: &Mutex<ClaimState>, _level: &dyn LevelHost, event: &mut BlockSpreadEvent<'_>) -> Flow {
    let dimension = dimension_name(event.dimension);
    let from_x = f64::from(event.from.x);
    let from_z = f64::from(event.from.z);
    let to_x = f64::from(event.to.x);
    let to_z = f64::from(event.to.z);
    let protected = {
        let state = lock(state);
        state.file.as_ref().is_some_and(|file| {
            file.claims.iter().any(|claim| {
                claim.dimension == dimension
                    && claim.expires_at > now()
                    && claim.block_protection
                    && claim.contains(to_x, to_z)
                    // A claim owner or member may spread their own fluid/fire
                    // inside the claim; only outside-to-inside spread is blocked.
                    && !claim.contains(from_x, from_z)
            })
        })
    };
    if protected {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn break_block(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &mut BreakBlockEvent<'_>,
) -> Flow {
    let Some(player) = host.players().acting_player() else {
        return Flow::Continue;
    };
    if can_edit(state, host, player, event.pos[0], event.pos[2]) {
        return Flow::Continue;
    }
    event.cancelled = true;
    Flow::Cancel
}

pub fn entity_place(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &mut EntityPlaceEvent,
) -> Flow {
    let Some(player) = host.players().acting_player() else {
        return Flow::Continue;
    };
    if can_edit(state, host, player, event.pos.x, event.pos.z) {
        return Flow::Continue;
    }
    event.cancelled = true;
    Flow::Cancel
}

pub fn server_tick(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &mut ServerTickEvent<'_>,
) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let players = host.players().server_players();
    for player in players {
        let Some(pos) = position(player, host) else {
            continue;
        };
        let dimension = player
            .dimension(host)
            .map(|value| value.to_string())
            .unwrap_or_default();
        let claim_info = {
            let mut state = lock(state);
            ensure(&mut state, host);
            let file = state.file.as_ref();
            let claim = file
                .and_then(|file| current_claim(file, &dimension, pos[0], pos[2]))
                .cloned();
            let previous = state.last_claim.get(&player.uuid()).copied();
            if let Some(claim) = &claim {
                if previous != Some(claim.id) {
                    state.last_claim.insert(player.uuid(), claim.id);
                }
            } else if previous.is_some() {
                state.last_claim.remove(&player.uuid());
            }
            let changed = claim
                .as_ref()
                .map(|claim| previous != Some(claim.id))
                .unwrap_or(false);
            claim.map(|claim| (claim, changed))
        };
        if let Some((claim, true)) = claim_info {
            if !claim.actionbar {
                continue;
            }
            let name = player.name(host).unwrap_or_default();
            let message = if claim.is_owner(&name) || claim.is_member(&name) {
                format!("你的领地 {} · 同伙 {} 人", claim.label(), claim.members.len())
            } else {
                format!("进入 {} 的领地 {} · 请勿破坏", claim.owner_name, claim.label())
            };
            let text = styled("【领地】", "gold", true).append(styled(&message, "aqua", false));
            if let Err(error) = player.action_bar(host, text) {
                log::warn!("claims: action bar failed: {error}");
            }
        }
    }
}

pub fn explosion_start(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &mut ExplosionStartEvent<'_>,
) -> Flow {
    let dimension = event.explosion.dimension.to_string();
    let cx = event.explosion.center[0];
    let cz = event.explosion.center[2];
    let mut state = lock(state);
    ensure(&mut state, host);
    let protected = state.file.as_ref().is_some_and(|file| {
        file.claims.iter().any(|claim| {
            claim.dimension == dimension
                && claim.expires_at > now()
                && claim.explosion_protection
                && claim.contains(cx, cz)
        })
    });
    if protected {
        event.cancelled = true;
        return Flow::Cancel;
    }
    Flow::Continue
}

pub fn explosion_detonate(
    state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &mut ExplosionDetonateEvent<'_>,
) {
    let dimension = event.dimension.to_string();
    let mut state = lock(state);
    ensure(&mut state, host);
    let claims: Vec<(i32, i32, i32, i32)> = state
        .file
        .as_ref()
        .map(|file| {
            file.claims
                .iter()
                .filter(|claim| {
                    claim.dimension == dimension
                        && claim.expires_at > now()
                        && claim.explosion_protection
                })
                .map(|claim| (claim.min_x, claim.max_x, claim.min_z, claim.max_z))
                .collect()
        })
        .unwrap_or_default();
    event.blocks.retain(|pos| {
        !claims.iter().any(|(min_x, max_x, min_z, max_z)| {
            pos[0] >= *min_x && pos[0] <= *max_x && pos[2] >= *min_z && pos[2] <= *max_z
        })
    });
}
