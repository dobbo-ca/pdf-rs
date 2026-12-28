//! AES blocks and CBC on the CPU's AES instructions (AES-NI on x86_64, the ARMv8 AES extension
//! on aarch64), for [`super::aes::Aes`]. The results are those of the portable code, which runs
//! on a CPU without them.
//!
//! The `unsafe` of this module (the other is in `sha_hw.rs`): a call into a `#[target_feature]` function is unsafe because
//! the CPU may lack the feature. A [`Hw`] exists only when it has it ([`Hw::new`]). The blocks
//! and round keys go to and from the registers by value, with no pointer and no `unsafe`.

pub(super) type Block = [u8; 16];

/// The blocks that CBC decryption runs at once.
const WIDE: usize = 8;

/// The round keys as bytes, of a CPU that has the AES instructions.
pub(super) struct Hw {
    enc: [Block; 15],
    dec: [Block; 15],
    /// The number of round keys: the rounds plus 1.
    keys: usize,
}

impl Hw {
    /// The round keys of the portable schedules `enc` and `dec` (big-endian words, `dec` with
    /// InvMixColumns applied), or `None` when this CPU has no AES instructions.
    pub(super) fn new(enc: &[u32; 60], dec: &[u32; 60], rounds: usize) -> Option<Hw> {
        if !arch::detected() {
            return None;
        }
        let bytes = |w: &[u32; 60]| {
            let mut k = [[0; 16]; 15];
            for (k, w) in k.iter_mut().zip(w.as_chunks::<4>().0) {
                for (k, w) in k.as_chunks_mut::<4>().0.iter_mut().zip(w) {
                    *k = w.to_be_bytes();
                }
            }
            k
        };
        Some(Hw {
            enc: bytes(enc),
            dec: bytes(dec),
            keys: rounds + 1,
        })
    }

    pub(super) fn encrypt_block(&self, b: Block) -> Block {
        // SAFETY: `Hw::new` saw the `aes` feature, else there is no `Hw`.
        let [out] = unsafe { arch::encrypt(&self.enc[..self.keys], [b]) };
        out
    }

    pub(super) fn decrypt_block(&self, b: Block) -> Block {
        // SAFETY: as in `encrypt_block`.
        let [out] = unsafe { arch::decrypt(&self.dec[..self.keys], [b]) };
        out
    }

    /// CBC encryption of the whole blocks of `data`, in place.
    pub(super) fn cbc_encrypt(&self, iv: &Block, data: &mut [u8]) {
        // SAFETY: as in `encrypt_block`.
        unsafe { cbc_encrypt(&self.enc[..self.keys], iv, data) }
    }

    /// CBC decryption of the whole blocks of `data`, in place.
    pub(super) fn cbc_decrypt(&self, iv: &Block, data: &mut [u8]) {
        // SAFETY: as in `encrypt_block`.
        unsafe { cbc_decrypt(&self.dec[..self.keys], iv, data) }
    }
}

fn xor(a: Block, b: Block) -> Block {
    (u128::from_ne_bytes(a) ^ u128::from_ne_bytes(b)).to_ne_bytes()
}

#[target_feature(enable = "aes")]
fn cbc_encrypt(k: &[Block], iv: &Block, data: &mut [u8]) {
    let mut prev = *iv;
    for b in data.as_chunks_mut::<16>().0 {
        [*b] = arch::encrypt(k, [xor(*b, prev)]);
        prev = *b;
    }
}

#[target_feature(enable = "aes")]
fn cbc_decrypt(k: &[Block], iv: &Block, data: &mut [u8]) {
    let mut prev = *iv;
    let (wide, rest) = data.as_chunks_mut::<16>().0.as_chunks_mut::<WIDE>();
    for w in wide {
        let ct = *w;
        let pt = arch::decrypt(k, ct);
        // Each block is XORed with the ciphertext block before it.
        for (i, b) in w.iter_mut().enumerate() {
            *b = xor(pt[i], prev);
            prev = ct[i];
        }
    }
    for b in rest {
        let ct = *b;
        let [p] = arch::decrypt(k, [ct]);
        *b = xor(p, prev);
        prev = ct;
    }
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use super::Block;
    use std::arch::x86_64::*;

    pub(super) fn detected() -> bool {
        std::arch::is_x86_feature_detected!("aes")
    }

    #[target_feature(enable = "aes")]
    fn load(b: Block) -> __m128i {
        let v = u128::from_le_bytes(b);
        _mm_set_epi64x((v >> 64) as i64, v as i64)
    }

    #[target_feature(enable = "aes")]
    fn store(v: __m128i) -> Block {
        let lo = _mm_cvtsi128_si64(v) as u64;
        let hi = _mm_cvtsi128_si64(_mm_unpackhi_epi64(v, v)) as u64;
        ((u128::from(hi) << 64) | u128::from(lo)).to_le_bytes()
    }

    /// `N` blocks through the rounds together, so that their instructions overlap. `k` holds
    /// at least 2 round keys.
    #[target_feature(enable = "aes")]
    pub(super) fn encrypt<const N: usize>(k: &[Block], b: [Block; N]) -> [Block; N] {
        let mut s = [_mm_setzero_si128(); N];
        for (s, b) in s.iter_mut().zip(b) {
            *s = _mm_xor_si128(load(b), load(k[0]));
        }
        for &k in &k[1..k.len() - 1] {
            let k = load(k);
            for s in &mut s {
                *s = _mm_aesenc_si128(*s, k);
            }
        }
        let last = load(k[k.len() - 1]);
        let mut out = b;
        for (o, s) in out.iter_mut().zip(s) {
            *o = store(_mm_aesenclast_si128(s, last));
        }
        out
    }

    /// [`encrypt`] for the inverse cipher.
    #[target_feature(enable = "aes")]
    pub(super) fn decrypt<const N: usize>(k: &[Block], b: [Block; N]) -> [Block; N] {
        let mut s = [_mm_setzero_si128(); N];
        for (s, b) in s.iter_mut().zip(b) {
            *s = _mm_xor_si128(load(b), load(k[0]));
        }
        for &k in &k[1..k.len() - 1] {
            let k = load(k);
            for s in &mut s {
                *s = _mm_aesdec_si128(*s, k);
            }
        }
        let last = load(k[k.len() - 1]);
        let mut out = b;
        for (o, s) in out.iter_mut().zip(s) {
            *o = store(_mm_aesdeclast_si128(s, last));
        }
        out
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use super::Block;
    use std::arch::aarch64::*;

    pub(super) fn detected() -> bool {
        std::arch::is_aarch64_feature_detected!("aes")
    }

    #[target_feature(enable = "aes")]
    fn load(b: Block) -> uint8x16_t {
        let v = u128::from_le_bytes(b);
        let (lo, hi) = (vcreate_u64(v as u64), vcreate_u64((v >> 64) as u64));
        vreinterpretq_u8_u64(vcombine_u64(lo, hi))
    }

    #[target_feature(enable = "aes")]
    fn store(v: uint8x16_t) -> Block {
        let v = vreinterpretq_u64_u8(v);
        let (lo, hi) = (vgetq_lane_u64::<0>(v), vgetq_lane_u64::<1>(v));
        ((u128::from(hi) << 64) | u128::from(lo)).to_le_bytes()
    }

    /// `N` blocks through the rounds together, so that their instructions overlap. `k` holds
    /// at least 2 round keys. `AESE` adds its round key before the substitution, so the last
    /// key is added on its own.
    #[target_feature(enable = "aes")]
    pub(super) fn encrypt<const N: usize>(k: &[Block], b: [Block; N]) -> [Block; N] {
        let mut s = [vdupq_n_u8(0); N];
        for (s, b) in s.iter_mut().zip(b) {
            *s = load(b);
        }
        for &k in &k[..k.len() - 2] {
            let k = load(k);
            for s in &mut s {
                *s = vaesmcq_u8(vaeseq_u8(*s, k));
            }
        }
        let (k, last) = (load(k[k.len() - 2]), load(k[k.len() - 1]));
        let mut out = b;
        for (o, s) in out.iter_mut().zip(s) {
            *o = store(veorq_u8(vaeseq_u8(s, k), last));
        }
        out
    }

    /// [`encrypt`] for the inverse cipher.
    #[target_feature(enable = "aes")]
    pub(super) fn decrypt<const N: usize>(k: &[Block], b: [Block; N]) -> [Block; N] {
        let mut s = [vdupq_n_u8(0); N];
        for (s, b) in s.iter_mut().zip(b) {
            *s = load(b);
        }
        for &k in &k[..k.len() - 2] {
            let k = load(k);
            for s in &mut s {
                *s = vaesimcq_u8(vaesdq_u8(*s, k));
            }
        }
        let (k, last) = (load(k[k.len() - 2]), load(k[k.len() - 1]));
        let mut out = b;
        for (o, s) in out.iter_mut().zip(s) {
            *o = store(veorq_u8(vaesdq_u8(s, k), last));
        }
        out
    }
}
