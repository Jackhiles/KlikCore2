//! The x87 floating-point instructions. Registers hold 64-bit numbers, not the chip's
//! 80-bit ones: results can differ in the last digits, never in kind.

use super::cpu::{Cpu, Operand, Prefix, EAX};
use super::mem::Mem;
use super::Fault;

type R<T> = Result<T, Fault>;

/// An 80-bit extended number as a 64-bit one.
pub fn from_f80(mantissa: u64, se: u16) -> f64 {
    let sign = if se & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = (se & 0x7fff) as i32;
    if e == 0x7fff {
        return if mantissa << 1 == 0 { sign * f64::INFINITY } else { f64::NAN };
    }
    if mantissa == 0 {
        return sign * 0.0;
    }
    // In two steps, so that numbers near the limits of the range survive.
    let k = e - 16383 - 63;
    sign * (mantissa as f64) * 2f64.powi(k / 2) * 2f64.powi(k - k / 2)
}

pub fn to_f80(v: f64) -> (u64, u16) {
    let bits = v.to_bits();
    let sign = (bits >> 48) as u16 & 0x8000;
    let (e, frac) = ((bits >> 52 & 0x7ff) as i32, bits & ((1 << 52) - 1));
    match (e, frac) {
        (0, 0) => (0, sign),
        (0, _) => {
            let n = frac.leading_zeros();
            (frac << n, sign | (16383 - 1022 + 11 - n as i32) as u16)
        }
        (0x7ff, _) => (1 << 63 | frac << 11, sign | 0x7fff),
        _ => (1 << 63 | frac << 11, sign | (e - 1023 + 16383) as u16),
    }
}

impl Cpu {
    fn st(&self, i: usize) -> f64 {
        self.st[(self.top + i) & 7]
    }

    fn set_st(&mut self, i: usize, v: f64) {
        self.st[(self.top + i) & 7] = v;
    }

    pub fn fpush(&mut self, v: f64) {
        self.top = (self.top + 7) & 7;
        self.st[self.top] = v;
    }

    pub fn fpop(&mut self) -> f64 {
        let v = self.st[self.top];
        self.top = (self.top + 1) & 7;
        v
    }

    /// Round as the control word says (nearest, down, up, towards zero).
    fn round(&self, v: f64) -> f64 {
        match self.fcw >> 10 & 3 {
            0 => v.round_ties_even(),
            1 => v.floor(),
            2 => v.ceil(),
            _ => v.trunc(),
        }
    }

    fn status(&self) -> u16 {
        self.fsw & !0x3800 | (self.top as u16) << 11
    }

    fn set_status(&mut self, v: u16) {
        self.fsw = v & !0x3800;
        self.top = (v >> 11 & 7) as usize;
    }

    fn compare(&mut self, a: f64, b: f64) {
        self.fsw &= !0x4500;
        self.fsw |= match a.partial_cmp(&b) {
            Some(std::cmp::Ordering::Greater) => 0,
            Some(std::cmp::Ordering::Less) => 0x100,
            Some(std::cmp::Ordering::Equal) => 0x4000,
            None => 0x4500,
        };
    }

    /// Compare into the processor's flags (fcomi, comisd).
    pub fn compare_flags(&mut self, a: f64, b: f64) {
        let o = a.partial_cmp(&b);
        self.f.zf = o != Some(std::cmp::Ordering::Greater) && o != Some(std::cmp::Ordering::Less);
        self.f.pf = o.is_none();
        self.f.cf = o != Some(std::cmp::Ordering::Greater) && o != Some(std::cmp::Ordering::Equal);
        self.f.of = false;
        self.f.sf = false;
        self.f.af = false;
    }

    /// add, mul, com, comp, sub, subr, div, divr. `None` for the comparisons.
    fn farith(&mut self, op: usize, a: f64, b: f64) -> Option<f64> {
        Some(match op {
            0 => a + b,
            1 => a * b,
            2 | 3 => {
                self.compare(a, b);
                return None;
            }
            4 => a - b,
            5 => b - a,
            6 => a / b,
            _ => b / a,
        })
    }

    pub(super) fn fpu(&mut self, m: &mut Mem, op: u8, p: &Prefix, start: u32) -> R<()> {
        let (reg, rm) = self.modrm(m, p)?;
        let bad = |what: &str| Err(Fault::Illegal { at: start, what: format!("x87 {op:02x} /{reg} {what}") });
        let i = match rm {
            Operand::Mem(at) => return self.fpu_mem(m, op, reg, at, start),
            Operand::Reg(i) => i,
        };
        match (op, reg) {
            (0xd8, _) => {
                let (a, b) = (self.st(0), self.st(i));
                if let Some(v) = self.farith(reg, a, b) {
                    self.set_st(0, v);
                } else if reg == 3 {
                    self.fpop();
                }
            }
            (0xd9, 0) => {
                let v = self.st(i);
                self.fpush(v);
            }
            (0xd9, 1) => {
                let (a, b) = (self.st(0), self.st(i));
                self.set_st(0, b);
                self.set_st(i, a);
            }
            (0xd9, 2) => {}
            (0xd9, 4) => match i {
                0 => self.set_st(0, -self.st(0)),
                1 => self.set_st(0, self.st(0).abs()),
                4 => self.compare(self.st(0), 0.0),
                5 => {
                    // fxam: what kind of number it is.
                    let v = self.st(0);
                    self.fsw &= !0x4700;
                    self.fsw |= match v.classify() {
                        std::num::FpCategory::Nan => 0x100,
                        std::num::FpCategory::Infinite => 0x500,
                        std::num::FpCategory::Zero => 0x4000,
                        std::num::FpCategory::Subnormal => 0x4400,
                        std::num::FpCategory::Normal => 0x400,
                    };
                    if v.is_sign_negative() {
                        self.fsw |= 0x200;
                    }
                }
                _ => return bad("?"),
            },
            (0xd9, 5) => {
                use std::f64::consts::*;
                self.fpush(match i {
                    0 => 1.0,
                    1 => LOG2_10,
                    2 => LOG2_E,
                    3 => PI,
                    4 => LOG10_2,
                    5 => LN_2,
                    _ => 0.0,
                });
            }
            (0xd9, 6) => match i {
                0 => self.set_st(0, (self.st(0) * std::f64::consts::LN_2).exp_m1()),
                1 => {
                    let x = self.fpop();
                    self.set_st(0, self.st(0) * x.log2());
                }
                2 => {
                    self.set_st(0, self.st(0).tan());
                    self.fpush(1.0);
                    self.fsw &= !0x400;
                }
                3 => {
                    let x = self.fpop();
                    self.set_st(0, self.st(0).atan2(x));
                }
                4 => {
                    // fxtract
                    let v = self.st(0);
                    let e = v.abs().log2().floor();
                    self.set_st(0, e);
                    self.fpush(v / e.exp2());
                }
                5 => self.frem(true),
                6 => self.top = (self.top + 7) & 7,
                _ => self.top = (self.top + 1) & 7,
            },
            (0xd9, 7) => match i {
                0 => self.frem(false),
                1 => {
                    let x = self.fpop();
                    self.set_st(0, self.st(0) * (x.ln_1p() * std::f64::consts::LOG2_E));
                }
                2 => self.set_st(0, self.st(0).sqrt()),
                3 => {
                    let (s, c) = self.st(0).sin_cos();
                    self.set_st(0, s);
                    self.fpush(c);
                    self.fsw &= !0x400;
                }
                4 => self.set_st(0, self.round(self.st(0))),
                5 => {
                    let n = self.st(1).trunc().clamp(-5000.0, 5000.0) as i32;
                    self.set_st(0, self.st(0) * 2f64.powi(n / 2) * 2f64.powi(n - n / 2));
                }
                6 => {
                    self.set_st(0, self.st(0).sin());
                    self.fsw &= !0x400;
                }
                _ => {
                    self.set_st(0, self.st(0).cos());
                    self.fsw &= !0x400;
                }
            },
            (0xda | 0xdb, 0..=3) => {
                // fcmov
                let take = match reg {
                    0 => self.f.cf,
                    1 => self.f.zf,
                    2 => self.f.cf || self.f.zf,
                    _ => self.f.pf,
                } != (op == 0xdb);
                if take {
                    let v = self.st(i);
                    self.set_st(0, v);
                }
            }
            (0xda, 5) if i == 1 => {
                self.compare(self.st(0), self.st(1));
                self.fpop();
                self.fpop();
            }
            (0xdb, 4) => match i {
                2 => self.fsw &= !0x80ff,
                3 => {
                    self.fcw = 0x37f;
                    self.fsw = 0;
                    self.top = 0;
                }
                _ => {}
            },
            (0xdb | 0xdf, 5 | 6) => {
                self.compare_flags(self.st(0), self.st(i));
                if op == 0xdf {
                    self.fpop();
                }
            }
            (0xdc | 0xde, 2) | (0xdc | 0xde, 3) => {
                self.compare(self.st(0), self.st(i));
                if op == 0xde {
                    self.fpop();
                }
                if reg == 3 {
                    self.fpop();
                }
            }
            (0xdc | 0xde, _) => {
                // With the result in st(i) the operands are st(0) and st(i), and the
                // reversed forms trade places: 4 is st(0) - st(i), 5 is st(i) - st(0).
                let (a, b) = (self.st(0), self.st(i));
                if let Some(v) = self.farith(reg, a, b) {
                    self.set_st(i, v);
                }
                if op == 0xde {
                    self.fpop();
                }
            }
            (0xdd, 0) | (0xdf, 0) => {
                if op == 0xdf {
                    self.fpop();
                }
            }
            (0xdd, 2 | 3) | (0xd9, 3) | (0xdf, 2 | 3) => {
                let v = self.st(0);
                self.set_st(i, v);
                if reg == 3 || op == 0xdf {
                    self.fpop();
                }
            }
            (0xdd, 4 | 5) => {
                self.compare(self.st(0), self.st(i));
                if reg == 5 {
                    self.fpop();
                }
            }
            (0xdf, 4) if i == 0 => {
                let v = self.status() as u32;
                self.set_reg(EAX, 2, v);
            }
            _ => return bad("?"),
        }
        Ok(())
    }

    /// fprem (truncating) and fprem1 (nearest), always finished in one go.
    fn frem(&mut self, nearest: bool) {
        let (a, b) = (self.st(0), self.st(1));
        let q = if nearest { (a / b).round_ties_even() } else { (a / b).trunc() };
        let r = if nearest {
            let r = a % b;
            if r.abs() * 2.0 > b.abs() || r.abs() * 2.0 == b.abs() && q % 2.0 == 0.0 && (a / b).trunc() % 2.0 != 0.0 {
                r - b.abs().copysign(r)
            } else {
                r
            }
        } else {
            a % b
        };
        self.set_st(0, r);
        // C2 clear: complete; C0, C3, C1: the quotient's low three bits.
        let n = (q.abs() % 8.0) as u16;
        self.fsw &= !0x4700;
        self.fsw |= (n >> 2 & 1) << 8 | (n >> 1 & 1) << 14 | (n & 1) << 9;
    }

    fn fpu_mem(&mut self, m: &mut Mem, op: u8, reg: usize, at: u32, start: u32) -> R<()> {
        let f32_at = |m: &Mem| m.r32(at).map(|v| f32::from_bits(v) as f64);
        let f64_at = |m: &Mem| m.r64(at).map(f64::from_bits);
        match (op, reg) {
            (0xd8 | 0xda | 0xdc | 0xde, _) => {
                let b = match op {
                    0xd8 => f32_at(m)?,
                    0xda => m.r32(at)? as i32 as f64,
                    0xdc => f64_at(m)?,
                    _ => m.r16(at)? as i16 as f64,
                };
                let a = self.st(0);
                if let Some(v) = self.farith(reg, a, b) {
                    self.set_st(0, v);
                } else if reg == 3 {
                    self.fpop();
                }
            }
            (0xd9, 0) => {
                let v = f32_at(m)?;
                self.fpush(v);
            }
            (0xdd, 0) => {
                let v = f64_at(m)?;
                self.fpush(v);
            }
            (0xdb, 0) => {
                let v = m.r32(at)? as i32 as f64;
                self.fpush(v);
            }
            (0xdf, 0) => {
                let v = m.r16(at)? as i16 as f64;
                self.fpush(v);
            }
            (0xdf, 5) => {
                let v = m.r64(at)? as i64 as f64;
                self.fpush(v);
            }
            (0xdb, 5) => {
                let v = from_f80(m.r64(at)?, m.r16(at.wrapping_add(8))?);
                self.fpush(v);
            }
            (0xdb, 7) => {
                let (man, se) = to_f80(self.st(0));
                m.w64(at, man)?;
                m.w16(at.wrapping_add(8), se)?;
                self.fpop();
            }
            (0xd9, 2 | 3) => {
                m.w32(at, (self.st(0) as f32).to_bits())?;
                if reg == 3 {
                    self.fpop();
                }
            }
            (0xdd, 2 | 3) => {
                m.w64(at, self.st(0).to_bits())?;
                if reg == 3 {
                    self.fpop();
                }
            }
            // Integers (1: truncated whatever the rounding mode). Out of range gives the
            // "indefinite" value, as on the chip.
            (0xdb | 0xdf | 0xdd, 1..=3) | (0xdf, 7) => {
                let v = if reg == 1 { self.st(0).trunc() } else { self.round(self.st(0)) };
                match (op, reg) {
                    (0xdb, _) => {
                        let ok = v >= i32::MIN as f64 && v <= i32::MAX as f64;
                        m.w32(at, if ok { v as i32 } else { i32::MIN } as u32)?;
                    }
                    (0xdd, 1) | (0xdf, 7) => {
                        let ok = v >= i64::MIN as f64 && v < i64::MAX as f64;
                        m.w64(at, if ok { v as i64 } else { i64::MIN } as u64)?;
                    }
                    _ => {
                        let ok = v >= i16::MIN as f64 && v <= i16::MAX as f64;
                        m.w16(at, if ok { v as i16 } else { i16::MIN } as u16)?;
                    }
                }
                if reg != 2 {
                    self.fpop();
                }
            }
            (0xd9, 5) => self.fcw = m.r16(at)?,
            (0xd9, 7) => m.w16(at, self.fcw)?,
            (0xdd, 7) => m.w16(at, self.status())?,
            (0xd9, 4) => {
                self.fcw = m.r16(at)?;
                let s = m.r16(at.wrapping_add(4))?;
                self.set_status(s);
            }
            (0xd9, 6) => {
                for (k, v) in [self.fcw as u32, self.status() as u32, 0, 0, 0, 0, 0].into_iter().enumerate() {
                    m.w32(at.wrapping_add(k as u32 * 4), v | 0xffff_0000 * (k < 3) as u32)?;
                }
            }
            _ => return Err(Fault::Illegal { at: start, what: format!("x87 {op:02x} /{reg} on memory") }),
        }
        Ok(())
    }
}
