//! Native chest menu replacing the source server's DeluxeMenus player menu.

use crate::auth::AuthState;
use crate::economy::EconomyState;
use crate::essentials::{self, EssentialsState};
use mod_api::text::TextStyle;
use mod_api::{
    Command, Flow, Identifier, ItemStack, MenuClickedEvent, MenuClosedEvent, MenuReplace,
    PlayerRef, RegisteredPlayerCommandEvent, ServerHost, Text,
};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
pub struct MenuState {
    windows: HashMap<u128, i32>,
}

fn lock(state: &Mutex<MenuState>) -> std::sync::MutexGuard<'_, MenuState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn styled(value: &str, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style.bold = Some(bold);
    style.italic = Some(false);
    Text::literal(value).with_style(style)
}

fn item(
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
    let mut items = vec![None; 27];
    items[10] = item(
        host,
        "minecraft:compass",
        "主城",
        "aqua",
        &["回到世界出生点", "左键打开/右键使用"],
    );
    items[11] = item(
        host,
        "minecraft:red_bed",
        "回家",
        "green",
        &["回到你的家", "需要先 /sethome"],
    );
    items[12] = item(
        host,
        "minecraft:gold_ingot",
        "金币",
        "gold",
        &["查看自己的金币余额", "转账 /pay <玩家> <金额>"],
    );
    items[13] = item(
        host,
        "minecraft:chest",
        "玩家商店",
        "yellow",
        &["箱子商店迁移中", "原 QuickShop 数据正在导入"],
    );
    items[14] = item(
        host,
        "minecraft:nether_star",
        "花式玩法",
        "light_purple",
        &["GWork 轮次 / 奖池 / 抽奖", "原版玩法迁移中"],
    );
    items[15] = item(
        host,
        "minecraft:book",
        "指令帮助",
        "white",
        &["/spawn /home /money", "/pay /tpa /sethome"],
    );
    items[16] = item(host, "minecraft:barrier", "关闭", "red", &["关闭菜单"]);
    let title = styled("花漾生存 · 菜单", "gold", true);
    match host.open_menu(player.uuid(), 3, title, items, MenuReplace::CloseFirst) {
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
                    "箱子商店迁移中：原服有效商店数据将在下一阶段导入。",
                    "yellow",
                    false,
                ),
            );
        }
        14 => {
            let _ = player.tell(
                host,
                styled(
                    "GWork 迁移中：轮次、奖池、领取与抽奖将原生化。",
                    "light_purple",
                    false,
                ),
            );
        }
        15 => {
            let _ = player.tell(
                host,
                styled(
                    "常用指令：/spawn /home /sethome /money /pay /tpa /sethome /homes",
                    "white",
                    false,
                ),
            );
        }
        16 => {
            host.close_menu(event.uuid);
        }
        _ => {}
    }
    let _ = auth;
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
    host: &mut dyn ServerHost,
    event: &MenuClickedEvent,
) {
    click(state, auth, economy, essentials_state, host, event);
}

pub fn menu_closed(state: &Mutex<MenuState>, event: &MenuClosedEvent) {
    let mut state = lock(state);
    if state.windows.get(&event.uuid) == Some(&event.window) {
        state.windows.remove(&event.uuid);
    }
}
