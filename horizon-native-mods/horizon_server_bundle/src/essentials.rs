//! TPA and home commands for authenticated players.

use crate::auth::{self, AuthState, is_authenticated};
use crate::economy::{self, EconomyState};
use crate::scoreboard::{self, ScoreboardState};
use crate::theme;
use mod_api::{
    Command, ConfigFileError, ConfigPath, Flow, GameMode, PlayerLeavingEvent, PlayerLoggedOutEvent,
    PlayerRef, RegisteredPlayerCommandEvent, ServerHost, ServerTickEvent, ServerTickPhase, Text,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HOMES_FILE: &str = "homes.json";
const HOME_LIMIT: usize = 7;
const HOME_NAME_MAX: usize = 16;
const TPA_TTL: Duration = Duration::from_secs(60);
const RTP_COOLDOWN: Duration = Duration::from_secs(60);
const RTP_RANGE: i64 = 3000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Home {
    dimension: String,
    pos: [f64; 3],
    rotation: Option<[f32; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HomesFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    players: BTreeMap<String, BTreeMap<String, Home>>,
}

impl Default for HomesFile {
    fn default() -> Self {
        Self {
            version: 1,
            players: BTreeMap::new(),
        }
    }
}

fn default_version() -> u32 {
    1
}

#[derive(Clone, Debug)]
struct TpaRequest {
    from: u128,
    from_name: String,
    to: u128,
    here: bool,
    expires: Instant,
}

#[derive(Debug)]
pub struct EssentialsState {
    homes: Option<HomesFile>,
    load_error: Option<String>,
    tpa: Vec<TpaRequest>,
    rtp_until: BTreeMap<u128, Instant>,
}

impl Default for EssentialsState {
    fn default() -> Self {
        Self {
            homes: None,
            load_error: None,
            tpa: Vec::new(),
            rtp_until: BTreeMap::new(),
        }
    }
}

impl EssentialsState {
    fn ensure_homes(&mut self, host: &mut dyn ServerHost) {
        if self.homes.is_some() || self.load_error.is_some() {
            return;
        }
        match load_homes(host) {
            Ok(file) => self.homes = Some(file),
            Err(error) => {
                log::error!("essentials: {error}");
                self.load_error = Some(error);
            }
        }
    }
}

fn lock(state: &Mutex<EssentialsState>) -> std::sync::MutexGuard<'_, EssentialsState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn player_key(player: PlayerRef) -> String {
    format!("{:032x}", player.uuid())
}

fn send(player: PlayerRef, host: &mut dyn ServerHost, line: impl Into<String>) {
    match player.tell(host, Text::literal(line)) {
        Ok(true) => {}
        Ok(false) => log::warn!("essentials: player {} went offline", player.uuid()),
        Err(error) => log::warn!("essentials: message to {} failed: {error}", player.uuid()),
    }
}

fn load_homes(host: &mut dyn ServerHost) -> Result<HomesFile, String> {
    let path = ConfigPath::new(HOMES_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            let mut file: HomesFile = serde_json::from_slice(&bytes)
                .map_err(|error| format!("家数据格式错误: {error}"))?;
            if file.version == 0 {
                file.version = 1;
            }
            if file.version != 1 {
                return Err(format!("不支持的家数据版本: {}", file.version));
            }
            Ok(file)
        }
        Err(ConfigFileError::NotFound) => Ok(HomesFile::default()),
        Err(error) => Err(format!("读取家数据失败: {error}")),
    }
}

fn save_homes(host: &mut dyn ServerHost, file: &HomesFile) -> Result<(), String> {
    let path = ConfigPath::new(HOMES_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存家数据失败: {error}"))
}

fn normalize_home_name(name: Option<&str>) -> Result<String, String> {
    let name = name.unwrap_or("home").trim().to_ascii_lowercase();
    if name.is_empty() || name.len() > HOME_NAME_MAX {
        return Err(format!("家名称长度必须为 1～{HOME_NAME_MAX} 个字符"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err("家名称只能包含字母、数字、下划线和连字符".to_string());
    }
    Ok(name)
}

fn is_authenticated_player(auth: &Mutex<AuthState>, player: PlayerRef) -> bool {
    is_authenticated(auth, player.uuid())
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.extend([
        Command::new("tpa <player:player>"),
        Command::new("tpahere <player:player>"),
        Command::new("tpaccept [player:player]"),
        Command::new("tpdeny [player:player]"),
        Command::new("sethome [name:word]"),
        Command::new("home [name:word]"),
        Command::new("delhome [name:word]"),
        Command::new("homes"),
        Command::new("spawn"),
        Command::new("back"),
        Command::op("setspawn", 2),
        Command::new("heal"),
        Command::new("feed"),
        Command::new("fly"),
        Command::op("gm <mode:word>", 2),
        Command::new("money"),
        Command::new("bal"),
        Command::new("baltop"),
        Command::new("pay <player:player> <amount:integer>"),
        Command::op("eco <action:word> <player:word> <amount:integer>", 2),
        Command::op("eco start <amount:integer>", 2),
        Command::op("servername <name:text>", 2),
        Command::new("ip [player:player]"),
        Command::new("rtp"),
    ]);
}

fn split_command(raw: &str) -> (&str, Vec<&str>) {
    let mut parts = raw.trim_start_matches('/').split_whitespace();
    (parts.next().unwrap_or(""), parts.collect())
}

fn is_essentials_command(root: &str) -> bool {
    matches!(
        root,
        "tpa"
            | "tpahere"
            | "tpaccept"
            | "tpdeny"
            | "sethome"
            | "home"
            | "delhome"
            | "homes"
            | "spawn"
            | "back"
            | "setspawn"
            | "heal"
            | "feed"
            | "fly"
            | "gm"
            | "money"
            | "bal"
            | "baltop"
            | "pay"
            | "eco"
            | "servername"
            | "ip"
            | "rtp"
    )
}

pub fn registered_player_command(
    auth: &Mutex<AuthState>,
    state: &Mutex<EssentialsState>,
    economy_state: &Mutex<EconomyState>,
    scoreboard_state: &Mutex<ScoreboardState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let (root, args) = split_command(event.raw);
    if !is_essentials_command(root) {
        return Flow::Continue;
    }
    let permission = event.permission;
    event.cancelled = true;
    if !is_authenticated_player(auth, event.player) {
        send(event.player, host, "请先完成登录后再使用该命令。");
        return Flow::Cancel;
    }
    match root {
        "tpa" => handle_tpa(auth, state, host, event.player, &args, false),
        "tpahere" => handle_tpa(auth, state, host, event.player, &args, true),
        "tpaccept" => handle_accept(state, host, event.player, &args),
        "tpdeny" => handle_deny(state, host, event.player, &args),
        "sethome" => handle_sethome(state, host, event.player, &args),
        "home" => handle_home(state, host, event.player, &args),
        "delhome" => handle_delhome(state, host, event.player, &args),
        "homes" => handle_homes(state, host, event.player, &args),
        "spawn" => handle_spawn(host, event.player),
        "back" => handle_back(host, event.player),
        "setspawn" => handle_setspawn(host, event.player, permission),
        "heal" => handle_heal(host, event.player),
        "feed" => handle_feed(host, event.player),
        "fly" => handle_fly(host, event.player),
        "gm" => handle_gm(host, event.player, &args, permission),
        "money" | "bal" => handle_money(economy_state, host, event.player, &args),
        "baltop" => handle_baltop(economy_state, host, event.player, &args),
        "pay" => handle_pay(economy_state, host, event.player, &args),
        "eco" => handle_eco(economy_state, host, event.player, &args, permission),
        "servername" => handle_servername(scoreboard_state, host, event.player, &args, permission),
        "ip" => handle_ip(auth, host, event.player, &args, permission),
        "rtp" => handle_rtp(state, host, event.player),
        _ => {}
    }
    Flow::Cancel
}

fn handle_rtp(state: &Mutex<EssentialsState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let now = Instant::now();
    {
        let mut state = lock(state);
        if let Some(until) = state.rtp_until.get(&player.uuid()) {
            if *until > now {
                let remaining = until.duration_since(now).as_secs() + 1;
                drop(state);
                send(player, host, format!("RTP 冷却中，还需 {remaining} 秒。"));
                return;
            }
        }
        state.rtp_until.insert(player.uuid(), now + RTP_COOLDOWN);
    }
    let dimension = player
        .dimension(host)
        .map(|value| value.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_string());
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos() as u64)
        .unwrap_or(0)
        ^ player.uuid() as u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let x = (next() % (2 * RTP_RANGE as u64 + 1)) as f64 - RTP_RANGE as f64 + 0.5;
    let z = (next() % (2 * RTP_RANGE as u64 + 1)) as f64 - RTP_RANGE as f64 + 0.5;
    let yaw = (next() % 360) as f32;
    let ok = player
        .entity()
        .teleport_to_level(host, &dimension, [x, 120.0, z], Some([yaw, 0.0]));
    if ok {
        // The destination chunk is not known before teleporting; land from y=120
        // without fall damage while the client loads the terrain.
        player.entity().set_fall_distance(host, 0.0);
        player.entity().set_invulnerable_time(host, 120);
        send(
            player,
            host,
            format!("已随机传送到 ({x:.0}, 120, {z:.0})，RTP 冷却 60 秒。"),
        );
    } else {
        lock(state).rtp_until.remove(&player.uuid());
        send(player, host, "随机传送失败，请稍后再试。");
    }
}

fn handle_tpa(
    auth: &Mutex<AuthState>,
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
    here: bool,
) {
    if args.len() != 1 {
        send(
            player,
            host,
            if here {
                "用法：/tpahere <玩家>"
            } else {
                "用法：/tpa <玩家>"
            },
        );
        return;
    }
    let Some(target) = host.players().player_by_name(args[0]) else {
        send(player, host, "目标玩家不在线。");
        return;
    };
    if target.uuid() == player.uuid() {
        send(player, host, "不能向自己发送传送请求。");
        return;
    }
    if !is_authenticated_player(auth, target) {
        send(player, host, "目标玩家尚未完成登录。");
        return;
    }
    let from_name = player.name(host).unwrap_or_else(|| "?".to_string());
    let target_name = target.name(host).unwrap_or_else(|| "?".to_string());
    let mut state = lock(state);
    state
        .tpa
        .retain(|request| !(request.from == player.uuid() && request.to == target.uuid()));
    state.tpa.push(TpaRequest {
        from: player.uuid(),
        from_name: from_name.clone(),
        to: target.uuid(),
        here,
        expires: Instant::now() + TPA_TTL,
    });
    drop(state);
    send(player, host, format!("已向 {target_name} 发送传送请求。"));
    let action = if here {
        "传送到你这里"
    } else {
        "接受你的传送"
    };
    send(
        target,
        host,
        format!(
            "{from_name} 请求{action}。输入 /tpaccept {from_name} 或 /tpdeny {from_name}，60 秒内有效。"
        ),
    );
}

fn find_request_index(state: &EssentialsState, to: u128, from_name: Option<&str>) -> Option<usize> {
    state.tpa.iter().rposition(|request| {
        request.to == to
            && from_name.is_none_or(|name| request.from_name.eq_ignore_ascii_case(name))
    })
}

fn handle_accept(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() > 1 {
        send(player, host, "用法：/tpaccept [玩家]");
        return;
    }
    let request = {
        let mut state = lock(state);
        let Some(index) = find_request_index(&state, player.uuid(), args.first().copied()) else {
            drop(state);
            send(player, host, "没有等待你处理的传送请求。");
            return;
        };
        state.tpa.remove(index)
    };
    let Some(from) = host.player(request.from) else {
        send(player, host, "请求者已经离线。");
        return;
    };
    let Some(to) = host.player(request.to) else {
        send(player, host, "目标玩家已经离线。");
        return;
    };
    let (mover, anchor) = if request.here { (to, from) } else { (from, to) };
    let Some(dimension) = anchor.dimension(host) else {
        send(player, host, "无法读取目标位置。");
        return;
    };
    let Some(pos) = anchor.entity().position(host) else {
        send(player, host, "无法读取目标位置。");
        return;
    };
    let rotation = anchor.entity().rotation(host);
    let moved = mover
        .entity()
        .teleport_to_level(host, &dimension.to_string(), pos, rotation);
    if !moved {
        send(player, host, "传送失败。");
        return;
    }
    let player_name = player.name(host).unwrap_or_else(|| "玩家".to_string());
    send(
        player,
        host,
        format!("已接受 {} 的传送请求。", request.from_name),
    );
    send(
        from,
        host,
        format!("{player_name} 已接受你的传送请求，正在处理传送。"),
    );
}

fn handle_deny(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() > 1 {
        send(player, host, "用法：/tpdeny [玩家]");
        return;
    }
    let request = {
        let mut state = lock(state);
        let Some(index) = find_request_index(&state, player.uuid(), args.first().copied()) else {
            drop(state);
            send(player, host, "没有等待你处理的传送请求。");
            return;
        };
        state.tpa.remove(index)
    };
    send(
        player,
        host,
        format!("已拒绝 {} 的传送请求。", request.from_name),
    );
    if let Some(from) = host.player(request.from) {
        send(from, host, "你的传送请求已被拒绝。");
    }
}

fn capture_home(host: &mut dyn ServerHost, player: PlayerRef) -> Result<Home, String> {
    let dimension = player
        .dimension(host)
        .ok_or_else(|| "无法读取当前维度".to_string())?;
    let pos = player
        .entity()
        .position(host)
        .ok_or_else(|| "无法读取当前位置".to_string())?;
    if !pos.iter().all(|value| value.is_finite()) {
        return Err("当前位置无效".to_string());
    }
    Ok(Home {
        dimension: dimension.to_string(),
        pos,
        rotation: player.entity().rotation(host),
    })
}

fn handle_sethome(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() > 1 {
        send(player, host, "用法：/sethome [名称]");
        return;
    }
    let name = match normalize_home_name(args.first().copied()) {
        Ok(name) => name,
        Err(error) => {
            send(player, host, error);
            return;
        }
    };
    let home = match capture_home(host, player) {
        Ok(home) => home,
        Err(error) => {
            send(player, host, error);
            return;
        }
    };
    let mut state = lock(state);
    state.ensure_homes(host);
    if let Some(error) = &state.load_error {
        send(player, host, format!("家数据不可用：{error}"));
        return;
    }
    let Some(mut file) = state.homes.clone() else {
        send(player, host, "家数据不可用。");
        return;
    };
    let homes = file.players.entry(player_key(player)).or_default();
    if !homes.contains_key(&name) && homes.len() >= HOME_LIMIT {
        send(player, host, format!("家数量已达上限（{HOME_LIMIT} 个）。"));
        return;
    }
    homes.insert(name.clone(), home);
    if let Err(error) = save_homes(host, &file) {
        send(player, host, error);
        return;
    }
    state.homes = Some(file);
    drop(state);
    send(player, host, format!("已设置家：{name}"));
}

fn handle_home(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() > 1 {
        send(player, host, "用法：/home [名称]");
        return;
    }
    let name = match normalize_home_name(args.first().copied()) {
        Ok(name) => name,
        Err(error) => {
            send(player, host, error);
            return;
        }
    };
    let mut state = lock(state);
    state.ensure_homes(host);
    let Some(home) = state
        .homes
        .as_ref()
        .and_then(|file| file.players.get(&player_key(player)))
        .and_then(|homes| homes.get(&name))
        .cloned()
    else {
        drop(state);
        send(player, host, format!("没有找到家：{name}"));
        return;
    };
    drop(state);
    let moved = player
        .entity()
        .teleport_to_level(host, &home.dimension, home.pos, home.rotation);
    if moved {
        send(player, host, format!("已传送到家：{name}"));
    } else {
        send(player, host, "传送回家失败。");
    }
}

fn handle_delhome(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() > 1 {
        send(player, host, "用法：/delhome [名称]");
        return;
    }
    let name = match normalize_home_name(args.first().copied()) {
        Ok(name) => name,
        Err(error) => {
            send(player, host, error);
            return;
        }
    };
    let mut state = lock(state);
    state.ensure_homes(host);
    let Some(mut file) = state.homes.clone() else {
        send(player, host, "家数据不可用。");
        return;
    };
    let removed = file
        .players
        .get_mut(&player_key(player))
        .and_then(|homes| homes.remove(&name));
    if removed.is_none() {
        send(player, host, format!("没有找到家：{name}"));
        return;
    }
    if let Err(error) = save_homes(host, &file) {
        send(player, host, error);
        return;
    }
    state.homes = Some(file);
    drop(state);
    send(player, host, format!("已删除家：{name}"));
}

fn handle_homes(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if !args.is_empty() {
        send(player, host, "用法：/homes");
        return;
    }
    let mut state = lock(state);
    state.ensure_homes(host);
    let names: Vec<String> = state
        .homes
        .as_ref()
        .and_then(|file| file.players.get(&player_key(player)))
        .map(|homes| homes.keys().cloned().collect())
        .unwrap_or_default();
    drop(state);
    if names.is_empty() {
        send(player, host, "你还没有设置家，使用 /sethome [名称]。");
    } else {
        send(player, host, format!("你的家：{}", names.join("、")));
    }
}

fn teleport_world_spawn(host: &mut dyn ServerHost, player: PlayerRef) -> bool {
    let Some(level) = player.level(host) else {
        return false;
    };
    let Some(data) = level.respawn_data(host) else {
        return false;
    };
    let pos = [
        f64::from(data.pos[0]) + 0.5,
        f64::from(data.pos[1]),
        f64::from(data.pos[2]) + 0.5,
    ];
    player.entity().teleport_to_level(
        host,
        "minecraft:overworld",
        pos,
        Some([data.yaw, data.pitch]),
    )
}

pub(crate) fn menu_rtp(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    handle_rtp(state, host, player);
}

pub(crate) fn menu_fly(host: &mut dyn ServerHost, player: PlayerRef) {
    handle_fly(host, player);
}

pub(crate) fn menu_spawn(host: &mut dyn ServerHost, player: PlayerRef) {
    handle_spawn(host, player);
}

pub(crate) fn menu_home(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    handle_home(state, host, player, &[]);
}

pub(crate) fn menu_money(
    economy_state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    handle_money(economy_state, host, player, &[]);
}

fn handle_spawn(host: &mut dyn ServerHost, player: PlayerRef) {
    if teleport_world_spawn(host, player) {
        let _ = player.tell(
            host,
            theme::t("🍓 已回到甜蜜草莓主城。", theme::GREEN, true),
        );
    } else {
        let _ = player.tell(
            host,
            theme::t("🍓 传送失败：无法读取世界出生点。", theme::RED, true),
        );
    }
}

pub(crate) fn menu_back(host: &mut dyn ServerHost, player: PlayerRef) {
    handle_back(host, player);
}

fn handle_back(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(location) = player.last_death_location(host) else {
        let _ = player.tell(
            host,
            theme::t("🍓 还没有死亡记录，无法 /back。", theme::RED, true),
        );
        return;
    };
    let block = location.pos();
    let target = [
        f64::from(block.x) + 0.5,
        f64::from(block.y),
        f64::from(block.z) + 0.5,
    ];
    if player
        .entity()
        .teleport_to_level(host, &location.dimension().to_string(), target, None)
    {
        let _ = player.tell(
            host,
            theme::t("🍓 已返回上次死亡地点。", theme::GREEN, true),
        );
    } else {
        let _ = player.tell(
            host,
            theme::t("🍓 返回失败：目标维度不可用。", theme::RED, true),
        );
    }
}

fn handle_setspawn(host: &mut dyn ServerHost, player: PlayerRef, permission: u8) {
    if permission < 2 {
        send(player, host, "你没有权限设置世界出生点。");
        return;
    }
    let Some(level) = player.level(host) else {
        send(player, host, "无法读取当前世界。");
        return;
    };
    let Some(pos) = player.entity().position(host) else {
        send(player, host, "无法读取当前位置。");
        return;
    };
    let rotation = player.entity().rotation(host).unwrap_or([0.0, 0.0]);
    let block = [
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    ];
    if level.set_respawn_data(host, block, rotation[0], rotation[1]) {
        send(
            player,
            host,
            format!(
                "已将世界出生点设置到 {}, {}, {}",
                block[0], block[1], block[2]
            ),
        );
    } else {
        send(player, host, "设置失败：出生点必须在主世界可生成范围内。");
    }
}

fn handle_heal(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(living) = host.living(player.entity()) else {
        send(player, host, "无法读取生命值。");
        return;
    };
    let Some(max) = living.max_health(host) else {
        send(player, host, "无法读取生命值。");
        return;
    };
    if living.set_health(host, max) {
        send(player, host, "已恢复生命值。");
    } else {
        send(player, host, "恢复生命值失败。");
    }
}

fn handle_feed(host: &mut dyn ServerHost, player: PlayerRef) {
    if player.feed(host, 20, 1.0) {
        send(player, host, "已补满饥饿值。");
    } else {
        send(player, host, "补充饥饿值失败。");
    }
}

fn handle_fly(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(mut abilities) = player.abilities(host) else {
        send(player, host, "无法读取飞行权限。");
        return;
    };
    let enable = !abilities.may_fly;
    abilities.may_fly = enable;
    abilities.flying = enable;
    if player.set_abilities(host, abilities) {
        send(
            player,
            host,
            if enable {
                "飞行已开启。"
            } else {
                "飞行已关闭。"
            },
        );
    } else {
        send(player, host, "修改飞行状态失败。");
    }
}

fn handle_gm(host: &mut dyn ServerHost, player: PlayerRef, args: &[&str], permission: u8) {
    if permission < 2 {
        send(player, host, "你没有权限修改游戏模式。");
        return;
    }
    if args.len() != 1 {
        send(
            player,
            host,
            "用法：/gm <survival|creative|adventure|spectator>",
        );
        return;
    }
    let mode = match args[0].to_ascii_lowercase().as_str() {
        "survival" | "s" | "0" => GameMode::Survival,
        "creative" | "c" | "1" => GameMode::Creative,
        "adventure" | "a" | "2" => GameMode::Adventure,
        "spectator" | "sp" | "3" => GameMode::Spectator,
        _ => {
            send(player, host, "未知游戏模式。");
            return;
        }
    };
    if player.set_game_mode(host, mode) {
        send(player, host, format!("游戏模式已设置为 {}.", args[0]));
    } else {
        send(player, host, "修改游戏模式失败。");
    }
}

fn parse_amount(raw: &str) -> Result<i64, String> {
    let value = raw
        .parse::<i64>()
        .map_err(|_| "金额必须是整数".to_string())?;
    if value < 0 {
        return Err("金额不能为负数".to_string());
    }
    Ok(value)
}

fn handle_money(
    economy_state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if !args.is_empty() {
        send(player, host, "用法：/money");
        return;
    }
    let Some(name) = player.name(host) else {
        send(player, host, "无法读取玩家名。");
        return;
    };
    match economy::ensure_player(economy_state, host, &name) {
        Ok(_) => match economy::balance_of(economy_state, host, &name) {
            Ok(balance) => send(player, host, format!("你的金币：{balance}")),
            Err(error) => send(player, host, format!("读取金币失败：{error}")),
        },
        Err(error) => send(player, host, format!("读取金币失败：{error}")),
    }
}

fn handle_pay(
    economy_state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if args.len() != 2 {
        send(player, host, "用法：/pay <玩家> <金额>");
        return;
    }
    let Some(target) = host.players().player_by_name(args[0]) else {
        send(player, host, "目标玩家不在线。");
        return;
    };
    let Some(from_name) = player.name(host) else {
        send(player, host, "无法读取玩家名。");
        return;
    };
    let Some(to_name) = target.name(host) else {
        send(player, host, "无法读取目标玩家名。");
        return;
    };
    let amount = match parse_amount(args[1]) {
        Ok(amount) if amount > 0 => amount,
        Ok(_) => {
            send(player, host, "金额必须大于 0。");
            return;
        }
        Err(error) => {
            send(player, host, &error);
            return;
        }
    };
    match economy::transfer(economy_state, host, &from_name, &to_name, amount) {
        Ok((from_balance, to_balance)) => {
            send(
                player,
                host,
                format!("已向 {to_name} 转账 {amount}，你的余额：{from_balance}"),
            );
            send(
                target,
                host,
                format!("{from_name} 向你转账 {amount}，你的余额：{to_balance}"),
            );
        }
        Err(error) => send(player, host, format!("转账失败：{error}")),
    }
}

fn handle_baltop(
    economy_state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
) {
    if !args.is_empty() {
        send(player, host, "用法：/baltop");
        return;
    }
    match economy::top(economy_state, host, 5) {
        Ok(rows) if rows.is_empty() => send(player, host, "还没有金币记录。"),
        Ok(rows) => {
            let mut text = String::from("金币排行榜：");
            for (index, (name, amount)) in rows.iter().enumerate() {
                text.push_str(&format!(" {}. {}={amount}", index + 1, name));
            }
            send(player, host, text);
        }
        Err(error) => send(player, host, format!("读取排行榜失败：{error}")),
    }
}

fn handle_eco(
    economy_state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
    permission: u8,
) {
    if permission < 2 {
        send(player, host, "你没有权限管理金币。");
        return;
    }
    let Some(action) = args.first().copied() else {
        send(
            player,
            host,
            "用法：/eco set|add|take <玩家> <金额>，或 /eco start <金额>",
        );
        return;
    };
    if action.eq_ignore_ascii_case("start") {
        if args.len() != 2 {
            send(player, host, "用法：/eco start <金额>");
            return;
        }
        let amount = match parse_amount(args[1]) {
            Ok(amount) => amount,
            Err(error) => {
                send(player, host, &error);
                return;
            }
        };
        match economy::set_start_balance(economy_state, host, amount) {
            Ok(amount) => send(player, host, format!("已设置新玩家初始金币为 {amount}。")),
            Err(error) => send(player, host, format!("设置失败：{error}")),
        }
        return;
    }
    if args.len() != 3 {
        send(player, host, "用法：/eco set|add|take <玩家> <金额>");
        return;
    }
    let target = args[1];
    let Ok(amount) = parse_amount(args[2]) else {
        send(player, host, "金额必须是非负整数。");
        return;
    };
    let result = if action.eq_ignore_ascii_case("set") {
        economy::set_balance(economy_state, host, target, amount)
    } else if action.eq_ignore_ascii_case("add") {
        economy::add_balance(economy_state, host, target, amount)
    } else if action.eq_ignore_ascii_case("take") {
        economy::take_balance(economy_state, host, target, amount)
    } else {
        send(player, host, "操作只能是 set、add、take 或 start。");
        return;
    };
    match result {
        Ok(balance) => send(player, host, format!("{target} 的金币已调整为 {balance}。")),
        Err(error) => send(player, host, format!("修改金币失败：{error}")),
    }
}

fn handle_servername(
    scoreboard_state: &Mutex<ScoreboardState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
    permission: u8,
) {
    if permission < 2 {
        send(player, host, "你没有权限修改服务器名称。");
        return;
    }
    if args.is_empty() {
        send(player, host, "用法：/servername <名称>");
        return;
    }
    let name = args.join(" ");
    match scoreboard::set_server_name(scoreboard_state, host, &name) {
        Ok(()) => send(player, host, format!("服务器名称已设置为：{name}")),
        Err(error) => send(player, host, format!("设置服务器名称失败：{error}")),
    }
}

fn handle_ip(
    auth_state: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    args: &[&str],
    permission: u8,
) {
    let target = if let Some(name) = args.first() {
        if permission < 2 {
            send(player, host, "你没有权限查看其他玩家的真实 IP。");
            return;
        }
        match host.players().player_by_name(name) {
            Some(target) => target,
            None => {
                send(player, host, "目标玩家不在线。");
                return;
            }
        }
    } else {
        player
    };
    let Some(name) = target.name(host) else {
        send(player, host, "无法读取玩家名。");
        return;
    };
    match auth::real_ip_of(auth_state, target.uuid()) {
        Some(ip) => send(player, host, format!("{name} 的真实 IP：{ip}")),
        None => send(player, host, "没有找到该玩家的会话。"),
    }
}

pub fn player_leaving(
    auth: &Mutex<AuthState>,
    state: &Mutex<EssentialsState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerLeavingEvent<'_>,
) {
    let _ = auth;
    lock(state)
        .tpa
        .retain(|request| request.from != event.player && request.to != event.player);
}

pub fn player_logged_out(
    _auth: &Mutex<AuthState>,
    state: &Mutex<EssentialsState>,
    _host: &mut dyn ServerHost,
    event: &mut PlayerLoggedOutEvent<'_>,
) {
    lock(state)
        .tpa
        .retain(|request| request.from != event.player && request.to != event.player);
}

pub fn server_tick(
    state: &Mutex<EssentialsState>,
    host: &mut dyn ServerHost,
    event: &mut ServerTickEvent<'_>,
) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let expired = {
        let mut state = lock(state);
        let now = Instant::now();
        let mut expired = Vec::new();
        state.tpa.retain(|request| {
            if request.expires > now {
                true
            } else {
                expired.push(request.clone());
                false
            }
        });
        expired
    };
    for request in expired {
        if let Some(target) = host.player(request.to) {
            send(
                target,
                host,
                format!("{} 的传送请求已过期。", request.from_name),
            );
        }
        if let Some(from) = host.player(request.from) {
            send(from, host, "传送请求已过期。");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_names_are_normalized_and_validated() {
        assert_eq!(normalize_home_name(None).unwrap(), "home");
        assert_eq!(normalize_home_name(Some("Base_1")).unwrap(), "base_1");
        assert!(normalize_home_name(Some("bad name")).is_err());
        assert!(normalize_home_name(Some("")).is_err());
    }
}
