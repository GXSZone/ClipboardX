//! Pure-Rust offline ISO/IEC 18004 QR Code encoder (Byte Mode, Version `1..=10`,
//! Error Correction Levels `M` and `L`) with zero third-party QR crate dependencies.
//!
//! Implements `GF(256)` (`0x11D`) Reed-Solomon generator polynomials, multi-block codewords
//! interleaving (ISO/IEC 18004 Table 9 & Table 13), Finder/Separator/Timing/Alignment/Dark
//! function patterns, zigzag two-column placement, BCH `(15, 5)` Format Information (`0x5412`),
//! BCH `(18, 6)` Version Information (`V >= 7`), full 8-mask penalty evaluation, and crisp
//! quiet-zone RGBA PNG rasterization via `image`.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

use crate::error::SyncError;

/// Standard 4-module white border quiet zone mandated by ISO/IEC 18004.
pub const DEFAULT_QR_QUIET_ZONE: usize = 4;

/// Supported ISO/IEC 18004 QR Error Correction levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum QrEcLevel {
    /// ~7% codeword recovery capacity (up to 271 bytes at Version 10).
    L,
    /// ~15% codeword recovery capacity (default; up to 213 bytes at Version 10).
    #[default]
    M,
}

impl QrEcLevel {
    const fn format_bits(self) -> u16 {
        match self {
            Self::L => 0b01,
            Self::M => 0b00,
        }
    }
}

/// Encoded square QR Code symbol matrix (`size = 17 + 4 * version`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub version: u8,
    pub size: usize,
    pub quiet_zone: usize,
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Returns `true` when module `(x, y)` inside `0..size` is dark (black).
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }

    /// Total module width/height including both quiet-zone margins (`size + 2 * quiet_zone`).
    pub const fn total_side_modules(&self) -> usize {
        self.size + 2 * self.quiet_zone
    }

    /// Rasterizes the QR matrix with its white quiet zone into crisp black-and-white RGBA PNG
    /// bytes where each module occupies `module_px x module_px` pixels.
    pub fn to_rgba_png_bytes(&self, module_px: u32) -> Result<Vec<u8>, SyncError> {
        if module_px == 0 || module_px > 64 {
            return Err(SyncError::QrEncode(format!(
                "QR module_px must be within 1..=64, got {module_px}"
            )));
        }
        let total_modules = self.total_side_modules() as u32;
        let img_side = total_modules
            .checked_mul(module_px)
            .ok_or_else(|| SyncError::QrEncode("QR image dimension overflow".to_owned()))?;

        let mut img = RgbaImage::from_pixel(img_side, img_side, Rgba([255, 255, 255, 255]));
        let black = Rgba([0, 0, 0, 255]);
        let qz = self.quiet_zone as u32;

        for y in 0..self.size {
            for x in 0..self.size {
                if self.is_dark(x, y) {
                    let px_x0 = (qz + x as u32) * module_px;
                    let px_y0 = (qz + y as u32) * module_px;
                    for dy in 0..module_px {
                        for dx in 0..module_px {
                            img.put_pixel(px_x0 + dx, px_y0 + dy, black);
                        }
                    }
                }
            }
        }

        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut out, ImageFormat::Png)
            .map_err(|err| SyncError::QrEncode(format!("encode QR PNG failed: {err}")))?;
        Ok(out.into_inner())
    }
}

/// ISO/IEC 18004 Table 9 Error Correction block specification for a `(version, level)` pair.
#[derive(Debug, Clone, Copy)]
struct VersionSpec {
    version: u8,
    total_data_cw: usize,
    ec_cw_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
}

impl VersionSpec {
    const fn char_count_bits(self) -> usize {
        if self.version <= 9 { 8 } else { 16 }
    }

    const fn byte_mode_capacity(self) -> usize {
        // 4-bit Mode Indicator + (8 or 16)-bit Character Count Indicator
        let header_bits = 4 + self.char_count_bits();
        (self.total_data_cw * 8 - header_bits) / 8
    }
}

// ISO/IEC 18004 Table 9 parameters for Version 1..=10 at Error Correction Level M.
const SPECS_LEVEL_M: [VersionSpec; 10] = [
    VersionSpec {
        version: 1,
        total_data_cw: 16,
        ec_cw_per_block: 10,
        g1_blocks: 1,
        g1_data_cw: 16,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 2,
        total_data_cw: 28,
        ec_cw_per_block: 16,
        g1_blocks: 1,
        g1_data_cw: 28,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 3,
        total_data_cw: 44,
        ec_cw_per_block: 26,
        g1_blocks: 1,
        g1_data_cw: 44,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 4,
        total_data_cw: 64,
        ec_cw_per_block: 18,
        g1_blocks: 2,
        g1_data_cw: 32,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 5,
        total_data_cw: 86,
        ec_cw_per_block: 24,
        g1_blocks: 2,
        g1_data_cw: 43,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 6,
        total_data_cw: 108,
        ec_cw_per_block: 16,
        g1_blocks: 4,
        g1_data_cw: 27,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 7,
        total_data_cw: 124,
        ec_cw_per_block: 18,
        g1_blocks: 4,
        g1_data_cw: 31,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 8,
        total_data_cw: 154,
        ec_cw_per_block: 22,
        g1_blocks: 2,
        g1_data_cw: 38,
        g2_blocks: 2,
        g2_data_cw: 39,
    },
    VersionSpec {
        version: 9,
        total_data_cw: 182,
        ec_cw_per_block: 22,
        g1_blocks: 3,
        g1_data_cw: 36,
        g2_blocks: 2,
        g2_data_cw: 37,
    },
    VersionSpec {
        version: 10,
        total_data_cw: 216,
        ec_cw_per_block: 26,
        g1_blocks: 4,
        g1_data_cw: 43,
        g2_blocks: 1,
        g2_data_cw: 44,
    },
];

// ISO/IEC 18004 Table 9 parameters for Version 1..=10 at Error Correction Level L.
const SPECS_LEVEL_L: [VersionSpec; 10] = [
    VersionSpec {
        version: 1,
        total_data_cw: 19,
        ec_cw_per_block: 7,
        g1_blocks: 1,
        g1_data_cw: 19,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 2,
        total_data_cw: 34,
        ec_cw_per_block: 10,
        g1_blocks: 1,
        g1_data_cw: 34,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 3,
        total_data_cw: 55,
        ec_cw_per_block: 15,
        g1_blocks: 1,
        g1_data_cw: 55,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 4,
        total_data_cw: 80,
        ec_cw_per_block: 20,
        g1_blocks: 1,
        g1_data_cw: 80,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 5,
        total_data_cw: 108,
        ec_cw_per_block: 26,
        g1_blocks: 1,
        g1_data_cw: 108,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 6,
        total_data_cw: 136,
        ec_cw_per_block: 18,
        g1_blocks: 2,
        g1_data_cw: 68,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 7,
        total_data_cw: 156,
        ec_cw_per_block: 20,
        g1_blocks: 2,
        g1_data_cw: 78,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 8,
        total_data_cw: 194,
        ec_cw_per_block: 24,
        g1_blocks: 2,
        g1_data_cw: 97,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 9,
        total_data_cw: 232,
        ec_cw_per_block: 30,
        g1_blocks: 2,
        g1_data_cw: 116,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpec {
        version: 10,
        total_data_cw: 274,
        ec_cw_per_block: 18,
        g1_blocks: 2,
        g1_data_cw: 68,
        g2_blocks: 2,
        g2_data_cw: 69,
    },
];

/// Encodes arbitrary bytes in QR Byte Mode (`Version 1..=10`), preferring [`QrEcLevel::M`] and
/// automatically falling back to [`QrEcLevel::L`] for larger payloads (`214..=271` bytes).
pub fn encode_qr_code(data: &[u8]) -> Result<QrMatrix, SyncError> {
    if data.len() <= SPECS_LEVEL_M[9].byte_mode_capacity() {
        encode_qr_code_with_level(data, QrEcLevel::M)
    } else {
        encode_qr_code_with_level(data, QrEcLevel::L)
    }
}

/// Encodes arbitrary bytes in QR Byte Mode (`Version 1..=10`) at an explicit [`QrEcLevel`].
pub fn encode_qr_code_with_level(data: &[u8], level: QrEcLevel) -> Result<QrMatrix, SyncError> {
    if data.is_empty() {
        return Err(SyncError::QrEncode("QR payload cannot be empty".to_owned()));
    }

    let table = match level {
        QrEcLevel::L => &SPECS_LEVEL_L,
        QrEcLevel::M => &SPECS_LEVEL_M,
    };
    let spec = table
        .iter()
        .copied()
        .find(|s| data.len() <= s.byte_mode_capacity())
        .ok_or_else(|| {
            SyncError::QrEncode(format!(
                "payload length {} exceeds QR Version 10 {:?} capacity ({} bytes)",
                data.len(),
                level,
                table[9].byte_mode_capacity()
            ))
        })?;

    let data_codewords = encode_byte_mode_data_codewords(data, spec);
    let interleaved = compute_and_interleave_codewords(&data_codewords, spec);

    let size = 17 + 4 * usize::from(spec.version);
    let mut base_modules = vec![false; size * size];
    let mut is_function = vec![false; size * size];

    draw_function_patterns(spec.version, size, &mut base_modules, &mut is_function);
    place_data_bits(&interleaved, size, &mut base_modules, &is_function);

    let mut best_mask = 0u8;
    let mut best_penalty = u32::MAX;
    let mut best_modules = base_modules.clone();

    for mask_id in 0..8u8 {
        let mut candidate = base_modules.clone();
        apply_data_mask(mask_id, size, &mut candidate, &is_function);
        draw_format_bits(level, mask_id, size, &mut candidate);
        let penalty = evaluate_mask_penalty(size, &candidate);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_mask = mask_id;
            best_modules = candidate;
        }
    }
    let _ = best_mask;

    Ok(QrMatrix {
        version: spec.version,
        size,
        quiet_zone: DEFAULT_QR_QUIET_ZONE,
        modules: best_modules,
    })
}

struct BitBuffer {
    bits: Vec<bool>,
}

impl BitBuffer {
    fn with_capacity(cap_bits: usize) -> Self {
        Self {
            bits: Vec::with_capacity(cap_bits),
        }
    }

    fn append_bits(&mut self, val: u32, num_bits: usize) {
        for shift in (0..num_bits).rev() {
            self.bits.push(((val >> shift) & 1) != 0);
        }
    }
}

fn encode_byte_mode_data_codewords(data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let capacity_bits = spec.total_data_cw * 8;
    let mut bb = BitBuffer::with_capacity(capacity_bits);

    // Byte Mode indicator = 0100.
    bb.append_bits(0b0100, 4);
    bb.append_bits(data.len() as u32, spec.char_count_bits());
    for &byte in data {
        bb.append_bits(u32::from(byte), 8);
    }

    // Terminator: up to 4 zero bits.
    let terminator_len = (capacity_bits - bb.bits.len()).min(4);
    bb.append_bits(0, terminator_len);

    // Pad to 8-bit codeword boundary with zero bits.
    let rem = bb.bits.len() % 8;
    if rem != 0 {
        bb.append_bits(0, 8 - rem);
    }

    let mut codewords = Vec::with_capacity(spec.total_data_cw);
    let (byte_chunks, _) = bb.bits.as_chunks::<8>();
    for chunk in byte_chunks {
        let mut b = 0u8;
        for &bit in chunk {
            b = (b << 1) | u8::from(bit);
        }
        codewords.push(b);
    }

    const PAD_BYTES: [u8; 2] = [0xEC, 0x11];
    let mut pad_idx = 0usize;
    while codewords.len() < spec.total_data_cw {
        codewords.push(PAD_BYTES[pad_idx & 1]);
        pad_idx += 1;
    }

    codewords
}

/// Multiplies two elements in `GF(256)` modulo primitive polynomial `0x11D` (`x^8 + x^4 + x^3 + x^2 + 1`).
pub(crate) const fn gf256_mul(mut a: u8, mut b: u8) -> u8 {
    let mut prod = 0u8;
    let mut i = 0;
    while i < 8 {
        if (b & 1) != 0 {
            prod ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1D;
        }
        b >>= 1;
        i += 1;
    }
    prod
}

/// Builds the monic Reed-Solomon generator polynomial `\prod_{i=0}^{degree-1} (x - 2^i)`
/// returning its trailing `degree` coefficients (`x^{degree-1}` down to `x^0`).
fn rs_generator_polynomial(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    if degree == 0 {
        return poly;
    }
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf256_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf256_mul(root, 0x02);
    }
    poly
}

/// Computes `ec_len` Reed-Solomon error correction codewords for `data_block`.
fn rs_compute_remainder(data_block: &[u8], generator: &[u8]) -> Vec<u8> {
    let mut remainder = vec![0u8; generator.len()];
    if generator.is_empty() {
        return remainder;
    }
    for &byte in data_block {
        let factor = byte ^ remainder[0];
        remainder.rotate_left(1);
        let last = remainder.len() - 1;
        remainder[last] = 0;
        if factor != 0 {
            for (rem_coeff, &gen_coeff) in remainder.iter_mut().zip(generator.iter()) {
                *rem_coeff ^= gf256_mul(gen_coeff, factor);
            }
        }
    }
    remainder
}

fn compute_and_interleave_codewords(data_codewords: &[u8], spec: VersionSpec) -> Vec<u8> {
    let total_blocks = spec.g1_blocks + spec.g2_blocks;
    let generator = rs_generator_polynomial(spec.ec_cw_per_block);

    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(total_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(total_blocks);

    let mut offset = 0usize;
    for block_idx in 0..total_blocks {
        let block_len = if block_idx < spec.g1_blocks {
            spec.g1_data_cw
        } else {
            spec.g2_data_cw
        };
        let slice = &data_codewords[offset..offset + block_len];
        offset += block_len;
        ec_blocks.push(rs_compute_remainder(slice, &generator));
        data_blocks.push(slice);
    }

    let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
    let total_cw = spec.total_data_cw + total_blocks * spec.ec_cw_per_block;
    let mut out = Vec::with_capacity(total_cw);

    // 1. Interleave data codewords column-by-column across all blocks (ISO/IEC 18004 Table 13).
    for col in 0..max_data_len {
        for block in &data_blocks {
            if let Some(&cw) = block.get(col) {
                out.push(cw);
            }
        }
    }

    // 2. Interleave Reed-Solomon EC codewords column-by-column across all blocks.
    for col in 0..spec.ec_cw_per_block {
        for ec in &ec_blocks {
            out.push(ec[col]);
        }
    }

    out
}

/// Alignment pattern center coordinates along each axis (ISO/IEC 18004 Annex E Table E.1).
pub(crate) fn alignment_pattern_centers(version: u8) -> &'static [usize] {
    match version {
        1 => &[],
        2 => &[6, 18],
        3 => &[6, 22],
        4 => &[6, 26],
        5 => &[6, 30],
        6 => &[6, 34],
        7 => &[6, 22, 38],
        8 => &[6, 24, 42],
        9 => &[6, 26, 46],
        10 => &[6, 28, 50],
        _ => &[],
    }
}

fn set_function_module(
    x: usize,
    y: usize,
    dark: bool,
    size: usize,
    modules: &mut [bool],
    is_function: &mut [bool],
) {
    let idx = y * size + x;
    modules[idx] = dark;
    is_function[idx] = true;
}

fn draw_finder_with_separator(
    center_x: isize,
    center_y: isize,
    size: usize,
    modules: &mut [bool],
    is_function: &mut [bool],
) {
    let n = size as isize;
    for dy in -4..=4isize {
        for dx in -4..=4isize {
            let x = center_x + dx;
            let y = center_y + dy;
            if x >= 0 && x < n && y >= 0 && y < n {
                let dist = dx.abs().max(dy.abs());
                let dark = dist != 2 && dist != 4;
                set_function_module(x as usize, y as usize, dark, size, modules, is_function);
            }
        }
    }
}

fn draw_alignment_pattern(
    center_x: usize,
    center_y: usize,
    size: usize,
    modules: &mut [bool],
    is_function: &mut [bool],
) {
    for dy in -2..=2isize {
        for dx in -2..=2isize {
            let x = (center_x as isize + dx) as usize;
            let y = (center_y as isize + dy) as usize;
            let dist = dx.abs().max(dy.abs());
            set_function_module(x, y, dist != 1, size, modules, is_function);
        }
    }
}

/// Computes the 15-bit BCH `(15, 5)` Format Information bitstring masked with `0x5412`.
pub fn encode_bch_format_bits(level: QrEcLevel, mask_id: u8) -> u16 {
    let data = (level.format_bits() << 3) | u16::from(mask_id & 0x07);
    let mut rem = data << 10;
    for i in (0..5).rev() {
        if ((rem >> (i + 10)) & 1) != 0 {
            rem ^= 0x0537 << i;
        }
    }
    ((data << 10) | (rem & 0x03FF)) ^ 0x5412
}

/// Computes the 18-bit BCH `(18, 6)` Version Information bitstring for `version >= 7`.
pub fn encode_bch_version_bits(version: u8) -> u32 {
    let data = u32::from(version & 0x3F);
    let mut rem = data << 12;
    for i in (0..6).rev() {
        if ((rem >> (i + 12)) & 1) != 0 {
            rem ^= 0x1F25 << i;
        }
    }
    (data << 12) | (rem & 0x0FFF)
}

fn draw_function_patterns(
    version: u8,
    size: usize,
    modules: &mut [bool],
    is_function: &mut [bool],
) {
    // 1. Timing patterns along row 6 and column 6.
    for i in 0..size {
        let dark = i % 2 == 0;
        set_function_module(i, 6, dark, size, modules, is_function);
        set_function_module(6, i, dark, size, modules, is_function);
    }

    // 2. Three 7x7 Finder patterns + 1-module white Separators.
    let far = (size - 4) as isize;
    draw_finder_with_separator(3, 3, size, modules, is_function);
    draw_finder_with_separator(far, 3, size, modules, is_function);
    draw_finder_with_separator(3, far, size, modules, is_function);

    // 3. Alignment patterns (skipping the three corners occupied by Finder patterns).
    let centers = alignment_pattern_centers(version);
    let last_idx = centers.len().saturating_sub(1);
    for (iy, &cy) in centers.iter().enumerate() {
        for (ix, &cx) in centers.iter().enumerate() {
            let overlaps_finder =
                (ix == 0 && iy == 0) || (ix == last_idx && iy == 0) || (ix == 0 && iy == last_idx);
            if !overlaps_finder {
                draw_alignment_pattern(cx, cy, size, modules, is_function);
            }
        }
    }

    // 4. Fixed Dark Module at `(x = 8, y = 4 * V + 9)` = `(8, size - 8)`.
    set_function_module(8, size - 8, true, size, modules, is_function);

    // 5. Reserve Format Information modules so zigzag placement skips them.
    for i in 0..9 {
        if i != 6 {
            set_function_module(8, i, false, size, modules, is_function);
            set_function_module(i, 8, false, size, modules, is_function);
        }
    }
    for i in 0..8 {
        set_function_module(size - 1 - i, 8, false, size, modules, is_function);
    }
    for i in 0..7 {
        set_function_module(8, size - 1 - i, false, size, modules, is_function);
    }

    // 6. Version Information blocks (`3x6` and `6x3`) for Version >= 7.
    if version >= 7 {
        let vbits = encode_bch_version_bits(version);
        for i in 0..18usize {
            let bit = ((vbits >> i) & 1) != 0;
            let a = i / 3;
            let b = i % 3;
            set_function_module(a, size - 11 + b, bit, size, modules, is_function);
            set_function_module(size - 11 + b, a, bit, size, modules, is_function);
        }
    }
}

fn draw_format_bits(level: QrEcLevel, mask_id: u8, size: usize, modules: &mut [bool]) {
    let bits = encode_bch_format_bits(level, mask_id);
    let bit_at = |idx: u8| -> bool { ((bits >> idx) & 1) != 0 };

    // Top-left copy: bits 0..=5 up column 8, bits 6..=8 around corner (8,8), bits 9..=14 left along row 8.
    let tl_coords: [(usize, usize); 15] = [
        (8, 0),
        (8, 1),
        (8, 2),
        (8, 3),
        (8, 4),
        (8, 5),
        (8, 7),
        (8, 8),
        (7, 8),
        (5, 8),
        (4, 8),
        (3, 8),
        (2, 8),
        (1, 8),
        (0, 8),
    ];
    for (bit_idx, &(x, y)) in tl_coords.iter().enumerate() {
        modules[y * size + x] = bit_at(bit_idx as u8);
    }

    // Split copy: bits 0..=7 right-to-left under top-right Finder; bits 8..=14 top-to-bottom beside bottom-left Finder.
    for bit_idx in 0..8usize {
        let x = size - 1 - bit_idx;
        modules[8 * size + x] = bit_at(bit_idx as u8);
    }
    for bit_idx in 8..15usize {
        let y = size - 15 + bit_idx;
        modules[y * size + 8] = bit_at(bit_idx as u8);
    }
}

fn place_data_bits(codewords: &[u8], size: usize, modules: &mut [bool], is_function: &[bool]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut right = (size - 1) as isize;
    let mut upward = true;

    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..2isize {
                let x = (right - dx) as usize;
                let cell = y * size + x;
                if !is_function[cell] {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords[bit_idx >> 3];
                        let shift = 7 - (bit_idx & 7);
                        ((byte >> shift) & 1) != 0
                    } else {
                        false
                    };
                    modules[cell] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

pub(crate) const fn mask_condition(mask_id: u8, x: usize, y: usize) -> bool {
    match mask_id {
        0 => (y + x).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (y + x).is_multiple_of(3),
        4 => (y / 2 + x / 3).is_multiple_of(2),
        5 => (y * x) % 2 + (y * x) % 3 == 0,
        6 => ((y * x) % 2 + (y * x) % 3).is_multiple_of(2),
        _ => ((y + x) % 2 + (y * x) % 3).is_multiple_of(2),
    }
}

fn apply_data_mask(mask_id: u8, size: usize, modules: &mut [bool], is_function: &[bool]) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if !is_function[idx] && mask_condition(mask_id, x, y) {
                modules[idx] = !modules[idx];
            }
        }
    }
}

/// Evaluates ISO/IEC 18004 Section 7.8.3 masking penalty rules `N1 + N2 + N3 + N4`.
fn evaluate_mask_penalty(size: usize, modules: &[bool]) -> u32 {
    let at = |x: usize, y: usize| -> bool { modules[y * size + x] };
    let mut penalty = 0u32;

    // Rule 1: 5+ consecutive same-colored modules in rows and columns (`3 + (run - 5)`).
    for y in 0..size {
        let mut run_color = at(0, y);
        let mut run_len = 1u32;
        for x in 1..size {
            let c = at(x, y);
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += 3 + (run_len - 5);
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += 3 + (run_len - 5);
        }
    }
    for x in 0..size {
        let mut run_color = at(x, 0);
        let mut run_len = 1u32;
        for y in 1..size {
            let c = at(x, y);
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += 3 + (run_len - 5);
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += 3 + (run_len - 5);
        }
    }

    // Rule 2: 2x2 homogeneous blocks (`3` points each).
    for y in 0..size.saturating_sub(1) {
        for x in 0..size.saturating_sub(1) {
            let c = at(x, y);
            if at(x + 1, y) == c && at(x, y + 1) == c && at(x + 1, y + 1) == c {
                penalty += 3;
            }
        }
    }

    // Rule 3: `1:1:3:1:1` Finder-like ratio preceded or followed by 4 light modules (`40` points).
    for y in 0..size {
        penalty += scan_finder_like_line(size, |i| at(i, y));
    }
    for x in 0..size {
        penalty += scan_finder_like_line(size, |i| at(x, i));
    }

    // Rule 4: Deviation of dark-module ratio from 50% in 5% steps (`10` points per step).
    let dark_count = modules.iter().filter(|&&m| m).count() as u32;
    let total = (size * size) as u32;
    let diff = (dark_count * 20).abs_diff(total * 10);
    let steps = diff / total;
    penalty += steps * 10;

    penalty
}

fn scan_finder_like_line(len: usize, at: impl Fn(usize) -> bool) -> u32 {
    const PATTERN_A: [bool; 11] = [
        true, false, true, true, true, false, true, false, false, false, false,
    ];
    const PATTERN_B: [bool; 11] = [
        false, false, false, false, true, false, true, true, true, false, true,
    ];
    if len < 11 {
        return 0;
    }
    let mut score = 0u32;
    for start in 0..=(len - 11) {
        let mut match_a = true;
        let mut match_b = true;
        for k in 0..11 {
            let cell = at(start + k);
            if cell != PATTERN_A[k] {
                match_a = false;
            }
            if cell != PATTERN_B[k] {
                match_b = false;
            }
            if !match_a && !match_b {
                break;
            }
        }
        if match_a {
            score += 40;
        }
        if match_b {
            score += 40;
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec as prop_vec;
    use proptest::prelude::any;
    use proptest::test_runner::{Config, TestCaseError, TestRunner};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Independent ISO/IEC 18004 verifier that reads Format Info from a rendered `QrMatrix`,
    /// unmasks the data region, de-interleaves all blocks, verifies every Reed-Solomon syndrome
    /// over `GF(256)` equals zero, and reconstructs the Byte Mode payload bytes.
    fn verify_and_decode_qr_matrix(qr: &QrMatrix) -> Result<Vec<u8>, String> {
        let size = qr.size;
        if !(1..=10).contains(&qr.version) || size != 17 + 4 * usize::from(qr.version) {
            return Err("invalid QR version or matrix dimension".to_owned());
        }

        // 1. Verify both copies of Format Information match identically.
        let tl_coords: [(usize, usize); 15] = [
            (8, 0),
            (8, 1),
            (8, 2),
            (8, 3),
            (8, 4),
            (8, 5),
            (8, 7),
            (8, 8),
            (7, 8),
            (5, 8),
            (4, 8),
            (3, 8),
            (2, 8),
            (1, 8),
            (0, 8),
        ];
        let mut fmt_copy1 = 0u16;
        for (i, &(x, y)) in tl_coords.iter().enumerate() {
            if qr.is_dark(x, y) {
                fmt_copy1 |= 1 << i;
            }
        }
        let mut fmt_copy2 = 0u16;
        for i in 0..8usize {
            if qr.is_dark(size - 1 - i, 8) {
                fmt_copy2 |= 1 << i;
            }
        }
        for i in 8..15usize {
            if qr.is_dark(8, size - 15 + i) {
                fmt_copy2 |= 1 << i;
            }
        }
        if fmt_copy1 != fmt_copy2 {
            return Err(format!(
                "format info mismatch: {fmt_copy1:#06x} vs {fmt_copy2:#06x}"
            ));
        }

        let unmasked_fmt = fmt_copy1 ^ 0x5412;
        let data5 = unmasked_fmt >> 10;
        let ec_bits = data5 >> 3;
        let mask_id = (data5 & 0x07) as u8;
        let level = match ec_bits {
            0b01 => QrEcLevel::L,
            0b00 => QrEcLevel::M,
            other => return Err(format!("unexpected EC bits {other}")),
        };
        if encode_bch_format_bits(level, mask_id) != fmt_copy1 {
            return Err("BCH format parity check failed".to_owned());
        }

        // 2. Build function-module map and unmask data bits.
        let mut dummy_mod = vec![false; size * size];
        let mut is_function = vec![false; size * size];
        draw_function_patterns(qr.version, size, &mut dummy_mod, &mut is_function);

        let mut unmasked = qr.modules.clone();
        apply_data_mask(mask_id, size, &mut unmasked, &is_function);

        // 3. Extract zigzag bitstream.
        let mut bits = Vec::new();
        let mut right = (size - 1) as isize;
        let mut upward = true;
        while right >= 1 {
            if right == 6 {
                right -= 1;
            }
            for step in 0..size {
                let y = if upward { size - 1 - step } else { step };
                for dx in 0..2isize {
                    let x = (right - dx) as usize;
                    if !is_function[y * size + x] {
                        bits.push(unmasked[y * size + x]);
                    }
                }
            }
            upward = !upward;
            right -= 2;
        }

        let spec = match level {
            QrEcLevel::L => SPECS_LEVEL_L[usize::from(qr.version - 1)],
            QrEcLevel::M => SPECS_LEVEL_M[usize::from(qr.version - 1)],
        };
        let total_blocks = spec.g1_blocks + spec.g2_blocks;
        let total_cw = spec.total_data_cw + total_blocks * spec.ec_cw_per_block;

        let mut raw_cw = Vec::with_capacity(total_cw);
        let (chunks, _) = bits[..total_cw * 8].as_chunks::<8>();
        for chunk in chunks {
            let mut b = 0u8;
            for &bit in chunk {
                b = (b << 1) | u8::from(bit);
            }
            raw_cw.push(b);
        }

        // 4. De-interleave blocks and check Reed-Solomon syndromes S_0 .. S_{k-1} == 0.
        let mut blocks_data: Vec<Vec<u8>> = (0..total_blocks)
            .map(|idx| {
                let cap = if idx < spec.g1_blocks {
                    spec.g1_data_cw
                } else {
                    spec.g2_data_cw
                };
                Vec::with_capacity(cap)
            })
            .collect();
        let mut blocks_ec: Vec<Vec<u8>> = (0..total_blocks)
            .map(|_| Vec::with_capacity(spec.ec_cw_per_block))
            .collect();

        let mut cursor = 0usize;
        let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
        for col in 0..max_data_len {
            for (b_idx, block) in blocks_data.iter_mut().enumerate() {
                let target_len = if b_idx < spec.g1_blocks {
                    spec.g1_data_cw
                } else {
                    spec.g2_data_cw
                };
                if col < target_len {
                    block.push(raw_cw[cursor]);
                    cursor += 1;
                }
            }
        }
        for _col in 0..spec.ec_cw_per_block {
            for ec_block in &mut blocks_ec {
                ec_block.push(raw_cw[cursor]);
                cursor += 1;
            }
        }

        for b_idx in 0..total_blocks {
            let mut full_poly = blocks_data[b_idx].clone();
            full_poly.extend_from_slice(&blocks_ec[b_idx]);
            let mut alpha_pow = 1u8; // 2^0
            for s_idx in 0..spec.ec_cw_per_block {
                let mut syndrome = 0u8;
                for &coeff in &full_poly {
                    syndrome = gf256_mul(syndrome, alpha_pow) ^ coeff;
                }
                if syndrome != 0 {
                    return Err(format!(
                        "RS syndrome {s_idx} non-zero ({syndrome:#04x}) in block {b_idx}"
                    ));
                }
                alpha_pow = gf256_mul(alpha_pow, 0x02);
            }
        }

        // 5. Flatten data blocks and parse Byte Mode payload.
        let mut data_stream_bits = Vec::with_capacity(spec.total_data_cw * 8);
        for block in blocks_data {
            for byte in block {
                for shift in (0..8).rev() {
                    data_stream_bits.push(((byte >> shift) & 1) != 0);
                }
            }
        }

        let read_bits = |start: usize, count: usize| -> usize {
            let mut v = 0usize;
            for i in 0..count {
                v = (v << 1) | usize::from(data_stream_bits[start + i]);
            }
            v
        };

        let mode = read_bits(0, 4);
        if mode != 0b0100 {
            return Err(format!("expected Byte Mode 0b0100, got {mode:#b}"));
        }
        let count_bits = spec.char_count_bits();
        let payload_len = read_bits(4, count_bits);
        let mut payload = Vec::with_capacity(payload_len);
        let mut pos = 4 + count_bits;
        for _ in 0..payload_len {
            payload.push(read_bits(pos, 8) as u8);
            pos += 8;
        }
        Ok(payload)
    }

    #[test]
    fn finder_timing_dark_module_bch_tables_and_hamming_distance_conform_to_iso18004() -> TestResult
    {
        // 1. Annex C & Annex D standard BCH codewords.
        assert_eq!(encode_bch_format_bits(QrEcLevel::M, 0), 0x5412);
        assert_eq!(encode_bch_format_bits(QrEcLevel::M, 1), 0x5125);
        assert_eq!(encode_bch_format_bits(QrEcLevel::L, 0), 0x77C4);
        assert_eq!(encode_bch_version_bits(7), 0x07C94);
        assert_eq!(encode_bch_version_bits(8), 0x085BC);
        assert_eq!(encode_bch_version_bits(9), 0x09A99);
        assert_eq!(encode_bch_version_bits(10), 0x0A4D3);

        // Pairwise Hamming distance across all 16 (L/M x 8 masks) format codewords must be >= 7.
        let mut codewords = Vec::with_capacity(16);
        for level in [QrEcLevel::L, QrEcLevel::M] {
            for mask in 0..8u8 {
                codewords.push(encode_bch_format_bits(level, mask));
            }
        }
        for i in 0..codewords.len() {
            for j in (i + 1)..codewords.len() {
                let dist = (codewords[i] ^ codewords[j]).count_ones();
                assert!(
                    dist >= 7,
                    "BCH(15,5) format codewords must maintain Hamming distance >= 7, got {dist}"
                );
            }
        }

        // 2. Finder 7x7 pattern, 1px white separators, alternating Timing lines, and Dark Module.
        let qr = encode_qr_code(b"http://192.168.1.25:54321/d/0123456789abcdef0123456789abcdef")?;
        assert!(qr.version >= 4);
        let n = qr.size;

        for &(ox, oy) in &[(0usize, 0usize), (n - 7, 0), (0, n - 7)] {
            for dy in 0..7usize {
                for dx in 0..7usize {
                    let dist = (dx as isize - 3).abs().max((dy as isize - 3).abs());
                    let expected_dark = dist != 2;
                    assert_eq!(
                        qr.is_dark(ox + dx, oy + dy),
                        expected_dark,
                        "Finder mismatch at ({}, {})",
                        ox + dx,
                        oy + dy
                    );
                }
            }
        }
        // White separators bordering top-left Finder.
        for i in 0..8usize {
            assert!(!qr.is_dark(7, i));
            assert!(!qr.is_dark(i, 7));
        }
        // Alternating Timing Patterns.
        for i in 8..(n - 8) {
            assert_eq!(qr.is_dark(i, 6), i % 2 == 0);
            assert_eq!(qr.is_dark(6, i), i % 2 == 0);
        }
        // Dark module fixed at (8, 4*V + 9).
        assert!(qr.is_dark(8, n - 8));

        // 3. Crisp RGBA PNG output dimensions match `(size + 2 * quiet_zone) * module_px`.
        let png_bytes = qr.to_rgba_png_bytes(6)?;
        let decoded_img = image::load_from_memory(&png_bytes)?;
        let expected_px = ((qr.size + 2 * qr.quiet_zone) * 6) as u32;
        assert_eq!(decoded_img.width(), expected_px);
        assert_eq!(decoded_img.height(), expected_px);

        Ok(())
    }

    #[test]
    fn proptest_arbitrary_1_to_180_byte_payloads_encode_with_zero_rs_syndromes_and_exact_png()
    -> TestResult {
        let mut config = Config::with_cases(64);
        config.failure_persistence = None;
        let mut runner = TestRunner::new(config);

        runner
            .run(
                &(prop_vec(any::<u8>(), 1..=180), 1u32..=8u32),
                |(payload, px)| {
                    let qr = encode_qr_code(&payload).map_err(|err| {
                        TestCaseError::fail(format!("encode_qr_code failed: {err}"))
                    })?;
                    let decoded = verify_and_decode_qr_matrix(&qr).map_err(|err| {
                        TestCaseError::fail(format!("QR decode/RS verify: {err}"))
                    })?;
                    if decoded != payload {
                        return Err(TestCaseError::fail("decoded QR payload mismatch"));
                    }

                    let png = qr
                        .to_rgba_png_bytes(px)
                        .map_err(|err| TestCaseError::fail(format!("PNG render failed: {err}")))?;
                    let img = image::load_from_memory(&png)
                        .map_err(|err| TestCaseError::fail(format!("PNG parse failed: {err}")))?;
                    let want_dim = (qr.total_side_modules() as u32) * px;
                    if img.width() != want_dim || img.height() != want_dim {
                        return Err(TestCaseError::fail("PNG dimensions mismatch"));
                    }
                    Ok(())
                },
            )
            .map_err(|err| std::io::Error::other(err.to_string()))?;

        Ok(())
    }
}
