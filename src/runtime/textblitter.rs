//! The Text Blitter extension (`txtblt`): text drawn with a bitmap font, an image holding
//! a grid of character cells.
//!
//! Its stored settings (worked out from games' data): width and height at 4 / 6 (u16);
//! the text at 140 (zero-terminated); the cell width and height at 1424 / 1428 (i32), then
//! the extra space between characters and between lines (three-line boxes 48 high hold
//! exactly four 8-pixel lines spaced by 4); the font image's handle at 1468 (u16) and its width at 1444, followed at 1470 by the
//! characters in the order they lie in the image (zero-terminated); and from 2496 one
//! 16-byte record per character code, starting at the space (32), whose first two i32 are
//! that character's position in the image.
//!
//! The text is laid out from the top-left: lines break at line breaks, and words wrap at
//! the object's width. The actions' and expressions' names and numbers are the plugin's own
//! (`--plugins` lists them). The object's stored alignment isn't known: text starts at the
//! top left until an action aligns it.

use super::value::Value;
use std::collections::HashMap;

const TEXT_AT: usize = 140;
const CELL_SIZE_AT: usize = 1424;
const IMAGE_AT: usize = 1468;
const CHARS_AT: usize = 1470;
const CELLS_AT: usize = 2496;

#[derive(Debug, Clone, PartialEq)]
pub struct BlitFont {
    /// The font image (image bank handle).
    pub image: u32,
    pub cell_w: f32,
    pub cell_h: f32,
    /// The object's box.
    pub w: f32,
    pub h: f32,
    /// Extra pixels between characters and between lines (can be negative).
    pub space: (f32, f32),
    /// 0 left / top, 1 centre, 2 right / bottom.
    pub align: (i32, i32),
    /// Top, left, right, bottom.
    pub margins: [f32; 4],
    pub scroll: (f32, f32),
    pub wrap: bool,
    /// Colours swapped in the font image ("replace colour").
    pub recolor: Vec<([u8; 3], [u8; 3])>,
    /// The characters in cell order.
    pub order: String,
    /// Characters per row of the font image.
    columns: usize,
    /// Animation speed, type and parameters: kept for the game to read back, not drawn.
    pub anim: (i32, i32, [i32; 8]),
    /// Character -> its cell's top-left corner in the image.
    cells: HashMap<char, (f32, f32)>,
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn i32_at(d: &[u8], o: usize) -> Option<i32> {
    d.get(o..o + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Zero-terminated single-byte text (Windows-1252 as Latin-1, which covers the fonts' range).
fn cstr(d: &[u8], o: usize, max: usize) -> String {
    d.get(o..(o + max).min(d.len())).unwrap_or(&[]).iter().take_while(|&&b| b != 0).map(|&b| b as char).collect()
}

impl BlitFont {
    /// The font and the initial text from the object's settings.
    pub fn from_data(d: &[u8]) -> Option<(Self, String)> {
        let (w, h) = (u16_at(d, 4)? as f32, u16_at(d, 6)? as f32);
        let (cw, ch) = (i32_at(d, CELL_SIZE_AT)?, i32_at(d, CELL_SIZE_AT + 4)?);
        if cw <= 0 || ch <= 0 {
            return None;
        }
        let image = u16_at(d, IMAGE_AT)? as u32;
        let order = cstr(d, CHARS_AT, CELLS_AT - CHARS_AT);
        let mut cells = HashMap::new();
        for c in 32..=255u8 {
            let at = CELLS_AT + (c as usize - 32) * 16;
            let (Some(x), Some(y)) = (i32_at(d, at), i32_at(d, at + 4)) else { break };
            cells.insert(c as char, (x as f32, y as f32));
        }
        let columns = (i32_at(d, CELL_SIZE_AT + 20)? / cw).max(1) as usize;
        let text = cstr(d, TEXT_AT, CELL_SIZE_AT - TEXT_AT);
        let space = (i32_at(d, CELL_SIZE_AT + 8)? as f32, i32_at(d, CELL_SIZE_AT + 12)? as f32);
        // Spacing that would run characters or lines together backwards isn't spacing.
        let space = if space.0 <= -(cw as f32) || space.1 <= -(ch as f32) { (0.0, 0.0) } else { space };
        let font = Self {
            image,
            cell_w: cw as f32,
            cell_h: ch as f32,
            w,
            h,
            space,
            align: (0, 0),
            margins: [0.0; 4],
            scroll: (0.0, 0.0),
            wrap: true,
            recolor: Vec::new(),
            order,
            columns,
            anim: (0, 0, [0; 8]),
            cells,
        };
        Some((font, text))
    }

    /// "Set character map": the characters in the order they lie in the font image.
    pub fn set_map(&mut self, order: &str) {
        self.order = order.to_string();
        for (k, c) in order.chars().enumerate() {
            let (col, row) = (k % self.columns, k / self.columns);
            self.cells.insert(c, (col as f32 * self.cell_w, row as f32 * self.cell_h));
        }
    }

    /// Pixels from one character / line to the next.
    fn pitch(&self) -> (f32, f32) {
        ((self.cell_w + self.space.0).max(1.0), (self.cell_h + self.space.1).max(1.0))
    }

    /// The text as drawn: broken at line breaks, and between words at the object's width.
    pub fn lines(&self, text: &str) -> Vec<String> {
        let inner = self.w - self.margins[1] - self.margins[2];
        // The last character of a line needs no space after it.
        let per_line = if self.wrap { (((inner + self.space.0) / self.pitch().0).floor() as usize).max(1) } else { usize::MAX };
        let mut lines: Vec<String> = Vec::new();
        for raw in text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
            // Word wrap at the object's width (a word longer than a line is cut).
            let mut line: Vec<char> = Vec::new();
            for word in raw.split_inclusive(' ') {
                let chars: Vec<char> = word.chars().collect();
                let len = chars.iter().filter(|&&c| c != ' ').count().max(if word.trim().is_empty() { 0 } else { 1 });
                if !line.is_empty() && line.len().saturating_add(len) > per_line {
                    lines.push(std::mem::take(&mut line).into_iter().collect());
                }
                for c in chars {
                    if line.len() == per_line {
                        lines.push(std::mem::take(&mut line).into_iter().collect());
                    }
                    if !(line.is_empty() && c == ' ' && !lines.is_empty()) {
                        line.push(c);
                    }
                }
            }
            lines.push(line.into_iter().collect());
        }
        lines
    }

    /// Where each character goes: (x, y) in the image, (x, y) in the object.
    pub fn layout(&self, text: &str) -> Vec<[f32; 4]> {
        let (px, py) = self.pitch();
        let [top, left, right, bottom] = self.margins;
        let place = |how: i32, from: f32, room: f32, size: f32| match how {
            1 => from + ((room - size) / 2.0).floor(),
            2 => from + room - size,
            _ => from,
        };
        let lines = self.lines(text);
        let height = lines.len() as f32 * py - self.space.1;
        let y0 = place(self.align.1, top, self.h - top - bottom, height) - self.scroll.1;
        let mut out = Vec::new();
        for (row, line) in lines.iter().enumerate() {
            let line = if self.align.0 == 0 { line.as_str() } else { line.trim_end() };
            let width = line.chars().count() as f32 * px - self.space.0;
            let x0 = place(self.align.0, left, self.w - left - right, width) - self.scroll.0;
            for (col, c) in line.chars().enumerate() {
                if let Some(&(sx, sy)) = self.cells.get(&c).filter(|_| c != ' ') {
                    out.push([sx, sy, x0 + col as f32 * px, y0 + row as f32 * py]);
                }
            }
        }
        out
    }

    /// An action with one number (or none); false if it isn't one handled here.
    pub fn action(&mut self, num: i16, v: f64, v2: f64) -> bool {
        let f = v as f32;
        match num {
            84 => self.cell_w = f.max(1.0),
            85 => self.cell_h = f.max(1.0),
            111 => self.wrap = true,
            112 => self.wrap = false,
            113 => self.wrap = !self.wrap,
            116 => self.align.0 = v as i32,
            117 => self.align.1 = v as i32,
            118..=121 => self.margins[(num - 118) as usize] = f,
            122 => self.scroll.0 = f,
            123 => self.scroll.1 = f,
            124 => self.space.0 = f,
            125 => self.space.1 = f,
            130 => self.anim.0 = v as i32,
            131 => self.anim.1 = v as i32,
            132 => {
                if let Some(p) = self.anim.2.get_mut(v.max(0.0) as usize) {
                    *p = v2 as i32;
                }
            }
            137 => {
                let rgb = |c: f64| {
                    let c = c as i64 as u32;
                    [c as u8, (c >> 8) as u8, (c >> 16) as u8]
                };
                let (from, to) = (rgb(v), rgb(v2));
                self.recolor.retain(|r| r.0 != from);
                self.recolor.push((from, to));
            }
            138 => self.w = f.max(0.0),
            139 => self.h = f.max(0.0),
            _ => return false,
        }
        true
    }

    /// An expression about the text or the layout (`a`: its numbers, `s`: its text).
    pub fn expression(&self, num: i16, text: &str, a: &[i32], s: &str) -> Option<Value> {
        let n = a.first().copied().unwrap_or(0).max(0) as usize;
        let int = |v: f32| Value::Int(v as i32);
        let len = text.chars().count();
        Some(match num {
            80 => Value::Str(text.to_string()),
            81 => int(self.cell_w),
            82 => int(self.cell_h),
            84 => Value::Str(self.order.clone()),
            89 => Value::Int(self.align.0),
            90 => Value::Int(self.align.1),
            91..=94 => int(self.margins[(num - 91) as usize]),
            95 => int(self.scroll.0),
            96 => int(self.scroll.1),
            97 => int(self.space.0),
            98 => int(self.space.1),
            101 => int(self.w),
            102 => int(self.h),
            103 => Value::Int(s.chars().next().map_or(0, |c| c as i32)),
            104 => Value::Str(char::from_u32(n as u32).map(String::from).unwrap_or_default()),
            105 => Value::Str(text.to_uppercase()),
            106 => Value::Str(text.to_lowercase()),
            107 => Value::Str(text.chars().rev().collect()),
            108 => Value::Str(text.chars().take(n).collect()),
            109 => Value::Str(text.chars().skip(len.saturating_sub(n)).collect()),
            110 => Value::Str(text.chars().skip(n).take(a.get(1).copied().unwrap_or(0).max(0) as usize).collect()),
            111 => Value::Int(len as i32),
            112 => Value::Int(self.lines(text).len() as i32),
            // Lines count from 0 here (unconfirmed).
            113 => Value::Str(self.lines(text).get(n).cloned().unwrap_or_default()),
            116 => Value::Int(self.anim.0),
            117 => Value::Int(self.anim.1),
            118 => Value::Int(self.anim.2.get(n).copied().unwrap_or(0)),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(text: &str, w: u16) -> Vec<u8> {
        let mut d = vec![0u8; CELLS_AT + 256 * 16];
        d[4..6].copy_from_slice(&w.to_le_bytes());
        d[6..8].copy_from_slice(&40u16.to_le_bytes());
        d[TEXT_AT..TEXT_AT + text.len()].copy_from_slice(text.as_bytes());
        d[CELL_SIZE_AT..CELL_SIZE_AT + 4].copy_from_slice(&8i32.to_le_bytes());
        d[CELL_SIZE_AT + 4..CELL_SIZE_AT + 8].copy_from_slice(&10i32.to_le_bytes());
        d[IMAGE_AT..IMAGE_AT + 2].copy_from_slice(&914u16.to_le_bytes());
        d[CELL_SIZE_AT + 20..CELL_SIZE_AT + 24].copy_from_slice(&64i32.to_le_bytes());
        // Not starting with the space: the records don't follow this order.
        let order = "ABab ";
        d[CHARS_AT..CHARS_AT + order.len()].copy_from_slice(order.as_bytes());
        for (k, c) in order.bytes().enumerate() {
            let at = CELLS_AT + (c as usize - 32) * 16;
            d[at..at + 4].copy_from_slice(&((k as i32) * 8).to_le_bytes());
        }
        d
    }

    #[test]
    fn reads_settings_and_lays_out() {
        let (f, text) = BlitFont::from_data(&data("Ab", 80)).unwrap();
        assert_eq!((f.image, f.cell_w, f.cell_h, f.w), (914, 8.0, 10.0, 80.0));
        assert_eq!(text, "Ab");
        // "A" is cell 0, "b" cell 3 (x 24); placed side by side.
        assert_eq!(f.layout("Ab"), vec![[0.0, 0.0, 0.0, 0.0], [24.0, 0.0, 8.0, 0.0]]);
        // Line breaks start a new row.
        assert_eq!(f.layout("A\r\nB")[1], [8.0, 0.0, 0.0, 10.0]);
        // A new map puts characters elsewhere: 8 per row here, so the ninth starts row two.
        let mut f = f;
        f.set_map("12345678A");
        assert_eq!(f.layout("A")[0][..2], [0.0, 10.0]);
    }

    #[test]
    fn words_wrap_at_the_width() {
        // 3 characters per line: "ab ab" -> "ab" / "ab".
        let (f, _) = BlitFont::from_data(&data("", 24)).unwrap();
        let cells = f.layout("ab ab");
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[2][3], 10.0);
        assert_eq!(cells[2][2], 0.0);
    }

    #[test]
    fn alignment_spacing_and_line_count() {
        let (mut f, _) = BlitFont::from_data(&data("", 80)).unwrap();
        f.space = (0.0, 4.0);
        assert_eq!(f.layout("A\nB")[1][3], 14.0);
        // "AB" is 16 wide in an 80-pixel box, 10 high in a 40-pixel one.
        assert!(f.action(116, 1.0, 0.0) && f.action(117, 2.0, 0.0));
        assert_eq!(f.layout("AB")[0][2..], [32.0, 30.0]);
        assert!(f.action(116, 2.0, 0.0));
        assert_eq!(f.layout("AB")[0][2], 64.0);
        assert_eq!(f.expression(112, "A\nB\nab", &[], ""), Some(Value::Int(3)));
        assert!(!f.action(79, 0.0, 0.0));
    }
}
