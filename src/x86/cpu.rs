//! A 32-bit x86 processor, interpreted one instruction at a time: the integer instructions
//! (the floating-point ones are in `fpu.rs` and `sse.rs`).

use super::mem::Mem;
use super::Fault;

type R<T> = Result<T, Fault>;

pub const EAX: usize = 0;
pub const ECX: usize = 1;
pub const EDX: usize = 2;
pub const EBX: usize = 3;
pub const ESP: usize = 4;
pub const EBP: usize = 5;
pub const ESI: usize = 6;
pub const EDI: usize = 7;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Flags {
    pub cf: bool,
    pub pf: bool,
    pub af: bool,
    pub zf: bool,
    pub sf: bool,
    pub df: bool,
    pub of: bool,
}

impl Flags {
    pub fn to_bits(self) -> u32 {
        self.cf as u32
            | 2
            | (self.pf as u32) << 2
            | (self.af as u32) << 4
            | (self.zf as u32) << 6
            | (self.sf as u32) << 7
            | 1 << 9
            | (self.df as u32) << 10
            | (self.of as u32) << 11
    }

    pub fn from_bits(v: u32) -> Self {
        let b = |n: u32| v >> n & 1 != 0;
        Self { cf: b(0), pf: b(2), af: b(4), zf: b(6), sf: b(7), df: b(10), of: b(11) }
    }
}

/// A decoded ModRM operand.
#[derive(Debug, Clone, Copy)]
pub enum Operand {
    Reg(usize),
    Mem(u32),
}

/// Prefixes of the instruction being run.
#[derive(Debug, Clone, Copy, Default)]
pub struct Prefix {
    pub opsize: bool,
    /// 0xF2, 0xF3 or 0.
    pub rep: u8,
    pub seg_base: u32,
}

pub struct Cpu {
    pub r: [u32; 8],
    pub eip: u32,
    pub f: Flags,
    /// Where FS points (the thread's information block).
    pub fs_base: u32,
    pub st: [f64; 8],
    pub top: usize,
    pub fcw: u16,
    pub fsw: u16,
    pub xmm: [u128; 8],
    pub mxcsr: u32,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            r: [0; 8],
            eip: 0,
            f: Flags::default(),
            fs_base: 0,
            st: [0.0; 8],
            top: 0,
            fcw: 0x37f,
            fsw: 0,
            xmm: [0; 8],
            mxcsr: 0x1f80,
        }
    }
}

#[inline(always)]
fn mask(size: u8) -> u32 {
    match size {
        1 => 0xff,
        2 => 0xffff,
        _ => 0xffff_ffff,
    }
}

#[inline(always)]
fn sign_bit(size: u8) -> u32 {
    1 << (size as u32 * 8 - 1)
}

#[inline(always)]
fn sext(v: u32, size: u8) -> i32 {
    match size {
        1 => v as u8 as i8 as i32,
        2 => v as u16 as i16 as i32,
        _ => v as i32,
    }
}

impl Cpu {
    #[inline(always)]
    pub fn reg(&self, i: usize, size: u8) -> u32 {
        match size {
            1 if i < 4 => self.r[i] & 0xff,
            1 => self.r[i - 4] >> 8 & 0xff,
            2 => self.r[i] & 0xffff,
            _ => self.r[i],
        }
    }

    #[inline(always)]
    pub fn set_reg(&mut self, i: usize, size: u8, v: u32) {
        match size {
            1 if i < 4 => self.r[i] = self.r[i] & !0xff | v & 0xff,
            1 => self.r[i - 4] = self.r[i - 4] & !0xff00 | (v & 0xff) << 8,
            2 => self.r[i] = self.r[i] & !0xffff | v & 0xffff,
            _ => self.r[i] = v,
        }
    }

    #[inline(always)]
    pub fn fetch8(&mut self, m: &Mem) -> R<u8> {
        let v = m.r8(self.eip)?;
        self.eip = self.eip.wrapping_add(1);
        Ok(v)
    }

    #[inline(always)]
    fn fetch16(&mut self, m: &Mem) -> R<u16> {
        let v = m.r16(self.eip)?;
        self.eip = self.eip.wrapping_add(2);
        Ok(v)
    }

    #[inline(always)]
    fn fetch32(&mut self, m: &Mem) -> R<u32> {
        let v = m.r32(self.eip)?;
        self.eip = self.eip.wrapping_add(4);
        Ok(v)
    }

    #[inline(always)]
    fn imm(&mut self, m: &Mem, size: u8) -> R<u32> {
        match size {
            1 => self.fetch8(m).map(u32::from),
            2 => self.fetch16(m).map(u32::from),
            _ => self.fetch32(m),
        }
    }

    #[inline(always)]
    fn imm8s(&mut self, m: &Mem) -> R<u32> {
        self.fetch8(m).map(|v| v as i8 as i32 as u32)
    }

    /// Decode a ModRM byte (with its SIB and displacement): the register field, the operand.
    #[inline(always)]
    pub fn modrm(&mut self, m: &Mem, p: &Prefix) -> R<(usize, Operand)> {
        let b = self.fetch8(m)?;
        let (md, reg, rm) = (b >> 6, (b >> 3 & 7) as usize, (b & 7) as usize);
        if md == 3 {
            return Ok((reg, Operand::Reg(rm)));
        }
        let mut at = if rm == 4 {
            let s = self.fetch8(m)?;
            let (scale, index, base) = (s >> 6, (s >> 3 & 7) as usize, (s & 7) as usize);
            let b = if base == 5 && md == 0 { self.fetch32(m)? } else { self.r[base] };
            if index == 4 {
                b
            } else {
                b.wrapping_add(self.r[index] << scale)
            }
        } else if rm == 5 && md == 0 {
            self.fetch32(m)?
        } else {
            self.r[rm]
        };
        match md {
            1 => at = at.wrapping_add(self.imm8s(m)?),
            2 => at = at.wrapping_add(self.fetch32(m)?),
            _ => {}
        }
        Ok((reg, Operand::Mem(at.wrapping_add(p.seg_base))))
    }

    #[inline(always)]
    pub fn load(&self, m: &Mem, o: Operand, size: u8) -> R<u32> {
        match o {
            Operand::Reg(i) => Ok(self.reg(i, size)),
            Operand::Mem(a) => m.read(a, size),
        }
    }

    #[inline(always)]
    pub fn store(&mut self, m: &mut Mem, o: Operand, size: u8, v: u32) -> R<()> {
        match o {
            Operand::Reg(i) => {
                self.set_reg(i, size, v);
                Ok(())
            }
            Operand::Mem(a) => m.write(a, size, v),
        }
    }

    #[inline(always)]
    pub fn push(&mut self, m: &mut Mem, v: u32) -> R<()> {
        let sp = self.r[ESP].wrapping_sub(4);
        m.w32(sp, v)?;
        self.r[ESP] = sp;
        Ok(())
    }

    #[inline(always)]
    pub fn pop(&mut self, m: &Mem) -> R<u32> {
        let v = m.r32(self.r[ESP])?;
        self.r[ESP] = self.r[ESP].wrapping_add(4);
        Ok(v)
    }

    fn push_sized(&mut self, m: &mut Mem, v: u32, size: u8) -> R<()> {
        if size == 4 {
            return self.push(m, v);
        }
        let sp = self.r[ESP].wrapping_sub(2);
        m.w16(sp, v as u16)?;
        self.r[ESP] = sp;
        Ok(())
    }

    fn pop_sized(&mut self, m: &Mem, size: u8) -> R<u32> {
        if size == 4 {
            return self.pop(m);
        }
        let v = m.r16(self.r[ESP])? as u32;
        self.r[ESP] = self.r[ESP].wrapping_add(2);
        Ok(v)
    }

    #[inline(always)]
    fn szp(&mut self, v: u32, size: u8) {
        self.f.zf = v & mask(size) == 0;
        self.f.sf = v & sign_bit(size) != 0;
        self.f.pf = (v as u8).count_ones() % 2 == 0;
    }

    #[inline(always)]
    fn add(&mut self, a: u32, b: u32, carry: bool, size: u8) -> u32 {
        let wide = a as u64 + b as u64 + carry as u64;
        let v = wide as u32 & mask(size);
        self.f.cf = wide > mask(size) as u64;
        self.f.af = (a ^ b ^ v) & 0x10 != 0;
        self.f.of = (a ^ v) & (b ^ v) & sign_bit(size) != 0;
        self.szp(v, size);
        v
    }

    #[inline(always)]
    fn sub(&mut self, a: u32, b: u32, borrow: bool, size: u8) -> u32 {
        let v = a.wrapping_sub(b).wrapping_sub(borrow as u32) & mask(size);
        self.f.cf = (a as u64) < b as u64 + borrow as u64;
        self.f.af = (a ^ b ^ v) & 0x10 != 0;
        self.f.of = (a ^ b) & (a ^ v) & sign_bit(size) != 0;
        self.szp(v, size);
        v
    }

    #[inline(always)]
    fn logic(&mut self, v: u32, size: u8) -> u32 {
        self.f.cf = false;
        self.f.of = false;
        self.f.af = false;
        self.szp(v, size);
        v
    }

    /// add, or, adc, sbb, and, sub, xor, cmp (cmp gives back `a`).
    #[inline(always)]
    pub fn alu(&mut self, op: u8, a: u32, b: u32, size: u8) -> u32 {
        match op {
            0 => self.add(a, b, false, size),
            1 => self.logic(a | b, size),
            2 => self.add(a, b, self.f.cf, size),
            3 => self.sub(a, b, self.f.cf, size),
            4 => self.logic(a & b, size),
            5 => self.sub(a, b, false, size),
            6 => self.logic(a ^ b, size),
            _ => {
                self.sub(a, b, false, size);
                a
            }
        }
    }

    /// rol, ror, rcl, rcr, shl, shr, sal, sar.
    pub fn shift(&mut self, op: u8, a: u32, count: u8, size: u8) -> u32 {
        let bits = size as u32 * 8;
        let n = count as u32 & 31;
        if n == 0 {
            return a;
        }
        let sb = sign_bit(size);
        match op {
            0 | 1 => {
                let k = n % bits;
                let v = match (k, op) {
                    (0, _) => a,
                    (_, 0) => (a << k | a >> (bits - k)) & mask(size),
                    _ => (a >> k | a << (bits - k)) & mask(size),
                };
                if op == 0 {
                    self.f.cf = v & 1 != 0;
                    self.f.of = (v & sb != 0) != self.f.cf;
                } else {
                    self.f.cf = v & sb != 0;
                    self.f.of = (v & sb != 0) != (v & sb >> 1 != 0);
                }
                v
            }
            2 | 3 => {
                let mut v = a;
                for _ in 0..n % (bits + 1) {
                    let c = self.f.cf as u32;
                    if op == 2 {
                        self.f.cf = v & sb != 0;
                        v = (v << 1 | c) & mask(size);
                    } else {
                        self.f.cf = v & 1 != 0;
                        v = v >> 1 | c << (bits - 1);
                    }
                }
                self.f.of = if op == 2 { (v & sb != 0) != self.f.cf } else { (v & sb != 0) != (v & sb >> 1 != 0) };
                v
            }
            5 => {
                self.f.cf = (a as u64) >> (n - 1) & 1 != 0;
                self.f.of = a & sb != 0;
                let v = (a as u64 >> n) as u32;
                self.szp(v, size);
                v
            }
            7 => {
                let s = sext(a, size) as i64;
                self.f.cf = s >> (n - 1) & 1 != 0;
                self.f.of = false;
                let v = (s >> n) as u32 & mask(size);
                self.szp(v, size);
                v
            }
            _ => {
                let wide = (a as u64) << n;
                self.f.cf = wide >> bits & 1 != 0;
                let v = wide as u32 & mask(size);
                self.f.of = (v & sb != 0) != self.f.cf;
                self.szp(v, size);
                v
            }
        }
    }

    pub fn cond(&self, code: u8) -> bool {
        let f = &self.f;
        let v = match code >> 1 {
            0 => f.of,
            1 => f.cf,
            2 => f.zf,
            3 => f.cf || f.zf,
            4 => f.sf,
            5 => f.pf,
            6 => f.sf != f.of,
            _ => f.zf || f.sf != f.of,
        };
        v != (code & 1 != 0)
    }

    /// Two-operand signed multiplication.
    fn imul(&mut self, a: u32, b: u32, size: u8) -> u32 {
        let wide = sext(a, size) as i64 * sext(b, size) as i64;
        let v = wide as u32 & mask(size);
        self.f.cf = wide != sext(v, size) as i64;
        self.f.of = self.f.cf;
        v
    }

    fn illegal<T>(&self, at: u32, what: &str) -> R<T> {
        Err(Fault::Illegal { at, what: what.to_string() })
    }

    /// Run one instruction.
    pub fn step(&mut self, m: &mut Mem) -> R<()> {
        let start = self.eip;
        let mut p = Prefix::default();
        let mut op = self.fetch8(m)?;
        loop {
            match op {
                0x66 => p.opsize = true,
                0xf2 | 0xf3 => p.rep = op,
                0x64 => p.seg_base = self.fs_base,
                0x26 | 0x2e | 0x36 | 0x3e | 0xf0 => {}
                _ => break,
            }
            op = self.fetch8(m)?;
        }
        let wide: u8 = if p.opsize { 2 } else { 4 };
        // Most instructions come in a byte and a word / dword form, told apart by bit 0.
        let size = if op & 1 == 0 { 1 } else { wide };
        match op {
            // The eight arithmetic operations in their six forms.
            0x00..=0x3f if op & 7 < 6 => {
                let kind = op >> 3;
                match op & 7 {
                    0 | 1 => {
                        let (reg, rm) = self.modrm(m, &p)?;
                        let (a, b) = (self.load(m, rm, size)?, self.reg(reg, size));
                        let v = self.alu(kind, a, b, size);
                        if kind != 7 {
                            self.store(m, rm, size, v)?;
                        }
                    }
                    2 | 3 => {
                        let (reg, rm) = self.modrm(m, &p)?;
                        let (a, b) = (self.reg(reg, size), self.load(m, rm, size)?);
                        let v = self.alu(kind, a, b, size);
                        if kind != 7 {
                            self.set_reg(reg, size, v);
                        }
                    }
                    _ => {
                        let b = self.imm(m, size)?;
                        let a = self.reg(EAX, size);
                        let v = self.alu(kind, a, b, size);
                        if kind != 7 {
                            self.set_reg(EAX, size, v);
                        }
                    }
                }
            }
            0x0f => return self.two_byte(m, p, start),
            // Segment registers are all flat; pushing gives a plausible selector.
            0x06 | 0x0e | 0x16 | 0x1e => self.push_sized(m, if op == 0x0e { 0x1b } else { 0x23 }, wide)?,
            0x07 | 0x17 | 0x1f => {
                self.pop_sized(m, wide)?;
            }
            0x40..=0x4f => {
                let i = (op & 7) as usize;
                let (a, cf) = (self.reg(i, wide), self.f.cf);
                let v = if op < 0x48 { self.add(a, 1, false, wide) } else { self.sub(a, 1, false, wide) };
                self.f.cf = cf;
                self.set_reg(i, wide, v);
            }
            0x50..=0x57 => self.push_sized(m, self.r[(op & 7) as usize], wide)?,
            0x58..=0x5f => {
                let v = self.pop_sized(m, wide)?;
                self.set_reg((op & 7) as usize, wide, v);
            }
            0x60 => {
                let r = self.r;
                for v in r {
                    self.push_sized(m, v, wide)?;
                }
            }
            0x61 => {
                for i in (0..8).rev() {
                    let v = self.pop_sized(m, wide)?;
                    if i != ESP {
                        self.set_reg(i, wide, v);
                    }
                }
            }
            0x68 => {
                let v = self.imm(m, wide)?;
                self.push_sized(m, v, wide)?;
            }
            0x6a => {
                let v = self.imm8s(m)?;
                self.push_sized(m, v, wide)?;
            }
            0x69 | 0x6b => {
                let (reg, rm) = self.modrm(m, &p)?;
                let a = self.load(m, rm, wide)?;
                let b = if op == 0x69 { self.imm(m, wide)? } else { self.imm8s(m)? };
                let v = self.imul(a, b, wide);
                self.set_reg(reg, wide, v);
            }
            0x70..=0x7f => {
                let d = self.imm8s(m)?;
                if self.cond(op & 15) {
                    self.eip = self.eip.wrapping_add(d);
                }
            }
            0x80..=0x83 => {
                let (kind, rm) = self.modrm(m, &p)?;
                let b = if op == 0x81 { self.imm(m, wide)? } else { self.imm8s(m)? & mask(size) };
                let a = self.load(m, rm, size)?;
                let v = self.alu(kind as u8, a, b, size);
                if kind != 7 {
                    self.store(m, rm, size, v)?;
                }
            }
            0x84 | 0x85 => {
                let (reg, rm) = self.modrm(m, &p)?;
                let v = self.load(m, rm, size)? & self.reg(reg, size);
                self.logic(v, size);
            }
            0x86 | 0x87 => {
                let (reg, rm) = self.modrm(m, &p)?;
                let (a, b) = (self.load(m, rm, size)?, self.reg(reg, size));
                self.store(m, rm, size, b)?;
                self.set_reg(reg, size, a);
            }
            0x88 | 0x89 => {
                let (reg, rm) = self.modrm(m, &p)?;
                self.store(m, rm, size, self.reg(reg, size))?;
            }
            0x8a | 0x8b => {
                let (reg, rm) = self.modrm(m, &p)?;
                let v = self.load(m, rm, size)?;
                self.set_reg(reg, size, v);
            }
            0x8c => {
                let (_, rm) = self.modrm(m, &p)?;
                self.store(m, rm, 2, 0x23)?;
            }
            0x8e => {
                self.modrm(m, &p)?;
            }
            0x8d => {
                // The address itself: a segment has no part in it.
                let (reg, rm) = self.modrm(m, &Prefix { seg_base: 0, ..p })?;
                match rm {
                    Operand::Mem(a) => self.set_reg(reg, wide, a),
                    Operand::Reg(_) => return self.illegal(start, "lea of a register"),
                }
            }
            0x8f => {
                let v = self.pop_sized(m, wide)?;
                let (_, rm) = self.modrm(m, &p)?;
                self.store(m, rm, wide, v)?;
            }
            0x90..=0x97 => {
                let i = (op & 7) as usize;
                let (a, b) = (self.reg(EAX, wide), self.reg(i, wide));
                self.set_reg(EAX, wide, b);
                self.set_reg(i, wide, a);
            }
            0x98 if wide == 2 => self.set_reg(EAX, 2, sext(self.r[EAX], 1) as u32),
            0x98 => self.r[EAX] = sext(self.r[EAX], 2) as u32,
            0x99 => {
                let v = if sext(self.r[EAX], wide) < 0 { u32::MAX } else { 0 };
                self.set_reg(EDX, wide, v);
            }
            0x9b => {}
            0x9c => self.push_sized(m, self.f.to_bits(), wide)?,
            0x9d => {
                let v = self.pop_sized(m, wide)?;
                self.f = Flags::from_bits(v);
            }
            0x9e => {
                let (of, df) = (self.f.of, self.f.df);
                self.f = Flags { of, df, ..Flags::from_bits(self.r[EAX] >> 8 & 0xff) };
            }
            0x9f => self.set_reg(4, 1, self.f.to_bits() & 0xff),
            0xa0..=0xa3 => {
                let at = self.fetch32(m)?.wrapping_add(p.seg_base);
                if op < 0xa2 {
                    let v = m.read(at, size)?;
                    self.set_reg(EAX, size, v);
                } else {
                    m.write(at, size, self.reg(EAX, size))?;
                }
            }
            0xa4..=0xa7 | 0xaa..=0xaf => self.string_op(m, op, size, &p)?,
            0xa8 | 0xa9 => {
                let v = self.imm(m, size)? & self.reg(EAX, size);
                self.logic(v, size);
            }
            0xb0..=0xb7 => {
                let v = self.fetch8(m)? as u32;
                self.set_reg((op & 7) as usize, 1, v);
            }
            0xb8..=0xbf => {
                let v = self.imm(m, wide)?;
                self.set_reg((op & 7) as usize, wide, v);
            }
            0xc0 | 0xc1 | 0xd0..=0xd3 => {
                let (kind, rm) = self.modrm(m, &p)?;
                let n = match op {
                    0xc0 | 0xc1 => self.fetch8(m)?,
                    0xd0 | 0xd1 => 1,
                    _ => self.r[ECX] as u8,
                };
                let a = self.load(m, rm, size)?;
                let v = self.shift(kind as u8, a, n, size);
                self.store(m, rm, size, v)?;
            }
            0xc2 | 0xc3 => {
                let extra = if op == 0xc2 { self.fetch16(m)? as u32 } else { 0 };
                self.eip = self.pop(m)?;
                self.r[ESP] = self.r[ESP].wrapping_add(extra);
            }
            0xc6 | 0xc7 => {
                let (_, rm) = self.modrm(m, &p)?;
                let v = self.imm(m, size)?;
                self.store(m, rm, size, v)?;
            }
            0xc8 => {
                let n = self.fetch16(m)? as u32;
                if self.fetch8(m)? != 0 {
                    return self.illegal(start, "enter with nested frames");
                }
                self.push(m, self.r[EBP])?;
                self.r[EBP] = self.r[ESP];
                self.r[ESP] = self.r[ESP].wrapping_sub(n);
            }
            0xc9 => {
                self.r[ESP] = self.r[EBP];
                self.r[EBP] = self.pop(m)?;
            }
            0xcc => return self.illegal(start, "breakpoint"),
            0xcd => {
                let n = self.fetch8(m)?;
                return self.illegal(start, &format!("interrupt {n:#x}"));
            }
            0xd4 => {
                let base = self.fetch8(m)?.max(1) as u32;
                let al = self.r[EAX] & 0xff;
                self.set_reg(EAX, 2, (al / base) << 8 | al % base);
                self.szp(al % base, 1);
            }
            0xd5 => {
                let base = self.fetch8(m)? as u32;
                let v = (self.r[EAX] & 0xff).wrapping_add((self.r[EAX] >> 8 & 0xff) * base) & 0xff;
                self.set_reg(EAX, 2, v);
                self.szp(v, 1);
            }
            0xd7 => {
                let at = self.r[EBX].wrapping_add(self.r[EAX] & 0xff).wrapping_add(p.seg_base);
                let v = m.r8(at)? as u32;
                self.set_reg(EAX, 1, v);
            }
            0xd8..=0xdf => return self.fpu(m, op, &p, start),
            0xe0..=0xe3 => {
                let d = self.imm8s(m)?;
                if op != 0xe3 {
                    self.r[ECX] = self.r[ECX].wrapping_sub(1);
                }
                let go = match op {
                    0xe0 => self.r[ECX] != 0 && !self.f.zf,
                    0xe1 => self.r[ECX] != 0 && self.f.zf,
                    0xe2 => self.r[ECX] != 0,
                    _ => self.r[ECX] == 0,
                };
                if go {
                    self.eip = self.eip.wrapping_add(d);
                }
            }
            0xe8 => {
                let d = self.fetch32(m)?;
                self.push(m, self.eip)?;
                self.eip = self.eip.wrapping_add(d);
            }
            0xe9 => {
                let d = self.fetch32(m)?;
                self.eip = self.eip.wrapping_add(d);
            }
            0xeb => {
                let d = self.imm8s(m)?;
                self.eip = self.eip.wrapping_add(d);
            }
            0xf5 => self.f.cf = !self.f.cf,
            0xf6 | 0xf7 => self.group3(m, size, &p)?,
            0xf8 => self.f.cf = false,
            0xf9 => self.f.cf = true,
            0xfc => self.f.df = false,
            0xfd => self.f.df = true,
            0xfe | 0xff => {
                let (kind, rm) = self.modrm(m, &p)?;
                match kind {
                    0 | 1 => {
                        let (a, cf) = (self.load(m, rm, size)?, self.f.cf);
                        let v = if kind == 0 { self.add(a, 1, false, size) } else { self.sub(a, 1, false, size) };
                        self.f.cf = cf;
                        self.store(m, rm, size, v)?;
                    }
                    2 | 4 if op == 0xff => {
                        let to = self.load(m, rm, 4)?;
                        if kind == 2 {
                            self.push(m, self.eip)?;
                        }
                        self.eip = to;
                    }
                    6 if op == 0xff => {
                        let v = self.load(m, rm, wide)?;
                        self.push_sized(m, v, wide)?;
                    }
                    _ => return self.illegal(start, "far call"),
                }
            }
            _ => return self.illegal(start, &format!("opcode {op:02x}")),
        }
        Ok(())
    }

    /// test, not, neg, mul, imul, div, idiv.
    fn group3(&mut self, m: &mut Mem, size: u8, p: &Prefix) -> R<()> {
        let (kind, rm) = self.modrm(m, p)?;
        let a = self.load(m, rm, size)?;
        let bits = size as u32 * 8;
        match kind {
            0 | 1 => {
                let v = a & self.imm(m, size)?;
                self.logic(v, size);
            }
            2 => self.store(m, rm, size, !a)?,
            3 => {
                let v = self.sub(0, a, false, size);
                self.store(m, rm, size, v)?;
            }
            4 | 5 => {
                let b = self.reg(EAX, size);
                let wide = if kind == 4 { a as u64 * b as u64 } else { (sext(a, size) as i64 * sext(b, size) as i64) as u64 };
                let lo = wide as u32 & mask(size);
                if size == 1 {
                    self.set_reg(EAX, 2, wide as u32);
                } else {
                    self.set_reg(EAX, size, lo);
                    self.set_reg(EDX, size, (wide >> bits) as u32);
                }
                self.f.cf = if kind == 4 { wide >> bits != 0 } else { wide as i64 != sext(lo, size) as i64 };
                self.f.of = self.f.cf;
            }
            _ => {
                let n = if size == 1 {
                    self.reg(EAX, 2) as u64
                } else {
                    (self.reg(EDX, size) as u64) << bits | self.reg(EAX, size) as u64
                };
                let (q, r, fits) = if kind == 6 {
                    if a == 0 {
                        return Err(Fault::Divide);
                    }
                    let q = n / a as u64;
                    (q as u32, (n % a as u64) as u32, q <= mask(size) as u64)
                } else {
                    let shift = 64 - 2 * bits;
                    let n = (n << shift) as i64 >> shift;
                    let d = sext(a, size) as i64;
                    let (Some(q), Some(r)) = (n.checked_div(d), n.checked_rem(d)) else { return Err(Fault::Divide) };
                    (q as u32, r as u32, q == sext(q as u32 & mask(size), size) as i64)
                };
                if !fits {
                    return Err(Fault::Divide);
                }
                if size == 1 {
                    self.set_reg(EAX, 2, r << 8 & 0xff00 | q & 0xff);
                } else {
                    self.set_reg(EAX, size, q);
                    self.set_reg(EDX, size, r);
                }
            }
        }
        Ok(())
    }

    /// movs, cmps, stos, lods, scas with their repeat prefixes.
    fn string_op(&mut self, m: &mut Mem, op: u8, size: u8, p: &Prefix) -> R<()> {
        let step = if self.f.df { (size as u32).wrapping_neg() } else { size as u32 };
        let compares = matches!(op, 0xa6 | 0xa7 | 0xae | 0xaf);
        loop {
            if p.rep != 0 {
                if self.r[ECX] == 0 {
                    return Ok(());
                }
                self.r[ECX] -= 1;
            }
            let (si, di) = (self.r[ESI].wrapping_add(p.seg_base), self.r[EDI]);
            match op & 0xfe {
                0xa4 => {
                    let v = m.read(si, size)?;
                    m.write(di, size, v)?;
                }
                0xa6 => {
                    let (a, b) = (m.read(si, size)?, m.read(di, size)?);
                    self.sub(a, b, false, size);
                }
                0xaa => m.write(di, size, self.reg(EAX, size))?,
                0xac => {
                    let v = m.read(si, size)?;
                    self.set_reg(EAX, size, v);
                }
                _ => {
                    let (a, b) = (self.reg(EAX, size), m.read(di, size)?);
                    self.sub(a, b, false, size);
                }
            }
            if matches!(op & 0xfe, 0xa4 | 0xa6 | 0xac) {
                self.r[ESI] = self.r[ESI].wrapping_add(step);
            }
            if op & 0xfe != 0xac {
                self.r[EDI] = self.r[EDI].wrapping_add(step);
            }
            // repe goes on while equal, repne while different.
            if p.rep == 0 || compares && self.f.zf != (p.rep == 0xf3) {
                return Ok(());
            }
        }
    }

    fn two_byte(&mut self, m: &mut Mem, p: Prefix, start: u32) -> R<()> {
        let op = self.fetch8(m)?;
        let wide: u8 = if p.opsize { 2 } else { 4 };
        let size = if op & 1 == 0 { 1 } else { wide };
        match op {
            0x0b => return self.illegal(start, "ud2"),
            0x0d | 0x18..=0x1f => {
                self.modrm(m, &p)?;
            }
            0x31 => {
                // Time stamp: any steadily rising number will do.
                static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 32);
                let v = CLOCK.fetch_add(1000, std::sync::atomic::Ordering::Relaxed);
                self.r[EAX] = v as u32;
                self.r[EDX] = (v >> 32) as u32;
            }
            0x40..=0x4f => {
                let (reg, rm) = self.modrm(m, &p)?;
                let v = self.load(m, rm, wide)?;
                if self.cond(op & 15) {
                    self.set_reg(reg, wide, v);
                }
            }
            0x80..=0x8f => {
                let d = self.fetch32(m)?;
                if self.cond(op & 15) {
                    self.eip = self.eip.wrapping_add(d);
                }
            }
            0x90..=0x9f => {
                let (_, rm) = self.modrm(m, &p)?;
                self.store(m, rm, 1, self.cond(op & 15) as u32)?;
            }
            0xa0 | 0xa8 => self.push(m, 0x23)?,
            0xa1 | 0xa9 => {
                self.pop(m)?;
            }
            0xa2 => {
                // A processor with the FPU, CMOV, MMX-less SSE and SSE2.
                let (a, b, c, d) = match self.r[EAX] {
                    0 => (1, 0x756e_6547, 0x6c65_746e, 0x4965_6e69),
                    1 => (0x0000_0f29, 0, 0, 1 | 1 << 4 | 1 << 8 | 1 << 15 | 1 << 24 | 1 << 25 | 1 << 26),
                    _ => (0, 0, 0, 0),
                };
                self.r[EAX] = a;
                self.r[EBX] = b;
                self.r[ECX] = c;
                self.r[EDX] = d;
            }
            0xa3 | 0xab | 0xb3 | 0xbb | 0xba => {
                // bt, bts, btr, btc with the bit in a register or a byte.
                let (reg, rm) = self.modrm(m, &p)?;
                let (kind, bit) = if op == 0xba {
                    (reg as u8 & 3, self.fetch8(m)? as i32 & (wide as i32 * 8 - 1))
                } else {
                    (op >> 3 & 3, sext(self.reg(reg, wide), wide))
                };
                let bits = wide as i32 * 8;
                let rm = match rm {
                    Operand::Mem(a) => Operand::Mem(a.wrapping_add((bit.div_euclid(bits) * wide as i32) as u32)),
                    r => r,
                };
                let b = 1u32 << bit.rem_euclid(bits);
                let v = self.load(m, rm, wide)?;
                self.f.cf = v & b != 0;
                match kind {
                    0 => {}
                    1 => self.store(m, rm, wide, v | b)?,
                    2 => self.store(m, rm, wide, v & !b)?,
                    _ => self.store(m, rm, wide, v ^ b)?,
                }
            }
            0xa4 | 0xa5 | 0xac | 0xad => {
                // Double shifts (used for 64-bit arithmetic).
                let (reg, rm) = self.modrm(m, &p)?;
                let n = (if op & 1 == 0 { self.fetch8(m)? } else { self.r[ECX] as u8 }) as u32 & 31;
                if n != 0 {
                    let (a, b) = (self.load(m, rm, wide)?, self.reg(reg, wide));
                    let bits = wide as u32 * 8;
                    let v = if op < 0xa8 {
                        let x = (a as u64) << bits | b as u64;
                        self.f.cf = x >> (2 * bits - n) & 1 != 0;
                        (x << n >> bits) as u32 & mask(wide)
                    } else {
                        let x = (b as u64) << bits | a as u64;
                        self.f.cf = x >> (n - 1) & 1 != 0;
                        (x >> n) as u32 & mask(wide)
                    };
                    self.f.of = (a ^ v) & sign_bit(wide) != 0;
                    self.szp(v, wide);
                    self.store(m, rm, wide, v)?;
                }
            }
            0xaf => {
                let (reg, rm) = self.modrm(m, &p)?;
                let (a, b) = (self.reg(reg, wide), self.load(m, rm, wide)?);
                let v = self.imul(a, b, wide);
                self.set_reg(reg, wide, v);
            }
            0xb0 | 0xb1 => {
                let (reg, rm) = self.modrm(m, &p)?;
                let (old, acc) = (self.load(m, rm, size)?, self.reg(EAX, size));
                self.sub(acc, old, false, size);
                if self.f.zf {
                    self.store(m, rm, size, self.reg(reg, size))?;
                } else {
                    self.set_reg(EAX, size, old);
                }
            }
            0xb6 | 0xb7 | 0xbe | 0xbf => {
                let (reg, rm) = self.modrm(m, &p)?;
                let from = if op & 1 == 0 { 1 } else { 2 };
                let v = self.load(m, rm, from)?;
                self.set_reg(reg, wide, if op < 0xb8 { v } else { sext(v, from) as u32 });
            }
            0xb8 if p.rep == 0xf3 => {
                let (reg, rm) = self.modrm(m, &p)?;
                let v = self.load(m, rm, wide)?.count_ones();
                self.logic(v, wide);
                self.f.sf = false;
                self.f.pf = false;
                self.set_reg(reg, wide, v);
            }
            0xbc | 0xbd => {
                let (reg, rm) = self.modrm(m, &p)?;
                let v = self.load(m, rm, wide)?;
                self.f.zf = v == 0;
                if v != 0 {
                    self.set_reg(reg, wide, if op == 0xbc { v.trailing_zeros() } else { 31 - v.leading_zeros() });
                }
            }
            0xc0 | 0xc1 => {
                let (reg, rm) = self.modrm(m, &p)?;
                let (a, b) = (self.load(m, rm, size)?, self.reg(reg, size));
                let v = self.add(a, b, false, size);
                self.set_reg(reg, size, a);
                self.store(m, rm, size, v)?;
            }
            0xc7 => {
                let (_, rm) = self.modrm(m, &p)?;
                let Operand::Mem(at) = rm else { return self.illegal(start, "rdrand") };
                let old = m.r64(at)?;
                self.f.zf = old == (self.r[EDX] as u64) << 32 | self.r[EAX] as u64;
                if self.f.zf {
                    m.w64(at, (self.r[ECX] as u64) << 32 | self.r[EBX] as u64)?;
                } else {
                    self.r[EAX] = old as u32;
                    self.r[EDX] = (old >> 32) as u32;
                }
            }
            0xc8..=0xcf => {
                let i = (op & 7) as usize;
                self.r[i] = self.r[i].swap_bytes();
            }
            _ => return self.sse(m, op, &p, start),
        }
        Ok(())
    }
}
