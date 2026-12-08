//! Local static SVG icon catalog and brand raster asset registry.
//!
//! Serves both custom ClipboardX application icons and the curated subset of Lucide icons
//! consumed by `cbx-app` and `gpui-component` controls directly from compile-time `include_bytes!`
//! slices, eliminating the full 1,500-icon `gpui-kit-assets` bundle.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use gpui_kit::component::{Icon, IconNamed, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AssetSource, Hsla, Image, ImageFormat, ImageSource, IntoElement, ObjectFit, Result,
    SharedString, Styled, img, px, svg,
};

/// Built-in custom vector icons embedded directly from `assets/icons/*.svg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppIcon {
    Search,
    CollapseSidebar,
    ExpandSidebar,
    Pause,
    Settings,
    Close,
    ArrowLeft,
    Shield,
    Priv,
    Plus,
    Key,
    Bolt,
    Eye,
    Download,
    Upload,
    CheckUpdate,
    NewVer,
    External,
    Code,
    Link,
    Text,
    File,
    Copy,
    Clipboard,
    Database,
    Edit,
    Lock,
    Palette,
    Paste,
    PinScreen,
    Sliders,
    Sparkles,
    Clock,
}

impl AppIcon {
    pub const ALL: &'static [Self] = &[
        Self::Search,
        Self::CollapseSidebar,
        Self::ExpandSidebar,
        Self::Pause,
        Self::Settings,
        Self::Close,
        Self::ArrowLeft,
        Self::Shield,
        Self::Priv,
        Self::Plus,
        Self::Key,
        Self::Bolt,
        Self::Eye,
        Self::Download,
        Self::Upload,
        Self::CheckUpdate,
        Self::NewVer,
        Self::External,
        Self::Code,
        Self::Link,
        Self::Text,
        Self::File,
        Self::Copy,
        Self::Clipboard,
        Self::Database,
        Self::Edit,
        Self::Lock,
        Self::Palette,
        Self::Paste,
        Self::PinScreen,
        Self::Sliders,
        Self::Sparkles,
        Self::Clock,
    ];

    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::Search => "icons/search.svg",
            Self::CollapseSidebar => "icons/collapse_sidebar.svg",
            Self::ExpandSidebar => "icons/expand_sidebar.svg",
            Self::Pause => "icons/pause.svg",
            Self::Settings => "icons/settings.svg",
            Self::Close => "icons/close.svg",
            Self::ArrowLeft => "icons/arrow_left.svg",
            Self::Shield => "icons/shield.svg",
            Self::Priv => "icons/priv.svg",
            Self::Plus => "icons/plus.svg",
            Self::Key => "icons/key.svg",
            Self::Bolt => "icons/bolt.svg",
            Self::Eye => "icons/eye.svg",
            Self::Download => "icons/download.svg",
            Self::Upload => "icons/upload.svg",
            Self::CheckUpdate => "icons/check_update.svg",
            Self::NewVer => "icons/new_ver.svg",
            Self::External => "icons/external.svg",
            Self::Code => "icons/code.svg",
            Self::Link => "icons/link.svg",
            Self::Text => "icons/text.svg",
            Self::File => "icons/file.svg",
            Self::Copy => "icons/copy.svg",
            Self::Clipboard => "icons/clipboard.svg",
            Self::Database => "icons/database.svg",
            Self::Edit => "icons/edit.svg",
            Self::Lock => "icons/lock.svg",
            Self::Palette => "icons/palette.svg",
            Self::Paste => "icons/paste.svg",
            Self::PinScreen => "icons/pin_screen.svg",
            Self::Sliders => "icons/sliders.svg",
            Self::Sparkles => "icons/sparkles.svg",
            Self::Clock => "icons/clock.svg",
        }
    }
}

impl IconNamed for AppIcon {
    fn path(self) -> SharedString {
        self.asset_path().into()
    }
}

/// Curated supplementary icons embedded from `assets/icons/kit/*.svg` (plus shared paths)
/// for row action buttons, context menus, smart cards, and `gpui-component` controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KitIcon {
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    Ban,
    Check,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronsUp,
    ChevronsUpDown,
    CircleAlert,
    CircleCheck,
    CircleX,
    Close,
    Copy,
    CornerDownLeft,
    Delete,
    Ellipsis,
    EllipsisVertical,
    ExternalLink,
    Eye,
    EyeOff,
    File,
    FileCode,
    FileText,
    Folder,
    FolderOpen,
    Image,
    Inbox,
    Info,
    Inspector,
    KeyRound,
    Loader,
    LoaderCircle,
    Minus,
    Pause,
    Pencil,
    Pin,
    Plus,
    RefreshCw,
    ScanText,
    Search,
    Settings,
    Star,
    StarFill,
    StarOff,
    Trash,
    TriangleAlert,
    User,
    WindowClose,
    WindowMaximize,
    WindowMinimize,
    WindowRestore,
    Zap,
}

impl KitIcon {
    pub const ALL: &'static [Self] = &[
        Self::ArrowDown,
        Self::ArrowLeft,
        Self::ArrowRight,
        Self::ArrowUp,
        Self::Ban,
        Self::Check,
        Self::ChevronDown,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::ChevronUp,
        Self::ChevronsUp,
        Self::ChevronsUpDown,
        Self::CircleAlert,
        Self::CircleCheck,
        Self::CircleX,
        Self::Close,
        Self::Copy,
        Self::CornerDownLeft,
        Self::Delete,
        Self::Ellipsis,
        Self::EllipsisVertical,
        Self::ExternalLink,
        Self::Eye,
        Self::EyeOff,
        Self::File,
        Self::FileCode,
        Self::FileText,
        Self::Folder,
        Self::FolderOpen,
        Self::Image,
        Self::Inbox,
        Self::Info,
        Self::Inspector,
        Self::KeyRound,
        Self::Loader,
        Self::LoaderCircle,
        Self::Minus,
        Self::Pause,
        Self::Pencil,
        Self::Pin,
        Self::Plus,
        Self::RefreshCw,
        Self::ScanText,
        Self::Search,
        Self::Settings,
        Self::Star,
        Self::StarFill,
        Self::StarOff,
        Self::Trash,
        Self::TriangleAlert,
        Self::User,
        Self::WindowClose,
        Self::WindowMaximize,
        Self::WindowMinimize,
        Self::WindowRestore,
        Self::Zap,
    ];

    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::ArrowDown => "icons/arrow-down.svg",
            Self::ArrowLeft => "icons/arrow-left.svg",
            Self::ArrowRight => "icons/arrow-right.svg",
            Self::ArrowUp => "icons/arrow-up.svg",
            Self::Ban => "icons/ban.svg",
            Self::Check => "icons/check.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::ChevronUp => "icons/chevron-up.svg",
            Self::ChevronsUp => "icons/chevrons-up.svg",
            Self::ChevronsUpDown => "icons/chevrons-up-down.svg",
            Self::CircleAlert => "icons/circle-alert.svg",
            Self::CircleCheck => "icons/circle-check.svg",
            Self::CircleX => "icons/circle-x.svg",
            Self::Close => "icons/close.svg",
            Self::Copy => "icons/copy.svg",
            Self::CornerDownLeft => "icons/corner-down-left.svg",
            Self::Delete => "icons/delete.svg",
            Self::Ellipsis => "icons/ellipsis.svg",
            Self::EllipsisVertical => "icons/ellipsis-vertical.svg",
            Self::ExternalLink => "icons/external-link.svg",
            Self::Eye => "icons/eye.svg",
            Self::EyeOff => "icons/eye-off.svg",
            Self::File => "icons/file.svg",
            Self::FileCode => "icons/file-code.svg",
            Self::FileText => "icons/file-text.svg",
            Self::Folder => "icons/folder.svg",
            Self::FolderOpen => "icons/folder-open.svg",
            Self::Image => "icons/image.svg",
            Self::Inbox => "icons/inbox.svg",
            Self::Info => "icons/info.svg",
            Self::Inspector => "icons/inspector.svg",
            Self::KeyRound => "icons/key-round.svg",
            Self::Loader => "icons/loader.svg",
            Self::LoaderCircle => "icons/loader-circle.svg",
            Self::Minus => "icons/minus.svg",
            Self::Pause => "icons/pause.svg",
            Self::Pencil => "icons/pencil.svg",
            Self::Pin => "icons/pin.svg",
            Self::Plus => "icons/plus.svg",
            Self::RefreshCw => "icons/refresh-cw.svg",
            Self::ScanText => "icons/scan-text.svg",
            Self::Search => "icons/search.svg",
            Self::Settings => "icons/settings.svg",
            Self::Star => "icons/star.svg",
            Self::StarFill => "icons/star-fill.svg",
            Self::StarOff => "icons/star-off.svg",
            Self::Trash => "icons/trash.svg",
            Self::TriangleAlert => "icons/triangle-alert.svg",
            Self::User => "icons/user.svg",
            Self::WindowClose => "icons/window-close.svg",
            Self::WindowMaximize => "icons/window-maximize.svg",
            Self::WindowMinimize => "icons/window-minimize.svg",
            Self::WindowRestore => "icons/window-restore.svg",
            Self::Zap => "icons/zap.svg",
        }
    }
}

impl IconNamed for KitIcon {
    fn path(self) -> SharedString {
        self.asset_path().into()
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
        AppIcon::Shield.asset_path(),
        include_bytes!("../../../assets/icons/shield.svg"),
    ),
    (
        AppIcon::Priv.asset_path(),
        include_bytes!("../../../assets/icons/priv.svg"),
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
        AppIcon::Bolt.asset_path(),
        include_bytes!("../../../assets/icons/bolt.svg"),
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
        AppIcon::Copy.asset_path(),
        include_bytes!("../../../assets/icons/copy.svg"),
    ),
    (
        AppIcon::Clipboard.asset_path(),
        include_bytes!("../../../assets/icons/clipboard.svg"),
    ),
    (
        AppIcon::Database.asset_path(),
        include_bytes!("../../../assets/icons/database.svg"),
    ),
    (
        AppIcon::Edit.asset_path(),
        include_bytes!("../../../assets/icons/edit.svg"),
    ),
    (
        AppIcon::Lock.asset_path(),
        include_bytes!("../../../assets/icons/lock.svg"),
    ),
    (
        AppIcon::Palette.asset_path(),
        include_bytes!("../../../assets/icons/palette.svg"),
    ),
    (
        AppIcon::Paste.asset_path(),
        include_bytes!("../../../assets/icons/paste.svg"),
    ),
    (
        AppIcon::PinScreen.asset_path(),
        include_bytes!("../../../assets/icons/pin_screen.svg"),
    ),
    (
        AppIcon::Sliders.asset_path(),
        include_bytes!("../../../assets/icons/sliders.svg"),
    ),
    (
        AppIcon::Sparkles.asset_path(),
        include_bytes!("../../../assets/icons/sparkles.svg"),
    ),
    (
        AppIcon::Clock.asset_path(),
        include_bytes!("../../../assets/icons/clock.svg"),
    ),
];

const KIT_SVG_ASSETS: &[(&str, &[u8])] = &[
    (
        "icons/arrow-down.svg",
        include_bytes!("../../../assets/icons/kit/arrow-down.svg"),
    ),
    (
        "icons/arrow-left.svg",
        include_bytes!("../../../assets/icons/kit/arrow-left.svg"),
    ),
    (
        "icons/arrow-right.svg",
        include_bytes!("../../../assets/icons/kit/arrow-right.svg"),
    ),
    (
        "icons/arrow-up.svg",
        include_bytes!("../../../assets/icons/kit/arrow-up.svg"),
    ),
    (
        "icons/ban.svg",
        include_bytes!("../../../assets/icons/kit/ban.svg"),
    ),
    (
        "icons/check.svg",
        include_bytes!("../../../assets/icons/kit/check.svg"),
    ),
    (
        "icons/chevron-down.svg",
        include_bytes!("../../../assets/icons/kit/chevron-down.svg"),
    ),
    (
        "icons/chevron-left.svg",
        include_bytes!("../../../assets/icons/kit/chevron-left.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../../../assets/icons/kit/chevron-right.svg"),
    ),
    (
        "icons/chevron-up.svg",
        include_bytes!("../../../assets/icons/kit/chevron-up.svg"),
    ),
    (
        "icons/chevrons-up.svg",
        include_bytes!("../../../assets/icons/kit/chevrons-up.svg"),
    ),
    (
        "icons/chevrons-up-down.svg",
        include_bytes!("../../../assets/icons/kit/chevrons-up-down.svg"),
    ),
    (
        "icons/circle-alert.svg",
        include_bytes!("../../../assets/icons/kit/circle-alert.svg"),
    ),
    (
        "icons/circle-check.svg",
        include_bytes!("../../../assets/icons/kit/circle-check.svg"),
    ),
    (
        "icons/circle-x.svg",
        include_bytes!("../../../assets/icons/kit/circle-x.svg"),
    ),
    (
        "icons/corner-down-left.svg",
        include_bytes!("../../../assets/icons/kit/corner-down-left.svg"),
    ),
    (
        "icons/delete.svg",
        include_bytes!("../../../assets/icons/kit/delete.svg"),
    ),
    (
        "icons/ellipsis.svg",
        include_bytes!("../../../assets/icons/kit/ellipsis.svg"),
    ),
    (
        "icons/ellipsis-vertical.svg",
        include_bytes!("../../../assets/icons/kit/ellipsis-vertical.svg"),
    ),
    (
        "icons/external-link.svg",
        include_bytes!("../../../assets/icons/kit/external-link.svg"),
    ),
    (
        "icons/eye-off.svg",
        include_bytes!("../../../assets/icons/kit/eye-off.svg"),
    ),
    (
        "icons/file-code.svg",
        include_bytes!("../../../assets/icons/kit/file-code.svg"),
    ),
    (
        "icons/file-text.svg",
        include_bytes!("../../../assets/icons/kit/file-text.svg"),
    ),
    (
        "icons/folder.svg",
        include_bytes!("../../../assets/icons/kit/folder.svg"),
    ),
    (
        "icons/folder-open.svg",
        include_bytes!("../../../assets/icons/kit/folder-open.svg"),
    ),
    (
        "icons/image.svg",
        include_bytes!("../../../assets/icons/kit/image.svg"),
    ),
    (
        "icons/inbox.svg",
        include_bytes!("../../../assets/icons/kit/inbox.svg"),
    ),
    (
        "icons/info.svg",
        include_bytes!("../../../assets/icons/kit/info.svg"),
    ),
    (
        "icons/inspector.svg",
        include_bytes!("../../../assets/icons/kit/inspector.svg"),
    ),
    (
        "icons/key-round.svg",
        include_bytes!("../../../assets/icons/kit/key-round.svg"),
    ),
    (
        "icons/loader.svg",
        include_bytes!("../../../assets/icons/kit/loader.svg"),
    ),
    (
        "icons/loader-circle.svg",
        include_bytes!("../../../assets/icons/kit/loader-circle.svg"),
    ),
    (
        "icons/minus.svg",
        include_bytes!("../../../assets/icons/kit/minus.svg"),
    ),
    (
        "icons/pencil.svg",
        include_bytes!("../../../assets/icons/kit/pencil.svg"),
    ),
    (
        "icons/pin.svg",
        include_bytes!("../../../assets/icons/kit/pin.svg"),
    ),
    (
        "icons/refresh-cw.svg",
        include_bytes!("../../../assets/icons/kit/refresh-cw.svg"),
    ),
    (
        "icons/scan-text.svg",
        include_bytes!("../../../assets/icons/kit/scan-text.svg"),
    ),
    (
        "icons/star.svg",
        include_bytes!("../../../assets/icons/kit/star.svg"),
    ),
    (
        "icons/star-fill.svg",
        include_bytes!("../../../assets/icons/kit/star-fill.svg"),
    ),
    (
        "icons/star-off.svg",
        include_bytes!("../../../assets/icons/kit/star-off.svg"),
    ),
    (
        "icons/trash.svg",
        include_bytes!("../../../assets/icons/kit/trash.svg"),
    ),
    (
        "icons/triangle-alert.svg",
        include_bytes!("../../../assets/icons/kit/triangle-alert.svg"),
    ),
    (
        "icons/user.svg",
        include_bytes!("../../../assets/icons/kit/user.svg"),
    ),
    (
        "icons/window-close.svg",
        include_bytes!("../../../assets/icons/kit/window-close.svg"),
    ),
    (
        "icons/window-maximize.svg",
        include_bytes!("../../../assets/icons/kit/window-maximize.svg"),
    ),
    (
        "icons/window-minimize.svg",
        include_bytes!("../../../assets/icons/kit/window-minimize.svg"),
    ),
    (
        "icons/window-restore.svg",
        include_bytes!("../../../assets/icons/kit/window-restore.svg"),
    ),
    (
        "icons/zap.svg",
        include_bytes!("../../../assets/icons/kit/zap.svg"),
    ),
];

const BRAND_APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/app_icon_256.png");
const BRAND_CAPSULE_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/capsule_mark_light_128.png");
const BRAND_CAPSULE_NIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/capsule_mark_night_128.png");

fn brand_app_icon_image() -> Arc<Image> {
    static ICON: OnceLock<Arc<Image>> = OnceLock::new();
    Arc::clone(ICON.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_APP_ICON_PNG.to_vec(),
        ))
    }))
}

fn brand_capsule_mark_image(is_dark: bool) -> Arc<Image> {
    static LIGHT_ICON: OnceLock<Arc<Image>> = OnceLock::new();
    static NIGHT_ICON: OnceLock<Arc<Image>> = OnceLock::new();
    if is_dark {
        Arc::clone(NIGHT_ICON.get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                BRAND_CAPSULE_NIGHT_PNG.to_vec(),
            ))
        }))
    } else {
        Arc::clone(LIGHT_ICON.get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                BRAND_CAPSULE_LIGHT_PNG.to_vec(),
            ))
        }))
    }
}

/// Lean static asset source serving bundled ClipboardX and curated component SVGs without
/// pulling in external embedded icon catalogs.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = APP_SVG_ASSETS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some((_, bytes)) = KIT_SVG_ASSETS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        Ok(None)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = Vec::new();
        for (p, _) in APP_SVG_ASSETS.iter().chain(KIT_SVG_ASSETS.iter()) {
            if p.starts_with(path) && !items.iter().any(|existing| existing == p) {
                items.push((*p).into());
            }
        }
        Ok(items)
    }
}

/// Renders a bundled custom application SVG icon tinted with `color`.
pub fn app_icon(icon: AppIcon, size_px: f32, color: Hsla) -> AnyElement {
    svg()
        .path(icon.asset_path())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
        .into_any_element()
}

/// Renders a curated supplementary vector icon tinted with `color`.
pub fn kit_icon(icon: KitIcon, size_px: f32, color: Hsla) -> AnyElement {
    Icon::new(icon)
        .with_size(px(size_px))
        .text_color(color)
        .into_any_element()
}

/// Renders the frameless glass-embedded ClipboardX sapphire-X mark inside the floating capsule.
pub fn brand_capsule_mark(size_px: f32, is_dark: bool) -> AnyElement {
    img(ImageSource::Image(brand_capsule_mark_image(is_dark)))
        .size(px(size_px))
        .object_fit(ObjectFit::Contain)
        .flex_shrink_0()
        .into_any_element()
}

/// Renders the full-color ClipboardX squircle application icon derived from `assets/brand/app_icon.svg`.
pub fn brand_app_icon(size_px: f32) -> AnyElement {
    img(ImageSource::Image(brand_app_icon_image()))
        .size(px(size_px))
        .object_fit(ObjectFit::Contain)
        .flex_shrink_0()
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_and_kit_icon_loads_valid_svg_from_app_assets() {
        let assets = AppAssets;
        for &icon in AppIcon::ALL {
            let loaded = assets.load(icon.asset_path()).ok().flatten();
            assert!(
                loaded
                    .as_deref()
                    .is_some_and(|b| !b.is_empty() && b.windows(4).any(|w| w == b"<svg")),
                "missing or malformed SVG for AppIcon::{icon:?} ({})",
                icon.asset_path()
            );
        }
        for &icon in KitIcon::ALL {
            let loaded = assets.load(icon.asset_path()).ok().flatten();
            assert!(
                loaded
                    .as_deref()
                    .is_some_and(|b| !b.is_empty() && b.windows(4).any(|w| w == b"<svg")),
                "missing or malformed SVG for KitIcon::{icon:?} ({})",
                icon.asset_path()
            );
        }
        assert!(
            assets
                .load("icons/nonexistent.svg")
                .ok()
                .flatten()
                .is_none()
        );
        let listed = assets.list("icons/").unwrap_or_default();
        assert!(listed.len() >= AppIcon::ALL.len());
    }
}
