//! Local embedded SVG icon catalog and brand asset source.
//!
//! Replaces bulk third-party icon bundles with strictly the exact vector assets used by
//! ClipboardX plus the single canonical FrostLight brand mark.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use cbx_model::SettingsTab;
use gpui_kit::{
    AnyElement, AssetSource, Hsla, Image, ImageFormat, ImageSource, IntoElement, ObjectFit, Pixels,
    Result, SharedString, Styled, StyledImage, img, svg,
};

/// Embedded canonical brand logo PNG (`256×256` FrostLight icon).
pub const BRAND_APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/app_icon_256.png");
/// Embedded tray icon PNG (`64×64` FrostLight icon).
pub const BRAND_TRAY_ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/tray_icon_64.png");

/// Built-in vector icons embedded directly into the binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIcon {
    Search,
    CollapseSidebar,
    ExpandSidebar,
    Pause,
    Settings,
    Close,
    ArrowLeft,
    ArrowUp,
    ArrowDown,
    ChevronsUp,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    CornerDownLeft,
    Check,
    Shield,
    Priv,
    Lock,
    Plus,
    Key,
    KeyRound,
    Bolt,
    Zap,
    Eye,
    Download,
    Upload,
    CheckUpdate,
    NewVer,
    External,
    Code,
    FileCode,
    FileText,
    Link,
    Text,
    File,
    Image,
    Folder,
    Copy,
    Paste,
    Clipboard,
    Pin,
    PinScreen,
    Star,
    StarFill,
    StarOff,
    Edit,
    Trash,
    Sparkles,
    Sliders,
    Palette,
    Database,
    ScanText,
    Info,
    User,
}

impl AppIcon {
    /// Returns the dedicated sidebar icon for each [`SettingsTab`].
    pub const fn for_settings_tab(tab: SettingsTab) -> Self {
        match tab {
            SettingsTab::General => Self::Sliders,
            SettingsTab::Appearance => Self::Palette,
            SettingsTab::VaultPrivacy => Self::Lock,
            SettingsTab::StorageBackup => Self::Database,
            SettingsTab::OcrPlugins => Self::ScanText,
            SettingsTab::AboutUpdates => Self::Info,
        }
    }

    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::Search => "icons/search.svg",
            Self::CollapseSidebar => "icons/collapse_sidebar.svg",
            Self::ExpandSidebar => "icons/expand_sidebar.svg",
            Self::Pause => "icons/pause.svg",
            Self::Settings => "icons/settings.svg",
            Self::Close => "icons/close.svg",
            Self::ArrowLeft => "icons/arrow_left.svg",
            Self::ArrowUp => "icons/ui_arrow_up.svg",
            Self::ArrowDown => "icons/ui_arrow_down.svg",
            Self::ChevronsUp => "icons/ui_chevrons_up.svg",
            Self::ChevronLeft => "icons/chevron_left.svg",
            Self::ChevronRight => "icons/chevron_right.svg",
            Self::ChevronDown => "icons/chevron_down.svg",
            Self::CornerDownLeft => "icons/ui_corner_down_left.svg",
            Self::Check => "icons/check.svg",
            Self::Shield => "icons/shield.svg",
            Self::Priv => "icons/priv.svg",
            Self::Lock => "icons/lock.svg",
            Self::Plus => "icons/plus.svg",
            Self::Key => "icons/key.svg",
            Self::KeyRound => "icons/ui_key_round.svg",
            Self::Bolt => "icons/bolt.svg",
            Self::Zap => "icons/ui_zap.svg",
            Self::Eye => "icons/eye.svg",
            Self::Download => "icons/download.svg",
            Self::Upload => "icons/upload.svg",
            Self::CheckUpdate => "icons/check_update.svg",
            Self::NewVer => "icons/new_ver.svg",
            Self::External => "icons/external.svg",
            Self::Code => "icons/code.svg",
            Self::FileCode => "icons/ui_file_code.svg",
            Self::FileText => "icons/ui_file_text.svg",
            Self::Link => "icons/link.svg",
            Self::Text => "icons/text.svg",
            Self::File => "icons/file.svg",
            Self::Image => "icons/image.svg",
            Self::Folder => "icons/folder.svg",
            Self::Copy => "icons/copy.svg",
            Self::Paste => "icons/paste.svg",
            Self::Clipboard => "icons/clipboard.svg",
            Self::Pin => "icons/pin.svg",
            Self::PinScreen => "icons/pin_screen.svg",
            Self::Star => "icons/star.svg",
            Self::StarFill => "icons/ui_star_fill.svg",
            Self::StarOff => "icons/ui_star_off.svg",
            Self::Edit => "icons/edit.svg",
            Self::Trash => "icons/trash.svg",
            Self::Sparkles => "icons/sparkles.svg",
            Self::Sliders => "icons/sliders.svg",
            Self::Palette => "icons/palette.svg",
            Self::Database => "icons/database.svg",
            Self::ScanText => "icons/scan_text.svg",
            Self::Info => "icons/info.svg",
            Self::User => "icons/ui_user.svg",
        }
    }
}

const APP_SVG_ASSETS: &[(&str, &[u8])] = &[
    (
        AppIcon::Search.asset_path(),
        include_bytes!("../../../assets/icons/search.svg"),
    ),
    (
        AppIcon::CollapseSidebar.asset_path(),
        include_bytes!("../../../assets/icons/collapse_sidebar.svg"),
    ),
    (
        AppIcon::ExpandSidebar.asset_path(),
        include_bytes!("../../../assets/icons/expand_sidebar.svg"),
    ),
    (
        AppIcon::Pause.asset_path(),
        include_bytes!("../../../assets/icons/pause.svg"),
    ),
    (
        AppIcon::Settings.asset_path(),
        include_bytes!("../../../assets/icons/settings.svg"),
    ),
    (
        AppIcon::Close.asset_path(),
        include_bytes!("../../../assets/icons/close.svg"),
    ),
    (
        AppIcon::ArrowLeft.asset_path(),
        include_bytes!("../../../assets/icons/arrow_left.svg"),
    ),
    (
        AppIcon::ArrowUp.asset_path(),
        include_bytes!("../../../assets/icons/ui_arrow_up.svg"),
    ),
    (
        AppIcon::ArrowDown.asset_path(),
        include_bytes!("../../../assets/icons/ui_arrow_down.svg"),
    ),
    (
        AppIcon::ChevronsUp.asset_path(),
        include_bytes!("../../../assets/icons/ui_chevrons_up.svg"),
    ),
    (
        AppIcon::ChevronLeft.asset_path(),
        include_bytes!("../../../assets/icons/chevron_left.svg"),
    ),
    (
        AppIcon::ChevronRight.asset_path(),
        include_bytes!("../../../assets/icons/chevron_right.svg"),
    ),
    (
        AppIcon::ChevronDown.asset_path(),
        include_bytes!("../../../assets/icons/chevron_down.svg"),
    ),
    (
        AppIcon::CornerDownLeft.asset_path(),
        include_bytes!("../../../assets/icons/ui_corner_down_left.svg"),
    ),
    (
        AppIcon::Check.asset_path(),
        include_bytes!("../../../assets/icons/check.svg"),
    ),
    (
        AppIcon::Shield.asset_path(),
        include_bytes!("../../../assets/icons/shield.svg"),
    ),
    (
        AppIcon::Priv.asset_path(),
        include_bytes!("../../../assets/icons/priv.svg"),
    ),
    (
        AppIcon::Lock.asset_path(),
        include_bytes!("../../../assets/icons/lock.svg"),
    ),
    (
        AppIcon::Plus.asset_path(),
        include_bytes!("../../../assets/icons/plus.svg"),
    ),
    (
        AppIcon::Key.asset_path(),
        include_bytes!("../../../assets/icons/key.svg"),
    ),
    (
        AppIcon::KeyRound.asset_path(),
        include_bytes!("../../../assets/icons/ui_key_round.svg"),
    ),
    (
        AppIcon::Bolt.asset_path(),
        include_bytes!("../../../assets/icons/bolt.svg"),
    ),
    (
        AppIcon::Zap.asset_path(),
        include_bytes!("../../../assets/icons/ui_zap.svg"),
    ),
    (
        AppIcon::Eye.asset_path(),
        include_bytes!("../../../assets/icons/eye.svg"),
    ),
    (
        AppIcon::Download.asset_path(),
        include_bytes!("../../../assets/icons/download.svg"),
    ),
    (
        AppIcon::Upload.asset_path(),
        include_bytes!("../../../assets/icons/upload.svg"),
    ),
    (
        AppIcon::CheckUpdate.asset_path(),
        include_bytes!("../../../assets/icons/check_update.svg"),
    ),
    (
        AppIcon::NewVer.asset_path(),
        include_bytes!("../../../assets/icons/new_ver.svg"),
    ),
    (
        AppIcon::External.asset_path(),
        include_bytes!("../../../assets/icons/external.svg"),
    ),
    (
        AppIcon::Code.asset_path(),
        include_bytes!("../../../assets/icons/code.svg"),
    ),
    (
        AppIcon::FileCode.asset_path(),
        include_bytes!("../../../assets/icons/ui_file_code.svg"),
    ),
    (
        AppIcon::FileText.asset_path(),
        include_bytes!("../../../assets/icons/ui_file_text.svg"),
    ),
    (
        AppIcon::Link.asset_path(),
        include_bytes!("../../../assets/icons/link.svg"),
    ),
    (
        AppIcon::Text.asset_path(),
        include_bytes!("../../../assets/icons/text.svg"),
    ),
    (
        AppIcon::File.asset_path(),
        include_bytes!("../../../assets/icons/file.svg"),
    ),
    (
        AppIcon::Image.asset_path(),
        include_bytes!("../../../assets/icons/image.svg"),
    ),
    (
        AppIcon::Folder.asset_path(),
        include_bytes!("../../../assets/icons/folder.svg"),
    ),
    (
        AppIcon::Copy.asset_path(),
        include_bytes!("../../../assets/icons/copy.svg"),
    ),
    (
        AppIcon::Paste.asset_path(),
        include_bytes!("../../../assets/icons/paste.svg"),
    ),
    (
        AppIcon::Clipboard.asset_path(),
        include_bytes!("../../../assets/icons/clipboard.svg"),
    ),
    (
        AppIcon::Pin.asset_path(),
        include_bytes!("../../../assets/icons/pin.svg"),
    ),
    (
        AppIcon::PinScreen.asset_path(),
        include_bytes!("../../../assets/icons/pin_screen.svg"),
    ),
    (
        AppIcon::Star.asset_path(),
        include_bytes!("../../../assets/icons/star.svg"),
    ),
    (
        AppIcon::StarFill.asset_path(),
        include_bytes!("../../../assets/icons/ui_star_fill.svg"),
    ),
    (
        AppIcon::StarOff.asset_path(),
        include_bytes!("../../../assets/icons/ui_star_off.svg"),
    ),
    (
        AppIcon::Edit.asset_path(),
        include_bytes!("../../../assets/icons/edit.svg"),
    ),
    (
        AppIcon::Trash.asset_path(),
        include_bytes!("../../../assets/icons/trash.svg"),
    ),
    (
        AppIcon::Sparkles.asset_path(),
        include_bytes!("../../../assets/icons/sparkles.svg"),
    ),
    (
        AppIcon::Sliders.asset_path(),
        include_bytes!("../../../assets/icons/sliders.svg"),
    ),
    (
        AppIcon::Palette.asset_path(),
        include_bytes!("../../../assets/icons/palette.svg"),
    ),
    (
        AppIcon::Database.asset_path(),
        include_bytes!("../../../assets/icons/database.svg"),
    ),
    (
        AppIcon::ScanText.asset_path(),
        include_bytes!("../../../assets/icons/scan_text.svg"),
    ),
    (
        AppIcon::Info.asset_path(),
        include_bytes!("../../../assets/icons/info.svg"),
    ),
    (
        AppIcon::User.asset_path(),
        include_bytes!("../../../assets/icons/ui_user.svg"),
    ),
];

/// Self-contained GPUI [`AssetSource`] serving only ClipboardX's curated local SVG set.
#[derive(Debug, Default, Clone, Copy)]
pub struct CbxAssetSource;

impl AssetSource for CbxAssetSource {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(APP_SVG_ASSETS
            .iter()
            .find(|(asset_path, _)| *asset_path == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = if path.is_empty() { "" } else { path };
        Ok(APP_SVG_ASSETS
            .iter()
            .filter(|(asset_path, _)| asset_path.starts_with(prefix))
            .map(|(asset_path, _)| SharedString::from(*asset_path))
            .collect())
    }
}

/// Renders an embedded vector icon at the specified scaled pixel size and tint color.
pub fn render_icon(icon: AppIcon, size: Pixels, color: Hsla) -> AnyElement {
    svg()
        .path(icon.asset_path())
        .size(size)
        .text_color(color)
        .flex_shrink_0()
        .into_any_element()
}

/// Renders the canonical FrostLight app icon PNG at `size` with optional corner radius.
pub fn render_brand_mark(size: Pixels, radius: Pixels) -> AnyElement {
    static BRAND_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    let image = BRAND_IMAGE.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_APP_ICON_PNG.to_vec(),
        ))
    });
    img(ImageSource::Image(Arc::clone(image)))
        .size(size)
        .rounded(radius)
        .object_fit(ObjectFit::Contain)
        .flex_shrink_0()
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_asset_source_resolves_every_embedded_svg() {
        let source = CbxAssetSource;
        for (path, _) in APP_SVG_ASSETS {
            let loaded = source.load(path).ok().flatten();
            assert!(loaded.is_some(), "missing embedded svg asset: {path}");
        }
        assert!(!BRAND_APP_ICON_PNG.is_empty());
        assert!(!BRAND_TRAY_ICON_PNG.is_empty());
    }
}
