//! Zero-dependency ISO/IEC 18004 QR Code encoder (Versions 1–10, ECC Level L, Byte mode)
//! with a compact Unicode half-block terminal renderer for `oxidited pair`.

/// QR Version metadata for Error Correction Level L:
/// `(version, total_codewords, ec_per_block, g1_blocks, g1_data_cw, g2_blocks, g2_data_cw)`.
const VERSION_TABLE_L: [(u8, usize, usize, usize, usize, usize, usize); 10] = [
    (1, 26, 7, 1, 19, 0, 0),
    (2, 44, 10, 1, 34, 0, 0),
    (3, 70, 15, 1, 55, 0, 0),
    (4, 100, 20, 1, 80, 0, 0),
    (5, 134, 26, 1, 108, 0, 0),
    (6, 172, 18, 2, 68, 0, 0),
    (7, 196, 20, 2, 78, 0, 0),
    (8, 242, 24, 2, 97, 0, 0),
    (9, 292, 30, 2, 116, 0, 0),
    (10, 346, 18, 2, 68, 2, 69),
];

const ALIGN_CENTERS: [&[usize]; 10] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
];

/// ISO/IEC 18004 Table C.1 format info bits for ECC Level L (01) and masks 0..=7.
const FORMAT_INFO_L: [u16; 8] = [
    0x77C4, 0x72F3, 0x7DAA, 0x789D, 0x662F, 0x6318, 0x6C41, 0x6976,
];

/// ISO/IEC 18004 Table D.1 version info bits for versions 7..=10.
const VERSION_INFO_7_TO_10: [u32; 4] = [0x07C94, 0x085BC, 0x09A99, 0x0A4D3];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub version: u8,
    pub size: usize,
    /// Row-major booleans (`true` = dark module, `false` = light module).
    pub modules: Vec<bool>,
}

impl QrMatrix {
    #[must_use]
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules
            .get(row * self.size + col)
            .copied()
            .unwrap_or(false)
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    res
}

fn rs_generator_poly(degree: usize) -> Vec<u8> {
    let mut poly = vec![1u8];
    let mut root = 1u8;
    for _ in 0..degree {
        let mut next = vec![0u8; poly.len() + 1];
        for (j, &p) in poly.iter().enumerate() {
            next[j] ^= p;
            next[j + 1] ^= gf_mul(p, root);
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    poly
}

fn rs_remainder(data: &[u8], degree: usize) -> Vec<u8> {
    let gen_poly = rs_generator_poly(degree);
    let mut rem = vec![0u8; degree];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[degree - 1] = 0;
        if factor != 0 {
            for j in 0..degree {
                rem[j] ^= gf_mul(gen_poly[j + 1], factor);
            }
        }
    }
    rem
}

/// Encodes UTF-8 `text` as a standard ISO/IEC 18004 QR matrix (ECC Level L, up to 271 bytes).
pub fn encode_qr(text: &str) -> Result<QrMatrix, String> {
    let payload = text.as_bytes();
    let mut chosen = None;
    for entry in VERSION_TABLE_L {
        let (ver, _, _, g1_b, g1_d, g2_b, g2_d) = entry;
        let data_cw = g1_b * g1_d + g2_b * g2_d;
        let count_bits = if ver <= 9 { 8 } else { 16 };
        let needed_bits = 4 + count_bits + payload.len() * 8;
        if needed_bits <= data_cw * 8 {
            chosen = Some(entry);
            break;
        }
    }
    let (ver, total_cw, ec_per, g1_b, g1_d, g2_b, g2_d) = chosen.ok_or_else(|| {
        format!(
            "QR payload too large ({} bytes; max 271 bytes)",
            payload.len()
        )
    })?;

    let data_cw = g1_b * g1_d + g2_b * g2_d;
    let size = usize::from(ver) * 4 + 17;

    // 1. Build Byte-mode bit stream
    let cap_bits = data_cw * 8;
    let mut bits = Vec::with_capacity(cap_bits);
    let push_bits = |dst: &mut Vec<u8>, val: usize, len: usize| {
        for i in (0..len).rev() {
            dst.push(((val >> i) & 1) as u8);
        }
    };
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, payload.len(), if ver <= 9 { 8 } else { 16 });
    for &b in payload {
        push_bits(&mut bits, usize::from(b), 8);
    }
    let term_len = (cap_bits - bits.len()).min(4);
    bits.resize(bits.len() + term_len, 0);
    while !bits.len().is_multiple_of(8) {
        bits.push(0);
    }
    let mut pad_idx = 0usize;
    while bits.len() < cap_bits {
        push_bits(
            &mut bits,
            if pad_idx.is_multiple_of(2) {
                0xEC
            } else {
                0x11
            },
            8,
        );
        pad_idx += 1;
    }

    let mut data_bytes = vec![0u8; data_cw];
    for (i, out_b) in data_bytes.iter_mut().enumerate() {
        let mut b = 0u8;
        for j in 0..8 {
            b = (b << 1) | bits[i * 8 + j];
        }
        *out_b = b;
    }

    // 2. Reed-Solomon ECC per block + interleaving
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(g1_b + g2_b);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(g1_b + g2_b);
    let mut pos = 0usize;
    for _ in 0..g1_b {
        let blk = &data_bytes[pos..pos + g1_d];
        pos += g1_d;
        ec_blocks.push(rs_remainder(blk, ec_per));
        data_blocks.push(blk);
    }
    for _ in 0..g2_b {
        let blk = &data_bytes[pos..pos + g2_d];
        pos += g2_d;
        ec_blocks.push(rs_remainder(blk, ec_per));
        data_blocks.push(blk);
    }

    let mut interleaved = Vec::with_capacity(total_cw);
    let max_d = g1_d.max(g2_d);
    for i in 0..max_d {
        for blk in &data_blocks {
            if i < blk.len() {
                interleaved.push(blk[i]);
            }
        }
    }
    for i in 0..ec_per {
        for ec in &ec_blocks {
            interleaved.push(ec[i]);
        }
    }

    // 3. Lay down function patterns
    let mut base = vec![false; size * size];
    let mut is_func = vec![false; size * size];

    let set_func = |mods: &mut [bool], func: &mut [bool], r: usize, c: usize, dark: bool| {
        mods[r * size + c] = dark;
        func[r * size + c] = true;
    };

    let draw_finder = |mods: &mut [bool], func: &mut [bool], top: isize, left: isize| {
        for dr in -1..=7 {
            for dc in -1..=7 {
                let r = top + dr;
                let c = left + dc;
                if r >= 0 && r < size as isize && c >= 0 && c < size as isize {
                    let dark = (0..=6).contains(&dr)
                        && (0..=6).contains(&dc)
                        && (dr == 0
                            || dr == 6
                            || dc == 0
                            || dc == 6
                            || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
                    set_func(mods, func, r as usize, c as usize, dark);
                }
            }
        }
    };

    draw_finder(&mut base, &mut is_func, 0, 0);
    draw_finder(&mut base, &mut is_func, 0, (size - 7) as isize);
    draw_finder(&mut base, &mut is_func, (size - 7) as isize, 0);

    for i in 8..(size - 8) {
        let dark = i % 2 == 0;
        set_func(&mut base, &mut is_func, 6, i, dark);
        set_func(&mut base, &mut is_func, i, 6, dark);
    }

    for &r0 in ALIGN_CENTERS[usize::from(ver - 1)] {
        for &c0 in ALIGN_CENTERS[usize::from(ver - 1)] {
            if (r0 == 6 && c0 == 6) || (r0 == 6 && c0 == size - 7) || (r0 == size - 7 && c0 == 6) {
                continue;
            }
            for dr in -2isize..=2 {
                for dc in -2isize..=2 {
                    let dark = dr.abs().max(dc.abs()) != 1;
                    set_func(
                        &mut base,
                        &mut is_func,
                        (r0 as isize + dr) as usize,
                        (c0 as isize + dc) as usize,
                        dark,
                    );
                }
            }
        }
    }

    // Reserve format info + dark module
    for i in 0..9 {
        if i != 6 {
            set_func(&mut base, &mut is_func, 8, i, false);
            set_func(&mut base, &mut is_func, i, 8, false);
        }
    }
    for i in 0..8 {
        set_func(&mut base, &mut is_func, 8, size - 1 - i, false);
        set_func(&mut base, &mut is_func, size - 1 - i, 8, false);
    }
    set_func(&mut base, &mut is_func, size - 8, 8, true);

    if ver >= 7 {
        let vbits = VERSION_INFO_7_TO_10[usize::from(ver - 7)];
        for i in 0..18 {
            let dark = ((vbits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_func(&mut base, &mut is_func, a, b, dark);
            set_func(&mut base, &mut is_func, b, a, dark);
        }
    }

    // 4. Zig-zag data placement
    let mut bit_idx = 0usize;
    let total_data_bits = interleaved.len() * 8;
    let mut right = (size as isize) - 1;
    let mut upward = true;
    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let r = if upward { size - 1 - step } else { step };
            for dx in 0..2 {
                let c = (right - dx) as usize;
                if !is_func[r * size + c] {
                    let dark = if bit_idx < total_data_bits {
                        let byte = interleaved[bit_idx >> 3];
                        ((byte >> (7 - (bit_idx & 7))) & 1) != 0
                    } else {
                        false
                    };
                    base[r * size + c] = dark;
                    bit_idx += 1;
                }
            }
        }
        right -= 2;
        upward = !upward;
    }

    // 5. Evaluate all 8 masks and pick lowest penalty
    let mut best_modules = Vec::new();
    let mut best_penalty = usize::MAX;
    for mask in 0u8..8 {
        let mut candidate = base.clone();
        for r in 0..size {
            for c in 0..size {
                if !is_func[r * size + c] && mask_condition(mask, r, c) {
                    candidate[r * size + c] = !candidate[r * size + c];
                }
            }
        }
        apply_format_bits(&mut candidate, size, FORMAT_INFO_L[usize::from(mask)]);
        let penalty = evaluate_penalty(&candidate, size);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_modules = candidate;
        }
    }

    Ok(QrMatrix {
        version: ver,
        size,
        modules: best_modules,
    })
}

fn mask_condition(mask: u8, r: usize, c: usize) -> bool {
    match mask {
        0 => (r + c).is_multiple_of(2),
        1 => r.is_multiple_of(2),
        2 => c.is_multiple_of(3),
        3 => (r + c).is_multiple_of(3),
        4 => ((r / 2) + (c / 3)).is_multiple_of(2),
        5 => ((r * c) % 2) + ((r * c) % 3) == 0,
        6 => (((r * c) % 2) + ((r * c) % 3)).is_multiple_of(2),
        _ => (((r + c) % 2) + ((r * c) % 3)).is_multiple_of(2),
    }
}

fn apply_format_bits(mods: &mut [bool], size: usize, fmt: u16) {
    // Copy 1 around top-left finder
    for i in 0..6 {
        mods[8 * size + i] = ((fmt >> (14 - i)) & 1) != 0;
    }
    mods[8 * size + 7] = ((fmt >> 8) & 1) != 0;
    mods[8 * size + 8] = ((fmt >> 7) & 1) != 0;
    mods[7 * size + 8] = ((fmt >> 6) & 1) != 0;
    for i in 0..6 {
        mods[(5 - i) * size + 8] = ((fmt >> (5 - i)) & 1) != 0;
    }

    // Copy 2 along bottom-left and top-right finders
    for i in 0..7 {
        mods[(size - 1 - i) * size + 8] = ((fmt >> (14 - i)) & 1) != 0;
    }
    for i in 0..8 {
        mods[8 * size + (size - 8 + i)] = ((fmt >> (7 - i)) & 1) != 0;
    }
}

fn evaluate_penalty(mods: &[bool], size: usize) -> usize {
    let mut penalty = 0usize;
    let at = |r: usize, c: usize| mods[r * size + c];

    // Rule 1: Runs of >= 5 same-color modules in rows & columns
    for r in 0..size {
        let mut run = 1usize;
        for c in 1..size {
            if at(r, c) == at(r, c - 1) {
                run += 1;
            } else {
                if run >= 5 {
                    penalty += 3 + (run - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            penalty += 3 + (run - 5);
        }
    }
    for c in 0..size {
        let mut run = 1usize;
        for r in 1..size {
            if at(r, c) == at(r - 1, c) {
                run += 1;
            } else {
                if run >= 5 {
                    penalty += 3 + (run - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            penalty += 3 + (run - 5);
        }
    }

    // Rule 2: 2x2 blocks of same color
    for r in 0..(size - 1) {
        for c in 0..(size - 1) {
            let color = at(r, c);
            if color == at(r, c + 1) && color == at(r + 1, c) && color == at(r + 1, c + 1) {
                penalty += 3;
            }
        }
    }

    // Rule 4: Dark/light balance
    let dark_count = mods.iter().filter(|&&b| b).count();
    let total = size * size;
    let k = (dark_count * 20).abs_diff(total * 10) / total;
    penalty += k * 10;

    penalty
}

/// Renders a QR matrix into compact Unicode half-block characters (`▀`, `▄`, `█`, ` `)
/// with a 2-module light quiet zone so dark terminal backgrounds scan reliably on phones.
#[allow(dead_code)]
#[must_use]
pub fn render_qr_unicode(qr: &QrMatrix) -> String {
    let quiet = 2usize;
    let total = qr.size + quiet * 2;
    let is_light = |r: usize, c: usize| -> bool {
        if r < quiet || c < quiet || r >= quiet + qr.size || c >= quiet + qr.size {
            true
        } else {
            !qr.get(r - quiet, c - quiet)
        }
    };

    // On dark terminals, painting LIGHT modules with bright block glyphs (`█`/`▀`/`▄`) and
    // DARK modules as terminal background space produces crisp, inverted-safe scannable QR codes!
    let mut out = String::with_capacity((total + 1) * total.div_ceil(2) * 3);
    let mut r = 0usize;
    while r < total {
        for c in 0..total {
            let top_light = is_light(r, c);
            let bot_light = if r + 1 < total {
                is_light(r + 1, c)
            } else {
                true
            };
            let ch = match (top_light, bot_light) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            out.push(ch);
        }
        out.push('\n');
        r += 2;
    }
    out
}

/// Renders a crisp, scannable QR code directly on the GPU via `egui::Painter` inside a pure-white
/// rounded quiet-zone card (works cleanly on both pitch-black dark mode and pure-white light mode).
pub fn paint_qr_code(ui: &mut eframe::egui::Ui, qr: &QrMatrix, display_size_px: f32) {
    use eframe::egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

    let quiet = 4usize;
    let total_modules = qr.size + quiet * 2;
    let module_px = (display_size_px / total_modules as f32).floor().max(2.0);
    let side_px = module_px * total_modules as f32;

    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side_px), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(10), Color32::WHITE);
    painter.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0_f32, Color32::from_rgb(207, 215, 227)),
        StrokeKind::Inside,
    );

    let origin = rect.min;
    for r in 0..qr.size {
        let mut c = 0usize;
        while c < qr.size {
            if !qr.get(r, c) {
                c += 1;
                continue;
            }
            let start = c;
            while c < qr.size && qr.get(r, c) {
                c += 1;
            }
            let x0 = origin.x + (start + quiet) as f32 * module_px;
            let y0 = origin.y + (r + quiet) as f32 * module_px;
            let x1 = origin.x + (c + quiet) as f32 * module_px;
            let y1 = y0 + module_px;
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)),
                CornerRadius::ZERO,
                Color32::BLACK,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reed_solomon_matches_iso_18004_annex_i_vector() {
        let data = [
            0x10, 0x20, 0x0C, 0x56, 0x61, 0x80, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11,
            0xEC, 0x11,
        ];
        let expected = [0xA5, 0x24, 0xD4, 0xC1, 0xED, 0x36, 0xC7, 0x87, 0x2C, 0x55];
        assert_eq!(rs_remainder(&data, 10), expected);
    }

    #[test]
    fn encodes_tailscale_pairing_url_and_renders_unicode() {
        let url = "https://victus.tail999.ts.net/#pair=eg_11111111-1111-1111-1111-111111111111_22222222-2222-2222-2222-222222222222";
        let qr = encode_qr(url).expect("qr encode ok");
        assert!((5..=8).contains(&qr.version));
        assert_eq!(qr.size, usize::from(qr.version) * 4 + 17);
        // Verify top-left finder pattern corner and center
        assert!(qr.get(0, 0));
        assert!(qr.get(3, 3));
        assert!(!qr.get(1, 1));
        assert!(qr.get(qr.size - 8, 8)); // dark module

        let rendered = render_qr_unicode(&qr);
        assert!(rendered.contains('█'));
        assert!(rendered.contains('▀') || rendered.contains('▄'));
    }
}
