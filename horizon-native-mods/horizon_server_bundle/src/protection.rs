//! Protected zones: the new main city (Aetheria), the imperial palace and both
//! surroundings. Build, block-place, fluids and explosions are denied inside
//! them for non-operators; the spawn area is also a no-PvP zone so nobody can be
//! camped at the spawn point. Operators (permission level 2+) keep the bypass.

use crate::theme;
use mod_api::text::TextStyle;
use mod_api::{
    BlockSpreadEvent, BreakBlockEvent, EntityPlaceEvent, ExplosionDetonateEvent,
    ExplosionStartEvent, FarmlandTrampleEvent, Flow, Holder, HostSide, InteractionResult,
    LevelDimension, LevelHost, LevelRandomHost, LivingDestroyBlockEvent,
    LivingIncomingDamageEvent, LoopContext, RightClickItemEvent, ServerHost, ServerTickEvent,
    ServerTickPhase, SignChangedEvent, Text, UseItemOnBlockEvent,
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
    no_pvp: bool,
}

/// Five city regions plus the legacy origin city. The main city and Port are
/// safe (no PvP); Cyber, Nether and the arena are open PvP districts. Every zone
/// blocks griefing, fluids, explosions and farmland trampling for non-operators.
const ZONES: &[Zone] = &[
    Zone {
        // Aetheria built area 1488..2959 / 1136..2559 with a 16 block margin.
        min_x: 1472,
        max_x: 2975,
        min_y: -63,
        max_y: 319,
        min_z: 1120,
        max_z: 2575,
        no_pvp: true,
    },
    Zone {
        // Port City 192..1263 / 1536..2319; hide-and-seek district.
        min_x: 192,
        max_x: 1263,
        min_y: -63,
        max_y: 319,
        min_z: 1536,
        max_z: 2319,
        no_pvp: true,
    },
    Zone {
        // Cyber Meteor 3600..4687 / 848..1935.
        min_x: 3584,
        max_x: 4703,
        min_y: -63,
        max_y: 319,
        min_z: 832,
        max_z: 1951,
        no_pvp: false,
    },
    Zone {
        // Medieval Nether 1328..2399 / -2496..-1393.
        min_x: 1312,
        max_x: 2415,
        min_y: -63,
        max_y: 319,
        min_z: -2512,
        max_z: -1377,
        no_pvp: false,
    },
    Zone {
        // BEST Arena 3312..3423 / 1216..1327.
        min_x: 3312,
        max_x: 3423,
        min_y: -63,
        max_y: 319,
        min_z: 1216,
        max_z: 1327,
        no_pvp: false,
    },
    Zone {
        // Legacy origin city, kept protected after the main city moved.
        min_x: -355,
        max_x: 245,
        min_y: -63,
        max_y: 319,
        min_z: -501,
        max_z: 99,
        no_pvp: true,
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
    fn five_cities_and_legacy_city_are_protected() {
        assert!(in_protected(1942, 9, 1852));
        assert!(in_protected(1472, 100, 1120));
        assert!(in_protected(2975, 100, 2575));
        assert!(in_protected(192, 100, 1536));
        assert!(in_protected(1263, 100, 2319));
        assert!(in_protected(3600, 100, 848));
        assert!(in_protected(4687, 100, 1935));
        assert!(in_protected(1328, 100, -2496));
        assert!(in_protected(2399, 100, -1393));
        assert!(in_protected(3312, 100, 1216));
        assert!(in_protected(3423, 100, 1327));
        assert!(in_protected(0, 80, -200));
        assert!(!in_protected(1471, 80, 1852));
        assert!(!in_protected(0, 320, 0));
    }

    #[test]
    fn safe_cities_block_pvp_and_pvp_cities_allow_it() {
        assert!(zone_at(1942, 9, 1852).is_some_and(|zone| zone.no_pvp));
        assert!(zone_at(676, 73, 2042).is_some_and(|zone| zone.no_pvp));
        assert!(zone_at(4075, 41, 1455).is_some_and(|zone| !zone.no_pvp));
        assert!(zone_at(1869, -50, -1953).is_some_and(|zone| !zone.no_pvp));
        assert!(zone_at(3373, 4, 1243).is_some_and(|zone| !zone.no_pvp));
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
    let id = stack.item().id(*server);
    let harmful = id == "minecraft:bucket"
        || id.ends_with("_bucket")
        || matches!(id.as_str(), "minecraft:flint_and_steel" | "minecraft:fire_charge");
    if !harmful {
        return Flow::Continue;
    }
    event.cancelled = true;
    *event.cancellation_result = InteractionResult::SuccessServer;
    Flow::Cancel
}

/// Fluid flow and fire spread may not enter a protected city, even when the
/// source block was placed outside the city.
pub fn block_spread(_level: &dyn LevelHost, event: &mut BlockSpreadEvent<'_>) -> Flow {
    if event.dimension != LevelDimension::Overworld {
        return Flow::Continue;
    }
    if in_protected(event.to.x, event.to.y, event.to.z) {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

fn harmful_item(id: &str) -> bool {
    id == "minecraft:bucket"
        || id.ends_with("_bucket")
        || matches!(
            id,
            "minecraft:flint_and_steel" | "minecraft:fire_charge"
        )
}

/// Buckets and fire tools use `Item.use`, not the block-use path. Cancel them
/// when the player stands inside a protected city so water/lava/fish buckets
/// cannot be placed there.
pub fn right_click_item(host: HostSide<'_>, event: &mut RightClickItemEvent<'_>) -> Flow {
    let HostSide::Server(server) = host else {
        return Flow::Continue;
    };
    if event.click.dimension != LevelDimension::Overworld
        || !in_protected(event.click.pos[0], event.click.pos[1], event.click.pos[2])
    {
        return Flow::Continue;
    }
    let Some(player) = server.player(event.click.player) else {
        return Flow::Continue;
    };
    if player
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
    .is_some_and(|zone| zone.no_pvp)
    {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// Farmland in a protected city is never trampled by a player or mob. The
/// hook carries no dimension, so it protects the same x/z columns in every
/// level; the city regions are all in the overworld.
pub fn farmland_trample(
    _context: &dyn LoopContext,
    event: &mut FarmlandTrampleEvent,
) -> Flow {
    if in_protected(event.pos[0], event.pos[1], event.pos[2]) {
        event.cancelled = true;
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// A player finishing a sign edit in a protected city: keep the old text.
/// Operators keep the ability to edit signs; reading signs is unaffected.
pub fn sign_changed(host: &mut dyn ServerHost, event: &mut SignChangedEvent<'_>) -> Flow {
    if event.dimension != "minecraft:overworld"
        || !in_protected(event.pos[0], event.pos[1], event.pos[2])
    {
        return Flow::Continue;
    }
    let is_op = host
        .player(event.player)
        .and_then(|player| player.permission_level(host))
        .is_some_and(|level| level >= 2);
    if is_op {
        return Flow::Continue;
    }
    event.cancelled = true;
    if let Some(player) = host.player(event.player) {
        let _ = player.tell(
            host,
            theme::t(
                "此区域禁止修改告示牌。 / Sign editing is disabled in this protected area.",
                theme::RED,
                true,
            ),
        );
    }
    Flow::Cancel
}

/// Withers, the dragon, ravagers and other living mobs cannot break blocks in
/// protected cities; this closes the block-breaking path that bypasses TNT
/// explosion checks.
pub fn living_destroy_block(
    _host: &mut dyn ServerHost,
    event: &mut LivingDestroyBlockEvent<'_>,
) -> Flow {
    if in_protected(event.pos[0], event.pos[1], event.pos[2]) {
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
