//! Runs a game's own 32-bit Windows plugins, on any system and processor.
//!
//! A plugin's code is interpreted instruction by instruction inside memory of its own
//! (`mem.rs`, `cpu.rs`). It can't reach KlikCore or the computer: the only way out is the
//! list of Windows functions in `win32.rs`, which are written here, touch files only
//! through the game's save folder and give no access to the network or to other programs.
//! Anything else a plugin asks for stops that call and is reported.

pub mod cpu;
mod fpu;
pub mod mem;
mod pe;
mod sse;
#[cfg(test)]
mod tests;
mod win32;

use crate::runtime::files::SaveFs;
use cpu::{Cpu, EAX, EBP, EBX, EDI, ESI, ESP};
use mem::Mem;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// Memory that isn't there.
    Access { at: u32, write: bool },
    /// An instruction the processor doesn't know.
    Illegal { at: u32, what: String },
    /// A Windows function that isn't written.
    Missing(String),
    Divide,
    OutOfMemory,
    /// The call ran far too long.
    TooLong,
    /// An exception nothing in the plugin caught.
    Exception(u32),
    /// The plugin asked to end the program.
    Exit,
    /// Execution went on in an outer call (after an exception was caught there).
    Unwound(u32),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::Access { at, write } => write!(f, "{} memory at {at:#x} that isn't there", if *write { "wrote" } else { "read" }),
            Fault::Illegal { at, what } => write!(f, "unknown instruction at {at:#x}: {what}"),
            Fault::Missing(n) => write!(f, "needs {n}"),
            Fault::Divide => write!(f, "divided by zero"),
            Fault::OutOfMemory => write!(f, "ran out of memory"),
            Fault::TooLong => write!(f, "ran too long"),
            Fault::Exception(c) => write!(f, "raised exception {c:#x}"),
            Fault::Exit => write!(f, "tried to close the program"),
            Fault::Unwound(_) => write!(f, "lost its way after an exception"),
        }
    }
}

/// Calls to addresses here are calls to KlikCore: 16 bytes per function.
const API_BASE: u32 = 0xf000_0000;
/// Return addresses that end a call made from outside, one per nesting level.
const RETURN_BASE: u32 = 0xf800_0000;
const STACK_TOP: u32 = 0x0ff0_0000;
const STACK_SIZE: u32 = 0x10_0000;
const TEB: u32 = 0x7ffd_e000;
const PEB: u32 = 0x7ffd_f000;
const HEAP_BASE: u32 = 0x2000_0000;
const HEAP_END: u32 = 0x7000_0000;
/// Instructions one call may take (a second or two of work).
const CALL_BUDGET: u64 = 300_000_000;

pub struct Module {
    pub name: String,
    pub base: u32,
    pub size: u32,
    pub exports: HashMap<String, u32>,
}

#[derive(Default)]
struct Heap {
    next: u32,
    /// Block -> (size asked for, size set aside).
    blocks: HashMap<u32, (u32, u32)>,
    free: HashMap<u32, Vec<u32>>,
}

/// A function KlikCore provides.
#[derive(Clone)]
enum Api {
    Known(&'static win32::Def),
    /// The runtime's own function table: `callRunTimeFunction` number n.
    Runtime(u32),
    Missing(String),
}

/// What the runtime tells plugins and hears back from them.
#[derive(Default)]
pub struct Outside {
    /// The current event's parameters, still to be fetched by the plugin.
    pub params: std::collections::VecDeque<Param>,
    /// Events a plugin raised: (its run object, condition number).
    pub events: Vec<(u32, i32)>,
    pub keys: std::collections::HashSet<u16>,
    pub mouse: (i32, i32),
    /// Memory lent for returned strings, freed after the event is done with it.
    pub strings: Vec<u32>,
    /// Names shown in messages.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Param {
    Int(u32),
    Float(f32),
}

pub struct Machine {
    pub cpu: Cpu,
    pub mem: Mem,
    heap: Heap,
    apis: Vec<Api>,
    api_index: HashMap<String, u32>,
    pub modules: Vec<Module>,
    depth: u32,
    steps: u64,
    tls: Vec<Option<u32>>,
    pub files: SaveFs,
    open: HashMap<u32, win32::OpenFile>,
    next_handle: u32,
    pub out: Outside,
    /// Where the last failed call stopped.
    pub stopped_at: u32,
    /// Windows functions plugins asked for that aren't written.
    pub missing: BTreeSet<String>,
    started: std::time::Instant,
    rand: u32,
    command_line: u32,
    strtok: u32,
    user_data: HashMap<u32, u32>,
}

type R<T> = Result<T, Fault>;

impl Machine {
    pub fn new(files: SaveFs) -> Self {
        let mut m = Self {
            cpu: Cpu::default(),
            mem: Mem::default(),
            heap: Heap { next: HEAP_BASE, ..Default::default() },
            apis: Vec::new(),
            api_index: HashMap::new(),
            modules: Vec::new(),
            depth: 0,
            steps: 0,
            tls: Vec::new(),
            files,
            open: HashMap::new(),
            next_handle: 0x100,
            out: Outside::default(),
            stopped_at: 0,
            missing: BTreeSet::new(),
            started: std::time::Instant::now(),
            rand: 1,
            command_line: 0,
            strtok: 0,
            user_data: HashMap::new(),
        };
        let ready = (|| {
            m.mem.map(STACK_TOP - STACK_SIZE, STACK_SIZE)?;
            m.mem.map(TEB, 0x2000)?;
            m.mem.w32(TEB, u32::MAX)?;
            m.mem.w32(TEB + 4, STACK_TOP)?;
            m.mem.w32(TEB + 8, STACK_TOP - STACK_SIZE)?;
            m.mem.w32(TEB + 0x18, TEB)?;
            m.mem.w32(TEB + 0x20, 0x1000)?;
            m.mem.w32(TEB + 0x24, 0x1004)?;
            m.mem.w32(TEB + 0x30, PEB)?;
            // Room for the modules' static thread data.
            let slots = m.alloc(256, true)?;
            m.mem.w32(TEB + 0x2c, slots)
        })();
        debug_assert!(ready.is_ok());
        m.cpu.fs_base = TEB;
        m.cpu.r[ESP] = STACK_TOP - 0x100;
        m
    }

    /// Set memory aside (as HeapAlloc / malloc).
    pub fn alloc(&mut self, size: u32, zero: bool) -> R<u32> {
        let cap = if size <= 4096 { size.max(1).next_multiple_of(16) } else { size.checked_next_multiple_of(4096).ok_or(Fault::OutOfMemory)? };
        let at = match self.heap.free.get_mut(&cap).and_then(Vec::pop) {
            Some(at) => at,
            None => {
                let at = self.heap.next;
                let end = at.checked_add(cap).filter(|&e| e < HEAP_END).ok_or(Fault::OutOfMemory)?;
                self.mem.map(at, cap)?;
                self.heap.next = end;
                at
            }
        };
        if zero {
            self.mem.write_bytes(at, &vec![0; cap as usize])?;
        }
        self.heap.blocks.insert(at, (size, cap));
        Ok(at)
    }

    pub fn free(&mut self, at: u32) -> bool {
        match self.heap.blocks.remove(&at) {
            Some((_, cap)) => {
                self.heap.free.entry(cap).or_default().push(at);
                true
            }
            None => false,
        }
    }

    pub fn block_size(&self, at: u32) -> Option<u32> {
        self.heap.blocks.get(&at).map(|b| b.0)
    }

    pub fn realloc(&mut self, at: u32, size: u32, zero: bool) -> R<u32> {
        let Some(&(old, cap)) = self.heap.blocks.get(&at) else { return self.alloc(size, zero) };
        if size <= cap {
            if zero && size > old {
                self.mem.write_bytes(at + old, &vec![0; (size - old) as usize])?;
            }
            self.heap.blocks.insert(at, (size, cap));
            return Ok(at);
        }
        let new = self.alloc(size, zero)?;
        let data = self.mem.bytes(at, old)?;
        self.mem.write_bytes(new, &data)?;
        self.free(at);
        Ok(new)
    }

    /// The address standing for a function KlikCore provides (or doesn't).
    pub fn api(&mut self, name: &str) -> u32 {
        if let Some(&i) = self.api_index.get(name) {
            return API_BASE + i * 16;
        }
        let i = self.apis.len() as u32;
        self.apis.push(match win32::find(name) {
            Some(d) => Api::Known(d),
            None => Api::Missing(name.to_string()),
        });
        self.api_index.insert(name.to_string(), i);
        API_BASE + i * 16
    }

    /// The address standing for the runtime's function `n`.
    pub fn runtime_function(&mut self, n: u32) -> u32 {
        let name = format!("rt:{n}");
        if let Some(&i) = self.api_index.get(&name) {
            return API_BASE + i * 16;
        }
        let i = self.apis.len() as u32;
        self.apis.push(Api::Runtime(n));
        self.api_index.insert(name, i);
        API_BASE + i * 16
    }

    /// Call a function from outside with stack arguments; gives back EAX. Everything is put
    /// back as it was if the call fails.
    pub fn call(&mut self, at: u32, args: &[u32]) -> R<u32> {
        self.steps = 0;
        let saved = (self.cpu.r, self.cpu.eip, self.cpu.f, self.cpu.top, self.depth, self.mem.r32(TEB)?);
        let r = self.nested(at, args);
        if r.is_err() {
            self.stopped_at = self.cpu.eip;
            if trace() {
                eprintln!("      failed near {:#x}, registers {:x?}, stack {:x?}", self.cpu.eip, self.cpu.r, self.mem.bytes(self.cpu.r[ESP], 96).map(|b| b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect::<Vec<_>>()));
            }
        }
        self.depth = saved.4;
        self.cpu.r = saved.0;
        self.cpu.eip = saved.1;
        self.cpu.f = saved.2;
        if r.is_err() {
            self.cpu.top = saved.3;
            self.mem.w32(TEB, saved.5)?;
        }
        r
    }

    /// A call from inside a provided function (a callback); the stack pointer and the
    /// registers functions must keep are as before afterwards.
    fn nested(&mut self, at: u32, args: &[u32]) -> R<u32> {
        if self.depth > 200 {
            return Err(Fault::TooLong);
        }
        let keep = self.cpu.r;
        let eip = self.cpu.eip;
        for &a in args.iter().rev() {
            self.cpu.push(&mut self.mem, a)?;
        }
        self.depth += 1;
        let me = self.depth;
        self.cpu.push(&mut self.mem, RETURN_BASE + me * 16)?;
        self.cpu.eip = at;
        match self.run(me) {
            Ok(()) => {}
            Err(Fault::Unwound(d)) if d == me => {}
            Err(e) => return Err(e),
        }
        self.depth = me - 1;
        let result = self.cpu.r[EAX];
        for i in [EBX, ESP, EBP, ESI, EDI] {
            self.cpu.r[i] = keep[i];
        }
        self.cpu.eip = eip;
        Ok(result)
    }

    fn run(&mut self, me: u32) -> R<()> {
        loop {
            if self.cpu.eip >= API_BASE {
                if self.cpu.eip >= RETURN_BASE {
                    let d = (self.cpu.eip - RETURN_BASE) / 16;
                    return if d == me { Ok(()) } else { Err(Fault::Unwound(d)) };
                }
                self.provided((self.cpu.eip - API_BASE) / 16)?;
                continue;
            }
            self.steps += 1;
            if self.steps > CALL_BUDGET {
                return Err(Fault::TooLong);
            }
            self.cpu.step(&mut self.mem)?;
        }
    }

    /// Argument `i` of the provided function being called.
    fn arg(&self, i: u32) -> R<u32> {
        self.mem.r32(self.cpu.r[ESP].wrapping_add(4 + i * 4))
    }

    /// Run a provided function and return to its caller.
    fn provided(&mut self, i: u32) -> R<()> {
        let api = self.apis.get(i as usize).cloned().ok_or(Fault::Access { at: self.cpu.eip, write: false })?;
        let (result, pops) = match api {
            Api::Known(d) => {
                if trace() {
                    let a: Vec<String> = (0..d.args.max(0) as u32).map(|k| format!("{:x}", self.arg(k).unwrap_or(0))).collect();
                    eprintln!("      {}({})", d.name, a.join(", "));
                }
                ((d.run)(self)?, d.args.max(0) as u32)
            }
            Api::Runtime(n) => {
                let (w, l) = (self.arg(1)?, self.arg(2)?);
                let r = self.runtime_call(n, self.arg(0)?, w, l)?;
                if trace() {
                    eprintln!("      runtime {n}({w:x}, {l:x}) = {r:x}");
                }
                (r, 3)
            }
            Api::Missing(name) => {
                self.missing.insert(name.clone());
                return Err(Fault::Missing(name));
            }
        };
        self.cpu.r[EAX] = result;
        self.cpu.eip = self.cpu.pop(&self.mem)?;
        self.cpu.r[ESP] = self.cpu.r[ESP].wrapping_add(pops * 4);
        Ok(())
    }

    /// The runtime's function table (the SDK's `callRunTimeFunction`).
    fn runtime_call(&mut self, n: u32, object: u32, w: u32, l: u32) -> R<u32> {
        Ok(match n {
            // Raise one of the object's conditions, now or on the next loop.
            0 | 1 => {
                if self.out.events.len() < 4096 {
                    self.out.events.push((object, w as i32));
                }
                0
            }
            // Memory for a string to return (13 is the same with the size in `w`, in bytes).
            2 | 13 => {
                let size = if n == 2 { l } else { w };
                let at = self.alloc(size.saturating_add(4).min(1 << 26), true)?;
                self.out.strings.push(at);
                at
            }
            // An expression's first / next parameter, or a condition's or action's next one.
            // `w`: 0 a whole number, 1 a string, 2 a decimal number.
            3 | 4 | 16 => match self.out.params.pop_front() {
                Some(Param::Int(v)) if w == 2 => (v as i32 as f32).to_bits(),
                Some(Param::Int(v)) => v,
                Some(Param::Float(v)) if w == 2 => v.to_bits(),
                Some(Param::Float(v)) => v as i32 as u32,
                None => 0,
            },
            // Pause, resume, redraw, position, window procedures, timers: nothing to do.
            5..=12 | 14 | 15 => 0,
            _ => return Err(Fault::Missing(format!("runtime function {n}"))),
        })
    }

    /// Raise an exception: ask each handler in turn, innermost first. One that catches it
    /// carries on from there and never comes back here.
    fn raise(&mut self, code: u32, flags: u32, params: &[u32]) -> R<u32> {
        let sp = self.cpu.r[ESP];
        let back = self.mem.r32(sp)?;
        // The exception record, and the registers at the time.
        let rec = self.cpu.r[ESP].wrapping_sub(0x500) & !15;
        let ctx = rec + 0x60;
        self.mem.write_bytes(rec, &[0; 0x400])?;
        for (i, v) in [code, flags, 0, back, params.len() as u32].iter().chain(params).enumerate() {
            self.mem.w32(rec + i as u32 * 4, *v)?;
        }
        self.mem.w32(ctx, 0x1003f)?;
        let r = self.cpu.r;
        let regs = [r[EDI], r[ESI], r[EBX], r[2], r[1], r[EAX], r[EBP], back, 0x1b, self.cpu.f.to_bits(), sp + 4, 0x23];
        for (i, v) in regs.into_iter().enumerate() {
            self.mem.w32(ctx + 0x9c + i as u32 * 4, v)?;
        }
        self.cpu.r[ESP] = rec - 0x20;
        let mut frame = self.mem.r32(TEB)?;
        while frame != u32::MAX {
            let handler = self.mem.r32(frame.wrapping_add(4))?;
            let answer = self.nested(handler, &[rec, frame, ctx, rec - 8])?;
            if answer == 0 {
                self.cpu.r[ESP] = sp;
                return Ok(0);
            }
            frame = self.mem.r32(frame)?;
        }
        Err(Fault::Exception(code))
    }

    /// Tell every handler inside `target` that it is being left, and drop them.
    fn unwind(&mut self, target: u32, record: u32) -> R<()> {
        let keep = self.cpu.r;
        let rec = if record != 0 {
            record
        } else {
            let at = (self.cpu.r[ESP].wrapping_sub(0x80)) & !15;
            self.mem.write_bytes(at, &[0; 0x50])?;
            self.mem.w32(at, 0xc000_0027)?;
            self.cpu.r[ESP] = at - 0x10;
            at
        };
        let flags = self.mem.r32(rec + 4)?;
        self.mem.w32(rec + 4, flags | if target == 0 { 6 } else { 2 })?;
        let mut frame = self.mem.r32(TEB)?;
        while frame != u32::MAX && frame != target {
            let (next, handler) = (self.mem.r32(frame)?, self.mem.r32(frame.wrapping_add(4))?);
            self.nested(handler, &[rec, frame, 0, 0])?;
            self.mem.w32(TEB, next)?;
            frame = next;
        }
        self.cpu.r = keep;
        Ok(())
    }

    pub fn module(&self, name: &str) -> Option<&Module> {
        self.modules.iter().find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// A string put in the plugin's memory, zero-terminated.
    pub fn put_text(&mut self, s: &str, unicode: bool) -> R<u32> {
        let data: Vec<u8> = if unicode {
            s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
        } else {
            win32::ansi(s).into_iter().chain([0]).collect()
        };
        let at = self.alloc(data.len() as u32, false)?;
        self.mem.write_bytes(at, &data)?;
        Ok(at)
    }

    pub fn text(&self, at: u32, unicode: bool) -> R<String> {
        if at == 0 {
            return Ok(String::new());
        }
        Ok(if unicode { String::from_utf16_lossy(&self.mem.wstr(at)?) } else { win32::from_ansi(&self.mem.cstr(at)?) })
    }
}

/// `KLIKCORE_PLUGIN_TRACE=1`: list the calls plugins make.
fn trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KLIKCORE_PLUGIN_TRACE").is_some())
}
