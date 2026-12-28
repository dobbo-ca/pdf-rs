//! The SHA-256 compression function on the CPU's SHA instructions (SHA-NI on x86_64, the ARMv8
//! SHA-256 extension on aarch64), for [`super::sha2`]. The state is that of the portable code,
//! which runs on a CPU without them.
//!
//! `unsafe` as in [`super::aes_hw`]: only the call into the `#[target_feature]` function, after
//! the CPU reported the features. The message and the state go to and from the registers by value.

/// Runs `blocks` (whole 64-byte blocks) through the state `h`, or returns `false`, with `h`
/// unchanged, when this CPU has no SHA-256 instructions.
pub(super) fn compress(h: &mut [u32; 8], blocks: &[u8], k: &[u32; 64]) -> bool {
    if !arch::detected() {
        return false;
    }
    // SAFETY: `detected` saw every feature that `arch::compress` enables.
    unsafe { arch::compress(h, blocks.as_chunks().0, k) };
    true
}

/// The four big-endian words of a 16-byte quarter of a block.
fn words(b: &[u8; 16]) -> [u32; 4] {
    let mut w = [0; 4];
    for (w, b) in w.iter_mut().zip(b.as_chunks::<4>().0) {
        *w = u32::from_be_bytes(*b);
    }
    w
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use super::words;
    use std::arch::x86_64::*;

    pub(super) fn detected() -> bool {
        std::arch::is_x86_feature_detected!("sha")
            && std::arch::is_x86_feature_detected!("ssse3")
            && std::arch::is_x86_feature_detected!("sse4.1")
    }

    /// `w[0]` in the lowest lane.
    #[target_feature(enable = "sha,ssse3,sse4.1")]
    fn load(w: [u32; 4]) -> __m128i {
        _mm_set_epi32(w[3] as i32, w[2] as i32, w[1] as i32, w[0] as i32)
    }

    #[target_feature(enable = "sha,ssse3,sse4.1")]
    fn store(v: __m128i) -> [u32; 4] {
        [
            _mm_extract_epi32::<0>(v) as u32,
            _mm_extract_epi32::<1>(v) as u32,
            _mm_extract_epi32::<2>(v) as u32,
            _mm_extract_epi32::<3>(v) as u32,
        ]
    }

    #[target_feature(enable = "sha,ssse3,sse4.1")]
    pub(super) fn compress(h: &mut [u32; 8], blocks: &[[u8; 64]], k: &[u32; 64]) {
        let [a, b, c, d, e, f, g, hh] = *h;
        // The instructions take the state as {a, b, e, f} and {c, d, g, h}, high lane first.
        let (mut abef, mut cdgh) = (load([f, e, b, a]), load([hh, g, d, c]));
        for block in blocks {
            let (abef0, cdgh0) = (abef, cdgh);
            let mut m = [_mm_setzero_si128(); 4];
            for (m, q) in m.iter_mut().zip(block.as_chunks::<16>().0) {
                *m = load(words(q));
            }
            // 16 groups of 4 rounds; `m` holds the last 16 words of the schedule.
            for (i, k) in k.as_chunks::<4>().0.iter().enumerate() {
                if i >= 4 {
                    let prev = m[(i + 3) % 4];
                    let w7 = _mm_alignr_epi8::<4>(prev, m[(i + 2) % 4]);
                    let w16 = _mm_sha256msg1_epu32(m[i % 4], m[(i + 1) % 4]);
                    m[i % 4] = _mm_sha256msg2_epu32(_mm_add_epi32(w16, w7), prev);
                }
                let wk = _mm_add_epi32(m[i % 4], load(*k));
                cdgh = _mm_sha256rnds2_epu32(cdgh, abef, wk);
                abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32::<0x0E>(wk));
            }
            abef = _mm_add_epi32(abef, abef0);
            cdgh = _mm_add_epi32(cdgh, cdgh0);
        }
        let ([f, e, b, a], [hh, g, d, c]) = (store(abef), store(cdgh));
        *h = [a, b, c, d, e, f, g, hh];
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use super::words;
    use std::arch::aarch64::*;

    pub(super) fn detected() -> bool {
        std::arch::is_aarch64_feature_detected!("sha2")
    }

    /// `w[0]` in the lowest lane.
    #[target_feature(enable = "sha2")]
    fn load(w: [u32; 4]) -> uint32x4_t {
        let lo = vcreate_u32(u64::from(w[0]) | (u64::from(w[1]) << 32));
        let hi = vcreate_u32(u64::from(w[2]) | (u64::from(w[3]) << 32));
        vcombine_u32(lo, hi)
    }

    #[target_feature(enable = "sha2")]
    fn store(v: uint32x4_t) -> [u32; 4] {
        [
            vgetq_lane_u32::<0>(v),
            vgetq_lane_u32::<1>(v),
            vgetq_lane_u32::<2>(v),
            vgetq_lane_u32::<3>(v),
        ]
    }

    #[target_feature(enable = "sha2")]
    pub(super) fn compress(h: &mut [u32; 8], blocks: &[[u8; 64]], k: &[u32; 64]) {
        let [a, b, c, d, e, f, g, hh] = *h;
        let (mut abcd, mut efgh) = (load([a, b, c, d]), load([e, f, g, hh]));
        for block in blocks {
            let (abcd0, efgh0) = (abcd, efgh);
            let mut m = [vdupq_n_u32(0); 4];
            for (m, q) in m.iter_mut().zip(block.as_chunks::<16>().0) {
                *m = load(words(q));
            }
            // 16 groups of 4 rounds; `m` holds the last 16 words of the schedule.
            for (i, k) in k.as_chunks::<4>().0.iter().enumerate() {
                if i >= 4 {
                    let w16 = vsha256su0q_u32(m[i % 4], m[(i + 1) % 4]);
                    m[i % 4] = vsha256su1q_u32(w16, m[(i + 2) % 4], m[(i + 3) % 4]);
                }
                let wk = vaddq_u32(m[i % 4], load(*k));
                let prev = abcd;
                abcd = vsha256hq_u32(abcd, efgh, wk);
                efgh = vsha256h2q_u32(efgh, prev, wk);
            }
            abcd = vaddq_u32(abcd, abcd0);
            efgh = vaddq_u32(efgh, efgh0);
        }
        let ([a, b, c, d], [e, f, g, hh]) = (store(abcd), store(efgh));
        *h = [a, b, c, d, e, f, g, hh];
    }
}
