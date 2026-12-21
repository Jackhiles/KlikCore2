//! Loads a 32-bit Windows library into the emulated memory.

use super::{Fault, Machine, Module, TEB};
use std::collections::HashMap;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o.checked_add(2)?).map(|x| u16::from_le_bytes([x[0], x[1]]))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o.checked_add(4)?).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

struct Headers {
    base: u32,
    size: u32,
    headers: u32,
    entry: u32,
    /// (address, size) of the 16 data directories.
    dirs: Vec<(u32, u32)>,
    /// (address, size in memory, offset in the file, size in the file)
    sections: Vec<(u32, u32, u32, u32)>,
}

fn headers(b: &[u8]) -> Option<Headers> {
    let pe = u32_at(b, 0x3c)? as usize;
    // "PE", an Intel 386 machine, a 32-bit image.
    if b.get(pe..pe + 4)? != b"PE\0\0" || u16_at(b, pe + 4)? != 0x14c || u16_at(b, pe + 24)? != 0x10b {
        return None;
    }
    let opt = pe + 24;
    let table = opt + u16_at(b, pe + 20)? as usize;
    let n = (u32_at(b, opt + 92)? as usize).min(16);
    Some(Headers {
        base: u32_at(b, opt + 28)?,
        size: u32_at(b, opt + 56)?,
        headers: u32_at(b, opt + 60)?,
        entry: u32_at(b, opt + 16)?,
        dirs: (0..n).map(|i| Some((u32_at(b, opt + 96 + i * 8)?, u32_at(b, opt + 100 + i * 8)?))).collect::<Option<_>>()?,
        sections: (0..u16_at(b, pe + 6)? as usize)
            .map(|i| {
                let s = table + i * 40;
                Some((u32_at(b, s + 12)?, u32_at(b, s + 8)?, u32_at(b, s + 20)?, u32_at(b, s + 16)?))
            })
            .collect::<Option<_>>()?,
    })
}

impl Machine {
    /// Load a library and run its start-up code. Gives back its index in `modules`.
    pub fn load(&mut self, name: &str, dll: &[u8]) -> Result<usize, String> {
        let h = headers(dll).ok_or("not a 32-bit Windows library")?;
        if h.size == 0 || h.size > 64 << 20 {
            return Err("unreasonable size".into());
        }
        let clear = |m: &Self, at: u32| {
            at.checked_add(h.size).is_some_and(|e| e < super::HEAP_BASE) && (0..h.size).step_by(4096).all(|o| !m.mem.is_mapped(at + o))
        };
        // Its preferred place, or the first free one if it can be moved.
        let movable = h.dirs.get(5).is_some_and(|d| d.1 > 0);
        let base = if h.base >= 0x1000_0000 && clear(self, h.base) {
            h.base
        } else if movable {
            (0x101..0x200u32).map(|k| k << 20).find(|&at| clear(self, at)).ok_or("no room for it")?
        } else {
            return Err("its place in memory is taken".into());
        };
        let entry = self.place(dll, &h, base).map_err(|e| e.to_string())?;
        let exports = self.exports(&h, base).unwrap_or_default();
        self.modules.push(Module { name: name.to_string(), base, size: h.size, exports });
        if entry != 0 {
            self.call(entry, &[base, 1, 0]).map_err(|e| format!("starting it: {e}"))?;
        }
        Ok(self.modules.len() - 1)
    }

    fn place(&mut self, dll: &[u8], h: &Headers, base: u32) -> Result<u32, Fault> {
        self.mem.map(base, h.size)?;
        self.mem.write_bytes(base, &dll[..dll.len().min(h.headers as usize)])?;
        for &(at, size, offset, stored) in &h.sections {
            let n = stored.min(if size == 0 { stored } else { size }) as usize;
            let data = dll.get(offset as usize..).unwrap_or(&[]);
            self.mem.write_bytes(base.wrapping_add(at), &data[..data.len().min(n)])?;
        }
        let dir = |i: usize| h.dirs.get(i).copied().filter(|d| d.0 != 0 && d.1 != 0);
        // Addresses in the code, if it isn't at the place it was built for.
        let delta = base.wrapping_sub(h.base);
        if let (Some((at, len)), true) = (dir(5), delta != 0) {
            let mut o = 0;
            while o + 8 <= len {
                let (page, size) = (self.mem.r32(base + at + o)?, self.mem.r32(base + at + o + 4)?);
                if size < 8 {
                    break;
                }
                for k in 0..(size - 8) / 2 {
                    let e = self.mem.r16(base + at + o + 8 + k * 2)?;
                    if e >> 12 == 3 {
                        let a = base.wrapping_add(page).wrapping_add(e as u32 & 0xfff);
                        let v = self.mem.r32(a)?;
                        self.mem.w32(a, v.wrapping_add(delta))?;
                    }
                }
                o += size;
            }
        }
        if let Some((at, _)) = dir(1) {
            for k in 0.. {
                let d = base + at + k * 20;
                let (names, lib, slots) = (self.mem.r32(d)?, self.mem.r32(d + 12)?, self.mem.r32(d + 16)?);
                if lib == 0 {
                    break;
                }
                let lib = String::from_utf8_lossy(&self.mem.cstr(base.wrapping_add(lib))?).into_owned();
                let names = if names == 0 { slots } else { names };
                for i in 0.. {
                    let n = self.mem.r32(base.wrapping_add(names).wrapping_add(i * 4))?;
                    if n == 0 {
                        break;
                    }
                    let to = if n >> 31 != 0 {
                        self.api(&format!("{lib}#{}", n & 0xffff))
                    } else {
                        let f = String::from_utf8_lossy(&self.mem.cstr(base.wrapping_add(n + 2))?).into_owned();
                        match self.imported_data(&f)? {
                            Some(at) => at,
                            None => self.api(&f),
                        }
                    };
                    self.mem.w32(base.wrapping_add(slots).wrapping_add(i * 4), to)?;
                }
            }
        }
        // Thread-local variables: a copy of the template, in the slot the module is told of.
        if let Some((at, _)) = dir(9) {
            let t: Vec<u32> = (0..5).map(|i| self.mem.r32(base + at + i * 4)).collect::<Result<_, _>>()?;
            let len = t[1].saturating_sub(t[0]);
            let block = self.alloc(len.saturating_add(t[4]).max(4), true)?;
            let data = self.mem.bytes(t[0], len)?;
            self.mem.write_bytes(block, &data)?;
            let slot = self.modules.len() as u32;
            if slot < 64 {
                let slots = self.mem.r32(TEB + 0x2c)?;
                self.mem.w32(slots + slot * 4, block)?;
                self.mem.w32(t[2], slot)?;
            }
        }
        Ok(if h.entry == 0 { 0 } else { base.wrapping_add(h.entry) })
    }

    /// Variables (not functions) of the C library.
    fn imported_data(&mut self, name: &str) -> Result<Option<u32>, Fault> {
        let (size, value) = match name {
            "_adjust_fdiv" | "_fmode" | "_commode" | "_acmdln" | "_wcmdln" => (4, 0),
            "_iob" => (32 * 20, 0),
            "_HUGE" => {
                let at = self.alloc(8, true)?;
                self.mem.w64(at, f64::INFINITY.to_bits())?;
                return Ok(Some(at));
            }
            _ => return Ok(None),
        };
        let at = self.alloc(size, true)?;
        self.mem.w32(at, value)?;
        Ok(Some(at))
    }

    fn exports(&self, h: &Headers, base: u32) -> Option<HashMap<String, u32>> {
        let at = base + h.dirs.first().filter(|d| d.0 != 0)?.0;
        let r = |o: u32| self.mem.r32(at + o).ok();
        let (count, funcs, names, ords) = (r(24)?, base + r(28)?, base + r(32)?, base + r(36)?);
        let mut out = HashMap::new();
        for i in 0..count.min(4096) {
            let name = self.mem.cstr(base + self.mem.r32(names + i * 4).ok()?).ok()?;
            let ord = self.mem.r16(ords + i * 2).ok()? as u32;
            let f = base + self.mem.r32(funcs + ord * 4).ok()?;
            // `_Name@8` (the decorated form) is the same function as `Name`.
            let name = String::from_utf8_lossy(&name).into_owned();
            let plain = name.trim_start_matches('_').split('@').next().unwrap_or("").to_string();
            if !plain.is_empty() {
                out.insert(plain, f);
            }
        }
        Some(out)
    }
}
