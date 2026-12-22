//! Protected zones: the new main city (Aetheria), the imperial palace and both
//! surroundings. Build, block-place, fluids and explosions are denied inside
//! them for non-operators; the spawn area is also a no-PvP zone so nobody can be
//! camped at the spawn point. Operators (permission level 2+) keep the bypass.

use mod_api::text::TextStyle;
use mod_api::{
    BreakBlockEvent, EntityPlaceEvent, ExplosionDetonateEvent, ExplosionStartEvent, Flow, HostSide,
    Holder, Identifier, InteractionResult, LevelRandomHost, LivingIncomingDamageEvent, ServerHost,
    ServerTickEvent, ServerTickPhase, Text, UseItemOnBlockEvent,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

fn styled(value: &str, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style.bold = Some(bold);
    Text::literal(value).with_style(style)
}

/// A protected cuboid, inclusive on every axis.
struct Zone {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    min_z: i32,
    max_z: i32,
    pvp: bool,
}

/// Aetheria's built area (blocks -800..671 x, -64..111 y, -896..527 z) with a
/// small margin; the Medieval Port City moved to 1232..2148 / 32..1012 and the
/// palace at 1795..2095 / 1649..1949 are protected the same way.
const ZONES: &[Zone] = &[
    Zone {
        min_x: -832,
        max_x: 704,
        min_y: -63,
        max_y: 319,
        min_z: -928,
        max_z: 559,
        pvp: true,
    },
    Zone {
        min_x: 1200,
        max_x: 2160,
        min_y: -10,
        max_y: 200,
        min_z: 0,
        max_z: 1024,
        pvp: true,
    },
    Zone {
        min_x: 1780,
        max_x: 2110,
        min_y: 70,
        max_y: 160,
        min_z: 1634,
        max_z: 1964,
        pvp: true,
    },
];

fn zone_at(x: i32, y: i32, z: i32) -> Option<&'static Zone> {
    ZONES.iter().find(|zone| {
        (zone.min_x..=zone.max_x).contains(&x)
            && (zone.min_y..=zone.max_y).contains(&y)
            && (zone.min_z..=zone.max_z).contains(&z)
    })
}

fn in_protected(x: i32, y: i32, z: i32) -> bool {
    zone_at(x, y, z).is_some()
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
    if !in_overworld(host) || !in_protected(event.pos[0], event.pos[1], event.pos[2]) || operator(host) {
        return Flow::Continue;
    }
    event.cancelled = true;
    Flow::Cancel
}

pub fn entity_place(host: &mut dyn ServerHost, event: &mut EntityPlaceEvent) -> Flow {
    if !in_overworld(host) || !in_protected(event.pos.x, event.pos.y, event.pos.z) || operator(host) {
        return Flow::Continue;
    }
    event.cancelled = true;
    Flow::Cancel
}

#[cfg(test)]
mod tests {
    use super::{in_protected, zone_at};

    #[test]
    fn new_city_and_palace_are_protected() {
        assert!(in_protected(-346, 8, -174));
        assert!(in_protected(-800, 100, -896));
        assert!(in_protected(671, 0, 527));
        assert!(in_protected(1945, 80, 1850));
        assert!(!in_protected(705, 80, 0));
        assert!(!in_protected(-833, 80, 0));
        assert!(!in_protected(0, 320, 0));
    }

    #[test]
    fn spawn_zone_is_no_pvp() {
        assert!(zone_at(-346, 8, -174).is_some_and(|zone| zone.pvp));
        assert!(zone_at(1945, 80, 1850).is_some_and(|zone| zone.pvp));
        assert!(zone_at(1500, 40, 300).is_some_and(|zone| zone.pvp));
        assert!(zone_at(9000, 80, 9000).is_none());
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
    if !in_overworld(*server)
        || !in_protected(event.click.pos[0], event.click.pos[1], event.click.pos[2])
        || operator(*server)
    {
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

pub fn server_tick(
    auth: &Mutex<crate::auth::AuthState>,
    host: &mut dyn ServerHost,
    event: &mut ServerTickEvent<'_>,
) {
    if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
        return;
    }
    let players = host.players().server_players();
    for player in players {
        // Pending login/captcha players own the action bar with their step prompt.
        if !crate::auth::is_authenticated(auth, player.uuid()) {
            continue;
        }
        let pos = player.entity().position(host);
        let in_zone = pos.is_some_and(|pos| {
            in_protected(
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
        let message = styled("花式生存 · 保护区", "gold", true)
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

/// Safe zones: no PvP hit can land while the victim stands inside a protected
/// city cuboid, so spawn camping cannot kill a newly joined player. Fall, mob
/// and environmental damage keep their normal rules.
pub fn living_incoming_damage(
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
    if zone_at(
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    )
    .is_some_and(|zone| zone.pvp)
    {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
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
    if in_protected(cx, cy, cz) {
        event.cancelled = true;
        return Flow::Cancel;
    }
    Flow::Continue
}

pub fn explosion_detonate(_host: &mut dyn ServerHost, event: &mut ExplosionDetonateEvent<'_>) {
    if event.dimension != "minecraft:overworld" {
        return;
    }
    event.blocks.retain(|pos| !in_protected(pos[0], pos[1], pos[2]));
}
