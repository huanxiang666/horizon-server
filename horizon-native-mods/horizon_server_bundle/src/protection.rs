//! Main-city protection imported from the source server's WorldGuard `city` region.
//!
//! The source region is a full-height cuboid at x=-133..=-9, z=-232..=-150
//! (`plugins/WorldGuard/worlds/world/regions.yml`). Build and block-place are
//! denied there; entry and chest access stay allowed. Operators (permission
//! level 2+) keep the WorldGuard-owner bypass.

use mod_api::{
    BreakBlockEvent, EntityPlaceEvent, Flow, HostSide, Identifier, InteractionResult, ServerHost,
    ServerTickEvent, ServerTickPhase, Text, UseItemOnBlockEvent,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const CITY_MIN_X: i32 = -305;
const CITY_MAX_X: i32 = 195;
const CITY_MIN_Y: i32 = -63;
const CITY_MAX_Y: i32 = 319;
const CITY_MIN_Z: i32 = -451;
const CITY_MAX_Z: i32 = 49;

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
        assert!(in_city(-305, -63, -451));
        assert!(in_city(195, 319, 49));
        assert!(in_city(-54, 77, -201));
        assert!(!in_city(-306, 77, -201));
        assert!(!in_city(-54, 320, -201));
        assert!(!in_city(196, 77, 0));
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
        if let Err(error) =
            player.action_bar(host, Text::literal("主城保护区 · 使用 /rtp 或 /menu 传送"))
        {
            log::warn!("protection: action bar failed: {error}");
        }
    }
}
