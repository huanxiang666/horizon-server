//! Native GWork: four weighted prize pools, a 180-second round timer, one
//! free claim per player per round, and paid lottery draws. State lives in
//! `gwork.json` in the world's mod data so restarting cannot mint extra claims.

use crate::auth::{self, AuthState};
use crate::economy::{self, EconomyState};
use crate::menu;
use crate::gwork_names;
use crate::theme;
use mod_api::{
    Command, ConfigFileError, ConfigPath, Flow, Identifier, ItemStack, MenuClickedEvent,
    MenuClosedEvent, MenuReplace, PlayerRef, RegisteredPlayerCommandEvent, ServerHost,
    ServerTickEvent, ServerTickPhase, Text,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const GWORK_FILE: &str = "gwork.json";
const ROUND_SECONDS: u64 = 180;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Reward {
    pool: String,
    item: String,
    count: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct GworkFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    round_id: u64,
    #[serde(default)]
    next_round_at: u64,
    /// Unix time when the last authenticated player left; zero while active.
    #[serde(default)]
    paused_at: u64,
    #[serde(default)]
    coins: i64,
    #[serde(default)]
    rewards: Vec<Reward>,
    #[serde(default)]
    claimed: BTreeMap<String, u64>,
}

#[derive(Clone, Debug)]
struct PoolItem {
    item: String,
    min: u32,
    max: u32,
    weight: u64,
}

#[derive(Clone, Debug)]
struct Pool {
    key: &'static str,
    label: &'static str,
    cost: i64,
    min_players: usize,
    items: Vec<PoolItem>,
}

#[derive(Debug)]
struct MenuMark {
    window: i32,
}

#[derive(Debug, Default)]
pub struct GworkState {
    file: Option<GworkFile>,
    load_error: Option<String>,
    pools: Option<Vec<Pool>>,
    menus: HashMap<u128, MenuMark>,
    rng: u64,
}

fn lock(state: &Mutex<GworkState>) -> std::sync::MutexGuard<'_, GworkState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

fn player_key(player: PlayerRef) -> String {
    format!("{:032x}", player.uuid())
}

fn next_random(state: &mut GworkState, bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    let mut x = state.rng ^ (now() << 17) ^ u64::from(std::process::id());
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    state.rng = x;
    x % bound
}

fn parse_pools() -> Vec<Pool> {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("gwork_pools.json")).unwrap_or_default();
    let mut pools = Vec::new();
    for (key, label, cost, min_players) in [
        ("bronze", "青铜", 100i64, 1usize),
        ("silver", "白银", 1000, 5),
        ("gold", "黄金", 5000, 10),
        ("diamond", "钻石", 10000, 20),
    ] {
        let mut items = Vec::new();
        if let Some(rows) = value.get(key).and_then(|row| row.as_array()) {
            for row in rows {
                let Some(row) = row.as_array() else { continue };
                let Some(name) = row.first().and_then(|value| value.as_str()) else {
                    continue;
                };
                let min = row.get(1).and_then(|value| value.as_u64()).unwrap_or(1) as u32;
                let max = row.get(2).and_then(|value| value.as_u64()).unwrap_or(1) as u32;
                let weight = row.get(3).and_then(|value| value.as_u64()).unwrap_or(0);
                if weight == 0 {
                    continue;
                }
                let item = format!("minecraft:{}", name.to_ascii_lowercase());
                items.push(PoolItem {
                    item,
                    min: min.max(1),
                    max: max.max(min),
                    weight,
                });
            }
        }
        pools.push(Pool {
            key,
            label,
            cost,
            min_players,
            items,
        });
    }
    pools
}

fn load(host: &mut dyn ServerHost) -> Result<GworkFile, String> {
    let path = ConfigPath::new(GWORK_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("GWork 数据格式错误: {error}"))
        }
        Err(ConfigFileError::NotFound) => Ok(GworkFile::default()),
        Err(error) => Err(format!("读取 GWork 数据失败: {error}")),
    }
}

fn ensure(state: &mut GworkState, host: &mut dyn ServerHost) {
    if state.file.is_none() && state.load_error.is_none() {
        match load(host) {
            Ok(mut file) => {
                if file.version == 0 {
                    file.version = 1;
                }
                if file.next_round_at == 0 {
                    file.next_round_at = now();
                }
                state.file = Some(file);
            }
            Err(error) => {
                log::error!("gwork: {error}");
                state.load_error = Some(error);
            }
        }
    }
    if state.pools.is_none() {
        state.pools = Some(parse_pools());
    }
}

fn save(state: &mut GworkState, host: &mut dyn ServerHost) -> Result<(), String> {
    let Some(file) = state.file.as_ref() else {
        return Err("GWork 数据未加载".to_string());
    };
    let path = ConfigPath::new(GWORK_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存 GWork 数据失败: {error}"))
}

fn pick(state: &mut GworkState, pool: &Pool) -> Option<(String, u32)> {
    let total: u64 = pool.items.iter().map(|item| item.weight).sum();
    if total == 0 {
        return None;
    }
    let mut roll = next_random(state, total);
    for item in &pool.items {
        if roll < item.weight {
            let count = item.min + next_random(state, u64::from(item.max - item.min + 1)) as u32;
            return Some((item.item.clone(), count.max(1)));
        }
        roll -= item.weight;
    }
    pool.items
        .last()
        .map(|item| (item.item.clone(), item.min.max(1)))
}

fn give_item(host: &mut dyn ServerHost, player: PlayerRef, item: &str, count: u32) -> bool {
    let Ok(identifier) = Identifier::parse(item) else {
        return false;
    };
    let Some(key) = host.item_key(&identifier) else {
        return false;
    };
    let mut left = count;
    while left > 0 {
        let chunk = left.min(64);
        let mut stack = ItemStack::of(key);
        if stack.set_count(chunk).is_err() {
            if stack.set_count(1).is_err() {
                return false;
            }
            left -= 1;
        } else {
            left -= chunk;
        }
        if player.give_stack(host, stack).is_err() {
            return false;
        }
    }
    true
}

fn broadcast(host: &mut dyn ServerHost, text: impl Into<String>) {
    let _ = host.messages().broadcast(Text::literal(text));
}

fn broadcast_text(auth: &Mutex<AuthState>, host: &mut dyn ServerHost, text: Text) {
    for player in host.players().server_players() {
        if auth::is_authenticated(auth, player.uuid()) {
            let _ = player.tell(host, text.clone());
        }
    }
}

fn start_round(state: &mut GworkState, auth: &Mutex<AuthState>, host: &mut dyn ServerHost) {
    ensure(state, host);
    let online = host
        .players()
        .server_players()
        .iter()
        .filter(|player| auth::is_authenticated(auth, player.uuid()))
        .count()
        .max(1);
    let pools = state.pools.clone().unwrap_or_default();
    let mut rewards = Vec::new();
    for pool in pools.iter().filter(|pool| pool.min_players <= online) {
        if let Some((item, count)) = pick(state, pool) {
            rewards.push(Reward {
                pool: pool.key.to_string(),
                item,
                count,
            });
        }
    }
    let coins = 5 + next_random(state, 96) as i64;
    let Some(file) = state.file.as_mut() else {
        return;
    };
    file.round_id += 1;
    file.next_round_at = now() + ROUND_SECONDS;
    file.paused_at = 0;
    file.coins = coins;
    file.rewards = rewards;
    file.claimed.clear();
    let round = file.round_id;
    let reward_count = file.rewards.len();
    if let Err(error) = save(state, host) {
        log::warn!("gwork: {error}");
    }
    if reward_count > 0 {
        let mut msg = theme::t(
            format!("🍓 花式生存 · GWork 第 {round} 轮开启 🍓"),
            theme::PINK,
            true,
        );
        msg = msg
            .append(Text::literal("\n"))
            .append(theme::t(
                format!("奖励 {reward_count} 项 · 在线 {online} 人 · 金币 +{coins}"),
                theme::WHITE,
                false,
            ))
            .append(Text::literal("\n"))
            .append(theme::footer())
            .append(Text::literal("\n"))
            .append(theme::t(
                "输入 /gwork claim 领取本轮奖励",
                theme::GOLD,
                false,
            ));
        broadcast_text(auth, host, msg);
    }
}

fn claim(
    state: &Mutex<GworkState>,
    economy: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    let name = player.name(host).unwrap_or_default();
    let key = player_key(player);
    let mut state = lock(state);
    ensure(&mut state, host);
    if let Some(error) = state.load_error.clone() {
        let _ = player.tell(host, Text::literal(error));
        return;
    }
    let Some(file) = state.file.as_ref() else {
        return;
    };
    if file.rewards.is_empty() {
        let _ = player.tell(
            host,
            theme::t("🍓 本轮没有可领取的奖励。", theme::RED, true),
        );
        return;
    }
    if file.claimed.get(&key) == Some(&file.round_id) {
        let left = file.next_round_at.saturating_sub(now());
        let _ = player.tell(
            host,
            theme::t(
                format!("🍓 本轮已领取，下一轮还有 {left} 秒。"),
                theme::GOLD,
                false,
            ),
        );
        return;
    }
    let rewards = file.rewards.clone();
    let coins = file.coins;
    let round = file.round_id;
    let mut given = 0usize;
    for reward in &rewards {
        if give_item(host, player, &reward.item, reward.count) {
            given += 1;
        }
    }
    if coins > 0 {
        if let Err(error) = economy::add_balance(economy, host, &name, coins) {
            log::warn!("gwork: coin reward failed: {error}");
        }
    }
    if let Some(file) = state.file.as_mut() {
        file.claimed.insert(key, round);
    }
    if let Err(error) = save(&mut state, host) {
        log::warn!("gwork: {error}");
    }
    let _ = player.tell(
        host,
        theme::t(
            format!(
                "🍓 领取成功：{given}/{} 项物品，金币 +{coins}。",
                rewards.len()
            ),
            theme::GREEN,
            true,
        ),
    );
}

fn lottery(
    state: &Mutex<GworkState>,
    economy: &Mutex<EconomyState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    cost: i64,
) {
    let name = player.name(host).unwrap_or_default();
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(pools) = state.pools.as_ref() else {
        return;
    };
    let Some(pool) = pools.iter().find(|pool| pool.cost == cost).cloned() else {
        let _ = player.tell(
            host,
            Text::literal("档位：/gwork 100 | 1000 | 5000 | 10000"),
        );
        return;
    };
    let balance = economy::balance_of(economy, host, &name).unwrap_or(0);
    if balance < pool.cost {
        let _ = player.tell(
            host,
            Text::literal(format!("金币不足：需要 {}，当前 {balance}。", pool.cost)),
        );
        return;
    }
    if let Err(error) = economy::take_balance(economy, host, &name, pool.cost) {
        let _ = player.tell(host, Text::literal(error));
        return;
    }
    let Some((item, count)) = pick(&mut state, &pool) else {
        let _ = economy::add_balance(economy, host, &name, pool.cost);
        let _ = player.tell(host, Text::literal("奖池为空，已退款。"));
        return;
    };
    if !give_item(host, player, &item, count) {
        let _ = economy::add_balance(economy, host, &name, pool.cost);
        let _ = player.tell(host, Text::literal("物品发放失败，已退款。"));
        return;
    }
    drop(state);
    let item_name = gwork_names::name(&item);
    let mut msg = theme::t(
        format!("🍓 {name} 在 {} 抽中了 {item_name} ×{count}！", pool.label),
        theme::PINK,
        true,
    );
    msg = msg
        .append(Text::literal("\n"))
        .append(theme::t(
            format!("花费 {} 金币", pool.cost),
            theme::GOLD,
            false,
        ))
        .append(Text::literal("\n"))
        .append(theme::footer());
    broadcast_text(auth, host, msg);
}

fn status(state: &Mutex<GworkState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let key = player_key(player);
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_ref() else {
        return;
    };
    let left = file.next_round_at.saturating_sub(now());
    let claimed = file.claimed.get(&key) == Some(&file.round_id);
    let rewards = file
        .rewards
        .iter()
        .map(|reward| format!("{}×{}", gwork_names::name(&reward.item), reward.count))
        .collect::<Vec<_>>()
        .join("、");
    let line = format!(
        "GWork 第 {} 轮 · 下一轮 {} 秒 · 本轮金币 +{} · 奖励 {} · 你{}",
        file.round_id,
        left,
        file.coins,
        if rewards.is_empty() {
            "无".to_string()
        } else {
            rewards
        },
        if claimed { "已领取" } else { "未领取" }
    );
    let _ = player.tell(host, Text::literal(line));
}

fn pool_line(pool: &Pool) -> String {
    format!(
        "{}池 {} 金币 / 需 {} 人",
        pool.label, pool.cost, pool.min_players
    )
}

pub fn open_menu(state: &Mutex<GworkState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let mut items = vec![None; 54];
    items[10] = menu::item(
        host,
        "minecraft:chest",
        "免费领取本轮奖励",
        theme::GREEN,
        &["每个账号每轮一次", "/gwork claim"],
    );
    for (slot, cost, id, label) in [
        (12, 100, "minecraft:coal", "青铜池 100 金币"),
        (13, 1000, "minecraft:iron_ingot", "白银池 1000 金币"),
        (14, 5000, "minecraft:gold_ingot", "黄金池 5000 金币"),
        (15, 10000, "minecraft:diamond", "钻石池 10000 金币"),
    ] {
        items[slot] = menu::item(
            host,
            id,
            label,
            theme::GOLD,
            &["点击立即抽一次", "概率按原始 GWork 权重"],
        );
        let _ = cost;
    }
    items[16] = menu::item(
        host,
        "minecraft:paper",
        "GWork 状态",
        theme::PINK,
        &["查看本轮剩余时间与奖励", "/gwork status"],
    );
    items[22] = menu::item(host, "minecraft:barrier", "关闭", theme::RED, &["关闭菜单"]);
    let title = theme::t("🍓 GWork 奖池 · 花式生存", theme::PINK, true);
    match host.open_menu(player.uuid(), 6, title, items, MenuReplace::CloseFirst) {
        Ok(Some(window)) => {
            lock(state).menus.insert(player.uuid(), MenuMark { window });
        }
        Ok(None) => {
            let _ = player.tell(host, Text::literal("GWork 菜单打开失败。"));
        }
        Err(error) => log::warn!("gwork: menu open failed: {error:?}"),
    }
}

pub fn menu_clicked(
    state: &Mutex<GworkState>,
    economy: &Mutex<EconomyState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &MenuClickedEvent,
) -> bool {
    let ours = lock(state).menus.get(&event.uuid).map(|mark| mark.window) == Some(event.window);
    if !ours {
        return false;
    }
    let Some(player) = host.player(event.uuid) else {
        return true;
    };
    match event.slot {
        10 => claim(state, economy, host, player),
        12 => lottery(state, economy, auth, host, player, 100),
        13 => lottery(state, economy, auth, host, player, 1000),
        14 => lottery(state, economy, auth, host, player, 5000),
        15 => lottery(state, economy, auth, host, player, 10000),
        16 => status(state, host, player),
        22 => {
            host.close_menu(event.uuid);
        }
        _ => {}
    }
    true
}

pub fn menu_closed(state: &Mutex<GworkState>, event: &MenuClosedEvent) {
    let mut state = lock(state);
    if state.menus.get(&event.uuid).map(|mark| mark.window) == Some(event.window) {
        state.menus.remove(&event.uuid);
    }
}

pub fn server_tick(
    state: &Mutex<GworkState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut ServerTickEvent<'_>,
) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let online = host
        .players()
        .server_players()
        .iter()
        .filter(|player| auth::is_authenticated(auth, player.uuid()))
        .count();
    let mut state = lock(state);
    ensure(&mut state, host);
    if online == 0 {
        // Pause the round timer while nobody is authenticated. The elapsed
        // pause is added back when the first player returns.
        let mut changed = false;
        if let Some(file) = state.file.as_mut() {
            if file.paused_at == 0 {
                file.paused_at = now();
                changed = true;
            }
        }
        if changed {
            if let Err(error) = save(&mut state, host) {
                log::warn!("gwork: {error}");
            }
        }
        return;
    }
    let mut resumed = false;
    if let Some(file) = state.file.as_mut() {
        if file.paused_at != 0 {
            let elapsed = now().saturating_sub(file.paused_at);
            file.next_round_at = file.next_round_at.saturating_add(elapsed);
            file.paused_at = 0;
            resumed = true;
        }
    }
    if resumed {
        if let Err(error) = save(&mut state, host) {
            log::warn!("gwork: {error}");
        }
    }
    let due = state
        .file
        .as_ref()
        .is_some_and(|file| file.next_round_at <= now());
    if due {
        start_round(&mut state, auth, host);
    }
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.extend([Command::new("gwork")]);
}

pub fn registered_player_command(
    state: &Mutex<GworkState>,
    economy: &Mutex<EconomyState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let parts: Vec<&str> = event
        .raw
        .trim_start_matches('/')
        .split_whitespace()
        .collect();
    if parts.first().copied() != Some("gwork") {
        return Flow::Continue;
    }
    event.cancelled = true;
    let player = event.player;
    match parts.get(1).copied() {
        None | Some("status") => status(state, host, player),
        Some("claim") => claim(state, economy, host, player),
        Some("menu") => open_menu(state, host, player),
        Some(value) => match value.parse::<i64>() {
            Ok(cost) => lottery(state, economy, auth, host, player, cost),
            Err(_) => {
                let _ = player.tell(
                    host,
                    Text::literal("用法：/gwork claim | /gwork 100 | 1000 | 5000 | 10000"),
                );
            }
        },
    }
    Flow::Cancel
}

#[allow(dead_code)]
fn _pool_lines(pools: &[Pool]) -> Vec<String> {
    pools.iter().map(pool_line).collect()
}
