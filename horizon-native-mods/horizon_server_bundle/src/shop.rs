//! Native chest shops: a sign above a chest shows the item and price, an
//! item display floats above the sign, and buyers right-click the chest.
//! Stock is the chest's own container, so no duplicate item source exists.

use crate::claims::{self, ClaimState};
use crate::economy::{self, EconomyState};
use mod_api::{
    BreakBlockEvent, ClipBlock, ClipFluid, Command, ConfigFileError, ConfigPath, Flow, HostSide,
    HostTransaction, ITEMS, InteractionResult, ItemResource, PlayerRef,
    RegisteredPlayerCommandEvent, RightClickBlockEvent, ServerHost, Text,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const SHOP_FILE: &str = "shops.json";
const REACH: f64 = 5.0;
const MAX_SHOPS_PER_CLAIM: usize = 20;
const SHOP_LIFETIME: u64 = 30 * 86_400;
const ACTIVITY_LIMIT: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SaleRecord {
    buyer: String,
    price: i64,
    at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Shop {
    id: u64,
    owner_uuid: String,
    owner_name: String,
    dimension: String,
    pos: [i32; 3],
    item: String,
    price: i64,
    created_at: u64,
    #[serde(default)]
    expires_at: u64,
    #[serde(default)]
    sales: Vec<SaleRecord>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ShopFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    shops: Vec<Shop>,
    #[serde(default)]
    next_id: u64,
}

#[derive(Debug, Default)]
pub struct ShopState {
    file: Option<ShopFile>,
    load_error: Option<String>,
}

fn lock(state: &Mutex<ShopState>) -> std::sync::MutexGuard<'_, ShopState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

fn load(host: &mut dyn ServerHost) -> Result<ShopFile, String> {
    let path = ConfigPath::new(SHOP_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| format!("商店数据格式错误: {error}")),
        Err(ConfigFileError::NotFound) => Ok(ShopFile::default()),
        Err(error) => Err(format!("读取商店数据失败: {error}")),
    }
}

fn ensure(state: &mut ShopState, host: &mut dyn ServerHost) {
    if state.file.is_some() || state.load_error.is_some() {
        return;
    }
    match load(host) {
        Ok(mut file) => {
            if file.version == 0 {
                file.version = 1;
            }
            let max_id = file.shops.iter().map(|shop| shop.id).max().unwrap_or(0);
            file.next_id = file.next_id.max(max_id + 1);
            for shop in &mut file.shops {
                if shop.created_at == 0 {
                    shop.created_at = now();
                }
                if shop.expires_at == 0 {
                    shop.expires_at = shop.created_at.saturating_add(SHOP_LIFETIME);
                }
            }
            let shops = file.shops.clone();
            state.file = Some(file);
            // Existing signs written by older builds contained JSON strings.
            // Rewrite them once with SNBT text components so they read cleanly.
            for shop in &shops {
                if let Some(level) = host.level(&shop.dimension) {
                    refresh_sign(host, level, shop);
                }
            }
        }
        Err(error) => {
            log::error!("shop: {error}");
            state.load_error = Some(error);
        }
    }
}

fn save(state: &mut ShopState, host: &mut dyn ServerHost) -> Result<(), String> {
    let Some(file) = state.file.as_ref() else {
        return Err("商店数据未加载".to_string());
    };
    let path = ConfigPath::new(SHOP_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files().write(&path, &bytes).map_err(|error| format!("保存商店数据失败: {error}"))
}

fn tell(player: PlayerRef, host: &mut dyn ServerHost, message: impl Into<String>) {
    let _ = player.tell(host, Text::literal(message));
}

fn dimension(player: PlayerRef, host: &dyn ServerHost) -> String {
    player.dimension(host).map(|value| value.to_string()).unwrap_or_default()
}

fn chest_id(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3]) -> Option<String> {
    let key = level.block(host, pos)?;
    Some(key.id(host))
}

fn first_item(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3]) -> Option<String> {
    let cap = level.capability(host, &ITEMS, pos, None)?;
    let size = cap.size(host);
    for index in 0..size {
        let Some(resource) = cap.resource(host, index) else { continue };
        return Some(resource.as_stack().item().id(host));
    }
    None
}

fn stock_count(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3], item: &str) -> u32 {
    let Some(cap) = level.capability(host, &ITEMS, pos, None) else {
        return 0;
    };
    let size = cap.size(host);
    let mut total = 0u32;
    for index in 0..size {
        let Some(resource) = cap.resource(host, index) else { continue };
        if resource.as_stack().item().id(host) == item {
            total = total.saturating_add(cap.amount(host, index));
        }
    }
    total
}

fn snbt_text(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn sign_component(text: &str, color: &str, bold: bool) -> String {
    let mut out = format!("{{text:\"{}\",color:\"{}\"", snbt_text(text), color);
    if bold {
        out.push_str(",bold:1b");
    }
    out.push('}');
    out
}

fn sign_nbt(shop: &Shop, stock: Option<u32>) -> String {
    let item = shop.item.strip_prefix("minecraft:").unwrap_or(&shop.item);
    let line1 = sign_component("箱子商店", "gold", true);
    let line2 = sign_component(item, "aqua", false);
    let line3 = sign_component(&format!("{} 金币/个", shop.price), "yellow", false);
    let line4 = if shop.expires_at != 0 && shop.expires_at <= now() {
        sign_component("已过期", "red", false)
    } else {
        match stock {
            Some(0) => sign_component("已售罄", "red", false),
            Some(count) => sign_component(&format!("库存 {count}"), "green", false),
            None => sign_component(&shop.owner_name, "gray", false),
        }
    };
    format!(
        "{{front_text:{{messages:[{},{},{},{}]}}}}",
        line1, line2, line3, line4
    )
}

fn refresh_sign(host: &mut dyn ServerHost, level: mod_api::LevelRef, shop: &Shop) {
    let stock = stock_count(host, level, shop.pos, &shop.item);
    let sign_pos = [shop.pos[0], shop.pos[1] + 1, shop.pos[2]];
    let Some(id) = chest_id(host, level, sign_pos) else { return };
    if !id.contains("sign") {
        return;
    }
    let nbt = sign_nbt(shop, Some(stock));
    let command = format!(
        "data merge block {} {} {} {}",
        sign_pos[0], sign_pos[1], sign_pos[2], nbt
    );
    if !host.commands().run_command(&command) {
        log::warn!("shop: could not refresh sign for shop #{}", shop.id);
    }
}

fn place_visuals(host: &mut dyn ServerHost, level: mod_api::LevelRef, shop: &Shop) -> bool {
    let sign_pos = [shop.pos[0], shop.pos[1] + 1, shop.pos[2]];
    let Some(above) = chest_id(host, level, sign_pos) else { return false };
    if !matches!(above.as_str(), "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") {
        return false;
    }
    let sign_cmd = format!(
        "setblock {} {} {} minecraft:oak_sign[rotation=0] replace",
        sign_pos[0], sign_pos[1], sign_pos[2]
    );
    if !host.commands().run_command(&sign_cmd) {
        return false;
    }
    let nbt = sign_nbt(shop, None);
    let merge_cmd = format!(
        "data merge block {} {} {} {}",
        sign_pos[0], sign_pos[1], sign_pos[2], nbt
    );
    if !host.commands().run_command(&merge_cmd) {
        log::warn!("shop: sign text failed for shop #{}", shop.id);
    }
    let display_cmd = format!(
        "summon minecraft:item_display {:.2} {:.2} {:.2} {{Tags:[\"hs_shop_{}\"],item:{{id:\"{}\",count:1}},transformation:{{scale:[0.65f,0.65f,0.65f]}},billboard:\"center\"}}",
        f64::from(shop.pos[0]) + 0.5,
        f64::from(shop.pos[1]) + 2.25,
        f64::from(shop.pos[2]) + 0.5,
        shop.id,
        shop.item
    );
    if !host.commands().run_command(&display_cmd) {
        log::warn!("shop: item display failed for shop #{}", shop.id);
    }
    refresh_sign(host, level, shop);
    true
}

fn remove_visuals(host: &mut dyn ServerHost, level: mod_api::LevelRef, shop: &Shop) {
    let sign_pos = [shop.pos[0], shop.pos[1] + 1, shop.pos[2]];
    if let Some(id) = chest_id(host, level, sign_pos) {
        if id.contains("sign") {
            let _ = host.commands().run_command(&format!(
                "setblock {} {} {} air replace",
                sign_pos[0], sign_pos[1], sign_pos[2]
            ));
        }
    }
    let _ = host.commands().run_command(&format!("kill @e[tag=hs_shop_{}]", shop.id));
}

fn create(
    shop_state: &Mutex<ShopState>,
    claims_state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    price: i64,
) {
    if price <= 0 {
        tell(player, host, "价格必须大于 0。");
        return;
    }
    let Some(level) = player.level(host) else {
        tell(player, host, "无法读取所在世界。");
        return;
    };
    let Some(eye) = player.entity().eye_position(host) else {
        tell(player, host, "无法读取视线。");
        return;
    };
    let Some(view) = player.entity().view_vector(host) else {
        tell(player, host, "无法读取视线。");
        return;
    };
    let to = [eye[0] + view[0] * REACH, eye[1] + view[1] * REACH, eye[2] + view[2] * REACH];
    let Some(hit) = level.clip(host, eye, to, ClipBlock::Outline, ClipFluid::None) else {
        tell(player, host, "请看着领地内的箱子再输入 /shop create <价格>。");
        return;
    };
    if hit.miss {
        tell(player, host, "请看着领地内的箱子再输入 /shop create <价格>。");
        return;
    }
    let pos = hit.block;
    let Some(id) = chest_id(host, level, pos) else {
        tell(player, host, "目标不是可用的箱子。");
        return;
    };
    if !matches!(id.as_str(), "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel") {
        tell(player, host, "目标必须是箱子或木桶。");
        return;
    }
    if !claims::owns_claim_at(claims_state, host, player, pos[0], pos[2]) {
        tell(player, host, "只能在自己的领地内创建箱子商店。");
        return;
    }
    let Some(bounds) = claims::claim_bounds_for_owner(claims_state, host, player) else {
        tell(player, host, "只能在自己的领地内创建箱子商店。");
        return;
    };
    let Some(item) = first_item(host, level, pos) else {
        tell(player, host, "箱子里没有可出售的物品。");
        return;
    };
    let name = player.name(host).unwrap_or_default();
    let dim = dimension(player, host);
    let mut state = lock(shop_state);
    ensure(&mut state, host);
    if let Some(error) = state.load_error.clone() {
        tell(player, host, error);
        return;
    }
    let Some(file) = state.file.as_mut() else { return };
    if let Some(old) = file
        .shops
        .iter()
        .find(|shop| shop.pos == pos && shop.dimension == dim)
    {
        tell(player, host, format!("这里已经有商店 #{}（{} / 每件 {} 金币）。", old.id, old.item, old.price));
        return;
    }
    let count = file
        .shops
        .iter()
        .filter(|shop| {
            shop.owner_name.eq_ignore_ascii_case(&name)
                && shop.dimension == dim
                && shop.expires_at > now()
                && shop.pos[0] >= bounds.0
                && shop.pos[0] <= bounds.1
                && shop.pos[2] >= bounds.2
                && shop.pos[2] <= bounds.3
        })
        .count();
    if count >= MAX_SHOPS_PER_CLAIM {
        tell(player, host, format!("这块领地最多创建 {MAX_SHOPS_PER_CLAIM} 个箱子商店。"));
        return;
    }
    let id = file.next_id;
    file.next_id += 1;
    let shop = Shop {
        id,
        owner_uuid: format!("{:032x}", player.uuid()),
        owner_name: name.clone(),
        dimension: dim,
        pos,
        item: item.clone(),
        price,
        created_at: now(),
        expires_at: now() + SHOP_LIFETIME,
        sales: Vec::new(),
    };
    file.shops.push(shop.clone());
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    drop(state);
    if !place_visuals(host, level, &shop) {
        let mut state = lock(shop_state);
        if let Some(file) = state.file.as_mut() {
            file.shops.retain(|entry| entry.id != id);
            let _ = save(&mut state, host);
        }
        tell(player, host, "箱子上方需要留空一格放牌子，商店创建失败。");
        return;
    }
    tell(
        player,
        host,
        format!("箱子商店 #{id} 已创建：{item}，每件 {price} 金币。牌子和悬浮物品已生成。"),
    );
}

fn record_sale(
    state: &Mutex<ShopState>,
    host: &mut dyn ServerHost,
    shop: &Shop,
    buyer_name: &str,
) {
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else {
        return;
    };
    let Some(entry) = file.shops.iter_mut().find(|entry| entry.id == shop.id) else {
        return;
    };
    entry.sales.push(SaleRecord {
        buyer: buyer_name.to_string(),
        price: shop.price,
        at: now(),
    });
    if entry.sales.len() > ACTIVITY_LIMIT {
        let excess = entry.sales.len() - ACTIVITY_LIMIT;
        entry.sales.drain(0..excess);
    }
    if let Err(error) = save(&mut state, host) {
        log::warn!("shop: activity save failed: {error}");
    }
}

fn notify_owner(host: &mut dyn ServerHost, shop: &Shop, buyer_name: &str) {
    let message = format!(
        "你的箱子商店 #{} 卖出 {} ×1，收入 {} 金币（买家 {}）。",
        shop.id, shop.item, shop.price, buyer_name
    );
    for player in host.players().server_players() {
        if player
            .name(host)
            .is_some_and(|name| name.eq_ignore_ascii_case(&shop.owner_name))
        {
            let _ = player.tell(host, Text::literal(message.clone()));
            break;
        }
    }
}

fn buy(
    state: &Mutex<ShopState>,
    economy: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    buyer: PlayerRef,
    pos: [i32; 3],
) -> bool {
    let dim = dimension(buyer, host);
    let shop = {
        let mut state = lock(state);
        ensure(&mut state, host);
        state.file.as_ref().and_then(|file| {
            file.shops
                .iter()
                .find(|shop| {
                    shop.dimension == dim
                        && (shop.pos == pos
                            || (shop.pos[0] == pos[0]
                                && shop.pos[1] + 1 == pos[1]
                                && shop.pos[2] == pos[2]))
                })
                .cloned()
        })
    };
    let Some(shop) = shop else {
        return false;
    };
    if shop.expires_at != 0 && shop.expires_at <= now() {
        tell(buyer, host, "这个箱子商店已过期，请让店主续期或拆除。");
        if let Some(level) = buyer.level(host) {
            refresh_sign(host, level, &shop);
        }
        return true;
    }
    let pos = shop.pos;
    let buyer_name = buyer.name(host).unwrap_or_default();
    if shop.owner_name.eq_ignore_ascii_case(&buyer_name) {
        return false;
    }
    let Some(level) = buyer.level(host) else {
        return false;
    };
    let Some(cap) = level.capability(host, &ITEMS, pos, None) else {
        tell(buyer, host, "箱子商店暂时不可用。");
        return true;
    };
    let size = cap.size(host);
    let mut slot = None;
    let mut resource: Option<ItemResource> = None;
    for index in 0..size {
        let Some(candidate) = cap.resource(host, index) else { continue };
        if candidate.as_stack().item().id(host) == shop.item {
            slot = Some(index);
            resource = Some(candidate);
            break;
        }
    }
    let (Some(slot), Some(resource)) = (slot, resource) else {
        tell(buyer, host, "商店已售罄。");
        refresh_sign(host, level, &shop);
        return true;
    };
    let balance = economy::balance_of(economy, host, &buyer_name).unwrap_or(0);
    if balance < shop.price {
        tell(buyer, host, format!("金币不足：需要 {}，当前 {balance}。", shop.price));
        return true;
    }
    if let Err(error) = economy::transfer(economy, host, &buyer_name, &shop.owner_name, shop.price) {
        tell(buyer, host, error);
        return true;
    }
    let out = host.transaction(|host, tx| {
        let Some(cap) = level.capability(host, &ITEMS, pos, None) else {
            return Ok::<_, ()>(None);
        };
        let amount = cap.extract(host, tx, slot, &resource, 1);
        Ok::<_, ()>(resource.to_stack(amount))
    });
    match out {
        Ok(Some(stack)) => {
            let _ = buyer.give_stack(host, stack);
            tell(buyer, host, format!("购买成功：{} ×1，花费 {} 金币。", shop.item, shop.price));
            record_sale(state, host, &shop, &buyer_name);
            notify_owner(host, &shop, &buyer_name);
            refresh_sign(host, level, &shop);
        }
        _ => {
            let _ = economy::add_balance(economy, host, &buyer_name, shop.price);
            tell(buyer, host, "库存取出失败，已退款。");
        }
    }
    true
}

fn expiry_label(shop: &Shop) -> String {
    if shop.expires_at == 0 {
        return "有效期未知".to_string();
    }
    let remaining = shop.expires_at.saturating_sub(now());
    if remaining == 0 {
        "已过期".to_string()
    } else {
        format!("剩余 {} 天", (remaining + 86_399) / 86_400)
    }
}

fn renew(state: &Mutex<ShopState>, host: &mut dyn ServerHost, player: PlayerRef, id: u64) {
    let name = player.name(host).unwrap_or_default();
    let dim = dimension(player, host);
    let Some(level) = player.level(host) else { return };
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else { return };
    let Some(shop) = file
        .shops
        .iter_mut()
        .find(|shop| shop.id == id && shop.owner_name.eq_ignore_ascii_case(&name) && shop.dimension == dim)
    else {
        tell(player, host, "没有找到你的这个商店。");
        return;
    };
    shop.expires_at = shop.expires_at.max(now()) + SHOP_LIFETIME;
    let expires = shop.expires_at;
    let snapshot = shop.clone();
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    drop(state);
    refresh_sign(host, level, &snapshot);
    tell(
        player,
        host,
        format!(
            "箱子商店 #{id} 已续期 30 天，剩余约 {} 天。",
            expires.saturating_sub(now()) / 86_400
        ),
    );
}

fn activity(
    state: &Mutex<ShopState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    only_id: Option<u64>,
) {
    let name = player.name(host).unwrap_or_default();
    let dim = dimension(player, host);
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_ref() else { return };
    let mut lines = Vec::new();
    for shop in file.shops.iter().filter(|shop| {
        shop.owner_name.eq_ignore_ascii_case(&name)
            && shop.dimension == dim
            && only_id.is_none_or(|id| id == shop.id)
    }) {
        for sale in shop.sales.iter().rev().take(5) {
            lines.push(format!(
                "#{} {} ×1 · {} 金币（买家 {}）",
                shop.id, shop.item, sale.price, sale.buyer
            ));
        }
    }
    if lines.is_empty() {
        tell(player, host, "最近没有交易记录。");
    } else {
        lines.truncate(12);
        tell(player, host, format!("最近交易：{}", lines.join(" | ")));
    }
}

fn remove(state: &Mutex<ShopState>, host: &mut dyn ServerHost, player: PlayerRef, id: u64) {
    let name = player.name(host).unwrap_or_default();
    let dim = dimension(player, host);
    let Some(level) = player.level(host) else { return };
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_mut() else { return };
    let removed = file
        .shops
        .iter()
        .find(|shop| shop.id == id && shop.owner_name.eq_ignore_ascii_case(&name) && shop.dimension == dim)
        .cloned();
    let Some(shop) = removed else {
        tell(player, host, "没有找到你的这个商店。");
        return;
    };
    file.shops.retain(|entry| entry.id != id);
    if let Err(error) = save(&mut state, host) {
        tell(player, host, error);
        return;
    }
    drop(state);
    remove_visuals(host, level, &shop);
    tell(player, host, format!("商店 #{id} 已删除，箱子内物品保持不变。"));
}

fn list(state: &Mutex<ShopState>, host: &mut dyn ServerHost, player: PlayerRef) {
    let name = player.name(host).unwrap_or_default();
    let dim = dimension(player, host);
    let mut state = lock(state);
    ensure(&mut state, host);
    let Some(file) = state.file.as_ref() else { return };
    let lines: Vec<String> = file
        .shops
        .iter()
        .filter(|shop| shop.owner_name.eq_ignore_ascii_case(&name) && shop.dimension == dim)
        .map(|shop| {
            format!(
                "#{} {} 每件 {} 金币（{}）@ {:?}",
                shop.id,
                shop.item,
                shop.price,
                expiry_label(shop),
                shop.pos
            )
        })
        .collect();
    if lines.is_empty() {
        tell(player, host, "你还没有箱子商店。");
    } else {
        tell(player, host, format!("你的商店：{}", lines.join(" | ")));
    }
}

pub fn right_click_block(
    state: &Mutex<ShopState>,
    economy: &Mutex<EconomyState>,
    host: HostSide<'_>,
    event: &mut RightClickBlockEvent<'_>,
) -> Flow {
    let HostSide::Server(host) = host else { return Flow::Continue };
    let Some(player) = host.player(event.click.player) else { return Flow::Continue };
    if !buy(state, economy, host, player, event.click.pos) {
        return Flow::Continue;
    }
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

pub fn break_block(state: &Mutex<ShopState>, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
    let dim = host
        .players()
        .acting_player()
        .and_then(|player| player.dimension(host))
        .map(|value| value.to_string())
        .unwrap_or_default();
    let removed = {
        let mut state = lock(state);
        ensure(&mut state, host);
        let Some(file) = state.file.as_mut() else { return Flow::Continue };
        let found = file
            .shops
            .iter()
            .find(|shop| shop.pos == event.pos && shop.dimension == dim)
            .cloned();
        if found.is_some() {
            file.shops.retain(|shop| !(shop.pos == event.pos && shop.dimension == dim));
            if let Err(error) = save(&mut state, host) {
                log::warn!("shop: {error}");
            }
        }
        found
    };
    if let Some(shop) = removed {
        if let Some(level) = host.players().acting_player().and_then(|player| player.level(host)) {
            remove_visuals(host, level, &shop);
        }
    }
    Flow::Continue
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event.commands.extend([Command::new("shop"), Command::new("qs")]);
}

pub fn registered_player_command(
    state: &Mutex<ShopState>,
    claims_state: &Mutex<ClaimState>,
    host: &mut dyn ServerHost,
    event: &mut RegisteredPlayerCommandEvent<'_>,
) -> Flow {
    let parts: Vec<&str> = event.raw.trim_start_matches('/').split_whitespace().collect();
    let root = parts.first().copied().unwrap_or("");
    if !matches!(root, "shop" | "qs") {
        return Flow::Continue;
    }
    event.cancelled = true;
    let player = event.player;
    match parts.get(1).copied() {
        Some("create") => match parts.get(2).and_then(|value| value.parse::<i64>().ok()) {
            Some(price) => create(state, claims_state, host, player, price),
            None => tell(player, host, "用法：/shop create <每件价格>（看着自己领地内的箱子）"),
        },
        Some("remove") | Some("delete") => match parts.get(2).and_then(|value| value.parse::<u64>().ok()) {
            Some(id) => remove(state, host, player, id),
            None => tell(player, host, "用法：/shop remove <编号>"),
        },
        Some("list") => list(state, host, player),
        Some("renew") | Some("续期") => match parts.get(2).and_then(|value| value.parse::<u64>().ok()) {
            Some(id) => renew(state, host, player, id),
            None => tell(player, host, "用法：/shop renew <编号>"),
        },
        Some("activity") | Some("log") => {
            let id = parts.get(2).and_then(|value| value.parse::<u64>().ok());
            activity(state, host, player, id)
        }
        _ => tell(
            player,
            host,
            "用法：/shop create <价格> | /shop list | /shop renew <编号> | /shop remove <编号> | /shop activity [编号]；右键别人商店的箱子购买。",
        ),
    }
    Flow::Cancel
}
