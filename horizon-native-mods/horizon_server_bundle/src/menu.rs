//! Native chest menu replacing the source server's DeluxeMenus player menu.
//! It also owns the right-click "菜单钟表" item handed out after login.

use crate::auth::AuthState;
use crate::economy::EconomyState;
use crate::essentials::{self, EssentialsState};
use crate::theme;
use mod_api::text::TextStyle;
use mod_api::{
    Command, Flow, HostSide, Identifier, InteractionResult, ItemStack, MenuClickedEvent,
    MenuClosedEvent, MenuReplace, PlayerArmSwingEvent, PlayerRef, RegisteredPlayerCommandEvent,
    RightClickBlockEvent, RightClickItemEvent, ServerHost, Text, UseItemOnBlockEvent,
};
use std::collections::HashMap;
use std::sync::Mutex;

const CLOCK_NAME: &str = "菜单钟表";

#[derive(Default)]
pub struct MenuState {
    windows: HashMap<u128, i32>,
    views: HashMap<u128, MenuView>,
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
        .map(|line| styled(line, theme::LIGHT, false))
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuView {
    Main,
    Cities,
    City(usize),
}

fn tr(lang: &str, zh: &'static str, en: &'static str) -> &'static str {
    if lang == "en" { en } else { zh }
}

fn show_menu(
    state: &Mutex<MenuState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    title: Text,
    items: Vec<Option<ItemStack>>,
    view: MenuView,
) {
    match host.open_menu(player.uuid(), 6, title, items, MenuReplace::CloseFirst) {
        Ok(Some(window)) => {
            let mut state = lock(state);
            state.windows.insert(player.uuid(), window);
            state.views.insert(player.uuid(), view);
        }
        Ok(None) => {
            let _ = player.tell(host, theme::t("🍓 菜单打开失败。 / Menu failed to open.", theme::RED, true));
        }
        Err(error) => {
            log::warn!("menu: open failed for {}: {error:?}", player.uuid());
            let _ = player.tell(host, theme::t("🍓 菜单打开失败。 / Menu failed to open.", theme::RED, true));
        }
    }
}

fn frame(host: &mut dyn ServerHost) -> Vec<Option<ItemStack>> {
    let mut items = vec![None; 54];
    if let Some(filler) = item(host, "minecraft:pink_stained_glass_pane", " ", "dark_gray", &[]) {
        for row in 0..6 {
            for col in 0..9 {
                if row == 0 || row == 5 || col == 0 || col == 8 {
                    items[row * 9 + col] = Some(filler.clone());
                }
            }
        }
    }
    items
}

fn open_menu(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    if !crate::auth::is_authenticated(auth, player.uuid()) {
        let _ = player.tell(host, styled("🍓 请先完成登录。 / Please log in first.", theme::RED, false));
        return;
    }
    give_clock(host, player);
    let name = player.name(host).unwrap_or_default();
    let lang = crate::auth::language_of(auth, &name);
    let mut items = frame(host);
    let ip_line = if lang == "en" {
        format!("🌐 Server: {}", theme::SERVER_IP)
    } else {
        format!("🌐 服务器地址：{}", theme::SERVER_IP)
    };
    let qq_line = if lang == "en" {
        format!("💬 QQ Group: {}", theme::QQ_GROUP)
    } else {
        format!("💬 QQ群：{}", theme::QQ_GROUP)
    };
    let lang_line = if lang == "en" {
        "Current: English · Click to switch to Chinese"
    } else {
        "当前：中文 · 点击切换 English"
    };

    items[10] = item(host, "minecraft:compass",
        tr(&lang, "主城", "Main City"), theme::PINK,
        &[tr(&lang, "回到世界出生点", "Return to world spawn"), tr(&lang, "花式生存主城", "Fancy Survival main city")]);
    items[11] = item(host, "minecraft:red_bed",
        tr(&lang, "我的家", "My Home"), theme::GREEN,
        &[tr(&lang, "回到你的家", "Teleport to your home"), tr(&lang, "/sethome 设置新家", "/sethome to set a home")]);
    items[12] = item(host, "minecraft:gold_ingot",
        tr(&lang, "金币", "Coins"), theme::GOLD,
        &[tr(&lang, "点击或输入 /money 查询余额", "Click or run /money to check balance"), tr(&lang, "/pay <玩家> <金额>", "/pay <player> <amount>")]);
    items[13] = item(host, "minecraft:chest",
        tr(&lang, "箱子商店", "Chest Shops"), theme::GOLD,
        &[tr(&lang, "看着领地内的箱子输入", "Look at a chest in your claim"),
          tr(&lang, "/shop create <每件价格>", "/shop create <price>"),
          tr(&lang, "/shop list 查看编号", "/shop list for IDs")]);
    items[14] = item(host, "minecraft:nether_star",
        tr(&lang, "花式玩法 GWork", "GWork"), theme::PINK,
        &[tr(&lang, "本轮免费领取 / 四档付费抽奖", "Free round claim / four paid pools"),
          tr(&lang, "点击打开奖池菜单", "Click to open the prize menu")]);
    items[15] = item(host, "minecraft:ender_pearl",
        tr(&lang, "随机传送 RTP", "Random Teleport (RTP)"), theme::PINK,
        &[tr(&lang, "点击或输入 /rtp 随机传送 ±3000 格", "Click or run /rtp within ±3000 blocks"),
          tr(&lang, "冷却 60 秒", "60 second cooldown")]);
    items[16] = item(host, "minecraft:recovery_compass",
        tr(&lang, "死亡返回 /back", "Death Return /back"), theme::RED,
        &[tr(&lang, "回到上次死亡地点", "Return to your last death point"),
          tr(&lang, "没有死亡记录时不可用", "Unavailable without a death record")]);
    items[19] = item(host, "minecraft:writable_book",
        tr(&lang, "修改密码", "Change Password"), theme::WHITE,
        &[tr(&lang, "/cp <旧密码> <新密码>", "/cp <old> <new>"),
          tr(&lang, "新密码至少 8 位", "New password: at least 8 characters")]);
    items[20] = item(host, "minecraft:glow_ink_sac",
        tr(&lang, "会员颜色 / 头衔", "VIP Color / Title"), theme::GOLD,
        &[tr(&lang, "左键本项：切换聊天颜色", "Click: cycle chat color"),
          tr(&lang, "/vtitle <头衔> 最多5个字", "/vtitle <title> up to 5 characters"),
          tr(&lang, "/vtitle off 关闭头衔", "/vtitle off to hide title")]);
    items[21] = item(host, "minecraft:name_tag",
        tr(&lang, "头衔开关", "Title Toggle"), theme::PINK,
        &[tr(&lang, "VIP 默认头衔：VIP", "VIP default title: VIP"),
          tr(&lang, "点击启用 / 关闭自己的头衔", "Click to toggle your title"),
          tr(&lang, "/vtitle <头衔> 自定义", "/vtitle <title> to customize")]);
    items[22] = item(host, "minecraft:book",
        tr(&lang, "普通玩家指令", "Player Commands"), theme::WHITE,
        &[tr(&lang, "/spawn /home /sethome /homes", "/spawn /home /sethome /homes"),
          tr(&lang, "/money /pay /tpa /rtp /back /menu", "/money /pay /tpa /rtp /back /menu")]);
    items[23] = item(host, "minecraft:diamond",
        tr(&lang, "会员玩家指令", "VIP Commands"), theme::GOLD,
        &[tr(&lang, "/prefix 设置聊天前缀颜色", "/prefix to set chat color"),
          tr(&lang, "更多会员功能逐步开放", "More VIP features coming")]);
    items[24] = item(host, "minecraft:clock",
        tr(&lang, "菜单钟表", "Menu Clock"), theme::GOLD,
        &[tr(&lang, "手持时钟右键方块打开菜单", "Right-click a block with the clock"),
          tr(&lang, "点击本项重新领取", "Click to get another clock")]);
    items[25] = item(host, "minecraft:player_head",
        tr(&lang, "在线玩家", "Online Players"), theme::GREEN,
        &[tr(&lang, "查看当前在线玩家", "Show online players"),
          tr(&lang, "左键刷新列表", "Click to refresh")]);
    items[28] = item(host, "minecraft:feather",
        tr(&lang, "飞行模式", "Flight Mode"), theme::PINK,
        &[tr(&lang, "普通玩家也可使用", "Available to all players"),
          tr(&lang, "/fly 或点击切换飞行", "/fly or click to toggle flight")]);
    items[29] = item(host, "minecraft:oak_sapling",
        tr(&lang, "我的领地", "My Claim"), theme::GREEN,
        &[tr(&lang, "一键回到自己的领地中心", "Teleport to your claim center"),
          tr(&lang, "/claim 圈地 50×50", "/claim for a 50×50 area"),
          tr(&lang, "有效期 30 天", "Valid for 30 days")]);
    items[30] = item(host, "minecraft:grass_block",
        tr(&lang, "圈地 50×50", "Claim 50×50"), theme::GREEN,
        &[tr(&lang, "需要在 |X| 或 |Z| ≥ 10000", "Requires |X| or |Z| ≥ 10000"),
          tr(&lang, "/claim 创建 / 续期", "/claim to create or renew"),
          tr(&lang, "/claim add/remove 同伙", "/claim add/remove members")]);
    items[31] = item(host, "minecraft:emerald",
        tr(&lang, "邀请同伙", "Invite Member"), theme::GREEN,
        &[tr(&lang, "列出在线玩家并点击添加", "List online players and click to add"),
          tr(&lang, "同伙可破坏/放置", "Members can build and break")]);
    items[32] = item(host, "minecraft:shears",
        tr(&lang, "移除同伙", "Remove Member"), theme::RED,
        &[tr(&lang, "列出领地同伙并点击移除", "List claim members and click to remove"),
          tr(&lang, "仅领地主人可用", "Claim owner only")]);
    items[33] = item(host, "minecraft:sunflower",
        tr(&lang, "续期领地", "Renew Claim"), theme::GREEN,
        &[tr(&lang, "领地有效期 +30 天", "Claim validity +30 days"),
          tr(&lang, "无需回到领地现场", "No need to be at the claim")]);
    items[34] = item(host, "minecraft:map",
        tr(&lang, "领地信息", "Claim Info"), theme::GOLD,
        &[tr(&lang, "查看领地范围、到期时间、同伙", "Show claim bounds, expiry and members"),
          tr(&lang, "点击查看", "Click to view")]);
    items[35] = item(host, "minecraft:ender_eye",
        tr(&lang, "分城区域", "City Districts"), theme::CYAN,
        &[tr(&lang, "5 座城市 · 多个传送点", "5 cities · multiple teleport points"),
          tr(&lang, "选择 PvP / 躲猫猫 / 安全主城", "Choose PvP / Hide & Seek / Safe main city"),
          tr(&lang, "点击选择分城", "Click to choose a city")]);
    items[36] = item(host, "minecraft:paper",
        tr(&lang, "语言 / Language", "Language / 语言"), theme::CYAN,
        &[lang_line, tr(&lang, "点击切换中文 / English", "Click to switch Chinese / English")]);
    items[40] = item(host, "minecraft:sweet_berries",
        tr(&lang, "🍓 花式生存", "🍓 Fancy Survival"), theme::PINK,
        &[ip_line.as_str(), qq_line.as_str(), tr(&lang, "点击查看服务器信息", "Click for server info")]);
    items[49] = item(host, "minecraft:barrier", tr(&lang, "关闭", "Close"), theme::RED, &[tr(&lang, "关闭菜单", "Close menu")]);
    let title = theme::t(tr(&lang, "🍓 花式生存 · 主菜单", "🍓 Fancy Survival · Main Menu"), theme::PINK, true);
    show_menu(state, host, player, title, items, MenuView::Main);
}

fn open_cities_menu(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
) {
    let name = player.name(host).unwrap_or_default();
    let lang = crate::auth::language_of(auth, &name);
    let mut items = frame(host);
    for (index, city) in crate::cities::CITIES.iter().enumerate().take(5) {
        let lore = [tr(&lang, city.mode_zh, city.mode_en), tr(&lang, "点击选择传送点", "Click to choose a teleport point")];
        items[10 + index] = item(host, city.icon, tr(&lang, city.name_zh, city.name_en), theme::GOLD, &lore);
    }
    items[45] = item(host, "minecraft:arrow", tr(&lang, "返回", "Back"), theme::GRAY, &[tr(&lang, "返回主菜单", "Back to main menu")]);
    items[49] = item(host, "minecraft:barrier", tr(&lang, "关闭", "Close"), theme::RED, &[tr(&lang, "关闭菜单", "Close menu")]);
    let title = theme::t(tr(&lang, "🍓 分城区域 · 选择城市", "🍓 City Districts · Choose a City"), theme::CYAN, true);
    show_menu(state, host, player, title, items, MenuView::Cities);
}

fn open_city_menu(
    state: &Mutex<MenuState>,
    auth: &Mutex<AuthState>,
    host: &mut dyn ServerHost,
    player: PlayerRef,
    city_index: usize,
) {
    let Some(city) = crate::cities::CITIES.get(city_index) else {
        return;
    };
    let name = player.name(host).unwrap_or_default();
    let lang = crate::auth::language_of(auth, &name);
    let mut items = frame(host);
    for (index, point) in city.points.iter().enumerate().take(9) {
        let lore = [tr(&lang, city.mode_zh, city.mode_en), tr(&lang, "点击传送到此地点", "Click to teleport here")];
        items[10 + index] = item(host, point.icon, tr(&lang, point.name_zh, point.name_en), theme::GREEN, &lore);
    }
    items[45] = item(host, "minecraft:arrow", tr(&lang, "返回", "Back"), theme::GRAY, &[tr(&lang, "返回城市列表", "Back to city list")]);
    items[49] = item(host, "minecraft:barrier", tr(&lang, "关闭", "Close"), theme::RED, &[tr(&lang, "关闭菜单", "Close menu")]);
    let title = theme::t(
        format!("{} · {}", tr(&lang, "传送点", "Teleport Points"), tr(&lang, city.name_zh, city.name_en)),
        theme::GREEN,
        true,
    );
    show_menu(state, host, player, title, items, MenuView::City(city_index));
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
    let view = {
        let state = lock(state);
        if state.windows.get(&event.uuid) != Some(&event.window) {
            return;
        }
        state.views.get(&event.uuid).copied().unwrap_or(MenuView::Main)
    };
    let name = player.name(host).unwrap_or_default();
    let lang = crate::auth::language_of(auth, &name);

    match view {
        MenuView::Cities => {
            match event.slot {
                10..=14 => open_city_menu(state, auth, host, player, (event.slot - 10) as usize),
                45 => open_menu(state, auth, host, player),
                49 => { host.close_menu(event.uuid); }
                _ => {}
            }
            return;
        }
        MenuView::City(city_index) => {
            match event.slot {
                10..=18 => {
                    let Some(city) = crate::cities::CITIES.get(city_index) else { return; };
                    let Some(point) = city.points.get((event.slot - 10) as usize) else { return; };
                    if crate::cities::teleport(host, player, point) {
                        host.close_menu(event.uuid);
                        let msg = if lang == "en" {
                            format!("Teleported to {} · {}", city.name_en, point.name_en)
                        } else {
                            format!("已传送到 {} · {}", city.name_zh, point.name_zh)
                        };
                        theme::send(player, host, theme::t(msg, theme::GREEN, true));
                    } else {
                        theme::send(player, host, theme::t(
                            tr(&lang, "传送失败，请稍后重试。", "Teleport failed, try again."),
                            theme::RED,
                            true,
                        ));
                    }
                }
                45 => open_cities_menu(state, auth, host, player),
                49 => { host.close_menu(event.uuid); }
                _ => {}
            }
            return;
        }
        MenuView::Main => {}
    }

    match event.slot {
        10 => essentials::menu_spawn(host, player),
        11 => essentials::menu_home(essentials_state, host, player),
        12 => essentials::menu_money(economy, host, player),
        13 => {
            let _ = player.tell(host, theme::t(
                tr(&lang,
                    "🍓 箱子商店：看着自己领地内的箱子输入 /shop create <每件价格>；/shop list 查看；右键别人商店的箱子购买。",
                    "🍓 Chest shop: look at a chest in your claim and run /shop create <price>; /shop list for IDs; right-click another player's chest to buy."),
                theme::GOLD, false));
        }
        14 => crate::gwork::open_menu(gwork_state, host, player),
        15 => essentials::menu_rtp(essentials_state, host, player),
        16 => essentials::menu_back(host, player),
        19 => {
            let _ = player.tell(host, theme::t(
                tr(&lang,
                    "🍓 修改密码：/cp <旧密码> <新密码>（至少 8 位）",
                    "🍓 Change password: /cp <old> <new> (at least 8 characters)"),
                theme::WHITE, false));
        }
        20 => {
            match crate::vip::cycle_color(vip_state, host, &name) {
                Ok(color) => {
                    let _ = player.tell(host, theme::t(
                        &if lang == "en" { format!("🍓 Chat color switched to {color}") } else { format!("🍓 聊天前缀颜色已切换为 {color}") },
                        theme::GREEN, false));
                }
                Err(error) => {
                    let _ = player.tell(host, theme::t(&format!("🍓 {error}"), theme::RED, false));
                }
            }
        }
        21 => {
            match crate::vip::toggle_title(vip_state, host, &name) {
                Ok(on) => {
                    let _ = player.tell(host, theme::t(
                        if lang == "en" {
                            if on { "🍓 Title enabled." } else { "🍓 Title hidden." }
                        } else if on { "🍓 头衔已启用。" } else { "🍓 头衔已关闭。" },
                        if on { theme::GREEN } else { theme::GOLD }, false));
                }
                Err(error) => {
                    let _ = player.tell(host, theme::t(&format!("🍓 {error}"), theme::RED, false));
                }
            }
        }
        22 => {
            let _ = player.tell(host, theme::t(
                tr(&lang,
                    "🍓 普通玩家：/spawn /home /sethome /homes /money /pay /tpa /rtp /back /menu",
                    "🍓 Player: /spawn /home /sethome /homes /money /pay /tpa /rtp /back /menu"),
                theme::WHITE, false));
        }
        23 => {
            let _ = player.tell(host, theme::t(
                tr(&lang,
                    "🍓 会员玩家：/color <颜色> 或 #RRGGBB 设置聊天字体颜色；VIP 由 OP /vip 授权。",
                    "🍓 VIP: /color <color> or #RRGGBB sets chat color; OPs grant VIP with /vip."),
                theme::GOLD, false));
        }
        24 => {
            give_clock(host, player);
            let _ = player.tell(host, theme::t(
                tr(&lang,
                    "🍓 菜单钟表已发放：手持时钟右键方块即可打开菜单。",
                    "🍓 Menu clock given: right-click a block with it to open the menu."),
                theme::GOLD, false));
        }
        25 => {
            let names: Vec<String> = host.players().server_players().into_iter().filter_map(|online| online.name(host)).collect();
            let line = if names.is_empty() {
                tr(&lang, "🍓 当前没有其他在线玩家。", "🍓 No other players online.").to_string()
            } else if lang == "en" {
                format!("🍓 Online players ({}): {}", names.len(), names.join(", "))
            } else {
                format!("🍓 在线玩家（{}）：{}", names.len(), names.join("、"))
            };
            let _ = player.tell(host, theme::t(&line, theme::GREEN, false));
        }
        28 => essentials::menu_fly(host, player),
        29 => crate::claims::menu_claim_home(claims_state, host, player),
        30 => crate::claims::menu_claim_create(claims_state, host, player),
        31 => crate::claims::open_member_menu(claims_state, host, player, true),
        32 => crate::claims::open_member_menu(claims_state, host, player, false),
        33 => crate::claims::menu_claim_renew(claims_state, host, player),
        34 => crate::claims::menu_claim_info(claims_state, host, player),
        35 => open_cities_menu(state, auth, host, player),
        36 => {
            match crate::auth::toggle_language(auth, host, &name) {
                Ok(new_lang) => {
                    let _ = player.tell(host, theme::t(
                        if new_lang == "en" { "✅ Language switched to English." } else { "✅ 语言已切换为中文。" },
                        theme::GREEN, true));
                    open_menu(state, auth, host, player);
                }
                Err(error) => {
                    let _ = player.tell(host, theme::t(&format!("🍓 {error}"), theme::RED, false));
                }
            }
        }
        40 => {
            let mut msg = theme::t("🍓 花式生存", theme::PINK, true);
            msg = msg.append(Text::literal("\n")).append(theme::footer()).append(Text::literal("\n")).append(theme::t(
                tr(&lang,
                    "主城：/spawn · 菜单：/menu · 死亡返回：/back",
                    "Main city: /spawn · Menu: /menu · Death return: /back"),
                theme::WHITE, false));
            theme::send(player, host, msg);
        }
        49 => { host.close_menu(event.uuid); }
        _ => {}
    }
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
        slot as usize == selected && stack.display_name_plain(host).as_deref() == Some(CLOCK_NAME)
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
        .extend([Command::new("menu"), Command::new("helps"), Command::new("city")]);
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
    if !matches!(root, "menu" | "helps" | "city") {
        return Flow::Continue;
    }
    event.cancelled = true;
    if !crate::auth::is_authenticated(auth, event.player.uuid()) {
        let _ = event
            .player
            .tell(host, styled("请先完成登录。 / Please log in first.", "red", false));
        return Flow::Cancel;
    }
    if root == "city" {
        open_cities_menu(state, auth, host, event.player);
    } else {
        open_menu(state, auth, host, event.player);
    }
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
        state.views.remove(&event.uuid);
    }
}
