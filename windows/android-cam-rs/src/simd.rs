#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Copies top-down RGBA rows into bottom-up RGBA destination (UnityCapture FORMAT_UINT8).
pub unsafe fn copy_rgba_flipped(
    src: *const u8,
    src_stride: usize,
    width: usize,
    height: usize,
    dst: *mut u8,
) {
    let row_bytes = width * 4;
    for y in 0..height {
        std::ptr::copy_nonoverlapping(
            src.add((height - 1 - y) * src_stride),
            dst.add(y * row_bytes),
            row_bytes,
        );
    }
}

/// Converts top-down BGRA to bottom-up RGBA using AVX2/SSSE3 where available.
#[allow(dead_code)]
pub unsafe fn bgra_to_rgba_flipped(
    src: *const u8,
    src_stride: usize,
    width: usize,
    height: usize,
    dst: *mut u8,
) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            bgra_to_rgba_flipped_avx2(src, src_stride, width, height, dst);
            return;
        }
    }
    let row_bytes = width * 4;
    for y in 0..height {
        let s_row = src.add((height - 1 - y) * src_stride);
        let d_row = dst.add(y * row_bytes);
        for x in (0..row_bytes).step_by(4) {
            *d_row.add(x) = *s_row.add(x + 2);
            *d_row.add(x + 1) = *s_row.add(x + 1);
            *d_row.add(x + 2) = *s_row.add(x);
            *d_row.add(x + 3) = 255;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(dead_code)]
unsafe fn bgra_to_rgba_flipped_avx2(
    src: *const u8,
    src_stride: usize,
    width: usize,
    height: usize,
    dst: *mut u8,
) {
    let mask = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15,
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15,
    );
    let row_bytes = width * 4;
    for y in 0..height {
        let s_row = src.add((height - 1 - y) * src_stride);
        let d_row = dst.add(y * row_bytes);
        let mut x = 0usize;
        while x + 32 <= row_bytes {
            let v = _mm256_loadu_si256(s_row.add(x) as *const __m256i);
            let s = _mm256_shuffle_epi8(v, mask);
            _mm256_storeu_si256(d_row.add(x) as *mut __m256i, s);
            x += 32;
        }
        while x < row_bytes {
            *d_row.add(x) = *s_row.add(x + 2);
            *d_row.add(x + 1) = *s_row.add(x + 1);
            *d_row.add(x + 2) = *s_row.add(x);
            *d_row.add(x + 3) = 255;
            x += 4;
        }
    }
}

/// High-speed NV12 (BT.709 limited range) -> bottom-up RGBA with optional rotation & scaling.
/// Uses AVX2 fast path for unscaled 0° frames (~1.0 ms @ 1080p) writing directly to shared memory.
pub unsafe fn nv12_to_rgba_flipped(
    y_plane: *const u8,
    y_stride: usize,
    uv_plane: *const u8,
    uv_stride: usize,
    src_w: usize,
    src_h: usize,
    rotation_degrees: i32,
    dst_rgba: *mut u8,
    dst_w: usize,
    dst_h: usize,
) {
    let rot = ((rotation_degrees % 360) + 360) % 360;
    if rot == 0 && src_w == dst_w && src_h == dst_h {
        #[cfg(target_arch = "x86_64")]
        {
            if std::is_x86_feature_detected!("avx2") && src_w >= 16 {
                nv12_to_rgba_flipped_avx2(y_plane, y_stride, uv_plane, uv_stride, src_w, src_h, dst_rgba);
                return;
            }
        }
        nv12_to_rgba_flipped_scalar0(y_plane, y_stride, uv_plane, uv_stride, src_w, src_h, dst_rgba);
        return;
    }

    let (rot_w, rot_h) = if rot == 90 || rot == 270 {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let dst_row_bytes = dst_w * 4;
    for dy in 0..dst_h {
        let ly = ((dst_h - 1 - dy) * rot_h) / dst_h;
        let d_row = dst_rgba.add(dy * dst_row_bytes);
        for dx in 0..dst_w {
            let lx = (dx * rot_w) / dst_w;
            let (sx, sy) = match rot {
                90 => (ly, src_h - 1 - lx),
                180 => (src_w - 1 - lx, src_h - 1 - ly),
                270 => (src_w - 1 - ly, lx),
                _ => (lx, ly),
            };
            let y_val = *y_plane.add(sy * y_stride + sx) as i32;
            let uv_off = (sy >> 1) * uv_stride + (sx & !1);
            let u_val = *uv_plane.add(uv_off) as i32 - 128;
            let v_val = *uv_plane.add(uv_off + 1) as i32 - 128;

            let c = (y_val - 16) * 298;
            let r = (c + 459 * v_val + 128) >> 8;
            let g = (c - 55 * u_val - 136 * v_val + 128) >> 8;
            let b = (c + 541 * u_val + 128) >> 8;

            let o = dx * 4;
            *d_row.add(o) = r.clamp(0, 255) as u8;
            *d_row.add(o + 1) = g.clamp(0, 255) as u8;
            *d_row.add(o + 2) = b.clamp(0, 255) as u8;
            *d_row.add(o + 3) = 255;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn nv12_to_rgba_flipped_avx2(
    y_plane: *const u8,
    y_stride: usize,
    uv_plane: *const u8,
    uv_stride: usize,
    w: usize,
    h: usize,
    dst: *mut u8,
) {
    let v16 = _mm256_set1_epi16(16);
    let v128 = _mm256_set1_epi16(128);
    let v_round = _mm256_set1_epi16(32);
    // BT.709 Q6 fixed-point with saturating addition (prevents any int16 overflow on bright cyan/blue)
    let k_y = _mm256_set1_epi16(74);
    let k_rv = _mm256_set1_epi16(115);
    let k_gu = _mm256_set1_epi16(-14);
    let k_gv = _mm256_set1_epi16(-34);
    let k_bu = _mm256_set1_epi16(135);
    let alpha128 = _mm_set1_epi8(-1i8); // 0xFF
    let u_mask = _mm_setr_epi8(0, 0, 2, 2, 4, 4, 6, 6, 8, 8, 10, 10, 12, 12, 14, 14);
    let v_mask = _mm_setr_epi8(1, 1, 3, 3, 5, 5, 7, 7, 9, 9, 11, 11, 13, 13, 15, 15);

    let row_bytes = w * 4;
    for y in 0..h {
        let y_row = y_plane.add(y * y_stride);
        let uv_row = uv_plane.add((y >> 1) * uv_stride);
        let d_row = dst.add((h - 1 - y) * row_bytes);

        let mut x = 0usize;
        while x + 16 <= w {
            let y_bytes = _mm_loadu_si128(y_row.add(x) as *const __m128i);
            let y16 = _mm256_sub_epi16(_mm256_cvtepu8_epi16(y_bytes), v16);
            let c16 = _mm256_add_epi16(_mm256_mullo_epi16(y16, k_y), v_round);

            let uv_raw = _mm_loadu_si128(uv_row.add(x) as *const __m128i);
            let u_bytes = _mm_shuffle_epi8(uv_raw, u_mask);
            let v_bytes = _mm_shuffle_epi8(uv_raw, v_mask);

            let u16 = _mm256_sub_epi16(_mm256_cvtepu8_epi16(u_bytes), v128);
            let v16s = _mm256_sub_epi16(_mm256_cvtepu8_epi16(v_bytes), v128);

            let r16 = _mm256_srai_epi16(_mm256_adds_epi16(c16, _mm256_mullo_epi16(v16s, k_rv)), 6);
            let g_uv = _mm256_adds_epi16(_mm256_mullo_epi16(u16, k_gu), _mm256_mullo_epi16(v16s, k_gv));
            let g16 = _mm256_srai_epi16(_mm256_adds_epi16(c16, g_uv), 6);
            let b16 = _mm256_srai_epi16(_mm256_adds_epi16(c16, _mm256_mullo_epi16(u16, k_bu)), 6);

            let r8 = _mm256_permute4x64_epi64(_mm256_packus_epi16(r16, r16), 0b11_01_10_00);
            let g8 = _mm256_permute4x64_epi64(_mm256_packus_epi16(g16, g16), 0b11_01_10_00);
            let b8 = _mm256_permute4x64_epi64(_mm256_packus_epi16(b16, b16), 0b11_01_10_00);

            let r128 = _mm256_castsi256_si128(r8);
            let g128 = _mm256_castsi256_si128(g8);
            let b128 = _mm256_castsi256_si128(b8);

            let rg_lo = _mm_unpacklo_epi8(r128, g128);
            let rg_hi = _mm_unpackhi_epi8(r128, g128);
            let ba_lo = _mm_unpacklo_epi8(b128, alpha128);
            let ba_hi = _mm_unpackhi_epi8(b128, alpha128);

            _mm_storeu_si128(d_row.add(x * 4) as *mut __m128i, _mm_unpacklo_epi16(rg_lo, ba_lo));
            _mm_storeu_si128(d_row.add(x * 4 + 16) as *mut __m128i, _mm_unpackhi_epi16(rg_lo, ba_lo));
            _mm_storeu_si128(d_row.add(x * 4 + 32) as *mut __m128i, _mm_unpacklo_epi16(rg_hi, ba_hi));
            _mm_storeu_si128(d_row.add(x * 4 + 48) as *mut __m128i, _mm_unpackhi_epi16(rg_hi, ba_hi));

            x += 16;
        }

        while x < w {
            let y_val = *y_row.add(x) as i32;
            let uv_off = x & !1;
            let u_val = *uv_row.add(uv_off) as i32 - 128;
            let v_val = *uv_row.add(uv_off + 1) as i32 - 128;
            let c = (y_val - 16) * 298;
            let o = x * 4;
            *d_row.add(o) = ((c + 459 * v_val + 128) >> 8).clamp(0, 255) as u8;
            *d_row.add(o + 1) = ((c - 55 * u_val - 136 * v_val + 128) >> 8).clamp(0, 255) as u8;
            *d_row.add(o + 2) = ((c + 541 * u_val + 128) >> 8).clamp(0, 255) as u8;
            *d_row.add(o + 3) = 255;
            x += 1;
        }
    }
}

unsafe fn nv12_to_rgba_flipped_scalar0(
    y_plane: *const u8,
    y_stride: usize,
    uv_plane: *const u8,
    uv_stride: usize,
    w: usize,
    h: usize,
    dst: *mut u8,
) {
    let row_bytes = w * 4;
    for y in 0..h {
        let y_row = y_plane.add(y * y_stride);
        let uv_row = uv_plane.add((y >> 1) * uv_stride);
        let d_row = dst.add((h - 1 - y) * row_bytes);
        for x in 0..w {
            let y_val = *y_row.add(x) as i32;
            let uv_off = x & !1;
            let u_val = *uv_row.add(uv_off) as i32 - 128;
            let v_val = *uv_row.add(uv_off + 1) as i32 - 128;
            let c = (y_val - 16) * 298;
            let o = x * 4;
            *d_row.add(o) = ((c + 459 * v_val + 128) >> 8).clamp(0, 255) as u8;
            *d_row.add(o + 1) = ((c - 55 * u_val - 136 * v_val + 128) >> 8).clamp(0, 255) as u8;
            *d_row.add(o + 2) = ((c + 541 * u_val + 128) >> 8).clamp(0, 255) as u8;
            *d_row.add(o + 3) = 255;
        }
    }
}
