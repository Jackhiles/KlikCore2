//! The interpreter against the real thing: the same instruction bytes run on this
//! computer's processor and in the emulator, on many inputs.

use super::cpu::{Cpu, Flags};
use super::mem::Mem;

fn emulated(code: &[u8], setup: impl Fn(&mut Cpu)) -> Result<Cpu, super::Fault> {
    let mut m = Mem::default();
    m.map(0x1000, 0x1000).unwrap();
    m.map(0x8000, 0x1000).unwrap();
    m.write_bytes(0x1000, code).unwrap();
    let mut c = Cpu { eip: 0x1000, ..Default::default() };
    c.r[4] = 0x8800;
    setup(&mut c);
    while c.eip < 0x1000 + code.len() as u32 {
        c.step(&mut m)?;
    }
    Ok(c)
}

const VALUES: [u32; 14] =
    [0, 1, 2, 7, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0xffff, 0x1234_5678, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff];

#[cfg(target_arch = "x86_64")]
mod native {
    use super::*;
    use std::arch::asm;

    /// Run bytes using EAX, ECX, EDX and the flags on the real processor, then compare.
    /// `$ignore` are flags the instruction leaves undefined.
    macro_rules! same {
        ($ignore:expr, $a:expr, $c:expr, $d:expr, $f:expr; $($b:literal),*) => {{
            let (mut a, mut c, mut d): (u32, u32, u32) = ($a, $c, $d);
            let mut f: u64 = $f as u64;
            // SAFETY: register-only instructions that touch just the operands named here.
            unsafe {
                asm!("push {f}", "popfq", concat!(".byte ", $(stringify!($b), ",",)* "0x90"), "pushfq", "pop {f}",
                    f = inout(reg) f, inout("eax") a, inout("ecx") c, inout("edx") d);
            }
            let e = emulated(&[$($b),*], |x| { x.r[0] = $a; x.r[1] = $c; x.r[2] = $d; x.f = Flags::from_bits($f); }).unwrap();
            let want = (a, c, d, f as u32 & 0x8d5 & !$ignore);
            let got = (e.r[0], e.r[1], e.r[2], e.f.to_bits() & 0x8d5 & !$ignore);
            assert_eq!(got, want, "{:02x?} with {:x} {:x} {:x} flags {:x}", [$($b),*], $a, $c, $d, $f);
        }};
    }

    #[test]
    fn arithmetic() {
        for a in VALUES {
            for c in VALUES {
                for f in [2u32, 3] {
                    macro_rules! ops { ($ign:expr; $([$($b:literal),*])*) => { $(same!($ign, a, c, 0, f; $($b),*);)* } }
                    // add or adc sbb and sub xor cmp test; each on 32, 16 and 8 bits.
                    ops!(0; [0x01,0xc8] [0x11,0xc8] [0x19,0xc8] [0x29,0xc8] [0x39,0xc8]
                        [0x66,0x01,0xc8] [0x66,0x11,0xc8] [0x66,0x19,0xc8] [0x66,0x29,0xc8]
                        [0x00,0xc8] [0x10,0xc8] [0x18,0xc8] [0x28,0xc8] [0x38,0xe1] [0x00,0xec]
                        [0xf7,0xd8] [0xf6,0xd8] [0x66,0xf7,0xd8] [0xff,0xc0] [0xff,0xc8] [0xfe,0xc4] [0x66,0xff,0xc8]
                        [0x83,0xc0,0xf0] [0x04,0x91] [0x0f,0xc1,0xc8] [0x0f,0xb1,0xc8]);
                    // The auxiliary flag is undefined after logic.
                    ops!(0x10; [0x09,0xc8] [0x21,0xc8] [0x31,0xc8] [0x85,0xc8] [0x20,0xe0] [0x66,0x31,0xc8]);
                    ops!(0; [0x0f,0xb6,0xc1] [0x0f,0xbf,0xc1] [0x0f,0xbe,0xc5] [0x66,0x0f,0xbe,0xc1] [0x98] [0x99] [0x66,0x99] [0x9f] [0x9e]
                        [0x0f,0x42,0xc1] [0x0f,0x92,0xc4] [0x87,0xc8] [0x86,0xe1] [0x0f,0xc8] [0xf7,0xd0] [0x8d,0x44,0x88,0x12]);
                    // Multiplication defines only carry and overflow.
                    ops!(0xd4; [0xf7,0xe1] [0xf7,0xe9] [0xf6,0xe1] [0xf6,0xe9] [0x66,0xf7,0xe1] [0x66,0xf7,0xe9]
                        [0x0f,0xaf,0xc1] [0x66,0x0f,0xaf,0xc1] [0x6b,0xc1,0xf9]);
                    // Bit tests define only carry; bit scans only zero.
                    ops!(0x8d4; [0x0f,0xa3,0xc8] [0x0f,0xab,0xc8] [0x0f,0xb3,0xc8] [0x0f,0xba,0xf8,0x25]);
                    if c != 0 {
                        ops!(0x895; [0x0f,0xbc,0xc1] [0x0f,0xbd,0xc1]);
                    }
                }
            }
        }
    }

    #[test]
    fn shifts() {
        for a in VALUES {
            for c in 0..34u32 {
                for f in [2u32, 3] {
                    let n = c & 31;
                    // Overflow is defined for shifts by one only; auxiliary never (and
                    // nothing changes for zero).
                    let ign = if n == 0 { 0 } else if n == 1 { 0x10 } else { 0x810 };
                    macro_rules! ops { ($ign:expr; $([$($b:literal),*])*) => { $(same!($ign, a, c, 0x9abc_def1u32, f; $($b),*);)* } }
                    ops!(ign; [0xd3,0xe0] [0xd3,0xe8] [0xd3,0xf8] [0xd3,0xc0] [0xd3,0xc8] [0xd3,0xd0] [0xd3,0xd8] [0x0f,0xa5,0xd0] [0x0f,0xad,0xd0]);
                    // Past the operand's width the carry is undefined too.
                    let ign = if n >= 8 { 0x811 } else { ign };
                    ops!(ign; [0xd2,0xe0] [0xd2,0xe8] [0xd2,0xf8]);
                    let ign = if n >= 16 { 0x811 } else { ign };
                    ops!(ign; [0x66,0xd3,0xe0] [0x66,0xd3,0xe8] [0x66,0xd3,0xf8]);
                    let ign = if n == 0 { 0 } else if n == 1 { 0x10 } else { 0x810 };
                    ops!(ign; [0x66,0xd3,0xc0] [0x66,0xd3,0xc8] [0x66,0xd3,0xd0] [0x66,0xd3,0xd8] [0xd2,0xd0] [0xd2,0xd8] [0xd2,0xc0] [0xd2,0xc8]);
                }
            }
        }
    }

    #[test]
    fn division() {
        for a in VALUES {
            for c in VALUES {
                if c == 0 {
                    continue;
                }
                let d = if a >> 31 != 0 { u32::MAX } else { 0 };
                same!(0x8d5, a, c, 0u32, 2u32; 0xf7, 0xf1);
                if !(a == 0x8000_0000 && c == u32::MAX) {
                    same!(0x8d5, a, c, d, 2u32; 0xf7, 0xf9);
                }
                if c & 0xff != 0 && (a & 0xffff) / (c & 0xff) < 256 {
                    same!(0x8d5, a, c, 0u32, 2u32; 0xf6, 0xf1);
                }
            }
        }
        assert!(emulated(&[0xf7, 0xf1], |_| {}).is_err());
    }

    /// The same for two SSE registers: `op xmm0, xmm1`.
    macro_rules! same_sse {
        ($a:expr, $b:expr; $($x:literal),*) => {{
            let (mut a, b): (u128, u128) = ($a, $b);
            // SAFETY: works on the two registers only.
            unsafe {
                let (p, q) = (&mut a as *mut u128, &b as *const u128);
                asm!("movdqu xmm0, [{p}]", "movdqu xmm1, [{q}]", concat!(".byte ", $(stringify!($x), ",",)* "0x90"), "movdqu [{p}], xmm0",
                    p = in(reg) p, q = in(reg) q, out("xmm0") _, out("xmm1") _);
            }
            let e = emulated(&[$($x),*], |c| { c.xmm[0] = $a; c.xmm[1] = $b; }).unwrap();
            assert_eq!(e.xmm[0], a, "{:02x?} with {:032x} {:032x}: got {:032x}, want {a:032x}", [$($x),*], $a, $b, e.xmm[0]);
        }};
    }

    #[test]
    fn packed_integers() {
        let v = [
            0x0011_2233_4455_6677_8899_aabb_ccdd_eeffu128,
            0x7fff_8000_ffff_0001_8080_7f7f_0102_fffe,
            0,
            u128::MAX,
            0x0000_0000_0000_0003_0000_0000_0000_0005,
        ];
        for a in v {
            for b in v {
                macro_rules! ops { ($($op:literal)*) => { $(same_sse!(a, b; 0x66, 0x0f, $op, 0xc1);)* } }
                ops!(0x60 0x61 0x62 0x63 0x64 0x65 0x66 0x67 0x68 0x69 0x6a 0x6b 0x6c 0x6d 0x74 0x75 0x76
                    0xd1 0xd2 0xd3 0xd4 0xd5 0xd8 0xd9 0xda 0xdb 0xdc 0xdd 0xde 0xdf 0xe0 0xe1 0xe2 0xe3 0xe4 0xe5 0xe8 0xe9 0xea 0xeb
                    0xec 0xed 0xee 0xef 0xf1 0xf2 0xf3 0xf4 0xf5 0xf6 0xf8 0xf9 0xfa 0xfb 0xfc 0xfd 0xfe);
                same_sse!(a, b; 0x66, 0x0f, 0x70, 0xc1, 0x1b);
                same_sse!(a, b; 0xf2, 0x0f, 0x70, 0xc1, 0x2d);
                same_sse!(a, b; 0xf3, 0x0f, 0x70, 0xc1, 0x93);
                same_sse!(a, b; 0x0f, 0xc6, 0xc1, 0x9c);
                same_sse!(a, b; 0x66, 0x0f, 0xc6, 0xc1, 0x01);
                same_sse!(a, b; 0x66, 0x0f, 0x73, 0xd8, 0x05);
                same_sse!(a, b; 0x66, 0x0f, 0x73, 0xf8, 0x0b);
                same_sse!(a, b; 0x66, 0x0f, 0x72, 0xe0, 0x07);
                same_sse!(a, b; 0x66, 0x0f, 0x71, 0xf0, 0x03);
                same_sse!(a, b; 0x0f, 0x12, 0xc1);
                same_sse!(a, b; 0x0f, 0x16, 0xc1);
                same_sse!(a, b; 0xf3, 0x0f, 0x7e, 0xc1);
                same_sse!(a, b; 0x0f, 0x14, 0xc1);
                same_sse!(a, b; 0x66, 0x0f, 0x15, 0xc1);
            }
        }
    }

    #[test]
    fn packed_floats() {
        let f = |v: [f32; 4]| v.iter().enumerate().fold(0u128, |o, (i, x)| o | (x.to_bits() as u128) << (i * 32));
        let d = |v: [f64; 2]| v[0].to_bits() as u128 | (v[1].to_bits() as u128) << 64;
        let singles = [f([1.5, -2.25, 0.0, 1e30]), f([3.0, 0.1, -0.0, 7.5]), f([2.5, 1e9, -3.7, 4.0])];
        for a in singles {
            for b in singles {
                macro_rules! ops { ($($op:literal)*) => { $(same_sse!(a, b; 0x0f, $op, 0xc1); same_sse!(a, b; 0xf3, 0x0f, $op, 0xc1);)* } }
                ops!(0x58 0x59 0x5c 0x5d 0x5f);
                same_sse!(a, b; 0x0f, 0x5b, 0xc1);
                same_sse!(a, b; 0xf3, 0x0f, 0x5b, 0xc1);
                same_sse!(a, b; 0x66, 0x0f, 0x5b, 0xc1);
                same_sse!(a, b; 0x0f, 0x5a, 0xc1);
                same_sse!(a, b; 0xf3, 0x0f, 0x5a, 0xc1);
                same_sse!(a, b; 0x0f, 0xc2, 0xc1, 0x01);
                same_sse!(a, b; 0xf3, 0x0f, 0xc2, 0xc1, 0x05);
            }
        }
        let doubles = [d([1.5, -2.25]), d([3.0, 0.1]), d([1e10, -7.5])];
        for a in doubles {
            for b in doubles {
                macro_rules! ops { ($($op:literal)*) => { $(same_sse!(a, b; 0x66, 0x0f, $op, 0xc1); same_sse!(a, b; 0xf2, 0x0f, $op, 0xc1);)* } }
                ops!(0x58 0x59 0x5c 0x5d 0x5e 0x5f 0x5a);
                same_sse!(a, b; 0x66, 0x0f, 0xe6, 0xc1);
                same_sse!(a, b; 0xf2, 0x0f, 0xe6, 0xc1);
                same_sse!(a, b; 0xf3, 0x0f, 0xe6, 0xc1);
                same_sse!(a, b; 0x66, 0x0f, 0xc2, 0xc1, 0x02);
            }
        }
    }

    /// x87: load two doubles (st1 = a, st0 = b), run, compare st0 and st1 closely.
    #[test]
    fn floating_point_stack() {
        for (a, b) in [(1.5f64, 2.0f64), (-7.25, 3.0), (100.0, 0.5), (0.3, 9.0), (5.0, 5.0)] {
            macro_rules! x87 { ($([$($x:literal),*])*) => { $({
                let (mut st0, mut st1, mut sw) = (0f64, 0f64, 0u16);
                // SAFETY: pushes two numbers and pops two; memory operands are locals.
                unsafe {
                    asm!("fninit", "fld qword ptr [{a}]", "fld qword ptr [{b}]", concat!(".byte ", $(stringify!($x), ",",)* "0x90"),
                        "fnstsw word ptr [{s}]", "fstp qword ptr [{x}]", "fstp qword ptr [{y}]", "fninit",
                        a = in(reg) &a, b = in(reg) &b, x = in(reg) &mut st0, y = in(reg) &mut st1, s = in(reg) &mut sw,
                        out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _, out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _);
                }
                let e = emulated(&[$($x),*], |c| { c.fpush(a); c.fpush(b); }).unwrap();
                let close = |p: f64, q: f64| p == q || (p - q).abs() <= 1e-14 * q.abs().max(1.0) || p.is_nan() && q.is_nan();
                let got = (e.st[e.top], e.st[(e.top + 1) & 7]);
                assert!(close(got.0, st0) && close(got.1, st1), "{:02x?} on {a} {b}: got {got:?}, want {:?}", [$($x),*], (st0, st1));
                assert_eq!(e.fsw & 0x4500, sw & 0x4500, "{:02x?} on {a} {b}: comparison bits", [$($x),*]);
            })* } }
            x87!([0xd8,0xc1] [0xd8,0xc9] [0xd8,0xe1] [0xd8,0xe9] [0xd8,0xf1] [0xd8,0xf9] [0xd8,0xd1]
                [0xdc,0xc1] [0xdc,0xc9] [0xdc,0xe1] [0xdc,0xe9] [0xdc,0xf1] [0xdc,0xf9] [0xdd,0xe1]
                [0xd9,0xc9] [0xd9,0xe0] [0xd9,0xe1] [0xd9,0xfa] [0xd9,0xfc] [0xd9,0xe4]);
        }
        // The two-number functions, and 2^x - 1 for small x.
        for (a, b) in [(3.0f64, 0.5f64), (-2.0, 0.25)] {
            let e = emulated(&[0xd9, 0xf1], |c| { c.fpush(a); c.fpush(b); }).unwrap();
            assert!((e.st[e.top] - a * b.log2()).abs() < 1e-14);
            let e = emulated(&[0xd9, 0xf0], |c| c.fpush(b)).unwrap();
            assert!((e.st[e.top] - (b.exp2() - 1.0)).abs() < 1e-15);
        }
    }
}

#[test]
fn extended_numbers_survive() {
    for v in [0.0, -0.0, 1.0, -2.5, 1e300, 1e-310, f64::MIN_POSITIVE, f64::INFINITY, std::f64::consts::PI] {
        let (m, e) = super::fpu::to_f80(v);
        assert_eq!(super::fpu::from_f80(m, e).to_bits(), v.to_bits(), "{v}");
    }
}

#[test]
fn string_instructions_repeat() {
    // rep movsb, then repne scasb for the byte 3.
    let mut m = Mem::default();
    m.map(0x1000, 0x3000).unwrap();
    m.write_bytes(0x1000, &[0xf3, 0xa4, 0xf2, 0xae]).unwrap();
    m.write_bytes(0x2000, &[1, 2, 3, 4]).unwrap();
    let mut c = Cpu { eip: 0x1000, ..Default::default() };
    (c.r[6], c.r[7], c.r[1]) = (0x2000, 0x3000, 4);
    c.step(&mut m).unwrap();
    assert_eq!(m.bytes(0x3000, 4).unwrap(), [1, 2, 3, 4]);
    (c.r[7], c.r[1], c.r[0]) = (0x3000, 10, 3);
    c.step(&mut m).unwrap();
    assert_eq!((c.r[7], c.r[1], c.f.zf), (0x3003, 7, true));
}
