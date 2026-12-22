//! Shared strawberry-sweet palette and helpers for player-facing text.

use mod_api::text::TextStyle;
use mod_api::{PlayerRef, ServerHost, Text};

pub(crate) const SERVER_IP: &str = "g8.work";
pub(crate) const QQ_GROUP: &str = "661473263";
pub(crate) const PINK: &str = "#FF6FA5";
pub(crate) const RED: &str = "#FF3B5C";
pub(crate) const LIGHT: &str = "#FFE6EE";
pub(crate) const GREEN: &str = "#8CFF9E";
pub(crate) const GOLD: &str = "#FFD166";
pub(crate) const CYAN: &str = "#5FE1FF";
pub(crate) const ORANGE: &str = "#FF9F43";
pub(crate) const WHITE: &str = "#FFFFFF";
pub(crate) const GRAY: &str = "#C9C9D9";

pub(crate) fn t(value: impl Into<String>, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style.bold = Some(bold);
    style.italic = Some(false);
    Text::literal(value).with_style(style)
}

pub(crate) fn send(player: PlayerRef, host: &mut dyn ServerHost, text: Text) {
    match player.tell(host, text) {
        Ok(true) => {}
        Ok(false) => log::warn!(
            "theme: player {} was offline while sending a message",
            player.uuid()
        ),
        Err(error) => log::warn!(
            "theme: could not send message to {}: {error}",
            player.uuid()
        ),
    }
}

pub(crate) fn footer() -> Text {
    t("🌐 服务器地址：", WHITE, false)
        .append(t(SERVER_IP, CYAN, true))
        .append(t("   💬 QQ群：", WHITE, false))
        .append(t(QQ_GROUP, GOLD, true))
}
