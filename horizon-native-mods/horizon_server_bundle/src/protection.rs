//! Main-city protection imported from the source server's WorldGuard `city` region.
//!
//! The source region is a full-height cuboid at x=-133..=-9, z=-232..=-150
//! (`plugins/WorldGuard/worlds/world/regions.yml`). Build and block-place are
//! denied there; entry and chest access stay allowed. Operators (permission
//! level 2+) keep the WorldGuard-owner bypass.

use mod_api::{
    BreakBlockEvent, EntityPlaceEvent, ExplosionDetonateEvent, ExplosionStartEvent, Flow, HostSide,
    Identifier, InteractionResult, ServerHost, ServerTickEvent, ServerTickPhase, Text,
    UseItemOnBlockEvent,
};
use mod_api::text::TextStyle;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

fn styled(value: &str, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style.bold = Some(bold);
    Text::literal(value).with_style(style)
}

const CITY_MIN_X: i32 = -355;
const CITY_MAX_X: i32 = 245;
const CITY_MIN_Y: i32 = -63;
const CITY_MAX_Y: i32 = 319;
const CITY_MIN_Z: i32 = -501;
const CITY_MAX_Z: i32 = 99;

fn in_city(x: i32, y: i32, z: i32) -> bool {
    (CITY_MIN_X..=CITY_MAX_X).contains(&x)
        && (CITY_MIN_Y..=CITY_MAX_Y).contains(&y)
        && (CITY_MIN_Z..=CITY_MAX_Z).contains(&z)
}

fn operator(host: &dyn ServerHost) -> bool {
    host.players().acting_player().is_some_and(|player| {
        player
            .permission_level(host)
            .is_some_and(|level| level >= 2)
    })
}

fn in_overworld(host: &dyn ServerHost) -> bool {
    host.players()
        .acting_player()
        .and_then(|player| player.dimension(host))
        .is_some_and(|dimension| dimension.to_string() == "minecraft:overworld")
}

pub fn break_block(host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
    if !in_overworld(host) || !in_city(event.pos[0], event.pos[1], event.pos[2]) || operator(host) {
        return Flow::Continue;
    }
    event.cancelled = true;
    Flow::Cancel
}

pub fn entity_place(host: &mut dyn ServerHost, event: &mut EntityPlaceEvent) -> Flow {
    if !in_overworld(host) || !in_city(event.pos.x, event.pos.y, event.pos.z) || operator(host) {
        return Flow::Continue;
    }
    event.cancelled = true;
    Flow::Cancel
}

#[cfg(test)]
mod tests {
    use super::in_city;

    #[test]
    fn imported_city_bounds_match_worldguard() {
        assert!(in_city(-355, -63, -501));
        assert!(in_city(245, 319, 99));
        assert!(in_city(-54, 77, -201));
        assert!(!in_city(-356, 77, -201));
        assert!(!in_city(-54, 320, -201));
        assert!(!in_city(246, 77, 0));
    }
}

fn actionbar_last() -> &'static Mutex<HashMap<u128, Instant>> {
    static LAST: OnceLock<Mutex<HashMap<u128, Instant>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lava/water buckets are a separate placement path from block items.
pub fn use_item_on_block(host: &mut HostSide<'_>, event: &mut UseItemOnBlockEvent<'_>) -> Flow {
    let HostSide::Server(server) = host else {
        return Flow::Continue;
    };
    if !in_city(event.click.pos[0], event.click.pos[1], event.click.pos[2]) || operator(*server) {
        return Flow::Continue;
    }
    let Some(stack) = event.click.stack else {
        return Flow::Continue;
    };
    let mut harmful = false;
    for id in ["minecraft:lava_bucket", "minecraft:water_bucket"] {
        if let Ok(identifier) = Identifier::parse(id) {
            if let Some(key) = server.item_key(&identifier) {
                harmful |= stack.item() == key;
            }
        }
    }
    if !harmful {
        return Flow::Continue;
    }
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

pub fn server_tick(host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let players = host.players().server_players();
    for player in players {
        let pos = player.entity().position(host);
        let in_zone = pos.is_some_and(|pos| {
            in_city(
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32,
            )
        }) && player
            .dimension(host)
            .is_some_and(|dimension| dimension.to_string() == "minecraft:overworld");
        let mut last = actionbar_last()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !in_zone {
            last.remove(&player.uuid());
            continue;
        }
        let now = Instant::now();
        if last
            .get(&player.uuid())
            .is_some_and(|at| now.duration_since(*at) < Duration::from_secs(5))
        {
            continue;
        }
        last.insert(player.uuid(), now);
        drop(last);
        let message = styled("主城保护区", "gold", true)
            .append(styled(" · 使用 ", "gray", false))
            .append(styled("/rtp", "aqua", true))
            .append(styled(" 或 ", "gray", false))
            .append(styled("/menu", "aqua", true))
            .append(styled(" 传送", "gray", false));
        if let Err(error) = player.action_bar(host, message) {
            log::warn!("protection: action bar failed: {error}");
        }
    }
}

pub fn explosion_start(_host: &mut dyn ServerHost, event: &mut ExplosionStartEvent<'_>) -> Flow {
    let explosion = event.explosion;
    if explosion.dimension != "minecraft:overworld" {
        return Flow::Continue;
    }
    let cx = explosion.center[0].floor() as i32;
    let cy = explosion.center[1].floor() as i32;
    let cz = explosion.center[2].floor() as i32;
    if in_city(cx, cy, cz) {
        event.cancelled = true;
        return Flow::Cancel;
    }
    Flow::Continue
}

pub fn explosion_detonate(_host: &mut dyn ServerHost, event: &mut ExplosionDetonateEvent<'_>) {
    if event.dimension != "minecraft:overworld" {
        return;
    }
    event.blocks.retain(|pos| !in_city(pos[0], pos[1], pos[2]));
}
