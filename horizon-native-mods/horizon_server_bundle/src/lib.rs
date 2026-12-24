//! Native server services linked into `horizon-server-bundle`.
#![forbid(unsafe_code)]

mod auth;
mod claims;
mod cities;
mod economy;
mod essentials;
mod floodgate;
mod gwork;
mod gwork_names;
mod menu;
mod protection;
mod real_ip;
mod scoreboard;
mod shop;
mod theme;
mod vip;

use mod_api::__private::native::BuiltMod;
use mod_api::{
    AttackEntityEvent, BreakBlockEvent, EntityInteractEvent, EntityPlaceEvent, ExplosionDetonateEvent,
    ExplosionStartEvent, Flow, Hooks,
    HostSide, InteractionResult, LeftClickBlockEvent, MenuClickedEvent, MenuClosedEvent,
    PlayerArmSwingEvent, PlayerCommandEvent, PlayerHandshakeEvent, PlayerLeavingEvent,
    PlayerLoggedInEvent, PlayerLoggedOutEvent, PlayerMoveEvent, PlayerSwitchHotbarSlotPreEvent,
    RegisterCommandsEvent, RegisteredPlayerCommandEvent, RightClickBlockEvent,
    RightClickItemEvent, ServerChatEvent, ServerHost, ServerTickEvent, Side, UseItemOnBlockEvent,
};
use mod_api::{BroadcastMessageEvent, Host};
use std::sync::Mutex;

pub const ID: &str = "horizon_server_bundle";
pub const VERSION: &str = "0.1.0";
pub const BUILT: &[BuiltMod] = &[BuiltMod {
    id: ID,
    version: VERSION,
    side: Side::Server,
}];

#[derive(Default)]
pub struct ServerBundle {
    auth: Mutex<auth::AuthState>,
    essentials: Mutex<essentials::EssentialsState>,
    economy: Mutex<economy::EconomyState>,
    floodgate: Mutex<floodgate::FloodgateState>,
    menu: Mutex<menu::MenuState>,
    scoreboard: Mutex<scoreboard::ScoreboardState>,
    vip: Mutex<vip::VipState>,
    claims: Mutex<claims::ClaimState>,
    gwork: Mutex<gwork::GworkState>,
    shop: Mutex<shop::ShopState>,
}

#[mod_api::__subscriptions]
impl Hooks for ServerBundle {
    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        let address = host
            .player(event.player)
            .and_then(|player| player.address(host))
            .unwrap_or_default();
        let trusted = floodgate::consume(&self.floodgate, event.name, &address);
        let trusted_ip = trusted.map(|identity| identity.ip);
        auth::player_logged_in(&self.auth, host, event, trusted_ip);
    }

    fn player_handshake(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerHandshakeEvent<'_>,
    ) -> Flow {
        floodgate::player_handshake(&self.floodgate, host, event)
    }

    fn player_logged_out(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        auth::player_logged_out(&self.auth, host, event);
        essentials::player_logged_out(&self.auth, &self.essentials, host, event);
    }

    fn player_leaving(&self, host: &mut dyn ServerHost, event: &mut PlayerLeavingEvent<'_>) {
        auth::player_leaving(&self.auth, host, event);
        essentials::player_leaving(&self.auth, &self.essentials, host, event);
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        auth::server_tick(&self.auth, host, event);
        essentials::server_tick(&self.essentials, host, event);
        claims::server_tick(&self.claims, host, event);
        gwork::server_tick(&self.gwork, &self.auth, host, event);
        protection::server_tick(&self.auth, host, event);
        scoreboard::tick(&self.scoreboard, &self.economy, &self.vip, host, event);
    }

    fn player_move(&self, host: &mut dyn ServerHost, event: &mut PlayerMoveEvent) -> Flow {
        auth::player_move(&self.auth, host, event)
    }

    fn broadcast_message(&self, _host: &dyn Host, event: &mut BroadcastMessageEvent<'_>) -> Flow {
        auth::broadcast_message(&self.auth, event)
    }

    fn server_chat(&self, host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
        let flow = auth::server_chat(&self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        vip::server_chat(&self.vip, host, event);
        Flow::Continue
    }

    fn player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerCommandEvent<'_>,
    ) -> Flow {
        auth::player_command(&self.auth, host, event)
    }

    fn register_commands(&self, _host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        auth::register_commands(event);
        menu::register_commands(event);
        vip::register_commands(event);
        claims::register_commands(event);
        gwork::register_commands(event);
        shop::register_commands(event);
        essentials::register_commands(event);
    }

    fn registered_player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RegisteredPlayerCommandEvent<'_>,
    ) -> Flow {
        let flow = auth::registered_player_command(&self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = menu::registered_player_command(&self.menu, &self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = vip::registered_player_command(&self.vip, &self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = claims::registered_player_command(&self.claims, &self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = gwork::registered_player_command(&self.gwork, &self.economy, &self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = shop::registered_player_command(&self.shop, &self.claims, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        essentials::registered_player_command(
            &self.auth,
            &self.essentials,
            &self.economy,
            &self.scoreboard,
            host,
            event,
        )
    }

    fn break_block(&self, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
        let flow = auth::break_block(&self.auth, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = protection::break_block(host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = claims::break_block(&self.claims, host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        shop::break_block(&self.shop, host, event)
    }

    fn entity_place(&self, host: &mut dyn ServerHost, event: &mut EntityPlaceEvent) -> Flow {
        let flow = protection::entity_place(host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        claims::entity_place(&self.claims, host, event)
    }

    fn explosion_start(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ExplosionStartEvent<'_>,
    ) -> Flow {
        let flow = protection::explosion_start(host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        claims::explosion_start(&self.claims, host, event)
    }

    fn explosion_detonate(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ExplosionDetonateEvent<'_>,
    ) {
        protection::explosion_detonate(host, event);
        claims::explosion_detonate(&self.claims, host, event);
    }

    fn attack_entity(&self, host: &mut dyn ServerHost, event: &mut AttackEntityEvent<'_>) -> Flow {
        auth::attack_entity(&self.auth, host, event)
    }

    fn right_click_block(&self, mut host: HostSide<'_>, event: &mut RightClickBlockEvent<'_>) -> Flow {
        let flow = auth::right_click_block(&self.auth, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = shop::right_click_block(&self.shop, &self.economy, host.reborrow(), event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = claims::right_click_block(&self.claims, host.reborrow(), event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let HostSide::Server(server) = host else { return Flow::Continue };
        menu::right_click_block(&self.menu, &self.auth, server, event)
    }

    fn right_click_item(
        &self,
        mut host: HostSide<'_>,
        event: &mut RightClickItemEvent<'_>,
    ) -> Flow {
        let flow = protection::right_click_item(host.reborrow(), event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = claims::right_click_item(&self.claims, host.reborrow(), event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        menu::right_click_item(&self.menu, &self.auth, host, event)
    }

    fn player_arm_swing(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerArmSwingEvent<'_>,
    ) {
        menu::player_arm_swing(&self.menu, &self.auth, host, event);
    }

    fn use_item_on_block(
        &self,
        mut host: HostSide<'_>,
        event: &mut UseItemOnBlockEvent<'_>,
    ) -> Flow {
        let flow = auth::use_item_on_block(&self.auth, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = protection::use_item_on_block(&mut host, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        let flow = claims::use_item_on_block(&self.claims, host.reborrow(), event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        menu::use_item_on_block(&self.menu, &self.auth, host, event)
    }

    fn left_click_block(&self, host: &mut dyn ServerHost, event: &mut LeftClickBlockEvent) -> Flow {
        auth::left_click_block(&self.auth, host, event)
    }

    fn entity_interact(
        &self,
        host: HostSide<'_>,
        event: &mut EntityInteractEvent<'_>,
    ) -> Option<InteractionResult> {
        auth::entity_interact(&self.auth, host, event)
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut MenuClickedEvent) {
        if gwork::menu_clicked(&self.gwork, &self.economy, &self.auth, host, event) {
            return;
        }
        if claims::menu_clicked(&self.claims, host, event) {
            return;
        }
        menu::menu_clicked(
            &self.menu,
            &self.auth,
            &self.economy,
            &self.essentials,
            &self.vip,
            &self.claims,
            &self.gwork,
            host,
            event,
        );
    }

    fn menu_closed(&self, _host: &mut dyn ServerHost, event: &mut MenuClosedEvent) {
        menu::menu_closed(&self.menu, event);
        gwork::menu_closed(&self.gwork, event);
        claims::menu_closed(&self.claims, event);
    }

    fn player_switch_hotbar_slot_pre(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut PlayerSwitchHotbarSlotPreEvent,
    ) -> Flow {
        auth::player_switch_hotbar_slot_pre(&self.auth, event)
    }

    fn block_spread(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockSpreadEvent<'_>,
    ) -> Flow {
        let flow = protection::block_spread(level, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        claims::block_spread(&self.claims, level, event)
    }

    fn living_incoming_damage(
        &self,
        level: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::LivingIncomingDamageEvent<'_>,
    ) -> Flow {
        let flow = protection::living_incoming_damage(level, event);
        if matches!(flow, Flow::Cancel) {
            return flow;
        }
        claims::living_incoming_damage(&self.claims, level, event)
    }

    fn farmland_trample(
        &self,
        context: &dyn mod_api::LoopContext,
        event: &mut mod_api::FarmlandTrampleEvent,
    ) -> Flow {
        protection::farmland_trample(context, event)
    }

    fn sign_changed(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::SignChangedEvent<'_>,
    ) -> Flow {
        protection::sign_changed(host, event)
    }

    fn console_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ConsoleCommandEvent<'_>,
    ) -> Flow {
        auth::console_command(&self.auth, host, event)
    }

    fn living_destroy_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDestroyBlockEvent<'_>,
    ) -> Flow {
        protection::living_destroy_block(host, event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_mod_package::runtime::{PackageError, Runtime};
    use std::path::{Path, PathBuf};

    fn executable() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("workspace root")
            .join("horizon-engine")
    }

    #[test]
    fn adjacent_package_matches_the_compiled_inventory() {
        let runtime =
            Runtime::load(&executable(), BUILT).expect("load the adjacent native package");
        assert_eq!(runtime.packages().len(), 1);
        assert_eq!(runtime.packages()[0].manifest.id, ID);
        assert_eq!(runtime.packages()[0].manifest.version, VERSION);
    }

    #[test]
    fn an_identity_mismatch_is_refused() {
        static WRONG: &[BuiltMod] = &[BuiltMod {
            version: "0.0.0",
            ..BUILT[0]
        }];
        let error = Runtime::load(&executable(), WRONG).expect_err("mismatched version must fail");
        assert!(matches!(
            &error.refused[..],
            [PackageError::Identity { expected, .. }] if expected.id == ID
        ));
    }
}
