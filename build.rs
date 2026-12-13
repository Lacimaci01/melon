// Embeds into melon.exe through the MSVC linker:
// * the application manifest (common controls v6, per-monitor DPI v2,
//   supported OS list);
// * the application icon res/melon.ico (made by scripts/make_icon.py), as
//   icon group 1. A compiled resource file (.res) is written here directly
//   from the .ico, so no resource compiler is needed; link.exe accepts .res
//   files as input.
use std::path::Path;

/// Icon group resource id; src/platform/windows.rs loads it by this number.
const ICON_GROUP_ID: u16 = 1;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = root.join("res").join("melon.manifest");
    let icon = root.join("res").join("melon.ico");
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env != "msvc" {
        return;
    }
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());

    let ico = std::fs::read(&icon).expect("res/melon.ico is missing (run scripts/make_icon.py)");
    let res = icon_res(&ico).expect("res/melon.ico is not a valid icon file");
    let out = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("melon-icon.res");
    std::fs::write(&out, res).expect("cannot write the icon resource file");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// One entry of a .res file: a resource with numeric type and name.
fn res_entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    let u32le = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    let u16le = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_le_bytes());
    u32le(out, data.len() as u32); // DataSize
    u32le(out, 32); // HeaderSize
    u16le(out, 0xFFFF); // TYPE as an ordinal
    u16le(out, kind);
    u16le(out, 0xFFFF); // NAME as an ordinal
    u16le(out, name);
    u32le(out, 0); // DataVersion
    u16le(out, flags); // MemoryFlags
    u16le(out, 0); // LanguageId: neutral
    u32le(out, 0); // Version
    u32le(out, 0); // Characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// .ico file -> .res file with one RT_ICON per image and an RT_GROUP_ICON.
fn icon_res(ico: &[u8]) -> Option<Vec<u8>> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const MOVEABLE_DISCARDABLE: u16 = 0x1010;
    const MOVEABLE_PURE_DISCARDABLE: u16 = 0x1030;
    let word = |at: usize| Some(u16::from_le_bytes(ico.get(at..at + 2)?.try_into().ok()?));
    let dword = |at: usize| Some(u32::from_le_bytes(ico.get(at..at + 4)?.try_into().ok()?));
    if word(0)? != 0 || word(2)? != 1 {
        return None;
    }
    let count = word(4)?;
    let mut res = Vec::new();
    // A .res file starts with an empty entry.
    res_entry(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&count.to_le_bytes());
    for i in 0..count {
        let e = 6 + 16 * i as usize;
        let size = dword(e + 8)? as usize;
        let offset = dword(e + 12)? as usize;
        let image = ico.get(offset..offset + size)?;
        let id = i + 1;
        res_entry(&mut res, RT_ICON, id, MOVEABLE_DISCARDABLE, image);
        // GRPICONDIRENTRY: the ICONDIRENTRY's first 12 bytes, then the id.
        group.extend_from_slice(ico.get(e..e + 12)?);
        group.extend_from_slice(&id.to_le_bytes());
    }
    res_entry(&mut res, RT_GROUP_ICON, ICON_GROUP_ID, MOVEABLE_PURE_DISCARDABLE, &group);
    Some(res)
}
