use gpui::{AssetSource, Result, SharedString};
use gpui_component::IconNamed;
use std::borrow::Cow;

const ICONS: [(&str, &[u8]); 31] = [
    (
        "rv-icons/apple.svg",
        include_bytes!("../../../assets/icons/apple.svg"),
    ),
    (
        "rv-icons/user-round-plus.svg",
        include_bytes!("../../../assets/icons/user-round-plus.svg"),
    ),
    (
        "rv-icons/logs.svg",
        include_bytes!("../../../assets/icons/logs.svg"),
    ),
    (
        "rv-icons/locate-fixed.svg",
        include_bytes!("../../../assets/icons/locate-fixed.svg"),
    ),
    (
        "rv-icons/square.svg",
        include_bytes!("../../../assets/icons/square.svg"),
    ),
    (
        "rv-icons/brush-cleaning.svg",
        include_bytes!("../../../assets/icons/brush-cleaning.svg"),
    ),
    (
        "rv-icons/key-round.svg",
        include_bytes!("../../../assets/icons/key-round.svg"),
    ),
    (
        "rv-icons/mouse-pointer-click.svg",
        include_bytes!("../../../assets/icons/mouse-pointer-click.svg"),
    ),
    (
        "rv-icons/send.svg",
        include_bytes!("../../../assets/icons/send.svg"),
    ),
    (
        "rv-icons/languages.svg",
        include_bytes!("../../../assets/icons/languages.svg"),
    ),
    (
        "rv-icons/trash.svg",
        include_bytes!("../../../assets/icons/trash.svg"),
    ),
    (
        "rv-icons/pencil.svg",
        include_bytes!("../../../assets/icons/pencil.svg"),
    ),
    (
        "rv-icons/shopping-bag.svg",
        include_bytes!("../../../assets/icons/shopping-bag.svg"),
    ),
    (
        "rv-icons/receipt-text.svg",
        include_bytes!("../../../assets/icons/receipt-text.svg"),
    ),
    (
        "rv-icons/clock.svg",
        include_bytes!("../../../assets/icons/clock.svg"),
    ),
    (
        "rv-icons/archive.svg",
        include_bytes!("../../../assets/icons/archive.svg"),
    ),
    (
        "rv-icons/tags.svg",
        include_bytes!("../../../assets/icons/tags.svg"),
    ),
    (
        "rv-icons/smartphone.svg",
        include_bytes!("../../../assets/icons/smartphone.svg"),
    ),
    (
        "rv-icons/message-circle.svg",
        include_bytes!("../../../assets/icons/message-circle.svg"),
    ),
    (
        "rv-icons/home.svg",
        include_bytes!("../../../assets/icons/home.svg"),
    ),
    (
        "rv-icons/camera.svg",
        include_bytes!("../../../assets/icons/camera.svg"),
    ),
    (
        "rv-icons/lock-keyhole.svg",
        include_bytes!("../../../assets/icons/lock-keyhole.svg"),
    ),
    (
        "rv-icons/lock-keyhole-open.svg",
        include_bytes!("../../../assets/icons/lock-keyhole-open.svg"),
    ),
    (
        "rv-icons/rotate-cw.svg",
        include_bytes!("../../../assets/icons/rotate-cw.svg"),
    ),
    (
        "rv-icons/power.svg",
        include_bytes!("../../../assets/icons/power.svg"),
    ),
    (
        "rv-icons/pin-off.svg",
        include_bytes!("../../../assets/icons/pin-off.svg"),
    ),
    (
        "rv-icons/log-out.svg",
        include_bytes!("../../../assets/icons/log-out.svg"),
    ),
    (
        "rv-icons/mail.svg",
        include_bytes!("../../../assets/icons/mail.svg"),
    ),
    (
        "rv-icons/shield.svg",
        include_bytes!("../../../assets/icons/shield.svg"),
    ),
    (
        "rv-icons/monitor.svg",
        include_bytes!("../../../assets/icons/monitor.svg"),
    ),
    (
        "rv-icons/cloud.svg",
        include_bytes!("../../../assets/icons/cloud.svg"),
    ),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = ICONS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        gpui_component_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut assets = gpui_component_assets::Assets.list(path)?;
        assets.extend(
            ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| (*name).into()),
        );
        Ok(assets)
    }
}

pub enum AppActionIcon {
    Home,
    Camera,
    Lock,
    Unlock,
    Restart,
    Terminate,
    RemoveShortcut,
}

impl IconNamed for AppActionIcon {
    fn path(self) -> SharedString {
        match self {
            Self::Home => "rv-icons/home.svg",
            Self::Camera => "rv-icons/camera.svg",
            Self::Lock => "rv-icons/lock-keyhole.svg",
            Self::Unlock => "rv-icons/lock-keyhole-open.svg",
            Self::Restart => "rv-icons/rotate-cw.svg",
            Self::Terminate => "rv-icons/power.svg",
            Self::RemoveShortcut => "rv-icons/pin-off.svg",
        }
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_and_component_icons_are_available() {
        for icon in [
            AppActionIcon::Lock,
            AppActionIcon::Unlock,
            AppActionIcon::Restart,
            AppActionIcon::Terminate,
            AppActionIcon::RemoveShortcut,
        ] {
            let path = icon.path();
            assert!(Assets.load(&path).unwrap().unwrap().starts_with(b"<svg"));
            assert!(Assets.list("rv-icons/").unwrap().contains(&path));
        }
        for icon in [
            FunctionIcon::Apple,
            FunctionIcon::Key,
            FunctionIcon::Cloud,
            FunctionIcon::Mail,
            FunctionIcon::LogOut,
            FunctionIcon::Shield,
            FunctionIcon::Monitor,
        ] {
            let path = icon.path();
            assert!(Assets.load(&path).unwrap().unwrap().starts_with(b"<svg"));
            assert!(Assets.list("rv-icons/").unwrap().contains(&path));
        }
        assert!(Assets.load("icons/plus.svg").unwrap().is_some());
    }
}

#[derive(Clone)]
pub enum FunctionIcon {
    Apple,
    Registration,
    Logs,
    Locate,
    Clean,
    Trash,
    PasteTouch,
    Send,
    Languages,
    Edit,
    Products,
    Orders,
    All,
    Favorite,
    Recent,
    Archive,
    Tags,
    Smartphone,
    Refresh,
    Chat,
    User,
    Key,
    LogOut,
    Mail,
    Shield,
    Monitor,
    Cloud,
    Folder,
    Play,
    Search,
}
impl IconNamed for FunctionIcon {
    fn path(self) -> SharedString {
        match self {
            Self::Apple => "rv-icons/apple.svg",
            Self::Registration => "rv-icons/user-round-plus.svg",
            Self::Logs => "rv-icons/logs.svg",
            Self::Locate => "rv-icons/locate-fixed.svg",
            Self::Clean => "rv-icons/brush-cleaning.svg",
            Self::Trash => "rv-icons/trash.svg",
            Self::PasteTouch => "rv-icons/mouse-pointer-click.svg",
            Self::Send => "rv-icons/send.svg",
            Self::Languages => "rv-icons/languages.svg",
            Self::Edit => "rv-icons/pencil.svg",
            Self::Products => "rv-icons/shopping-bag.svg",
            Self::Orders => "rv-icons/receipt-text.svg",
            Self::All => "icons/layout-dashboard.svg",
            Self::Favorite => "icons/star.svg",
            Self::Recent => "rv-icons/clock.svg",
            Self::Archive => "rv-icons/archive.svg",
            Self::Tags => "rv-icons/tags.svg",
            Self::Smartphone => "rv-icons/smartphone.svg",
            Self::Refresh => "rv-icons/rotate-cw.svg",
            Self::Chat => "rv-icons/message-circle.svg",
            Self::User => "icons/user.svg",
            Self::Key => "rv-icons/key-round.svg",
            Self::LogOut => "rv-icons/log-out.svg",
            Self::Mail => "rv-icons/mail.svg",
            Self::Shield => "rv-icons/shield.svg",
            Self::Monitor => "rv-icons/monitor.svg",
            Self::Cloud => "rv-icons/cloud.svg",
            Self::Folder => "icons/folder.svg",
            Self::Play => "icons/play.svg",
            Self::Search => "icons/search.svg",
        }
        .into()
    }
}
