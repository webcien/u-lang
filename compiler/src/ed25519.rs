// ed25519.rs — Pure-Rust RFC 8032 Ed25519 signature implementation
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Zero external dependencies, zero `unsafe`. Includes a self-contained
// FIPS 180-4 SHA-512 helper, arithmetic in GF(2^255 - 19) using 5x51-bit limbs,
// extended twisted Edwards coordinates, scalar reduction mod L, and strict
// canonical encoding checks (y < p and S < L).

/// Decode a fixed-length ASCII hex string into a byte array.
pub fn decode_hex_fixed<const N: usize>(hex: &str) -> Result<[u8; N], String> {
    if hex.len() != N * 2 {
        return Err(format!(
            "expected {} ASCII hex characters ({} bytes), got {}",
            N * 2,
            N,
            hex.len()
        ));
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid ASCII hex digit: {:?}", b as char)),
    }
}

// ============================================================================
// FIPS 180-4 SHA-512
// ============================================================================

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];

fn sha512(input: &[u8]) -> [u8; 64] {
    let mut h: [u64; 8] = [
        0x6a09e667f3bcc908,
        0xbb67ae8584caa73b,
        0x3c6ef372fe94f82b,
        0xa54ff53a5f1d36f1,
        0x510e527fade682d1,
        0x9b05688c2b3e6c1f,
        0x1f83d9abfb41bd6b,
        0x5be0cd19137e2179,
    ];

    let bit_len = (input.len() as u128).wrapping_mul(8);
    let mut padded = Vec::with_capacity(input.len() + 128);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 128 != 112 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(128) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            let j = i * 8;
            w[i] = u64::from_be_bytes([
                block[j],
                block[j + 1],
                block[j + 2],
                block[j + 3],
                block[j + 4],
                block[j + 5],
                block[j + 6],
                block[j + 7],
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

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA512_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 64];
    for (i, word) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha512_two(a: &[u8], b: &[u8]) -> [u8; 64] {
    let mut buf = Vec::with_capacity(a.len() + b.len());
    buf.extend_from_slice(a);
    buf.extend_from_slice(b);
    sha512(&buf)
}

fn sha512_three(a: &[u8], b: &[u8], c: &[u8]) -> [u8; 64] {
    let mut buf = Vec::with_capacity(a.len() + b.len() + c.len());
    buf.extend_from_slice(a);
    buf.extend_from_slice(b);
    buf.extend_from_slice(c);
    sha512(&buf)
}

// ============================================================================
// Field Arithmetic mod p = 2^255 - 19 (5 x 51-bit limbs, all limbs < 2^51)
// ============================================================================

const LIMB_MASK: u64 = (1u64 << 51) - 1;
const LIMB_MASK_128: u128 = LIMB_MASK as u128;

/// Limbs of `2 * p`, used for underflow-free subtraction.
const TWO_P: [u64; 5] = [
    (1u64 << 52) - 38,
    (1u64 << 52) - 2,
    (1u64 << 52) - 2,
    (1u64 << 52) - 2,
    (1u64 << 52) - 2,
];

#[derive(Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Fe = Fe([0, 0, 0, 0, 0]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    fn from_u64(v: u64) -> Fe {
        Fe([v & LIMB_MASK, v >> 51, 0, 0, 0])
    }

    fn reduce_128(mut t: [u128; 5]) -> Fe {
        for _ in 0..2 {
            let c0 = t[0] >> 51;
            t[0] &= LIMB_MASK_128;
            t[1] += c0;
            let c1 = t[1] >> 51;
            t[1] &= LIMB_MASK_128;
            t[2] += c1;
            let c2 = t[2] >> 51;
            t[2] &= LIMB_MASK_128;
            t[3] += c2;
            let c3 = t[3] >> 51;
            t[3] &= LIMB_MASK_128;
            t[4] += c3;
            let c4 = t[4] >> 51;
            t[4] &= LIMB_MASK_128;
            t[0] += c4 * 19;
        }
        // Final single pass guarantees every limb is strictly < 2^51.
        let mut c = t[0] >> 51;
        t[0] &= LIMB_MASK_128;
        for limb in t.iter_mut().skip(1) {
            *limb += c;
            c = *limb >> 51;
            *limb &= LIMB_MASK_128;
        }
        t[0] += c * 19;
        Fe([
            t[0] as u64,
            t[1] as u64,
            t[2] as u64,
            t[3] as u64,
            t[4] as u64,
        ])
    }

    fn add(self, other: Fe) -> Fe {
        Fe::reduce_128([
            self.0[0] as u128 + other.0[0] as u128,
            self.0[1] as u128 + other.0[1] as u128,
            self.0[2] as u128 + other.0[2] as u128,
            self.0[3] as u128 + other.0[3] as u128,
            self.0[4] as u128 + other.0[4] as u128,
        ])
    }

    fn sub(self, other: Fe) -> Fe {
        Fe::reduce_128([
            (self.0[0] + TWO_P[0] - other.0[0]) as u128,
            (self.0[1] + TWO_P[1] - other.0[1]) as u128,
            (self.0[2] + TWO_P[2] - other.0[2]) as u128,
            (self.0[3] + TWO_P[3] - other.0[3]) as u128,
            (self.0[4] + TWO_P[4] - other.0[4]) as u128,
        ])
    }

    fn neg(self) -> Fe {
        Fe::ZERO.sub(self)
    }

    fn mul(self, other: Fe) -> Fe {
        let a = [
            self.0[0] as u128,
            self.0[1] as u128,
            self.0[2] as u128,
            self.0[3] as u128,
            self.0[4] as u128,
        ];
        let b = [
            other.0[0] as u128,
            other.0[1] as u128,
            other.0[2] as u128,
            other.0[3] as u128,
            other.0[4] as u128,
        ];
        let b19 = [b[0], b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];

        let t0 = a[0] * b[0] + a[1] * b19[4] + a[2] * b19[3] + a[3] * b19[2] + a[4] * b19[1];
        let t1 = a[0] * b[1] + a[1] * b[0] + a[2] * b19[4] + a[3] * b19[3] + a[4] * b19[2];
        let t2 = a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b19[4] + a[4] * b19[3];
        let t3 = a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b19[4];
        let t4 = a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0];

        Fe::reduce_128([t0, t1, t2, t3, t4])
    }

    fn sq(self) -> Fe {
        self.mul(self)
    }

    /// Return the unique representative in `[0, p - 1]`.
    fn canonical(self) -> Fe {
        let mut q = [0u64; 5];
        let mut c = 19u64;
        for i in 0..5 {
            let v = self.0[i] + c;
            q[i] = v & LIMB_MASK;
            c = v >> 51;
        }
        // If c == 1, self >= 2^255 - 19, so q == self - p; otherwise keep self.
        let mask = 0u64.wrapping_sub(c);
        let mut out = [0u64; 5];
        for i in 0..5 {
            out[i] = (q[i] & mask) | (self.0[i] & !mask);
        }
        Fe(out)
    }

    fn to_bytes(self) -> [u8; 32] {
        let h = self.canonical().0;
        let mut out = [0u8; 32];
        let mut bit_pos = 0usize;
        for &limb in &h {
            let mut val = limb;
            let mut rem = 51usize;
            while rem > 0 {
                let byte_idx = bit_pos / 8;
                let bit_off = bit_pos % 8;
                let take = (8 - bit_off).min(rem);
                let mask = (1u64 << take) - 1;
                if byte_idx < 32 {
                    out[byte_idx] |= ((val & mask) as u8) << bit_off;
                }
                val >>= take;
                bit_pos += take;
                rem -= take;
            }
        }
        out
    }

    /// Decode a canonical field element in `[0, p - 1]`. Rejects values `>= p`.
    fn from_bytes_canonical(bytes: &[u8; 32]) -> Option<Fe> {
        if bytes[31] & 0x80 != 0 {
            return None;
        }
        let mut limbs = [0u64; 5];
        for bit_pos in 0..255usize {
            let bit = ((bytes[bit_pos / 8] >> (bit_pos % 8)) & 1) as u64;
            limbs[bit_pos / 51] |= bit << (bit_pos % 51);
        }
        // Reject non-canonical encodings >= p = 2^255 - 19.
        let mut c = 19u64;
        for limb in limbs {
            c = (limb + c) >> 51;
        }
        if c != 0 {
            return None;
        }
        Some(Fe(limbs))
    }

    fn eq_mod_p(self, other: Fe) -> bool {
        self.to_bytes() == other.to_bytes()
    }

    fn pow_bytes_le(self, exp: &[u8; 32]) -> Fe {
        let mut res = Fe::ONE;
        let mut base = self;
        for &byte in exp {
            for bit in 0..8 {
                if (byte >> bit) & 1 == 1 {
                    res = res.mul(base);
                }
                base = base.sq();
            }
        }
        res
    }

    fn invert(self) -> Fe {
        // p - 2 = 2^255 - 21
        let mut exp = [0xffu8; 32];
        exp[0] = 0xeb;
        exp[31] = 0x7f;
        self.pow_bytes_le(&exp)
    }

    fn pow_p_minus_5_div_8(self) -> Fe {
        // (p - 5) / 8 = 2^252 - 3
        let mut exp = [0xffu8; 32];
        exp[0] = 0xfd;
        exp[31] = 0x0f;
        self.pow_bytes_le(&exp)
    }
}

fn edwards_d() -> Fe {
    // d = -121665 / 121666 mod p
    Fe::from_u64(121665)
        .neg()
        .mul(Fe::from_u64(121666).invert())
}

fn sqrt_minus_one() -> Fe {
    // (p - 1) / 4 = 2^253 - 5
    let mut exp = [0xffu8; 32];
    exp[0] = 0xfb;
    exp[31] = 0x1f;
    Fe::from_u64(2).pow_bytes_le(&exp)
}

fn recover_x(y: Fe, sign: u8) -> Option<Fe> {
    let y2 = y.sq();
    let u = y2.sub(Fe::ONE);
    let v = edwards_d().mul(y2).add(Fe::ONE);

    let v3 = v.sq().mul(v);
    let v7 = v3.sq().mul(v);
    let mut x = u.mul(v3).mul(u.mul(v7).pow_p_minus_5_div_8());

    let vx2 = v.mul(x.sq());
    if vx2.eq_mod_p(u) {
        // Valid root.
    } else if vx2.eq_mod_p(u.neg()) {
        x = x.mul(sqrt_minus_one());
    } else {
        return None;
    }

    let x_bytes = x.to_bytes();
    let x_is_zero = x_bytes.iter().all(|&b| b == 0);
    if x_is_zero && sign == 1 {
        return None;
    }
    if (x_bytes[0] & 1) != sign {
        x = x.neg();
    }
    Some(x)
}

// ============================================================================
// Extended Twisted Edwards Points (X, Y, Z, T) with X*Y = Z*T
// ============================================================================

#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl Point {
    const IDENTITY: Point = Point {
        x: Fe::ZERO,
        y: Fe::ONE,
        z: Fe::ONE,
        t: Fe::ZERO,
    };

    fn base() -> Point {
        let y = Fe::from_u64(4).mul(Fe::from_u64(5).invert());
        let x = recover_x(y, 0).expect("Ed25519 base point must exist");
        Point {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        }
    }

    fn add(self, other: Point) -> Point {
        let d2 = edwards_d().add(edwards_d());
        let a = self.y.sub(self.x).mul(other.y.sub(other.x));
        let b = self.y.add(self.x).mul(other.y.add(other.x));
        let c = self.t.mul(d2).mul(other.t);
        let d = self.z.add(self.z).mul(other.z);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Point {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn double(self) -> Point {
        let a = self.x.sq();
        let b = self.y.sq();
        let z2 = self.z.sq();
        let c = z2.add(z2);
        let h = a.add(b);
        let e = h.sub(self.x.add(self.y).sq());
        let g = a.sub(b);
        let f = c.add(g);
        Point {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn scalar_mul(self, scalar: &[u8; 32]) -> Point {
        let mut acc = Point::IDENTITY;
        for byte_idx in (0..32).rev() {
            for bit in (0..8).rev() {
                acc = acc.double();
                if (scalar[byte_idx] >> bit) & 1 == 1 {
                    acc = acc.add(self);
                }
            }
        }
        acc
    }

    fn encode(self) -> [u8; 32] {
        let z_inv = self.z.invert();
        let x = self.x.mul(z_inv);
        let y = self.y.mul(z_inv);
        let mut out = y.to_bytes();
        out[31] |= (x.to_bytes()[0] & 1) << 7;
        out
    }

    fn decode(bytes: &[u8; 32]) -> Option<Point> {
        let sign = (bytes[31] >> 7) & 1;
        let mut y_bytes = *bytes;
        y_bytes[31] &= 0x7f;
        let y = Fe::from_bytes_canonical(&y_bytes)?;
        let x = recover_x(y, sign)?;
        Some(Point {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        })
    }

    fn eq_projective(self, other: Point) -> bool {
        self.x.mul(other.z).eq_mod_p(other.x.mul(self.z))
            && self.y.mul(other.z).eq_mod_p(other.y.mul(self.z))
    }
}

// ============================================================================
// Scalar Arithmetic mod L = 2^252 + 27742317777372353535851937790883648493
// ============================================================================

/// Group order `L` in little-endian bytes.
const L_BYTES: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58,
    0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];

fn scalar_is_canonical(s: &[u8; 32]) -> bool {
    for i in (0..32).rev() {
        if s[i] < L_BYTES[i] {
            return true;
        }
        if s[i] > L_BYTES[i] {
            return false;
        }
    }
    // Equal to L is non-canonical.
    false
}

fn scalar_reduce_512(input: &[u8; 64]) -> [u8; 32] {
    // 33-byte little-endian accumulator prevents overflow when shifting left by 1.
    let mut rem = [0u8; 33];
    for byte_idx in (0..64).rev() {
        for bit in (0..8).rev() {
            let mut carry = (input[byte_idx] >> bit) & 1;
            for r in rem.iter_mut() {
                let next = (*r << 1) | carry;
                carry = *r >> 7;
                *r = next;
            }
            // If rem >= L, subtract L.
            let mut ge = true;
            if rem[32] == 0 {
                for i in (0..32).rev() {
                    if rem[i] > L_BYTES[i] {
                        break;
                    }
                    if rem[i] < L_BYTES[i] {
                        ge = false;
                        break;
                    }
                }
            }
            if ge {
                let mut borrow = 0i16;
                for i in 0..32 {
                    let diff = rem[i] as i16 - L_BYTES[i] as i16 - borrow;
                    if diff < 0 {
                        rem[i] = (diff + 256) as u8;
                        borrow = 1;
                    } else {
                        rem[i] = diff as u8;
                        borrow = 0;
                    }
                }
                rem[32] = (rem[32] as i16 - borrow) as u8;
            }
        }
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&rem[..32]);
    out
}

fn scalar_mul_add(a: &[u8; 32], b: &[u8; 32], c: &[u8; 32]) -> [u8; 32] {
    let mut wide = [0u32; 64];
    for i in 0..32 {
        let mut carry = 0u32;
        for j in 0..32 {
            let cur = wide[i + j] + (a[i] as u32) * (b[j] as u32) + carry;
            wide[i + j] = cur & 0xff;
            carry = cur >> 8;
        }
        wide[i + 32] += carry;
    }
    let mut carry = 0u32;
    for i in 0..32 {
        let cur = wide[i] + c[i] as u32 + carry;
        wide[i] = cur & 0xff;
        carry = cur >> 8;
    }
    for byte in wide.iter_mut().skip(32) {
        if carry == 0 {
            break;
        }
        let cur = *byte + carry;
        *byte = cur & 0xff;
        carry = cur >> 8;
    }
    let mut prod = [0u8; 64];
    for i in 0..64 {
        prod[i] = wide[i] as u8;
    }
    scalar_reduce_512(&prod)
}

fn clamp_scalar(mut s: [u8; 32]) -> [u8; 32] {
    s[0] &= 248;
    s[31] &= 127;
    s[31] |= 64;
    s
}

// ============================================================================
// Public Ed25519 API (RFC 8032 §5.1)
// ============================================================================

/// Derive the 32-byte Ed25519 public key corresponding to a 32-byte secret seed.
pub fn public_key_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    let h = sha512(seed);
    let mut a = [0u8; 32];
    a.copy_from_slice(&h[..32]);
    let a = clamp_scalar(a);
    Point::base().scalar_mul(&a).encode()
}

/// Sign `message` with a 32-byte Ed25519 secret seed per RFC 8032 §5.1.6.
pub fn sign(seed: &[u8; 32], message: &[u8]) -> [u8; 64] {
    let h = sha512(seed);
    let mut a = [0u8; 32];
    a.copy_from_slice(&h[..32]);
    let a = clamp_scalar(a);
    let prefix = &h[32..64];

    let base = Point::base();
    let pub_key = base.scalar_mul(&a).encode();

    let r = scalar_reduce_512(&sha512_two(prefix, message));
    let r_enc = base.scalar_mul(&r).encode();

    let k = scalar_reduce_512(&sha512_three(&r_enc, &pub_key, message));
    let s = scalar_mul_add(&k, &a, &r);

    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&r_enc);
    sig[32..].copy_from_slice(&s);
    sig
}

/// Verify an Ed25519 signature per RFC 8032 §5.1.7 with strict canonical checks.
///
/// Rejects non-canonical `S >= L` (malleability) and non-canonical `R`/`A` encodings (`y >= p`).
pub fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let mut r_bytes = [0u8; 32];
    r_bytes.copy_from_slice(&signature[..32]);
    let mut s_bytes = [0u8; 32];
    s_bytes.copy_from_slice(&signature[32..]);

    if !scalar_is_canonical(&s_bytes) {
        return false;
    }

    let Some(a_point) = Point::decode(public_key) else {
        return false;
    };
    let Some(r_point) = Point::decode(&r_bytes) else {
        return false;
    };

    let k = scalar_reduce_512(&sha512_three(&r_bytes, public_key, message));
    let lhs = Point::base().scalar_mul(&s_bytes);
    let rhs = r_point.add(a_point.scalar_mul(&k));
    lhs.eq_projective(rhs)
}

// ============================================================================
// Unit Tests (RFC 8032 §7.1 vectors + negative/canonical checks)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base_point_encoding() {
        let expected: [u8; 32] =
            decode_hex_fixed("5866666666666666666666666666666666666666666666666666666666666666")
                .unwrap();
        assert_eq!(Point::base().encode(), expected);
    }

    #[test]
    fn test_rfc8032_section_7_1_vectors() {
        // TEST 1 (empty message)
        let seed1: [u8; 32] =
            decode_hex_fixed("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
                .unwrap();
        let pk1: [u8; 32] =
            decode_hex_fixed("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
                .unwrap();
        let sig1: [u8; 64] = decode_hex_fixed(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        )
        .unwrap();
        assert_eq!(public_key_from_seed(&seed1), pk1);
        assert_eq!(sign(&seed1, b""), sig1);
        assert!(verify(&pk1, b"", &sig1));

        // TEST 2 (message: 0x72)
        let seed2: [u8; 32] =
            decode_hex_fixed("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
                .unwrap();
        let pk2: [u8; 32] =
            decode_hex_fixed("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
                .unwrap();
        let sig2: [u8; 64] = decode_hex_fixed(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        )
        .unwrap();
        assert_eq!(public_key_from_seed(&seed2), pk2);
        assert_eq!(sign(&seed2, &[0x72]), sig2);
        assert!(verify(&pk2, &[0x72], &sig2));

        // TEST 3 (message: 0xaf82)
        let seed3: [u8; 32] =
            decode_hex_fixed("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7")
                .unwrap();
        let pk3: [u8; 32] =
            decode_hex_fixed("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025")
                .unwrap();
        let sig3: [u8; 64] = decode_hex_fixed(
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
             18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        )
        .unwrap();
        assert_eq!(public_key_from_seed(&seed3), pk3);
        assert_eq!(sign(&seed3, &[0xaf, 0x82]), sig3);
        assert!(verify(&pk3, &[0xaf, 0x82], &sig3));
    }

    #[test]
    fn test_negative_and_non_canonical_rejections() {
        let seed: [u8; 32] =
            decode_hex_fixed("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7")
                .unwrap();
        let msg = [0xaf, 0x82];
        let pk = public_key_from_seed(&seed);
        let sig = sign(&seed, &msg);
        assert!(verify(&pk, &msg, &sig));

        // 1. Flipped signature byte.
        let mut bad_sig = sig;
        bad_sig[0] ^= 0x01;
        assert!(!verify(&pk, &msg, &bad_sig));
        let mut bad_sig2 = sig;
        bad_sig2[63] ^= 0x01;
        assert!(!verify(&pk, &msg, &bad_sig2));

        // 2. Flipped message byte.
        let mut bad_msg = msg;
        bad_msg[1] ^= 0x01;
        assert!(!verify(&pk, &bad_msg, &sig));

        // 3. Flipped public key byte.
        let mut bad_pk = pk;
        bad_pk[0] ^= 0x01;
        assert!(!verify(&bad_pk, &msg, &sig));

        // 4. Non-canonical S >= L (malleated signature: S' = S + L).
        let mut malleable_sig = sig;
        let mut carry = 0u16;
        for i in 0..32 {
            let sum = malleable_sig[32 + i] as u16 + L_BYTES[i] as u16 + carry;
            malleable_sig[32 + i] = (sum & 0xff) as u8;
            carry = sum >> 8;
        }
        assert_eq!(carry, 0);
        assert!(!verify(&pk, &msg, &malleable_sig));

        // S == L explicitly rejected.
        let mut s_eq_l = sig;
        s_eq_l[32..].copy_from_slice(&L_BYTES);
        assert!(!verify(&pk, &msg, &s_eq_l));

        // 5. Non-canonical R (y = p = 2^255 - 19 >= p).
        let mut p_bytes = [0xffu8; 32];
        p_bytes[0] = 0xed;
        p_bytes[31] = 0x7f;
        assert!(Point::decode(&p_bytes).is_none());
        let mut non_canon_r = sig;
        non_canon_r[..32].copy_from_slice(&p_bytes);
        assert!(!verify(&pk, &msg, &non_canon_r));

        // Also reject non-canonical public key A (y >= p).
        assert!(!verify(&p_bytes, &msg, &sig));
    }

    #[test]
    fn test_decode_hex_fixed_validation() {
        assert_eq!(decode_hex_fixed::<2>("0aFF").unwrap(), [0x0a, 0xff]);
        assert!(decode_hex_fixed::<2>("0a").is_err());
        assert!(decode_hex_fixed::<2>("0a0011").is_err());
        assert!(decode_hex_fixed::<2>("0aGG").is_err());
    }
}
