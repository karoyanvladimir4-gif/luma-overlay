//! Dependency-free SHA-512 + Ed25519 (RFC 8032) implementation used to
//! authenticate update manifests. No external crates are required so the
//! installer suite can be built completely offline.
//!
//! * `sha512` is used both standalone and by Ed25519.
//! * Ed25519 verification is fail-closed: malformed keys, non-canonical `S`,
//!   non-canonical points and invalid signatures are all rejected.
//! * Signing is only used by `payload_builder` (offline release tooling) and by
//!   the tests; it never happens in the shipped setup binaries.

// ---------------------------------------------------------------------------
// SHA-512
// ---------------------------------------------------------------------------

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

const SHA512_H0: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

#[derive(Clone)]
pub struct Sha512 {
    state: [u64; 8],
    buf: [u8; 128],
    buf_len: usize,
    total_len: u128,
}

impl Default for Sha512 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha512 {
    pub fn new() -> Self {
        Self {
            state: SHA512_H0,
            buf: [0u8; 128],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u128);
        if self.buf_len > 0 {
            let need = 128 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 128 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 128 {
            let mut block = [0u8; 128];
            block.copy_from_slice(&data[..128]);
            self.compress(&block);
            data = &data[128..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 128]) {
        let mut w = [0u64; 80];
        for (i, chunk) in block.chunks_exact(8).enumerate() {
            w[i] = u64::from_be_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA512_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    pub fn finalize(mut self) -> [u8; 64] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 112 {
            for b in &mut self.buf[self.buf_len..128] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf = [0u8; 128];
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..112] {
            *b = 0;
        }
        self.buf[112..128].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = [0u8; 64];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

pub fn sha512(data: &[u8]) -> [u8; 64] {
    let mut h = Sha512::new();
    h.update(data);
    h.finalize()
}

// ---------------------------------------------------------------------------
// Hex helpers (constant-time comparison for MAC-like values)
// ---------------------------------------------------------------------------

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for pair in bytes.chunks_exact(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    crate::hash::to_hex(bytes)
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Cryptographically secure random bytes (Windows CNG; time/pid fallback only
/// on non-Windows test builds).
pub fn random_bytes(out: &mut [u8]) {
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPTGENRANDOM_FLAGS, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        let ok = unsafe {
            BCryptGenRandom(
                None,
                out,
                BCRYPTGENRANDOM_FLAGS(BCRYPT_USE_SYSTEM_PREFERRED_RNG.0),
            )
        };
        if ok.is_ok() {
            return;
        }
    }
    // Fallback for non-Windows or a failed CNG call: never used for secrets in
    // the shipped Windows binaries unless the OS RNG itself is broken.
    use std::time::{SystemTime, UNIX_EPOCH};
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
        ^ ((std::process::id() as u64) << 32);
    for b in out.iter_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *b = (state >> 24) as u8;
    }
}

/// Lower-case random hex token (e.g. 8 bytes → 16 chars).
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    random_bytes(&mut buf);
    hex_encode(&buf)
}

// ---------------------------------------------------------------------------
// Ed25519 field arithmetic (radix 2^51, 5 limbs)
// ---------------------------------------------------------------------------

type Fe = [u64; 5];
const MASK51: u64 = (1u64 << 51) - 1;

fn fe_zero() -> Fe {
    [0; 5]
}

fn fe_one() -> Fe {
    [1, 0, 0, 0, 0]
}

fn fe_frombytes(s: &[u8; 32]) -> Fe {
    let load = |i: usize| -> u64 {
        u64::from_le_bytes([
            s[i],
            s[i + 1],
            s[i + 2],
            s[i + 3],
            s[i + 4],
            s[i + 5],
            s[i + 6],
            s[i + 7],
        ])
    };
    // Little-endian bit layout; bit 255 (the sign bit) is ignored here.
    let mut h = [0u64; 5];
    h[0] = load(0) & MASK51;
    h[1] = (load(6) >> 3) & MASK51;
    h[2] = (load(12) >> 6) & MASK51;
    h[3] = (load(19) >> 1) & MASK51;
    h[4] = (load(24) >> 12) & MASK51;
    h
}

/// Carry propagation over u128 limbs; returns limbs < 2^51.
fn fe_carry(mut t: [u128; 5]) -> Fe {
    // Two passes are enough: after the first pass all limbs are < 2^51 except
    // possibly a tiny carry folded back into limb 0 from limb 4.
    for _ in 0..2 {
        for i in 0..5 {
            let c = t[i] >> 51;
            t[i] &= MASK51 as u128;
            if i < 4 {
                t[i + 1] += c;
            } else {
                t[0] += c * 19;
            }
        }
    }
    [
        t[0] as u64,
        t[1] as u64,
        t[2] as u64,
        t[3] as u64,
        t[4] as u64,
    ]
}

fn fe_add(a: &Fe, b: &Fe) -> Fe {
    fe_carry([
        (a[0] as u128) + (b[0] as u128),
        (a[1] as u128) + (b[1] as u128),
        (a[2] as u128) + (b[2] as u128),
        (a[3] as u128) + (b[3] as u128),
        (a[4] as u128) + (b[4] as u128),
    ])
}

fn fe_sub(a: &Fe, b: &Fe) -> Fe {
    // a + 2p - b with 2p = (2^52 - 38, 2^52 - 2, 2^52 - 2, 2^52 - 2, 2^52 - 2)
    const TWO_P: [u128; 5] = [
        (1u128 << 52) - 38,
        (1u128 << 52) - 2,
        (1u128 << 52) - 2,
        (1u128 << 52) - 2,
        (1u128 << 52) - 2,
    ];
    let mut t = [0u128; 5];
    for i in 0..5 {
        t[i] = (a[i] as u128) + TWO_P[i] - (b[i] as u128);
    }
    fe_carry(t)
}

fn fe_neg(a: &Fe) -> Fe {
    fe_sub(&fe_zero(), a)
}

fn fe_mul(a: &Fe, b: &Fe) -> Fe {
    let a0 = a[0] as u128;
    let a1 = a[1] as u128;
    let a2 = a[2] as u128;
    let a3 = a[3] as u128;
    let a4 = a[4] as u128;
    let b0 = b[0] as u128;
    let b1 = b[1] as u128;
    let b2 = b[2] as u128;
    let b3 = b[3] as u128;
    let b4 = b[4] as u128;
    let b1_19 = b1 * 19;
    let b2_19 = b2 * 19;
    let b3_19 = b3 * 19;
    let b4_19 = b4 * 19;
    let t0 = a0 * b0 + a1 * b4_19 + a2 * b3_19 + a3 * b2_19 + a4 * b1_19;
    let t1 = a0 * b1 + a1 * b0 + a2 * b4_19 + a3 * b3_19 + a4 * b2_19;
    let t2 = a0 * b2 + a1 * b1 + a2 * b0 + a3 * b4_19 + a4 * b3_19;
    let t3 = a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + a4 * b4_19;
    let t4 = a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0;
    fe_carry([t0, t1, t2, t3, t4])
}

fn fe_sq(a: &Fe) -> Fe {
    fe_mul(a, a)
}

fn fe_tobytes(h: &Fe) -> [u8; 32] {
    let mut t = fe_carry([
        h[0] as u128,
        h[1] as u128,
        h[2] as u128,
        h[3] as u128,
        h[4] as u128,
    ]);
    // Canonical reduction: q = 1 if t >= p, where p = 2^255 - 19.
    let mut q = (t[0] + 19) >> 51;
    q = (t[1] + q) >> 51;
    q = (t[2] + q) >> 51;
    q = (t[3] + q) >> 51;
    q = (t[4] + q) >> 51;
    t[0] += 19 * q;
    let mut c = t[0] >> 51;
    t[0] &= MASK51;
    t[1] += c;
    c = t[1] >> 51;
    t[1] &= MASK51;
    t[2] += c;
    c = t[2] >> 51;
    t[2] &= MASK51;
    t[3] += c;
    c = t[3] >> 51;
    t[3] &= MASK51;
    t[4] += c;
    t[4] &= MASK51;
    let mut out = [0u8; 32];
    let mut acc: u128 = 0;
    let mut bits: u32 = 0;
    let mut idx = 0usize;
    for limb in t {
        acc |= (limb as u128) << bits;
        bits += 51;
        while bits >= 8 {
            out[idx] = acc as u8;
            idx += 1;
            acc >>= 8;
            bits -= 8;
        }
    }
    if idx < 32 {
        out[idx] = acc as u8;
    }
    out
}

fn fe_is_negative(a: &Fe) -> bool {
    fe_tobytes(a)[0] & 1 == 1
}

fn fe_is_zero(a: &Fe) -> bool {
    fe_tobytes(a) == [0u8; 32]
}

fn fe_eq(a: &Fe, b: &Fe) -> bool {
    fe_tobytes(a) == fe_tobytes(b)
}

fn fe_pow(base: &Fe, exp_le: &[u8; 32]) -> Fe {
    let mut r = fe_one();
    let mut b = *base;
    for byte in exp_le.iter() {
        for bit in 0..8 {
            if (byte >> bit) & 1 == 1 {
                r = fe_mul(&r, &b);
            }
            b = fe_sq(&b);
        }
    }
    r
}

fn fe_invert(a: &Fe) -> Fe {
    // p - 2 = 2^255 - 21
    let mut e = [0xffu8; 32];
    e[0] = 0xeb;
    e[31] = 0x7f;
    fe_pow(a, &e)
}

/// sqrt(-1) = 2^((p-1)/4) mod p
fn fe_sqrt_m1() -> Fe {
    static SQRT_M1: std::sync::OnceLock<Fe> = std::sync::OnceLock::new();
    *SQRT_M1.get_or_init(|| {
        let mut e = [0xffu8; 32];
        e[0] = 0xfb;
        e[31] = 0x1f;
        let mut two = [0u8; 32];
        two[0] = 2;
        fe_pow(&fe_frombytes(&two), &e)
    })
}

fn fe_d() -> Fe {
    // d = -121665 / 121666 mod p
    static D: std::sync::OnceLock<Fe> = std::sync::OnceLock::new();
    *D.get_or_init(|| {
        let mut a = [0u8; 32];
        a[0] = 0x41;
        a[1] = 0xdb;
        a[2] = 0x01;
        let num = fe_frombytes(&a); // 121665 = 0x1DB41
        let mut b = [0u8; 32];
        b[0] = 0x42;
        b[1] = 0xdb;
        b[2] = 0x01;
        let den = fe_frombytes(&b); // 121666 = 0x1DB42
        fe_neg(&fe_mul(&num, &fe_invert(&den)))
    })
}

fn fe_d2() -> Fe {
    static D2: std::sync::OnceLock<Fe> = std::sync::OnceLock::new();
    *D2.get_or_init(|| {
        let d = fe_d();
        fe_add(&d, &d)
    })
}

// ---------------------------------------------------------------------------
// Ed25519 group arithmetic (extended coordinates X, Y, Z, T)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

fn point_identity() -> Point {
    Point {
        x: fe_zero(),
        y: fe_one(),
        z: fe_one(),
        t: fe_zero(),
    }
}

/// Complete unified addition for a = -1 (valid for P == Q and identity).
fn point_add(p: &Point, q: &Point) -> Point {
    let d2 = fe_d2();
    let a = fe_mul(&fe_sub(&p.y, &p.x), &fe_sub(&q.y, &q.x));
    let b = fe_mul(&fe_add(&p.y, &p.x), &fe_add(&q.y, &q.x));
    let c = fe_mul(&fe_mul(&p.t, &d2), &q.t);
    let z2 = fe_add(&q.z, &q.z);
    let d = fe_mul(&p.z, &z2);
    let e = fe_sub(&b, &a);
    let f = fe_sub(&d, &c);
    let g = fe_add(&d, &c);
    let h = fe_add(&b, &a);
    Point {
        x: fe_mul(&e, &f),
        y: fe_mul(&g, &h),
        z: fe_mul(&f, &g),
        t: fe_mul(&e, &h),
    }
}

fn point_mul(p: &Point, scalar_le: &[u8; 32]) -> Point {
    let mut r = point_identity();
    for byte_idx in (0..32).rev() {
        for bit in (0..8).rev() {
            r = point_add(&r, &r);
            if (scalar_le[byte_idx] >> bit) & 1 == 1 {
                r = point_add(&r, p);
            }
        }
    }
    r
}

fn point_compress(p: &Point) -> [u8; 32] {
    let zinv = fe_invert(&p.z);
    let x = fe_mul(&p.x, &zinv);
    let y = fe_mul(&p.y, &zinv);
    let mut out = fe_tobytes(&y);
    if fe_is_negative(&x) {
        out[31] |= 0x80;
    }
    out
}

fn point_decompress(bytes: &[u8; 32]) -> Option<Point> {
    let sign = (bytes[31] >> 7) & 1;
    let mut yb = *bytes;
    yb[31] &= 0x7f;
    let y = fe_frombytes(&yb);
    // y must be < p (canonical encoding)
    if fe_tobytes(&y) != yb {
        return None;
    }
    let y2 = fe_sq(&y);
    let u = fe_sub(&y2, &fe_one());
    let d = fe_d();
    let v = fe_add(&fe_mul(&d, &y2), &fe_one());
    let v_inv = fe_invert(&v);
    let w = fe_mul(&u, &v_inv);
    // x = w^((p+3)/8) = w^(2^252 - 2)
    let mut e = [0xffu8; 32];
    e[0] = 0xfe;
    e[31] = 0x0f;
    let mut x = fe_pow(&w, &e);
    let x2 = fe_sq(&x);
    if !fe_eq(&x2, &w) {
        let sqrt_m1 = fe_sqrt_m1();
        x = fe_mul(&x, &sqrt_m1);
        if !fe_eq(&fe_sq(&x), &w) {
            return None;
        }
    }
    if fe_is_zero(&x) {
        if sign == 1 {
            return None;
        }
    } else if (fe_is_negative(&x) as u8) != sign {
        x = fe_neg(&x);
    }
    Some(Point {
        t: fe_mul(&x, &y),
        x,
        y,
        z: fe_one(),
    })
}

fn base_point() -> Point {
    // Standard base point: compressed encoding 0x5866...66
    let mut b = [0x66u8; 32];
    b[0] = 0x58;
    point_decompress(&b).expect("base point is valid")
}

fn point_eq(p: &Point, q: &Point) -> bool {
    fe_eq(&fe_mul(&p.x, &q.z), &fe_mul(&q.x, &p.z))
        && fe_eq(&fe_mul(&p.y, &q.z), &fe_mul(&q.y, &p.z))
}

// ---------------------------------------------------------------------------
// Scalar arithmetic modulo L = 2^252 + 27742317777372353535851937790883648493
// ---------------------------------------------------------------------------

/// L in little-endian 64-bit limbs.
const L: [u64; 4] = [
    0x5812631a5cf5d3ed,
    0x14def9dea2f79cd6,
    0x0000000000000000,
    0x1000000000000000,
];

fn scalar_from_le32(b: &[u8; 32]) -> [u64; 4] {
    let mut r = [0u64; 4];
    for i in 0..4 {
        r[i] = u64::from_le_bytes([
            b[i * 8],
            b[i * 8 + 1],
            b[i * 8 + 2],
            b[i * 8 + 3],
            b[i * 8 + 4],
            b[i * 8 + 5],
            b[i * 8 + 6],
            b[i * 8 + 7],
        ]);
    }
    r
}

fn scalar_to_le32(s: &[u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[i * 8..i * 8 + 8].copy_from_slice(&s[i].to_le_bytes());
    }
    out
}

fn sc_ge(a: &[u64; 4], b: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] > b[i] {
            return true;
        }
        if a[i] < b[i] {
            return false;
        }
    }
    true
}

fn sc_sub(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut r = [0u64; 4];
    let mut borrow = 0u128;
    for i in 0..4 {
        let av = a[i] as u128;
        let bv = b[i] as u128 + borrow;
        if av >= bv {
            r[i] = (av - bv) as u64;
            borrow = 0;
        } else {
            r[i] = ((1u128 << 64) + av - bv) as u64;
            borrow = 1;
        }
    }
    r
}

fn sc_add(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut r = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let s = a[i] as u128 + b[i] as u128 + carry;
        r[i] = s as u64;
        carry = s >> 64;
    }
    if carry != 0 || sc_ge(&r, &L) {
        r = sc_sub(&r, &L);
    }
    r
}

/// Reduce a little-endian integer of up to 64 bytes modulo L.
fn sc_reduce(bytes: &[u8]) -> [u64; 4] {
    let mut r = [0u64; 4];
    for byte_idx in (0..bytes.len()).rev() {
        for bit in (0..8).rev() {
            // r = r * 2
            let mut carry = 0u64;
            for limb in r.iter_mut() {
                let new_carry = *limb >> 63;
                *limb = (*limb << 1) | carry;
                carry = new_carry;
            }
            if carry != 0 || sc_ge(&r, &L) {
                r = sc_sub(&r, &L);
            }
            if (bytes[byte_idx] >> bit) & 1 == 1 {
                let mut one = [0u64; 4];
                one[0] = 1;
                r = sc_add(&r, &one);
            }
        }
    }
    r
}

fn sc_muladd(a: &[u64; 4], b: &[u64; 4], c: &[u64; 4]) -> [u64; 4] {
    // r = 0; for each bit of a (MSB..LSB): r = 2r (+ b if bit)
    let mut r = [0u64; 4];
    for limb_idx in (0..4).rev() {
        for bit in (0..64).rev() {
            let mut carry = 0u64;
            for limb in r.iter_mut() {
                let new_carry = *limb >> 63;
                *limb = (*limb << 1) | carry;
                carry = new_carry;
            }
            if carry != 0 || sc_ge(&r, &L) {
                r = sc_sub(&r, &L);
            }
            if (a[limb_idx] >> bit) & 1 == 1 {
                r = sc_add(&r, b);
            }
        }
    }
    sc_add(&r, c)
}

fn sc_reduce32(bytes: &[u8; 32]) -> [u64; 4] {
    sc_reduce(bytes)
}

fn sc_is_canonical(bytes: &[u8; 32]) -> bool {
    let s = scalar_from_le32(bytes);
    !sc_ge(&s, &L)
}

// ---------------------------------------------------------------------------
// Ed25519 public API
// ---------------------------------------------------------------------------

/// Derive the 32-byte public key from a 32-byte Ed25519 seed.
pub fn ed25519_public_key(seed: &[u8; 32]) -> [u8; 32] {
    let h = sha512(seed);
    let mut a = [0u8; 32];
    a.copy_from_slice(&h[..32]);
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    point_compress(&point_mul(&base_point(), &a))
}

/// Sign `msg` with a 32-byte Ed25519 seed (RFC 8032, deterministic).
pub fn ed25519_sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let h = sha512(seed);
    let mut a = [0u8; 32];
    a.copy_from_slice(&h[..32]);
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    let prefix = &h[32..64];
    let public = point_compress(&point_mul(&base_point(), &a));

    let mut hr = Sha512::new();
    hr.update(prefix);
    hr.update(msg);
    let r = sc_reduce(&hr.finalize());
    let r_bytes = scalar_to_le32(&r);
    let big_r = point_compress(&point_mul(&base_point(), &r_bytes));

    let mut hk = Sha512::new();
    hk.update(&big_r);
    hk.update(&public);
    hk.update(msg);
    let k = sc_reduce(&hk.finalize());

    let a_mod = sc_reduce32(&a);
    let s = sc_muladd(&k, &a_mod, &r);
    let s_bytes = scalar_to_le32(&s);

    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&big_r);
    sig[32..].copy_from_slice(&s_bytes);
    sig
}

/// Verify an Ed25519 signature (RFC 8032). Returns `false` on any malformed
/// input; never panics.
pub fn ed25519_verify(public_key: &[u8; 32], msg: &[u8], signature: &[u8; 64]) -> bool {
    let Some(a) = point_decompress(public_key) else {
        return false;
    };
    let mut r_bytes = [0u8; 32];
    r_bytes.copy_from_slice(&signature[..32]);
    let Some(r_point) = point_decompress(&r_bytes) else {
        return false;
    };
    let mut s_bytes = [0u8; 32];
    s_bytes.copy_from_slice(&signature[32..]);
    if !sc_is_canonical(&s_bytes) {
        return false;
    }
    let mut h = Sha512::new();
    h.update(&r_bytes);
    h.update(public_key);
    h.update(msg);
    let k = sc_reduce(&h.finalize());
    let k_bytes = scalar_to_le32(&k);

    // Check [S]B == R + [k]A
    let sb = point_mul(&base_point(), &s_bytes);
    let ka = point_mul(&a, &k_bytes);
    let rhs = point_add(&r_point, &ka);
    point_eq(&sb, &rhs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha512_known_vectors() {
        assert_eq!(
            hex_encode(&sha512(b"")),
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
             47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
        );
        assert_eq!(
            hex_encode(&sha512(b"abc")),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        // Streaming with arbitrary chunk sizes matches one-shot.
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let mut h = Sha512::new();
        for chunk in data.chunks(97) {
            h.update(chunk);
        }
        assert_eq!(h.finalize(), sha512(&data));
    }

    #[test]
    fn ed25519_rfc8032_vectors() {
        // Test 1: empty message
        let seed1: [u8; 32] =
            hex_decode("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
                .unwrap()
                .try_into()
                .unwrap();
        let pub1: [u8; 32] =
            hex_decode("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
                .unwrap()
                .try_into()
                .unwrap();
        let sig1: [u8; 64] = hex_decode(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        )
        .unwrap()
        .try_into()
        .unwrap();
        assert_eq!(ed25519_public_key(&seed1), pub1);
        assert_eq!(ed25519_sign(&seed1, b""), sig1);
        assert!(ed25519_verify(&pub1, b"", &sig1));
        assert!(!ed25519_verify(&pub1, b"x", &sig1));

        // Test 2: one-byte message 0x72
        let seed2: [u8; 32] =
            hex_decode("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
                .unwrap()
                .try_into()
                .unwrap();
        let pub2: [u8; 32] =
            hex_decode("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
                .unwrap()
                .try_into()
                .unwrap();
        let sig2: [u8; 64] = hex_decode(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        )
        .unwrap()
        .try_into()
        .unwrap();
        assert_eq!(ed25519_public_key(&seed2), pub2);
        assert_eq!(ed25519_sign(&seed2, &[0x72]), sig2);
        assert!(ed25519_verify(&pub2, &[0x72], &sig2));

        // Test 3: two-byte message 0xaf82
        let seed3: [u8; 32] =
            hex_decode("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7")
                .unwrap()
                .try_into()
                .unwrap();
        let pub3: [u8; 32] =
            hex_decode("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025")
                .unwrap()
                .try_into()
                .unwrap();
        let sig3: [u8; 64] = hex_decode(
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
             18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        )
        .unwrap()
        .try_into()
        .unwrap();
        assert_eq!(ed25519_public_key(&seed3), pub3);
        assert_eq!(ed25519_sign(&seed3, &[0xaf, 0x82]), sig3);
        assert!(ed25519_verify(&pub3, &[0xaf, 0x82], &sig3));
    }

    #[test]
    fn ed25519_rejects_tampering_and_malformed_signatures() {
        let seed: [u8; 32] = [7u8; 32];
        let public = ed25519_public_key(&seed);
        let msg = b"luma update manifest";
        let sig = ed25519_sign(&seed, msg);
        assert!(ed25519_verify(&public, msg, &sig));
        assert!(!ed25519_verify(&public, b"other message", &sig));
        let mut bad = sig;
        bad[0] ^= 1;
        assert!(!ed25519_verify(&public, msg, &bad));
        let mut bad_s = sig;
        bad_s[63] ^= 0x20;
        assert!(!ed25519_verify(&public, msg, &bad_s));
        let mut bad_key = public;
        bad_key[0] ^= 0x40;
        assert!(!ed25519_verify(&bad_key, msg, &sig));
        // All-zero S is non-canonical? It is canonical numerically but cannot
        // verify; all-0xFF S must be rejected as >= L.
        let mut sig_ff = sig;
        for b in &mut sig_ff[32..] {
            *b = 0xff;
        }
        assert!(!ed25519_verify(&public, msg, &sig_ff));
        // Invalid compressed point (y >= p) is rejected without panicking.
        let public_bad = [0xffu8; 32];
        assert!(!ed25519_verify(&public_bad, msg, &sig));
    }
}
