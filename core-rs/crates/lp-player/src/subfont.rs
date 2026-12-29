//! Android /system/fonts 中日韩字体族名解析（TTF/OTF/TTC name 表，对齐 core/player/subfont.go）。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const CJK_FONT_FILES: &[&str] = &[
    "NotoSansCJK-Regular.ttc",
    "NotoSansSC-Regular.otf",
    "NotoSansHans-Regular.otf",
    "DroidSansFallbackFull.ttf",
    "DroidSansFallback.ttf",
    "MiSansVF.ttf",
];

pub fn system_sub_font(dir: &str) -> String {
    let base = Path::new(dir);
    for name in CJK_FONT_FILES {
        let Ok(mut f) = File::open(base.join(name)) else {
            continue;
        };
        let fam = prefer_sc(&font_families(&mut f));
        if !fam.is_empty() {
            return fam;
        }
    }
    String::new()
}

fn prefer_sc(names: &[String]) -> String {
    for n in names {
        if n.ends_with(" SC") {
            return n.clone();
        }
    }
    names.first().cloned().unwrap_or_default()
}

fn read_at(f: &mut File, off: u64, n: usize) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(off)).ok()?;
    let mut buf = vec![0u8; n];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn be_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn font_families(f: &mut File) -> Vec<String> {
    let mut offsets = vec![0u64];
    if let Some(h) = read_at(f, 0, 12) {
        if &h[..4] == b"ttcf" {
            let n = be_u32(&h[8..12]).min(64);
            offsets.clear();
            for i in 0..n {
                if let Some(b) = read_at(f, 12 + 4 * i as u64, 4) {
                    offsets.push(be_u32(&b) as u64);
                }
            }
        }
    }
    offsets
        .into_iter()
        .filter_map(|off| {
            let name = family_at(f, off);
            if name.is_empty() { None } else { Some(name) }
        })
        .collect()
}

fn family_at(f: &mut File, off: u64) -> String {
    let Some(h) = read_at(f, off, 12) else {
        return String::new();
    };
    let num_tables = be_u16(&h[4..6]) as u64;
    for i in 0..num_tables {
        let Some(rec) = read_at(f, off + 12 + 16 * i, 16) else {
            return String::new();
        };
        if &rec[..4] != b"name" {
            continue;
        }
        let t = be_u32(&rec[8..12]) as u64;
        let Some(nh) = read_at(f, t, 6) else {
            return String::new();
        };
        let count = be_u16(&nh[2..4]) as u64;
        let str_off = t + be_u16(&nh[4..6]) as u64;
        for j in 0..count {
            let Some(nr) = read_at(f, t + 6 + 12 * j, 12) else {
                return String::new();
            };
            if be_u16(&nr[0..2]) != 3 || be_u16(&nr[4..6]) != 0x409 || be_u16(&nr[6..8]) != 1 {
                continue;
            }
            let len = be_u16(&nr[8..10]) as usize;
            let off2 = be_u16(&nr[10..12]) as u64;
            if len % 2 != 0 {
                return String::new();
            }
            let Some(raw) = read_at(f, str_off + off2, len) else {
                return String::new();
            };
            let u16s: Vec<u16> = raw.chunks_exact(2).map(be_u16).collect();
            return String::from_utf16_lossy(&u16s);
        }
    }
    String::new()
}
