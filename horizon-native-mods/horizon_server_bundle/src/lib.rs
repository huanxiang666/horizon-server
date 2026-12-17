//! Native server services linked into `horizon-server-bundle`.
#![forbid(unsafe_code)]

use mod_api::__private::native::BuiltMod;
use mod_api::{Hooks, PlayerLoggedInEvent, ServerHost, Side, Text};

pub const ID: &str = "horizon_server_bundle";
pub const VERSION: &str = "0.1.0";
pub const BUILT: &[BuiltMod] = &[BuiltMod {
    id: ID,
    version: VERSION,
    side: Side::Server,
}];

#[derive(Default)]
pub struct ServerBundle;

#[mod_api::__subscriptions]
impl Hooks for ServerBundle {
    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        let line = format!("Horizon server bundle is ready, {}!", event.name);
        if let Some(player) = host.player(event.player)
            && let Err(error) = player.tell(host, Text::literal(line))
        {
            log::warn!("{ID}: could not greet {}: {error}", event.name);
        }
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
