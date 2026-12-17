//! The dedicated Horizon server with the project's native mods.
#![forbid(unsafe_code)]

use horizon_server_bundle::{BUILT, ID, ServerBundle};
use mod_api::ModEntry;

static GAME_IDENTITY: [u8; horizon_game::GAME_IDENTITY.len()] = horizon_game::GAME_IDENTITY;

fn main() {
    horizon_game::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        horizon_game::give_menu_look();
        horizon_mod_host::exit_if_compile_child();
        let startup = horizon_client::entry::prepare();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        std::hint::black_box(&horizon_mod_package::holder::CAPABILITY);
        horizon_mod_host::main_with(
            vec![ModEntry::new(ID, Box::<ServerBundle>::default())],
            &[],
            BUILT,
            startup,
        );
    });
}
