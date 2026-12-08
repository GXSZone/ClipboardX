//! Domain contracts for offline word segmentation ("word explode"), native screen magnifier
//! pixel-grid color picking, multi-tag summaries, and two-stage pending-eviction retention buffers.

use serde::{Deserialize, Serialize};

/// Default pixel radius around the cursor for the screen color picker magnifier (`4` => `9x9` grid).
pub const DEFAULT_COLOR_PICKER_GRID_RADIUS: u32 = 4;

/// Maximum supported pixel radius for screen color picker sampling (`8` => `17x17` grid).
pub const MAX_COLOR_PICKER_GRID_RADIUS: u32 = 8;

/// 24-bit sRGB pixel color sampled from the desktop screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Formats the color as uppercase `#RRGGBB` suitable for direct history ingestion and WCAG cards.
    pub fn to_hex_uppercase(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Formats the color as CSS `rgb(r, g, b)`.
    pub fn to_rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    /// Fast integer luma (`0..=255`) for picking high-contrast reticle outlines.
    pub const fn luma_u8(self) -> u8 {
        ((299 * (self.r as u32) + 587 * (self.g as u32) + 114 * (self.b as u32)) / 1000) as u8
    }
}

/// Square `(2 * radius + 1) x (2 * radius + 1)` pixel grid sampled around `(center_x, center_y)`
/// in global physical virtual-desktop coordinates (preserving negative coordinates on secondary
/// monitors positioned left of or above the primary monitor).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenPixelGrid {
    pub center_x: i32,
    pub center_y: i32,
    pub radius: u32,
    pub side_len: u32,
    pub pixels: Vec<RgbColor>,
}

impl ScreenPixelGrid {
    /// Constructs a validated square pixel grid when `pixels.len() == (2 * radius + 1)^2`.
    pub fn new(center_x: i32, center_y: i32, radius: u32, pixels: Vec<RgbColor>) -> Option<Self> {
        if radius > MAX_COLOR_PICKER_GRID_RADIUS {
            return None;
        }
        let side_len = radius.checked_mul(2)?.checked_add(1)?;
        let expected_len = (side_len as usize).checked_mul(side_len as usize)?;
        if pixels.len() != expected_len {
            return None;
        }
        Some(Self {
            center_x,
            center_y,
            radius,
            side_len,
            pixels,
        })
    }

    /// Returns the sampled pixel at `(center_x + dx, center_y + dy)` for `dx, dy` in `-radius..=+radius`.
    pub fn pixel_at(&self, dx: i32, dy: i32) -> Option<RgbColor> {
        let r = self.radius as i32;
        if dx < -r || dx > r || dy < -r || dy > r {
            return None;
        }
        let col = (dx + r) as usize;
        let row = (dy + r) as usize;
        let idx = row.checked_mul(self.side_len as usize)?.checked_add(col)?;
        self.pixels.get(idx).copied()
    }

    /// Returns the exact pixel under the cursor (`dx = 0, dy = 0`).
    pub fn center_color(&self) -> Option<RgbColor> {
        self.pixel_at(0, 0)
    }
}

/// Segmentation granularity for the offline word-explode panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordExplodeMode {
    #[default]
    Standard,
    SplitIdentifiers,
}

impl WordExplodeMode {
    pub const ALL: &'static [Self] = &[Self::Standard, Self::SplitIdentifiers];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Standard => "word_explode.mode_standard",
            Self::SplitIdentifiers => "word_explode.mode_split_ident",
        }
    }
}

/// Concatenation rule when copying or pasting selected word-explode chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordExplodeJoinMode {
    #[default]
    Smart,
    Space,
    Newline,
}

impl WordExplodeJoinMode {
    pub const ALL: &'static [Self] = &[Self::Smart, Self::Space, Self::Newline];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Smart => "word_explode.join_smart",
            Self::Space => "word_explode.join_space",
            Self::Newline => "word_explode.join_newline",
        }
    }
}

/// Lexical category of an offline segmented word token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordTokenKind {
    CjkWord,
    AsciiWord,
    Number,
    Symbol,
}

/// Single selectable token chip produced by offline word segmentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplodedWordToken {
    pub index: usize,
    pub text: String,
    pub kind: WordTokenKind,
    pub byte_start: usize,
    pub byte_end: usize,
}

/// Bounded offline word-segmentation result preventing UI stalls on multi-megabyte clips.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplodedWordResult {
    pub tokens: Vec<ExplodedWordToken>,
    pub truncated: bool,
}

/// Global tag name paired with its active clip item count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagSummary {
    pub name: String,
    pub item_count: u64,
}

/// Live metrics for the two-stage pending-eviction retention buffer (`lifecycle_state = 'pending_eviction'`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEvictionStats {
    pub item_count: u64,
    pub total_bytes: u64,
    pub oldest_evicted_at_ms: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_pixel_grid_preserves_negative_coords_and_indexes_center_accurately() {
        let mut pixels = Vec::with_capacity(9);
        for i in 0..9u8 {
            pixels.push(RgbColor::new(i * 10, i * 20, i * 30));
        }
        let Some(grid) = ScreenPixelGrid::new(-1280, -360, 1, pixels) else {
            unreachable!("3x3 grid must validate");
        };
        assert_eq!(grid.center_x, -1280);
        assert_eq!(grid.center_y, -360);
        assert_eq!(grid.side_len, 3);
        assert_eq!(grid.center_color(), Some(RgbColor::new(40, 80, 120)));
        assert_eq!(grid.pixel_at(-1, -1), Some(RgbColor::new(0, 0, 0)));
        assert_eq!(grid.pixel_at(1, 1), Some(RgbColor::new(80, 160, 240)));
        assert_eq!(grid.pixel_at(2, 0), None);
        assert_eq!(
            RgbColor::new(0x3B, 0x82, 0xF6).to_hex_uppercase(),
            "#3B82F6"
        );
    }
}
