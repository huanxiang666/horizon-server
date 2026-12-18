//! Main-city protection imported from the source server's WorldGuard `city` region.
//!
//! The source region is a full-height cuboid at x=-133..=-9, z=-232..=-150
//! (`plugins/WorldGuard/worlds/world/regions.yml`). Build and block-place are
//! denied there; entry and chest access stay allowed. Operators (permission
//! level 2+) keep the WorldGuard-owner bypass.

use mod_api::{BreakBlockEvent, EntityPlaceEvent, Flow, ServerHost};

const CITY_MIN_X: i32 = -133;
const CITY_MAX_X: i32 = -9;
const CITY_MIN_Y: i32 = -63;
const CITY_MAX_Y: i32 = 319;
const CITY_MIN_Z: i32 = -232;
const CITY_MAX_Z: i32 = -150;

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
        assert!(in_city(-133, -63, -232));
        assert!(in_city(-9, 319, -150));
        assert!(in_city(-54, 77, -201));
        assert!(!in_city(-134, 77, -201));
        assert!(!in_city(-54, 320, -201));
        assert!(!in_city(0, 77, -201));
    }
}
