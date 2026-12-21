//! The emulated program's memory: a sparse 4 GB address space in 4 KB pages. Nothing in it
//! refers to KlikCore's own memory, and touching a page that wasn't mapped is a fault.

use super::Fault;

const PAGE: usize = 4096;
/// Most memory a game's plugins may use together (512 MB).
const MAX_PAGES: usize = 128 * 1024;

pub struct Mem {
    /// Page number -> index into `pages` + 1 (0 = not mapped).
    table: Vec<u32>,
    pages: Vec<Box<[u8; PAGE]>>,
    free: Vec<u32>,
}

type R<T> = Result<T, Fault>;

impl Default for Mem {
    fn default() -> Self {
        Self { table: vec![0; 1 << 20], pages: Vec::new(), free: Vec::new() }
    }
}

impl Mem {
    /// Make `len` bytes from `at` usable (zeroed where new).
    pub fn map(&mut self, at: u32, len: u32) -> R<()> {
        if len == 0 {
            return Ok(());
        }
        let last = at.checked_add(len - 1).ok_or(Fault::OutOfMemory)? >> 12;
        for p in (at >> 12)..=last {
            if self.table[p as usize] != 0 {
                continue;
            }
            let i = match self.free.pop() {
                Some(i) => {
                    self.pages[i as usize].fill(0);
                    i
                }
                None => {
                    if self.pages.len() >= MAX_PAGES {
                        return Err(Fault::OutOfMemory);
                    }
                    self.pages.push(Box::new([0; PAGE]));
                    self.pages.len() as u32 - 1
                }
            };
            self.table[p as usize] = i + 1;
        }
        Ok(())
    }

    /// Give whole pages back.
    pub fn unmap(&mut self, at: u32, len: u32) {
        for p in (at >> 12)..=(at.saturating_add(len.max(1) - 1) >> 12) {
            let i = std::mem::take(&mut self.table[p as usize]);
            if i != 0 {
                self.free.push(i - 1);
            }
        }
    }

    pub fn is_mapped(&self, at: u32) -> bool {
        self.table[(at >> 12) as usize] != 0
    }

    #[inline(always)]
    fn page(&self, at: u32) -> R<&[u8; PAGE]> {
        match self.table[(at >> 12) as usize] {
            0 => Err(Fault::Access { at, write: false }),
            i => Ok(&self.pages[i as usize - 1]),
        }
    }

    #[inline(always)]
    fn page_mut(&mut self, at: u32) -> R<&mut [u8; PAGE]> {
        match self.table[(at >> 12) as usize] {
            0 => Err(Fault::Access { at, write: true }),
            i => Ok(&mut self.pages[i as usize - 1]),
        }
    }

    #[inline(always)]
    fn get<const N: usize>(&self, at: u32) -> R<[u8; N]> {
        let o = at as usize & (PAGE - 1);
        let mut out = [0; N];
        if o + N <= PAGE {
            out.copy_from_slice(&self.page(at)?[o..o + N]);
        } else {
            for (i, b) in out.iter_mut().enumerate() {
                let a = at.wrapping_add(i as u32);
                *b = self.page(a)?[a as usize & (PAGE - 1)];
            }
        }
        Ok(out)
    }

    #[inline(always)]
    fn put<const N: usize>(&mut self, at: u32, v: [u8; N]) -> R<()> {
        let o = at as usize & (PAGE - 1);
        if o + N <= PAGE {
            self.page_mut(at)?[o..o + N].copy_from_slice(&v);
        } else {
            for (i, b) in v.iter().enumerate() {
                let a = at.wrapping_add(i as u32);
                self.page_mut(a)?[a as usize & (PAGE - 1)] = *b;
            }
        }
        Ok(())
    }

    #[inline(always)]
    pub fn r8(&self, at: u32) -> R<u8> {
        Ok(self.page(at)?[at as usize & (PAGE - 1)])
    }
    #[inline(always)]
    pub fn r16(&self, at: u32) -> R<u16> {
        self.get(at).map(u16::from_le_bytes)
    }
    #[inline(always)]
    pub fn r32(&self, at: u32) -> R<u32> {
        self.get(at).map(u32::from_le_bytes)
    }
    pub fn r64(&self, at: u32) -> R<u64> {
        self.get(at).map(u64::from_le_bytes)
    }
    pub fn r128(&self, at: u32) -> R<u128> {
        self.get(at).map(u128::from_le_bytes)
    }
    #[inline(always)]
    pub fn w8(&mut self, at: u32, v: u8) -> R<()> {
        self.page_mut(at)?[at as usize & (PAGE - 1)] = v;
        Ok(())
    }
    #[inline(always)]
    pub fn w16(&mut self, at: u32, v: u16) -> R<()> {
        self.put(at, v.to_le_bytes())
    }
    #[inline(always)]
    pub fn w32(&mut self, at: u32, v: u32) -> R<()> {
        self.put(at, v.to_le_bytes())
    }
    pub fn w64(&mut self, at: u32, v: u64) -> R<()> {
        self.put(at, v.to_le_bytes())
    }
    pub fn w128(&mut self, at: u32, v: u128) -> R<()> {
        self.put(at, v.to_le_bytes())
    }

    /// A value of 1, 2 or 4 bytes.
    #[inline(always)]
    pub fn read(&self, at: u32, size: u8) -> R<u32> {
        match size {
            1 => self.r8(at).map(u32::from),
            2 => self.r16(at).map(u32::from),
            _ => self.r32(at),
        }
    }
    #[inline(always)]
    pub fn write(&mut self, at: u32, size: u8, v: u32) -> R<()> {
        match size {
            1 => self.w8(at, v as u8),
            2 => self.w16(at, v as u16),
            _ => self.w32(at, v),
        }
    }

    pub fn bytes(&self, at: u32, len: u32) -> R<Vec<u8>> {
        let mut out = Vec::new();
        let (mut at, mut left) = (at, len as usize);
        while left > 0 {
            let o = at as usize & (PAGE - 1);
            let n = left.min(PAGE - o);
            out.extend_from_slice(&self.page(at)?[o..o + n]);
            at = at.wrapping_add(n as u32);
            left -= n;
        }
        Ok(out)
    }

    pub fn write_bytes(&mut self, at: u32, data: &[u8]) -> R<()> {
        let (mut at, mut data) = (at, data);
        while !data.is_empty() {
            let o = at as usize & (PAGE - 1);
            let n = data.len().min(PAGE - o);
            self.page_mut(at)?[o..o + n].copy_from_slice(&data[..n]);
            at = at.wrapping_add(n as u32);
            data = &data[n..];
        }
        Ok(())
    }

    /// Bytes up to (not including) the terminating zero.
    pub fn cstr(&self, at: u32) -> R<Vec<u8>> {
        let mut out = Vec::new();
        let mut a = at;
        loop {
            match self.r8(a)? {
                0 => return Ok(out),
                b => out.push(b),
            }
            a = a.wrapping_add(1);
        }
    }

    /// 16-bit units up to the terminating zero.
    pub fn wstr(&self, at: u32) -> R<Vec<u16>> {
        let mut out = Vec::new();
        let mut a = at;
        loop {
            match self.r16(a)? {
                0 => return Ok(out),
                c => out.push(c),
            }
            a = a.wrapping_add(2);
        }
    }
}
