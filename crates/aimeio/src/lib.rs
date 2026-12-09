//! `aimeio.dll`: the card-reader backend that segatools hooks load.
//!
//! Implements the five-function segatools aimeio interface. A card is
//! "on the reader" while the scan key is held; its number comes from a
//! text file. Both are configured in the `[aime]` section of
//! `segatools.ini` (`aimePath`, `scan`), matching upstream segatools.

/// Parses an access code: 20 decimal digits, optionally grouped with
/// spaces or dashes, into the 10 BCD bytes the reader reports.
pub fn parse_access_code(text: &str) -> Option<[u8; 10]> {
    let digits: Vec<u8> = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_digit(10).map(|d| d as u8))
        .collect::<Option<_>>()?;
    let digits: [u8; 20] = digits.try_into().ok()?;
    let mut out = [0u8; 10];
    for (byte, pair) in out.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = pair[0] << 4 | pair[1];
    }
    Some(out)
}

#[cfg(windows)]
mod ffi {
    use super::parse_access_code;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::WindowsProgramming::{GetPrivateProfileIntW, GetPrivateProfileStringW};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    type Hresult = i32;
    const S_OK: Hresult = 0;
    const S_FALSE: Hresult = 1;
    const E_INVALIDARG: Hresult = 0x8007_0057_u32 as i32;

    struct Config {
        card_path: String,
        scan_key: i32,
    }

    static CONFIG: OnceLock<Config> = OnceLock::new();
    /// Card seen by the latest poll, per reader unit 0.
    static PRESENT: Mutex<Option<[u8; 10]>> = Mutex::new(None);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn config() -> &'static Config {
        CONFIG.get_or_init(|| {
            let (section, ini) = (wide("aime"), wide(".\\segatools.ini"));
            let mut buf = [0u16; 1024];
            let len = unsafe {
                GetPrivateProfileStringW(
                    section.as_ptr(),
                    wide("aimePath").as_ptr(),
                    wide("DEVICE\\aime.txt").as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    ini.as_ptr(),
                )
            };
            let scan_key =
                unsafe { GetPrivateProfileIntW(section.as_ptr(), wide("scan").as_ptr(), 0x0D, ini.as_ptr()) } as i32;
            Config { card_path: String::from_utf16_lossy(&buf[..len as usize]), scan_key }
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn aime_io_get_api_version() -> u16 {
        0x0100
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn aime_io_init() -> Hresult {
        config();
        S_OK
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn aime_io_nfc_poll(unit_no: u8) -> Hresult {
        if unit_no != 0 {
            return S_OK;
        }
        let cfg = config();
        let held = unsafe { GetAsyncKeyState(cfg.scan_key) } as u16 & 0x8000 != 0;
        // The file is re-read on every scan so the launcher can swap cards
        // while the game runs.
        let card = if held {
            std::fs::read_to_string(&cfg.card_path).ok().and_then(|t| parse_access_code(&t))
        } else {
            None
        };
        *PRESENT.lock().unwrap_or_else(|e| e.into_inner()) = card;
        S_OK
    }

    /// # Safety
    /// `luid` must point to `luid_size` writable bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn aime_io_nfc_get_aime_id(unit_no: u8, luid: *mut u8, luid_size: usize) -> Hresult {
        if luid.is_null() || luid_size != 10 {
            return E_INVALIDARG;
        }
        let card = *PRESENT.lock().unwrap_or_else(|e| e.into_inner());
        match card.filter(|_| unit_no == 0) {
            Some(id) => {
                unsafe { std::ptr::copy_nonoverlapping(id.as_ptr(), luid, 10) };
                S_OK
            }
            None => S_FALSE,
        }
    }

    /// FeliCa cards are not emulated; the reader never reports one.
    #[unsafe(no_mangle)]
    pub extern "C" fn aime_io_nfc_get_felica_id(_unit_no: u8, _idm: *mut u64) -> Hresult {
        S_FALSE
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn aime_io_led_set_color(_unit_no: u8, _r: u8, _g: u8, _b: u8) {}
}

#[cfg(test)]
mod tests {
    use super::parse_access_code;

    #[test]
    fn access_codes() {
        let expected = [0x01, 0x23, 0x45, 0x67, 0x89, 0x01, 0x23, 0x45, 0x67, 0x89];
        assert_eq!(parse_access_code("01234567890123456789"), Some(expected));
        assert_eq!(parse_access_code(" 0123-4567 8901-2345 6789\r\n"), Some(expected));
        assert_eq!(parse_access_code("0123456789"), None);
        assert_eq!(parse_access_code("0123456789012345678x"), None);
        assert_eq!(parse_access_code(""), None);
    }
}
