//! Bilingual (Simplified Chinese & English) UI copy table.

use cbx_model::{FilterTab, Locale, SettingsTab, ThemeMode};

/// Lightweight bilingual helper returning static localized strings for the active [`Locale`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyBook(pub Locale);

impl CopyBook {
    #[inline]
    pub const fn is_zh(self) -> bool {
        matches!(self.0, Locale::ZhCn)
    }

    #[inline]
    pub const fn pick(self, zh: &'static str, en: &'static str) -> &'static str {
        if self.is_zh() { zh } else { en }
    }

    pub const fn search_placeholder(self) -> &'static str {
        self.pick(
            "搜索剪贴板历史、颜色、链接或 OCR 文本…",
            "Search history, colors, URLs, or OCR text…",
        )
    }

    pub const fn filter_tab(self, tab: FilterTab) -> &'static str {
        match tab {
            FilterTab::All => self.pick("全部", "All"),
            FilterTab::Favorites => self.pick("收藏", "Favorites"),
            FilterTab::Accounts => self.pick("账号", "Accounts"),
            FilterTab::Text => self.pick("文本", "Text"),
            FilterTab::Image => self.pick("图片", "Images"),
            FilterTab::Code => self.pick("代码", "Code"),
            FilterTab::Color => self.pick("颜色", "Colors"),
            FilterTab::Files => self.pick("文件", "Files"),
        }
    }

    pub const fn settings_tab(self, tab: SettingsTab) -> &'static str {
        match tab {
            SettingsTab::General => self.pick("常规与快捷键", "General & Hotkeys"),
            SettingsTab::Appearance => self.pick("外观与双主题", "Appearance & Themes"),
            SettingsTab::VaultPrivacy => self.pick("账号保险箱与隐私", "Vault & Privacy"),
            SettingsTab::StorageBackup => self.pick("存储与备份", "Storage & Backup"),
            SettingsTab::OcrPlugins => self.pick("OCR 与插件", "OCR & Plugins"),
            SettingsTab::AboutUpdates => self.pick("关于与更新", "About & Updates"),
        }
    }

    pub const fn theme_mode(self, mode: ThemeMode) -> &'static str {
        match mode {
            ThemeMode::System => self.pick("自动跟随系统", "Follow System"),
            ThemeMode::AlwaysDark => self.pick("始终深色", "Always Dark"),
            ThemeMode::AlwaysLight => self.pick("始终浅色", "Always Light"),
        }
    }

    pub const fn clear_history_action(self) -> &'static str {
        self.pick(
            "一键清除历史（保留收藏与账号）",
            "Clear History (Keep Favorites & Accounts)",
        )
    }

    pub const fn clear_history_title(self) -> &'static str {
        self.pick(
            "确认清除普通剪贴板历史？",
            "Clear Unpinned Clipboard History?",
        )
    }

    pub const fn clear_history_desc(self) -> &'static str {
        self.pick(
            "将永久清空所有未收藏的普通剪贴板历史记录；所有已收藏条目、历史中的敏感凭据/账号记录以及独立加密的账号保险箱将完整保留。",
            "Permanently deletes all unpinned clipboard history. Pinned favorites, credential/account history items, and every encrypted Account Vault entry are strictly preserved.",
        )
    }

    pub const fn confirm_clear(self) -> &'static str {
        self.pick("确认清除", "Clear Now")
    }

    pub const fn cancel(self) -> &'static str {
        self.pick("取消", "Cancel")
    }

    pub const fn paste_now(self) -> &'static str {
        self.pick("直接粘贴", "Paste")
    }

    pub const fn copy_plain(self) -> &'static str {
        self.pick("纯文本复制", "Copy Plain")
    }

    pub const fn pin_favorite(self) -> &'static str {
        self.pick("收藏", "Favorite")
    }

    pub const fn unpin_favorite(self) -> &'static str {
        self.pick("取消收藏", "Unfavorite")
    }

    pub const fn delete(self) -> &'static str {
        self.pick("删除", "Delete")
    }

    pub const fn run_ocr(self) -> &'static str {
        self.pick("识别文字 (OCR)", "Extract Text (OCR)")
    }
}
