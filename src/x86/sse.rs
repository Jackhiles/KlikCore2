//! The SSE and SSE2 instructions compilers use: scalar and packed floating point, integer
//! lanes, moves, shuffles and conversions.

use super::cpu::{Cpu, Operand, Prefix};
use super::mem::Mem;
use super::Fault;

type R<T> = Result<T, Fault>;

fn lanes32(v: u128) -> [u32; 4] {
    std::array::from_fn(|i| (v >> (i * 32)) as u32)
}
fn from32(l: [u32; 4]) -> u128 {
    l.iter().enumerate().fold(0, |a, (i, &x)| a | (x as u128) << (i * 32))
}
fn lanes64(v: u128) -> [u64; 2] {
    [v as u64, (v >> 64) as u64]
}
fn from64(l: [u64; 2]) -> u128 {
    l[0] as u128 | (l[1] as u128) << 64
}

fn map8(a: u128, b: u128, f: impl Fn(u8, u8) -> u8) -> u128 {
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    u128::from_le_bytes(std::array::from_fn(|i| f(a[i], b[i])))
}
fn map16(a: u128, b: u128, f: impl Fn(u16, u16) -> u16) -> u128 {
    (0..8).fold(0, |o, i| o | (f((a >> (i * 16)) as u16, (b >> (i * 16)) as u16) as u128) << (i * 16))
}
fn map32(a: u128, b: u128, f: impl Fn(u32, u32) -> u32) -> u128 {
    let (a, b) = (lanes32(a), lanes32(b));
    from32(std::array::from_fn(|i| f(a[i], b[i])))
}
fn map64(a: u128, b: u128, f: impl Fn(u64, u64) -> u64) -> u128 {
    let (a, b) = (lanes64(a), lanes64(b));
    from64(std::array::from_fn(|i| f(a[i], b[i])))
}

/// Interleave the low (or high) halves of two registers, `w` bytes at a time.
fn unpack(a: u128, b: u128, w: usize, high: bool) -> u128 {
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    let from = if high { 8 } else { 0 };
    let mut o = [0; 16];
    for k in 0..8 / w {
        o[2 * k * w..(2 * k + 1) * w].copy_from_slice(&a[from + k * w..from + (k + 1) * w]);
        o[(2 * k + 1) * w..(2 * k + 2) * w].copy_from_slice(&b[from + k * w..from + (k + 1) * w]);
    }
    u128::from_le_bytes(o)
}

/// min / max give the second operand when either is not a number, or both are zero.
fn arith64(op: u8, a: f64, b: f64) -> f64 {
    match op {
        0x51 => b.sqrt(),
        0x58 => a + b,
        0x59 => a * b,
        0x5c => a - b,
        0x5d => if a < b { a } else { b },
        0x5e => a / b,
        _ => if a > b { a } else { b },
    }
}
fn arith32(op: u8, a: f32, b: f32) -> f32 {
    match op {
        0x51 => b.sqrt(),
        0x52 => 1.0 / b.sqrt(),
        0x53 => 1.0 / b,
        0x58 => a + b,
        0x59 => a * b,
        0x5c => a - b,
        0x5d => if a < b { a } else { b },
        0x5e => a / b,
        _ => if a > b { a } else { b },
    }
}

fn compare(kind: u8, a: f64, b: f64) -> bool {
    let r = match kind & 3 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        _ => a.is_nan() || b.is_nan(),
    };
    r != (kind & 4 != 0)
}

fn to_i32(v: f64) -> u32 {
    // Out of range (or not a number): the "indefinite" value.
    if v > -2147483649.0 && v < 2147483648.0 { v as i32 as u32 } else { 0x8000_0000 }
}

fn shift_lanes(v: u128, w: u32, op: u8, n: u64) -> u128 {
    let lanes = 128 / w;
    let mask = (1u128 << w) - 1;
    (0..lanes).fold(0, |o, i| {
        let x = (v >> (i * w) & mask) as u64;
        let r = match op {
            2 => if n >= w as u64 { 0 } else { x >> n },
            4 => {
                let s = (x << (64 - w)) as i64 >> (64 - w);
                (s >> n.min(w as u64 - 1)) as u64
            }
            _ => if n >= w as u64 { 0 } else { x << n },
        };
        o | (r as u128 & mask) << (i * w)
    })
}

impl Cpu {
    /// Read `bytes` of an xmm operand (zero-extended).
    fn xload(&self, m: &Mem, o: Operand, bytes: u8) -> R<u128> {
        Ok(match (o, bytes) {
            (Operand::Reg(i), 4) => self.xmm[i] as u32 as u128,
            (Operand::Reg(i), 8) => self.xmm[i] as u64 as u128,
            (Operand::Reg(i), _) => self.xmm[i],
            (Operand::Mem(a), 4) => m.r32(a)? as u128,
            (Operand::Mem(a), 8) => m.r64(a)? as u128,
            (Operand::Mem(a), _) => m.r128(a)?,
        })
    }

    fn set_low(&mut self, i: usize, bytes: u8, v: u128) {
        let mask = match bytes {
            4 => u32::MAX as u128,
            8 => u64::MAX as u128,
            _ => u128::MAX,
        };
        self.xmm[i] = self.xmm[i] & !mask | v & mask;
    }

    fn sse_round(&self, v: f64) -> f64 {
        match self.mxcsr >> 13 & 3 {
            0 => v.round_ties_even(),
            1 => v.floor(),
            2 => v.ceil(),
            _ => v.trunc(),
        }
    }

    pub(super) fn sse(&mut self, m: &mut Mem, op: u8, p: &Prefix, start: u32) -> R<()> {
        // The mandatory prefix picks the form: none (packed single), 66 (packed double /
        // integer), F3 (scalar single), F2 (scalar double).
        let form = match (p.rep, p.opsize) {
            (0xf3, _) => 0xf3,
            (0xf2, _) => 0xf2,
            (_, true) => 0x66,
            _ => 0u8,
        };
        let illegal = || Err(Fault::Illegal { at: start, what: format!("opcode 0f {op:02x} (form {form:02x})") });
        let (r, rm) = self.modrm(m, p)?;
        match (op, form) {
            (0x10, 0xf3 | 0xf2) => {
                let n = if form == 0xf3 { 4 } else { 8 };
                let v = self.xload(m, rm, n)?;
                match rm {
                    Operand::Reg(_) => self.set_low(r, n, v),
                    Operand::Mem(_) => self.xmm[r] = v,
                }
            }
            (0x10, _) | (0x28, _) | (0x6f, 0x66 | 0xf3) => self.xmm[r] = self.xload(m, rm, 16)?,
            (0x11, 0xf3 | 0xf2) => {
                let n = if form == 0xf3 { 4 } else { 8 };
                match rm {
                    Operand::Reg(i) => self.set_low(i, n, self.xmm[r]),
                    Operand::Mem(a) if n == 4 => m.w32(a, self.xmm[r] as u32)?,
                    Operand::Mem(a) => m.w64(a, self.xmm[r] as u64)?,
                }
            }
            (0x11, _) | (0x29, _) | (0x2b, _) | (0x7f, 0x66 | 0xf3) | (0xe7, 0x66) => match rm {
                Operand::Reg(i) => self.xmm[i] = self.xmm[r],
                Operand::Mem(a) => m.w128(a, self.xmm[r])?,
            },
            (0x12 | 0x16, 0 | 0x66) => {
                // movlps / movhps, and their register forms movhlps / movlhps.
                let v = match rm {
                    Operand::Reg(i) if op == 0x12 => self.xmm[i] >> 64,
                    _ => self.xload(m, rm, 8)?,
                };
                let old = lanes64(self.xmm[r]);
                self.xmm[r] = if op == 0x12 { from64([v as u64, old[1]]) } else { from64([old[0], v as u64]) };
            }
            (0x13 | 0x17, 0 | 0x66) => {
                let Operand::Mem(a) = rm else { return illegal() };
                m.w64(a, lanes64(self.xmm[r])[(op == 0x17) as usize])?;
            }
            (0x14 | 0x15, _) => {
                let b = self.xload(m, rm, 16)?;
                self.xmm[r] = unpack(self.xmm[r], b, if form == 0x66 { 8 } else { 4 }, op == 0x15);
            }
            (0x2a, 0xf2 | 0xf3) => {
                let v = self.load(m, rm, 4)? as i32;
                if form == 0xf2 {
                    self.set_low(r, 8, (v as f64).to_bits() as u128);
                } else {
                    self.set_low(r, 4, (v as f32).to_bits() as u128);
                }
            }
            (0x2c | 0x2d, 0xf2 | 0xf3) => {
                let v = if form == 0xf2 {
                    f64::from_bits(self.xload(m, rm, 8)? as u64)
                } else {
                    f32::from_bits(self.xload(m, rm, 4)? as u32) as f64
                };
                self.r[r] = to_i32(if op == 0x2c { v } else { self.sse_round(v) });
            }
            (0x2e | 0x2f, _) => {
                let (a, b) = if form == 0x66 {
                    (f64::from_bits(self.xmm[r] as u64), f64::from_bits(self.xload(m, rm, 8)? as u64))
                } else {
                    (f32::from_bits(self.xmm[r] as u32) as f64, f32::from_bits(self.xload(m, rm, 4)? as u32) as f64)
                };
                self.compare_flags(a, b);
            }
            (0x50, _) => {
                let Operand::Reg(i) = rm else { return illegal() };
                self.r[r] = if form == 0x66 {
                    lanes64(self.xmm[i]).iter().enumerate().fold(0, |o, (k, v)| o | ((v >> 63) as u32) << k)
                } else {
                    lanes32(self.xmm[i]).iter().enumerate().fold(0, |o, (k, v)| o | (v >> 31) << k)
                };
            }
            (0x51..=0x53 | 0x58 | 0x59 | 0x5c..=0x5f, _) => {
                let a = self.xmm[r];
                match form {
                    0xf2 => {
                        let b = self.xload(m, rm, 8)?;
                        let v = arith64(op, f64::from_bits(a as u64), f64::from_bits(b as u64));
                        self.set_low(r, 8, v.to_bits() as u128);
                    }
                    0xf3 => {
                        let b = self.xload(m, rm, 4)?;
                        let v = arith32(op, f32::from_bits(a as u32), f32::from_bits(b as u32));
                        self.set_low(r, 4, v.to_bits() as u128);
                    }
                    0x66 => {
                        let b = self.xload(m, rm, 16)?;
                        self.xmm[r] = map64(a, b, |x, y| arith64(op, f64::from_bits(x), f64::from_bits(y)).to_bits());
                    }
                    _ => {
                        let b = self.xload(m, rm, 16)?;
                        self.xmm[r] = map32(a, b, |x, y| arith32(op, f32::from_bits(x), f32::from_bits(y)).to_bits());
                    }
                }
            }
            (0x54..=0x57, _) | (0xdb | 0xdf | 0xeb | 0xef, 0x66) => {
                let b = self.xload(m, rm, 16)?;
                let a = self.xmm[r];
                self.xmm[r] = match op {
                    0x54 | 0xdb => a & b,
                    0x55 | 0xdf => !a & b,
                    0x56 | 0xeb => a | b,
                    _ => a ^ b,
                };
            }
            (0x5a, _) => match form {
                0xf2 => {
                    let v = f64::from_bits(self.xload(m, rm, 8)? as u64) as f32;
                    self.set_low(r, 4, v.to_bits() as u128);
                }
                0xf3 => {
                    let v = f32::from_bits(self.xload(m, rm, 4)? as u32) as f64;
                    self.set_low(r, 8, v.to_bits() as u128);
                }
                0x66 => {
                    let b = lanes64(self.xload(m, rm, 16)?).map(|v| (f64::from_bits(v) as f32).to_bits());
                    self.xmm[r] = from32([b[0], b[1], 0, 0]);
                }
                _ => {
                    let b = lanes32(self.xload(m, rm, 8)?).map(|v| (f32::from_bits(v) as f64).to_bits());
                    self.xmm[r] = from64([b[0], b[1]]);
                }
            },
            (0x5b, _) => {
                let b = self.xload(m, rm, 16)?;
                self.xmm[r] = map32(b, 0, |v, _| match form {
                    0 => (v as i32 as f32).to_bits(),
                    0xf3 => to_i32(f32::from_bits(v) as f64),
                    _ => to_i32(self.sse_round(f32::from_bits(v) as f64)),
                });
            }
            (0xe6, 0xf3) => {
                let b = lanes32(self.xload(m, rm, 8)?);
                self.xmm[r] = from64([(b[0] as i32 as f64).to_bits(), (b[1] as i32 as f64).to_bits()]);
            }
            (0xe6, 0x66 | 0xf2) => {
                let b = lanes64(self.xload(m, rm, 16)?).map(f64::from_bits);
                let f = |v: f64| to_i32(if form == 0x66 { v } else { self.sse_round(v) });
                self.xmm[r] = from32([f(b[0]), f(b[1]), 0, 0]);
            }
            (0x60..=0x62 | 0x68..=0x6a | 0x6c | 0x6d, 0x66) => {
                let b = self.xload(m, rm, 16)?;
                let w = match op {
                    0x60 | 0x68 => 1,
                    0x61 | 0x69 => 2,
                    0x62 | 0x6a => 4,
                    _ => 8,
                };
                self.xmm[r] = unpack(self.xmm[r], b, w, matches!(op, 0x68..=0x6a | 0x6d));
            }
            (0x63 | 0x67 | 0x6b, 0x66) => {
                // Pack to half the width, saturating.
                let (a, b) = (self.xmm[r], self.xload(m, rm, 16)?);
                let mut o = [0u8; 16];
                for (k, v) in [a, b].into_iter().enumerate() {
                    if op == 0x6b {
                        for (i, x) in lanes32(v).into_iter().enumerate() {
                            let s = (x as i32).clamp(-32768, 32767) as i16;
                            o[k * 8 + i * 2..k * 8 + i * 2 + 2].copy_from_slice(&s.to_le_bytes());
                        }
                    } else {
                        for i in 0..8 {
                            let x = (v >> (i * 16)) as u16 as i16;
                            o[k * 8 + i] = if op == 0x63 { x.clamp(-128, 127) as i8 as u8 } else { x.clamp(0, 255) as u8 };
                        }
                    }
                }
                self.xmm[r] = u128::from_le_bytes(o);
            }
            (0x64..=0x66 | 0x74..=0x76, 0x66) => {
                let (a, b) = (self.xmm[r], self.xload(m, rm, 16)?);
                self.xmm[r] = match op {
                    0x64 => map8(a, b, |x, y| if x as i8 > y as i8 { 255 } else { 0 }),
                    0x65 => map16(a, b, |x, y| if x as i16 > y as i16 { u16::MAX } else { 0 }),
                    0x66 => map32(a, b, |x, y| if x as i32 > y as i32 { u32::MAX } else { 0 }),
                    0x74 => map8(a, b, |x, y| if x == y { 255 } else { 0 }),
                    0x75 => map16(a, b, |x, y| if x == y { u16::MAX } else { 0 }),
                    _ => map32(a, b, |x, y| if x == y { u32::MAX } else { 0 }),
                };
            }
            (0x6e, 0x66) => self.xmm[r] = self.load(m, rm, 4)? as u128,
            (0x7e, 0x66) => self.store(m, rm, 4, self.xmm[r] as u32)?,
            (0x7e, 0xf3) => self.xmm[r] = self.xload(m, rm, 8)?,
            (0xd6, 0x66) => match rm {
                Operand::Reg(i) => self.xmm[i] = self.xmm[r] as u64 as u128,
                Operand::Mem(a) => m.w64(a, self.xmm[r] as u64)?,
            },
            (0x70, 0x66 | 0xf2 | 0xf3) => {
                let b = self.xload(m, rm, 16)?;
                let sel = self.fetch8(m)? as u32;
                let pick = |k: u32| sel >> (k * 2) & 3;
                self.xmm[r] = if form == 0x66 {
                    let l = lanes32(b);
                    from32(std::array::from_fn(|k| l[pick(k as u32) as usize]))
                } else {
                    // Only the low (f2) or high (f3) four words are shuffled.
                    let base = if form == 0xf2 { 0 } else { 64 };
                    let part = (0..4).fold(0u128, |o, k| o | (b >> (base + pick(k) * 16) & 0xffff) << (base + k * 16));
                    b & !((u64::MAX as u128) << base) | part
                };
            }
            (0x71..=0x73, 0x66) => {
                let Operand::Reg(i) = rm else { return illegal() };
                let n = self.fetch8(m)? as u64;
                let v = self.xmm[i];
                self.xmm[i] = match (op, r) {
                    (0x73, 3) => if n > 15 { 0 } else { v >> (n * 8) },
                    (0x73, 7) => if n > 15 { 0 } else { v << (n * 8) },
                    _ => shift_lanes(v, 16 << (op - 0x71), r as u8, n),
                };
            }
            (0xd1..=0xd3 | 0xe1 | 0xe2 | 0xf1..=0xf3, 0x66) => {
                let n = self.xload(m, rm, 16)? as u64;
                let kind = match op >> 4 {
                    0xd => 2,
                    0xe => 4,
                    _ => 6,
                };
                self.xmm[r] = shift_lanes(self.xmm[r], 8 << (op & 3), kind, n);
            }
            (0xc2, _) => {
                let n = match form {
                    0xf2 => 8,
                    0xf3 => 4,
                    _ => 16,
                };
                let (a, b) = (self.xmm[r], self.xload(m, rm, n)?);
                let kind = self.fetch8(m)? & 7;
                let v = if matches!(form, 0x66 | 0xf2) {
                    map64(a, b, |x, y| if compare(kind, f64::from_bits(x), f64::from_bits(y)) { u64::MAX } else { 0 })
                } else {
                    map32(a, b, |x, y| if compare(kind, f32::from_bits(x) as f64, f32::from_bits(y) as f64) { u32::MAX } else { 0 })
                };
                self.set_low(r, n, v);
            }
            (0xc4, 0x66) => {
                let v = self.load(m, rm, 2)?;
                let at = (self.fetch8(m)? as u32 & 7) * 16;
                self.xmm[r] = self.xmm[r] & !(0xffff << at) | (v as u128 & 0xffff) << at;
            }
            (0xc5, 0x66) => {
                let Operand::Reg(i) = rm else { return illegal() };
                let at = (self.fetch8(m)? as u32 & 7) * 16;
                self.r[r] = (self.xmm[i] >> at) as u16 as u32;
            }
            (0xc6, _) => {
                let (a, b) = (self.xmm[r], self.xload(m, rm, 16)?);
                let sel = self.fetch8(m)? as usize;
                self.xmm[r] = if form == 0x66 {
                    from64([lanes64(a)[sel & 1], lanes64(b)[sel >> 1 & 1]])
                } else {
                    let (a, b) = (lanes32(a), lanes32(b));
                    from32([a[sel & 3], a[sel >> 2 & 3], b[sel >> 4 & 3], b[sel >> 6 & 3]])
                };
            }
            (0xd7, 0x66) => {
                let Operand::Reg(i) = rm else { return illegal() };
                self.r[r] = self.xmm[i].to_le_bytes().iter().enumerate().fold(0, |o, (k, b)| o | ((b >> 7) as u32) << k);
            }
            (0xf4, 0x66) => {
                let b = self.xload(m, rm, 16)?;
                self.xmm[r] = map64(self.xmm[r], b, |x, y| (x as u32 as u64) * (y as u32 as u64));
            }
            (0xf5, 0x66) => {
                let b = self.xload(m, rm, 16)?;
                self.xmm[r] = map32(self.xmm[r], b, |x, y| {
                    let part = |s: u32| ((x >> s) as u16 as i16 as i32).wrapping_mul((y >> s) as u16 as i16 as i32);
                    part(0).wrapping_add(part(16)) as u32
                });
            }
            (0xf6, 0x66) => {
                let b = self.xload(m, rm, 16)?;
                self.xmm[r] = map64(self.xmm[r], b, |x, y| {
                    x.to_le_bytes().iter().zip(y.to_le_bytes()).map(|(a, b)| a.abs_diff(b) as u64).sum()
                });
            }
            (0xd4..=0xd5 | 0xd8..=0xda | 0xdc..=0xde | 0xe0 | 0xe3..=0xe5 | 0xe8..=0xea | 0xec..=0xee | 0xf8..=0xfe, 0x66) => {
                let (a, b) = (self.xmm[r], self.xload(m, rm, 16)?);
                self.xmm[r] = match op {
                    0xd4 => map64(a, b, u64::wrapping_add),
                    0xd5 => map16(a, b, u16::wrapping_mul),
                    0xd8 => map8(a, b, u8::saturating_sub),
                    0xd9 => map16(a, b, u16::saturating_sub),
                    0xda => map8(a, b, u8::min),
                    0xdc => map8(a, b, u8::saturating_add),
                    0xdd => map16(a, b, u16::saturating_add),
                    0xde => map8(a, b, u8::max),
                    0xe0 => map8(a, b, |x, y| ((x as u16 + y as u16 + 1) / 2) as u8),
                    0xe3 => map16(a, b, |x, y| ((x as u32 + y as u32 + 1) / 2) as u16),
                    0xe4 => map16(a, b, |x, y| ((x as u32 * y as u32) >> 16) as u16),
                    0xe5 => map16(a, b, |x, y| ((x as i16 as i32 * y as i16 as i32) >> 16) as u16),
                    0xe8 => map8(a, b, |x, y| (x as i8).saturating_sub(y as i8) as u8),
                    0xe9 => map16(a, b, |x, y| (x as i16).saturating_sub(y as i16) as u16),
                    0xea => map16(a, b, |x, y| (x as i16).min(y as i16) as u16),
                    0xec => map8(a, b, |x, y| (x as i8).saturating_add(y as i8) as u8),
                    0xed => map16(a, b, |x, y| (x as i16).saturating_add(y as i16) as u16),
                    0xee => map16(a, b, |x, y| (x as i16).max(y as i16) as u16),
                    0xf8 => map8(a, b, u8::wrapping_sub),
                    0xf9 => map16(a, b, u16::wrapping_sub),
                    0xfa => map32(a, b, u32::wrapping_sub),
                    0xfb => map64(a, b, u64::wrapping_sub),
                    0xfc => map8(a, b, u8::wrapping_add),
                    0xfd => map16(a, b, u16::wrapping_add),
                    _ => map32(a, b, u32::wrapping_add),
                };
            }
            (0xae, 0) => match (r, rm) {
                (2, Operand::Mem(a)) => self.mxcsr = m.r32(a)?,
                (3, Operand::Mem(a)) => m.w32(a, self.mxcsr)?,
                (5..=7, _) => {}
                _ => return illegal(),
            },
            _ => return illegal(),
        }
        Ok(())
    }
}
