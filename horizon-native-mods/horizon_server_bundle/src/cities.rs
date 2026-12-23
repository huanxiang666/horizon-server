//! City teleport network: five protected map regions with several arrival points
//! each. The main city is safe; the port is the hide-and-seek district; Cyber,
//! Nether and the arena are open PvP districts. Block protection applies to all
//! of them through `protection.rs`.

use mod_api::{PlayerRef, ServerHost};

pub(crate) struct TeleportPoint {
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub pos: [f64; 3],
    pub icon: &'static str,
}

pub(crate) struct City {
    pub id: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub mode_zh: &'static str,
    pub mode_en: &'static str,
    pub icon: &'static str,
    pub points: &'static [TeleportPoint],
}

pub(crate) const CITIES: &[City] = &[
    City {
        id: "aetheria",
        name_zh: "Aetheria 主城",
        name_en: "Aetheria Main City",
        mode_zh: "安全主城 · 禁止 PvP",
        mode_en: "Safe main city · no PvP",
        icon: "minecraft:lodestone",
        points: &[
            TeleportPoint {
                name_zh: "主城广场",
                name_en: "Main Plaza",
                pos: [1942.5, 9.0, 1852.5],
                icon: "minecraft:compass",
            },
            TeleportPoint {
                name_zh: "沙地广场",
                name_en: "Sand Plaza",
                pos: [1930.5, -25.0, 1864.5],
                icon: "minecraft:sand",
            },
            TeleportPoint {
                name_zh: "红陶广场",
                name_en: "Terracotta Plaza",
                pos: [1930.5, -26.0, 1840.5],
                icon: "minecraft:white_terracotta",
            },
        ],
    },
    City {
        id: "port",
        name_zh: "Port City 港口",
        name_en: "Port City",
        mode_zh: "躲猫猫乐园 · 安全区",
        mode_en: "Hide & Seek district · safe",
        icon: "minecraft:oak_boat",
        points: &[
            TeleportPoint {
                name_zh: "港口中心",
                name_en: "Harbour Centre",
                pos: [684.5, 73.0, 2042.5],
                icon: "minecraft:compass",
            },
            TeleportPoint {
                name_zh: "码头",
                name_en: "Dock",
                pos: [700.5, 65.0, 2042.5],
                icon: "minecraft:oak_boat",
            },
            TeleportPoint {
                name_zh: "草地",
                name_en: "Meadow",
                pos: [652.5, 64.0, 2066.5],
                icon: "minecraft:grass_block",
            },
        ],
    },
    City {
        id: "cyber",
        name_zh: "Cyber Meteor 霓虹城",
        name_en: "Cyber Meteor City",
        mode_zh: "PvP 都市 · 可躲猫猫",
        mode_en: "PvP city · hide & seek allowed",
        icon: "minecraft:beacon",
        points: &[
            TeleportPoint {
                name_zh: "霓虹广场",
                name_en: "Neon Plaza",
                pos: [4075.5, 41.0, 1455.5],
                icon: "minecraft:beacon",
            },
            TeleportPoint {
                name_zh: "中央大道",
                name_en: "Central Avenue",
                pos: [4083.5, 41.0, 1455.5],
                icon: "minecraft:compass",
            },
            TeleportPoint {
                name_zh: "黑曜广场",
                name_en: "Obsidian Square",
                pos: [4075.5, 41.0, 1447.5],
                icon: "minecraft:obsidian",
            },
        ],
    },
    City {
        id: "nether",
        name_zh: "Medieval Nether 暗黑城",
        name_en: "Medieval Nether City",
        mode_zh: "PvP 暗黑城 · 可躲猫猫",
        mode_en: "PvP dark city · hide & seek allowed",
        icon: "minecraft:respawn_anchor",
        points: &[
            TeleportPoint {
                name_zh: "暗黑广场",
                name_en: "Dark Plaza",
                pos: [1869.5, -50.0, -1953.5],
                icon: "minecraft:respawn_anchor",
            },
            TeleportPoint {
                name_zh: "祭坛",
                name_en: "Altar",
                pos: [1877.5, -50.0, -1953.5],
                icon: "minecraft:crying_obsidian",
            },
            TeleportPoint {
                name_zh: "传送门",
                name_en: "Portal",
                pos: [1869.5, -50.0, -1945.5],
                icon: "minecraft:flint_and_steel",
            },
        ],
    },
    City {
        id: "arena",
        name_zh: "BEST 竞技场",
        name_en: "BEST Arena",
        mode_zh: "PvP 竞技场",
        mode_en: "PvP arena",
        icon: "minecraft:netherite_sword",
        points: &[
            TeleportPoint {
                name_zh: "竞技场中央",
                name_en: "Arena Centre",
                pos: [3373.5, 4.0, 1243.5],
                icon: "minecraft:netherite_sword",
            },
            TeleportPoint {
                name_zh: "西看台",
                name_en: "West Stand",
                pos: [3365.5, 4.0, 1243.5],
                icon: "minecraft:shield",
            },
            TeleportPoint {
                name_zh: "南入口",
                name_en: "South Gate",
                pos: [3373.5, 4.0, 1235.5],
                icon: "minecraft:compass",
            },
        ],
    },
];

pub(crate) fn teleport(host: &mut dyn ServerHost, player: PlayerRef, point: &TeleportPoint) -> bool {
    let ok = player
        .entity()
        .teleport_to_level(host, "minecraft:overworld", point.pos, None);
    if ok {
        player.entity().set_fall_distance(host, 0.0);
        player.entity().set_invulnerable_time(host, 100);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::CITIES;

    #[test]
    fn five_cities_each_have_several_teleport_points() {
        assert_eq!(CITIES.len(), 5);
        for city in CITIES {
            assert!(city.points.len() >= 3, "{} has too few points", city.id);
            assert!(city.points.iter().all(|point| point.pos.iter().all(|v| v.is_finite())));
        }
    }

    #[test]
    fn safe_and_pvp_districts_are_distinct() {
        assert_eq!(CITIES[0].id, "aetheria");
        assert_eq!(CITIES[1].id, "port");
        assert!(CITIES[2].mode_zh.contains("PvP"));
        assert!(CITIES[4].mode_zh.contains("PvP"));
    }
}
