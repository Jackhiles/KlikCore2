//! Fusion 2.5+ custom shader definitions (`0x2243` Shaders), object shader assignments
//! (`0x2255` ObjectShaders2), layer effects (`0x3345` FrameLayerEffects), and frame effects
//! (`0x3349` FrameEffects).

use super::reader::{Blob, ByteReader};

/// One custom shader compiled into the application (`0x2243` Shaders chunk).
#[derive(Debug, Clone)]
pub struct ShaderDef {
    pub name: String,
    /// True if the shader samples the background texture (`bkd` / `bg` : register(s1)).
    pub bg_tex: bool,
    /// Parameter schema: (name, kind: 0 = int, 1 = float, 2 = color, 3 = int_float).
    pub params: Vec<(String, u8)>,
}

/// A shader attached to an object, layer, or frame, with its initial raw u32 parameter values.
#[derive(Debug, Clone)]
pub struct ShaderRef {
    pub shader_idx: usize,
    pub params: Vec<u32>,
}

/// Effect attached to a frame layer (`0x3345`) or the whole frame (`0x3349`).
#[derive(Debug, Clone)]
pub struct LayerEffect {
    pub ink_effect: u32,
    pub ink_param: u32,
    pub shader: Option<ShaderRef>,
}

impl LayerEffect {
    pub fn effect_id(&self) -> u16 {
        (self.ink_effect & 0x0FFF) as u16
    }
}

fn read_ascii_cstr(b: &[u8], off: usize) -> String {
    if off >= b.len() {
        return String::new();
    }
    let end = b[off..].iter().position(|&c| c == 0).map_or(b.len(), |p| off + p);
    String::from_utf8_lossy(&b[off..end]).into_owned()
}

/// Parse chunk `0x2243` (`Shaders`).
pub fn parse_shaders(body: &Blob) -> Vec<ShaderDef> {
    let raw = &body[..];
    let mut r = ByteReader::new(raw);
    let Ok(count) = r.read_u32() else {
        return Vec::new();
    };
    let mut offsets = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let Ok(off) = r.read_u32() else { return Vec::new() };
        offsets.push(off as usize);
    }
    let mut out = Vec::with_capacity(offsets.len());
    for off in offsets {
        if off + 16 > raw.len() {
            continue;
        }
        let u32_at = |p: usize| -> u32 {
            u32::from_le_bytes(raw[p..p + 4].try_into().unwrap_or([0; 4]))
        };
        let name_off = u32_at(off) as usize;
        let _data_off = u32_at(off + 4) as usize;
        let param_off = u32_at(off + 8) as usize;
        let bg_tex_flags = u32_at(off + 12);
        let name = read_ascii_cstr(raw, off + name_off);
        let mut params = Vec::new();
        if param_off > 0 && off + param_off + 12 <= raw.len() {
            let p = off + param_off;
            let pcount = u32_at(p) as usize;
            let types_off = u32_at(p + 4) as usize;
            let names_off = u32_at(p + 8) as usize;
            let mut cur = p + names_off;
            for k in 0..pcount {
                let kind = raw.get(p + types_off + k).copied().unwrap_or(1);
                let pname = read_ascii_cstr(raw, cur);
                cur = cur.saturating_add(pname.len() + 1);
                params.push((pname, kind));
            }
        }
        out.push(ShaderDef {
            name,
            bg_tex: (bg_tex_flags & 1) != 0,
            params,
        });
    }
    out
}

/// Parse chunk `0x2255` (`ObjectShaders2`): one entry per object definition in order.
pub fn parse_object_shaders2(body: &Blob) -> Vec<Option<ShaderRef>> {
    let raw = &body[..];
    let mut r = ByteReader::new(raw);
    let mut out = Vec::new();
    while r.remaining() >= 4 {
        let Ok(blen) = r.read_u32() else { break };
        let blen = blen as usize;
        if blen == 0 {
            out.push(None);
            continue;
        }
        if r.remaining() < blen {
            break;
        }
        let start = r.pos();
        let entry = if blen >= 8 {
            let sh_idx = r.read_u32().unwrap_or(u32::MAX);
            let pcnt = r.read_u32().unwrap_or(0) as usize;
            let mut params = Vec::with_capacity(pcnt);
            for _ in 0..pcnt {
                if r.pos() + 4 <= start + blen {
                    params.push(r.read_u32().unwrap_or(0));
                }
            }
            if sh_idx != u32::MAX {
                Some(ShaderRef { shader_idx: sh_idx as usize, params })
            } else {
                None
            }
        } else {
            None
        };
        let _ = r.seek(start + blen);
        out.push(entry);
    }
    out
}

/// Parse chunk `0x3345` (`FrameLayerEffects`): one 20-byte header per layer followed by param data.
pub fn parse_frame_layer_effects(body: &Blob, layer_count: usize) -> Vec<Option<LayerEffect>> {
    let raw = &body[..];
    let u32_at = |p: usize| -> u32 {
        raw.get(p..p + 4)
            .map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
    };
    let mut out = Vec::with_capacity(layer_count);
    for l in 0..layer_count {
        let off = l * 20;
        if off + 20 > raw.len() {
            out.push(None);
            continue;
        }
        let ink_effect = u32_at(off);
        let ink_param = u32_at(off + 4);
        let shader_idx = u32_at(off + 8);
        let pcnt = u32_at(off + 12) as usize;
        let poff = u32_at(off + 16) as usize;
        if ink_effect == 0 {
            out.push(None);
            continue;
        }
        let shader = if (ink_effect & 0x0FFF) == 13 && shader_idx != u32::MAX {
            let mut params = Vec::with_capacity(pcnt);
            for k in 0..pcnt {
                params.push(u32_at(poff + k * 4));
            }
            Some(ShaderRef { shader_idx: shader_idx as usize, params })
        } else {
            None
        };
        out.push(Some(LayerEffect { ink_effect, ink_param, shader }));
    }
    out
}

/// Parse chunk `0x3349` (`FrameEffects`): effect applied to the entire frame.
pub fn parse_frame_effect(body: &Blob) -> Option<LayerEffect> {
    let raw = &body[..];
    if raw.len() < 16 {
        return None;
    }
    let u32_at = |p: usize| -> u32 {
        raw.get(p..p + 4)
            .map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
    };
    let ink_effect = u32_at(0);
    let ink_param = u32_at(4);
    let shader_idx = u32_at(8);
    let pcnt = u32_at(12) as usize;
    if ink_effect == 0 {
        return None;
    }
    let shader = if (ink_effect & 0x0FFF) == 13 && shader_idx != u32::MAX {
        let mut params = Vec::with_capacity(pcnt);
        for k in 0..pcnt {
            params.push(u32_at(16 + k * 4));
        }
        Some(ShaderRef { shader_idx: shader_idx as usize, params })
    } else {
        None
    };
    Some(LayerEffect { ink_effect, ink_param, shader })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(v: Vec<u8>) -> Blob {
        Blob::new(v)
    }

    #[test]
    fn parse_shaders_reads_name_flags_and_params() {
        // One shader entry at offset 8: header (16B) + name + param block.
        let mut raw = Vec::new();
        raw.extend_from_slice(&1u32.to_le_bytes()); // count
        raw.extend_from_slice(&8u32.to_le_bytes()); // offset[0]
        // Entry at off=8:
        let name = b"ColorDodge.fx\0";
        let name_off = 16u32;
        let param_off = name_off + name.len() as u32;
        raw.extend_from_slice(&name_off.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes()); // data_off
        raw.extend_from_slice(&param_off.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes()); // bg_tex = true
        raw.extend_from_slice(name);
        // Param block: 2 params ("fBlend" float=1, "color" color=2).
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&12u32.to_le_bytes()); // types_off
        raw.extend_from_slice(&14u32.to_le_bytes()); // names_off
        raw.extend_from_slice(&[1u8, 2u8]);
        raw.extend_from_slice(b"fBlend\0color\0");

        let defs = parse_shaders(&blob(raw));
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "ColorDodge.fx");
        assert!(defs[0].bg_tex);
        assert_eq!(defs[0].params, vec![("fBlend".into(), 1), ("color".into(), 2)]);
    }

    #[test]
    fn parse_object_shaders2_and_layer_frame_effects() {
        let mut obj = Vec::new();
        obj.extend_from_slice(&0u32.to_le_bytes()); // object 0: none
        obj.extend_from_slice(&12u32.to_le_bytes()); // object 1: shader 2 with 1 param
        obj.extend_from_slice(&2u32.to_le_bytes());
        obj.extend_from_slice(&1u32.to_le_bytes());
        obj.extend_from_slice(&0x3f80_0000u32.to_le_bytes()); // 1.0f32
        let refs = parse_object_shaders2(&blob(obj));
        assert_eq!(refs.len(), 2);
        assert!(refs[0].is_none());
        let s = refs[1].as_ref().unwrap();
        assert_eq!(s.shader_idx, 2);
        assert_eq!(s.params, vec![0x3f80_0000]);

        // FrameLayerEffects: 2 layers (40 bytes headers + 4 bytes param data at offset 40).
        let mut fl = Vec::new();
        fl.extend_from_slice(&[0u8; 20]); // layer 0: none
        fl.extend_from_slice(&13u32.to_le_bytes()); // ink_effect = shader (13)
        fl.extend_from_slice(&0u32.to_le_bytes()); // ink_param
        fl.extend_from_slice(&5u32.to_le_bytes()); // shader_idx
        fl.extend_from_slice(&1u32.to_le_bytes()); // pcnt
        fl.extend_from_slice(&40u32.to_le_bytes()); // poff
        fl.extend_from_slice(&42u32.to_le_bytes()); // param[0]
        let layers = parse_frame_layer_effects(&blob(fl), 2);
        assert!(layers[0].is_none());
        let l1 = layers[1].as_ref().unwrap();
        assert_eq!(l1.effect_id(), 13);
        assert_eq!(l1.shader.as_ref().unwrap().shader_idx, 5);
        assert_eq!(l1.shader.as_ref().unwrap().params, vec![42]);

        // FrameEffects: ink 13, shader 7, 1 param.
        let mut fe = Vec::new();
        fe.extend_from_slice(&13u32.to_le_bytes());
        fe.extend_from_slice(&0u32.to_le_bytes());
        fe.extend_from_slice(&7u32.to_le_bytes());
        fe.extend_from_slice(&1u32.to_le_bytes());
        fe.extend_from_slice(&99u32.to_le_bytes());
        let eff = parse_frame_effect(&blob(fe)).unwrap();
        assert_eq!(eff.effect_id(), 13);
        assert_eq!(eff.shader.as_ref().unwrap().params, vec![99]);
    }
}
