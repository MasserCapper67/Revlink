//! (Same parser as rlhook's: a hook DLL cannot link another one.) Just enough PE32+ parsing to find import address table slots of a
//! module that is mapped in memory. Works on any byte slice laid out like
//! a loaded image, which keeps it testable off Windows.

/// One imported function: where its address lives and how it is named.
#[derive(Debug, PartialEq, Eq)]
pub struct Import {
    /// Lower-cased DLL name.
    pub dll: String,
    pub name: Option<String>,
    pub ordinal: Option<u16>,
    /// Offset of the 8-byte address slot from the image base.
    pub slot_rva: usize,
}

fn u16_at(image: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(image.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(image: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(image.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn u64_at(image: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(image.get(at..at + 8)?.try_into().ok()?))
}

fn cstr_at(image: &[u8], at: usize) -> Option<String> {
    let bytes = image.get(at..)?;
    let end = bytes.iter().take(512).position(|b| *b == 0)?;
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// `SizeOfImage` of a mapped PE32+ module, given at least its headers.
pub fn image_size(headers: &[u8]) -> Option<usize> {
    let nt = nt_headers(headers)?;
    u32_at(headers, nt + 24 + 56)
}

fn nt_headers(image: &[u8]) -> Option<usize> {
    if image.get(..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(image, 0x3C)?;
    // "PE\0\0", then a PE32+ optional header.
    (image.get(nt..nt + 4)? == b"PE\0\0" && u16_at(image, nt + 24)? == 0x20B).then_some(nt)
}

/// Lists every import of a mapped PE32+ image. Returns an empty list for
/// anything that does not look like one.
pub fn imports(image: &[u8]) -> Vec<Import> {
    let mut out = Vec::new();
    let Some(nt) = nt_headers(image) else { return out };
    // Data directory 1 (imports) sits 120 bytes into the optional header.
    let Some(mut descriptor) = u32_at(image, nt + 24 + 120).filter(|rva| *rva != 0) else { return out };
    loop {
        let (Some(lookup), Some(name), Some(first_thunk)) =
            (u32_at(image, descriptor), u32_at(image, descriptor + 12), u32_at(image, descriptor + 16))
        else {
            break;
        };
        if name == 0 && first_thunk == 0 {
            break;
        }
        descriptor += 20;
        let Some(dll) = cstr_at(image, name).map(|s| s.to_ascii_lowercase()) else { continue };
        // Without a lookup table the names are gone (bound imports).
        if lookup == 0 {
            continue;
        }
        for index in 0.. {
            let Some(entry) = u64_at(image, lookup + index * 8).filter(|e| *e != 0) else { break };
            let (name, ordinal) = if entry >> 63 == 1 {
                (None, Some(entry as u16))
            } else {
                // Skip the 2-byte hint in front of the name.
                (cstr_at(image, entry as usize + 2), None)
            };
            out.push(Import { dll: dll.clone(), name, ordinal, slot_rva: first_thunk + index * 8 });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
        image[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// A minimal mapped image importing `connect` by name and ordinal 4
    /// from WS2_32.dll.
    fn sample() -> Vec<u8> {
        let mut image = vec![0u8; 0x400];
        put(&mut image, 0, b"MZ");
        put(&mut image, 0x3C, &0x80u32.to_le_bytes());
        put(&mut image, 0x80, b"PE\0\0");
        put(&mut image, 0x80 + 24, &0x20Bu16.to_le_bytes());
        put(&mut image, 0x80 + 24 + 56, &0x400u32.to_le_bytes());
        put(&mut image, 0x80 + 24 + 120, &0x200u32.to_le_bytes());
        // Descriptor: lookup table 0x240, name 0x280, address table 0x2C0.
        put(&mut image, 0x200, &0x240u32.to_le_bytes());
        put(&mut image, 0x200 + 12, &0x280u32.to_le_bytes());
        put(&mut image, 0x200 + 16, &0x2C0u32.to_le_bytes());
        put(&mut image, 0x240, &0x300u64.to_le_bytes());
        put(&mut image, 0x248, &(1u64 << 63 | 4).to_le_bytes());
        put(&mut image, 0x280, b"WS2_32.dll\0");
        put(&mut image, 0x302, b"connect\0");
        image
    }

    #[test]
    fn finds_imports() {
        let image = sample();
        assert_eq!(image_size(&image), Some(0x400));
        assert_eq!(
            imports(&image),
            [
                Import { dll: "ws2_32.dll".into(), name: Some("connect".into()), ordinal: None, slot_rva: 0x2C0 },
                Import { dll: "ws2_32.dll".into(), name: None, ordinal: Some(4), slot_rva: 0x2C8 },
            ]
        );
    }

    #[test]
    fn tolerates_garbage() {
        assert!(imports(&[]).is_empty());
        assert!(imports(b"MZ").is_empty());
        let mut truncated = sample();
        truncated.truncate(0x244);
        assert!(imports(&truncated).is_empty());
        let mut no_imports = sample();
        put(&mut no_imports, 0x80 + 24 + 120, &0u32.to_le_bytes());
        assert!(imports(&no_imports).is_empty());
    }
}
