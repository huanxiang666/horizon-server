//! Native chest menu replacing the source server's DeluxeMenus player menu.
//! It also owns the right-click "菜单钟表" item handed out after login.

use crate::auth::AuthState;
use crate::economy::EconomyState;
use crate::essentials::{self, EssentialsState};
use mod_api::text::TextStyle;
use mod_api::{
    Command, Flow, HostSide, Identifier, InteractionResult, ItemStack, MenuClickedEvent,
    MenuClosedEvent, MenuReplace, PlayerArmSwingEvent, PlayerRef, RegisteredPlayerCommandEvent,
    RightClickItemEvent, RightClickBlockEvent, ServerHost, Text, UseItemOnBlockEvent,
};
use std::collections::HashMap;
use std::sync::Mutex;

const CLOCK_NAME: &str = "菜单钟表";

#[derive(Default)]
pub struct MenuState {
    windows: HashMap<u128, i32>,
}

fn lock(state: &Mutex<MenuState>) -> std::sync::MutexGuard<'_, MenuState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn styled(value: &str, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style.bold = Some(bold);
    style.italic = Some(false);
    Text::literal(value).with_style(style)
}

pub(crate) fn item(
    host: &mut dyn ServerHost,
    id: &str,
    name: &str,
    color: &str,
    lore: &[&str],
) -> Option<ItemStack> {
    let identifier = Identifier::parse(id).ok()?;
    let key = host.item_key(&identifier)?;
    let mut stack = ItemStack::of(key);
    let title = styled(name, color, true);
    let lines: Vec<Text> = lore
        .iter()
        .map(|line| styled(line, "gray", false))
        .collect();
    if let Err(error) = stack.set_display(host, Some(&title), &lines) {
        log::warn!("menu: could not name {id}: {error:?}");
    }
    Some(stack)
}

/// Give every authenticated player one menu clock. It opens the main menu when
/// right-clicked against a block; `/menu` remains the command fallback.
pub fn give_clock(host: &mut dyn ServerHost, player: PlayerRef) {
    if let Some(slots) = player.inventory_slots(host) {
        for (_, stack) in slots {
            if stack.display_name_plain(host).as_deref() == Some(CLOCK_NAME) {
                return;
            }
        }
    }
    let Some(stack) = item(
        host,
        "minecraft:clock",
        CLOCK_NAME,
        "gold",
        &["右键方块打开花式生存菜单", "也可输入 /menu"],
    ) else {
        log::warn!("menu: clock item is unavailable");
        return;
    };
    if let Err(error) = player.give_stack(host, stack) {
        log::warn!("menu: could not give clock to {}: {error:?}", player.uuid());
    }
}

fn open_menu(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    if !crate::auth::is_authenticated(auth, player.uuid()) {
        let _ = player.tell(host, styled("请先完成登录。", "red", false));
        return;
    }
    give_clock(host, player);
    let mut items = vec![None; 54];
    let filler = item(
        host,
        "minecraft:gray_stained_glass_pane",
        " ",
        "dark_gray",
        &[],
    );
    for row in 0..6 {
        for col in 0..9 {
            let slot = row * 9 + col;
            if row == 0 || row == 5 || col == 0 || col == 8 {
                items[slot] = filler.clone();
            }
        }
    }
    items[10] = item(
        host,
        "minecraft:compass",
        "主城",
        "aqua",
        &["回到世界出生点", "CMI 主城 -55, 77, -201"],
    );
    items[11] = item(
        host,
        "minecraft:red_bed",
        "我的家",
        "green",
        &["回到你的家", "原 CMI 家已迁移", "/sethome 重新设定"],
    );
    items[12] = item(
        host,
        "minecraft:gold_ingot",
        "金币",
        "gold",
        &["查看余额", "原 CMI 金币已迁移", "/pay <玩家> <金额>"],
    );
    items[13] = item(
        host,
        "minecraft:chest",
        "箱子商店",
        "yellow",
        &["看着自己领地内的箱子输入", "/shop create <每件价格>", "/shop list 查看编号"],
    );
    items[14] = item(
        host,
        "minecraft:nether_star",
        "花式玩法 GWork",
        "light_purple",
        &["本轮免费领取 / 四档付费抽奖", "点击打开奖池菜单"],
    );
    items[15] = item(
        host,
        "minecraft:ender_pearl",
        "随机传送 RTP",
        "light_purple",
        &["随机传送 ±3000 格", "冷却 60 秒"],
    );
    items[16] = item(
        host,
        "minecraft:name_tag",
        "修改密码",
        "white",
        &["/cp <旧密码> <新密码>", "新密码至少 8 位"],
    );
    items[17] = item(
        host,
        "minecraft:glow_ink_sac",
        "会员颜色 / 头衔",
        "gold",
        &[
            "左键本项：切换聊天颜色",
            "/vtitle <头衔> 最多5个字",
            "/vtitle off 关闭头衔 默认VIP",
        ],
    );
    items[18] = item(
        host,
        "minecraft:book",
        "普通玩家指令",
        "white",
        &[
            "/spawn /home /sethome /homes",
            "/money /pay /tpa /rtp /menu",
        ],
    );
    items[19] = item(
        host,
        "minecraft:diamond",
        "会员玩家指令",
        "aqua",
        &["/prefix 设置聊天前缀颜色", "更多会员功能逐步开放"],
    );
    items[20] = item(
        host,
        "minecraft:clock",
        "菜单钟表",
        "gold",
        &["手持时钟右键方块打开菜单", "点击本项重新领取"],
    );
    items[21] = item(
        host,
        "minecraft:player_head",
        "在线玩家",
        "green",
        &["查看当前在线玩家", "左键刷新列表"],
    );
    items[22] = item(host, "minecraft:barrier", "关闭", "red", &["关闭菜单"]);
    items[23] = item(
        host,
        "minecraft:feather",
        "飞行模式",
        "aqua",
        &["普通玩家也可使用", "/fly 或点击切换飞行"],
    );
    items[24] = item(
        host,
        "minecraft:oak_sapling",
        "我的领地",
        "green",
        &[
            "一键回到自己的领地中心",
            "/claim 圈地 50×50",
            "有效期 30 天",
        ],
    );
    items[25] = item(
        host,
        "minecraft:grass_block",
        "圈地 50×50",
        "green",
        &[
            "需要在 |X| 或 |Z| ≥ 10000",
            "/claim 创建 / 续期",
            "/claim add/remove 同伙",
        ],
    );
    items[31] = item(
        host,
        "minecraft:name_tag",
        "头衔开关",
        "aqua",
        &["VIP 默认头衔：VIP（最多5字）", "点击启用 / 关闭自己的头衔", "/vtitle <头衔> 自定义"],
    );
    items[32] = item(
        host,
        "minecraft:map",
        "领地信息",
        "yellow",
        &["查看领地范围、到期时间、同伙", "续期后显示最新到期时间", "点击查看"],
    );
    items[28] = item(
        host,
        "minecraft:player_head",
        "邀请同伙",
        "aqua",
        &["列出在线玩家并点击添加", "同伙可破坏/放置"],
    );
    items[29] = item(
        host,
        "minecraft:barrier",
        "移除同伙",
        "red",
        &["列出领地同伙并点击移除", "仅领地主人可用"],
    );
    items[30] = item(
        host,
        "minecraft:clock",
        "续期领地",
        "green",
        &["领地有效期 +30 天", "无需回到领地现场"],
    );
    let title = styled("花式生存 · 主菜单", "gold", true);
    match host.open_menu(player.uuid(), 6, title, items, MenuReplace::CloseFirst) {
        Ok(Some(window)) => {
            lock(state).windows.insert(player.uuid(), window);
        }
        Ok(None) => {
            let _ = player.tell(host, styled("菜单打开失败。", "red", false));
        }
        Err(error) => {
            log::warn!("menu: open failed for {}: {error:?}", player.uuid());
            let _ = player.tell(host, styled("菜单打开失败。", "red", false));
        }
    }
}

fn click(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    economy: &Mutex<EconomyState>,
    essentials_state: &Mutex<EssentialsState>,
    vip_state: &Mutex<crate::vip::VipState>,
    claims_state: &Mutex<crate::claims::ClaimState>,
    gwork_state: &Mutex<crate::gwork::GworkState>,
    host: &mut dyn ServerHost,
    event: &MenuClickedEvent,
) {
    let Some(player) = host.player(event.uuid) else {
        return;
    };
    let ours = lock(state).windows.get(&event.uuid).copied() == Some(event.window);
    if !ours {
        return;
    }
    match event.slot {
        10 => essentials::menu_spawn(host, player),
        11 => essentials::menu_home(essentials_state, host, player),
        12 => essentials::menu_money(economy, host, player),
        13 => {
            let _ = player.tell(
                host,
                styled(
                    "箱子商店：看着自己领地内的箱子输入 /shop create <每件价格>；/shop list 查看；右键别人商店的箱子购买。",
                    "yellow",
                    false,
                ),
            );
        }
        14 => {
            crate::gwork::open_menu(gwork_state, host, player);
        }
        15 => essentials::menu_rtp(essentials_state, host, player),
        16 => {
            let _ = player.tell(
                host,
                styled(
                    "修改密码：/cp <旧密码> <新密码>（至少 8 位）",
                    "white",
                    false,
                ),
            );
        }
        17 => {
            let name = player.name(host).unwrap_or_default();
            match crate::vip::cycle_color(vip_state, host, &name) {
                Ok(color) => {
                    let _ = player.tell(
                        host,
                        styled(&format!("聊天前缀颜色已切换为 {color}"), "gold", false),
                    );
                }
                Err(error) => {
                    let _ = player.tell(host, styled(&error, "red", false));
                }
            }
        }
        18 => {
            let _ = player.tell(
                host,
                styled(
                    "普通玩家：/spawn /home /sethome /homes /money /pay /tpa /rtp /menu",
                    "white",
                    false,
                ),
            );
        }
        19 => {
            let _ = player.tell(
                host,
                styled(
                    "会员玩家：/color <颜色> 或 #RRGGBB 设置聊天字体颜色；VIP 由 OP /vip 授权。",
                    "aqua",
                    false,
                ),
            );
        }
        20 => {
            give_clock(host, player);
            let _ = player.tell(
                host,
                styled(
                    "菜单钟表已发放：手持时钟右键方块即可打开菜单。",
                    "gold",
                    false,
                ),
            );
        }
        21 => {
            let names: Vec<String> = host
                .players()
                .server_players()
                .into_iter()
                .filter_map(|online| online.name(host))
                .collect();
            let line = if names.is_empty() {
                "当前没有其他在线玩家。".to_string()
            } else {
                format!("在线玩家（{}）：{}", names.len(), names.join("、"))
            };
            let _ = player.tell(host, styled(&line, "green", false));
        }
        22 => {
            host.close_menu(event.uuid);
        }
        23 => essentials::menu_fly(host, player),
        24 => crate::claims::menu_claim_home(claims_state, host, player),
        25 => crate::claims::menu_claim_create(claims_state, host, player),
        28 => crate::claims::open_member_menu(claims_state, host, player, true),
        29 => crate::claims::open_member_menu(claims_state, host, player, false),
        30 => crate::claims::menu_claim_renew(claims_state, host, player),
        32 => crate::claims::menu_claim_info(claims_state, host, player),
        31 => {
            let name = player.name(host).unwrap_or_default();
            match crate::vip::toggle_title(vip_state, host, &name) {
                Ok(on) => {
                    let _ = player.tell(
                        host,
                        styled(
                            if on { "头衔已启用。" } else { "头衔已关闭。" },
                            if on { "green" } else { "yellow" },
                            false,
                        ),
                    );
                }
                Err(error) => {
                    let _ = player.tell(host, styled(&error, "red", false));
                }
            }
        }
        _ => {}
    }
    let _ = auth;
}

pub fn use_item_on_block(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: HostSide<'_>,
    event: &mut UseItemOnBlockEvent<'_>,
) -> Flow {
    let HostSide::Server(host) = host else {
        return Flow::Continue;
    };
    let Some(stack) = event.click.stack else {
        return Flow::Continue;
    };
    if stack.display_name_plain(host).as_deref() != Some(CLOCK_NAME) {
        return Flow::Continue;
    }
    let Some(player) = host.player(event.click.player) else {
        return Flow::Continue;
    };
    open_menu(state, auth, host, player);
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

fn held_clock(host: &dyn ServerHost, player: PlayerRef) -> bool {
    let Some(selected) = player.selected_slot(host) else {
        return false;
    };
    let Some(slots) = player.inventory_slots(host) else {
        return false;
    };
    slots.into_iter().any(|(slot, stack)| {
        slot as usize == selected
            && stack.display_name_plain(host).as_deref() == Some(CLOCK_NAME)
    })
}

pub fn right_click_item(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: HostSide<'_>,
    event: &mut RightClickItemEvent<'_>,
) -> Flow {
    let HostSide::Server(host) = host else {
        return Flow::Continue;
    };
    if event.click.stack.display_name_plain(host).as_deref() != Some(CLOCK_NAME) {
        return Flow::Continue;
    }
    let Some(player) = host.player(event.click.player) else {
        return Flow::Continue;
    };
    open_menu(state, auth, host, player);
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

pub fn player_arm_swing(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut PlayerArmSwingEvent<'_>,
) {
    let Some(player) = host.player(event.player) else {
        return;
    };
    if !held_clock(host, player) {
        return;
    }
    open_menu(state, auth, host, player);
}

pub fn right_click_block(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    event: &mut RightClickBlockEvent<'_>,
) -> Flow {
    let Some(stack) = event.click.stack else {
        return Flow::Continue;
    };
    if stack.display_name_plain(host).as_deref() != Some(CLOCK_NAME) {
        return Flow::Continue;
    }
    let Some(player) = host.player(event.click.player) else {
        return Flow::Continue;
    };
    open_menu(state, auth, host, player);
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

pub fn register_commands(event: &mut mod_api::RegisterCommandsEvent<'_>) {
    event
        .commands
        .extend([Command::new("menu"), Command::new("helps")]);
}

pub fn registered_player_command(
    state: &Mutex<MenuState>,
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
    if !matches!(root, "menu" | "helps") {
        return Flow::Continue;
    }
    event.cancelled = true;
    if !crate::auth::is_authenticated(auth, event.player.uuid()) {
        let _ = event
            .player
            .tell(host, styled("请先完成登录。", "red", false));
        return Flow::Cancel;
    }
    open_menu(state, auth, host, event.player);
    Flow::Cancel
}

pub fn menu_clicked(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    economy: &Mutex<EconomyState>,
    essentials_state: &Mutex<EssentialsState>,
    vip_state: &Mutex<crate::vip::VipState>,
    claims_state: &Mutex<crate::claims::ClaimState>,
    gwork_state: &Mutex<crate::gwork::GworkState>,
    host: &mut dyn ServerHost,
    event: &MenuClickedEvent,
) {
    click(
        state,
        auth,
        economy,
        essentials_state,
        vip_state,
        claims_state,
        gwork_state,
        host,
        event,
    );
}

pub fn menu_closed(state: &Mutex<MenuState>, event: &MenuClosedEvent) {
    let mut state = lock(state);
    if state.windows.get(&event.uuid) == Some(&event.window) {
        state.windows.remove(&event.uuid);
    }
}
