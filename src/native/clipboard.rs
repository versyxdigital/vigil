//! The clipboard, for Copy, Cut and Paste in a text field.
//!
//! On Windows this is the system's. Elsewhere nothing opens a window, so
//! it is a piece of text kept by the thread, which is all the tests need.

#[cfg(not(windows))]
mod kept {
    use std::cell::RefCell;

    thread_local! {
        static TEXT: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn set(text: &str) -> Result<(), String> {
        TEXT.set(Some(text.to_string()));
        Ok(())
    }

    pub fn get() -> Option<String> {
        TEXT.with_borrow(Clone::clone)
    }
}

#[cfg(not(windows))]
pub use kept::{get, set};

#[cfg(windows)]
mod system {
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };

    /// Text as UTF-16 with a NUL at the end (``CF_UNICODETEXT``).
    const UNICODE_TEXT: u32 = 13;

    /// Closes the clipboard when dropped, however the function is left.
    struct Opened;

    impl Opened {
        fn new() -> Option<Opened> {
            // Clipboard viewers (Windows Clipboard History, remote desktop)
            // briefly lock the clipboard right after a copy, so retry a few
            // times instead of silently dropping a copy or paste.
            for attempt in 0..5 {
                // SAFETY: a plain call. No window is named as the owner,
                // which the clipboard allows.
                if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                    return Some(Opened);
                }
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            None
        }
    }

    impl Drop for Opened {
        fn drop(&mut self) {
            // SAFETY: only made once the clipboard was opened.
            unsafe { CloseClipboard() };
        }
    }

    pub fn set(text: &str) -> Result<(), String> {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let Some(bytes) = units.len().checked_mul(size_of::<u16>()) else {
            return Err("Text is too large for the clipboard.".into());
        };
        let Some(_opened) = Opened::new() else {
            return Err("Couldn't open the Windows clipboard.".into());
        };
        // SAFETY: the block is allocated with room for every unit, filled
        // while locked, and handed to the clipboard, which then owns it.
        // If the clipboard won't take it, it is freed here instead.
        unsafe {
            EmptyClipboard();
            let block = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if block.is_null() {
                return Err("Couldn't allocate memory for the clipboard.".into());
            }
            let to = GlobalLock(block).cast::<u16>();
            if to.is_null() {
                GlobalFree(block);
                return Err("Couldn't lock clipboard memory.".into());
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), to, units.len());
            GlobalUnlock(block);
            if SetClipboardData(UNICODE_TEXT, block as HANDLE).is_null() {
                GlobalFree(block);
                return Err("Couldn't write to the Windows clipboard.".into());
            }
        }
        Ok(())
    }

    pub fn get() -> Option<String> {
        // SAFETY: a plain query.
        if unsafe { IsClipboardFormatAvailable(UNICODE_TEXT) } == 0 {
            return None;
        }
        let _opened = Opened::new()?;
        // SAFETY: the clipboard block stays valid while the clipboard is
        // open and locked. ``GlobalLock`` returns heap-aligned memory whose
        // allocated size is ``GlobalSize``, so slicing at ``max_units``
        // never reads past the block even if another program omitted the
        // trailing NUL.
        unsafe {
            let block = GetClipboardData(UNICODE_TEXT);
            if block.is_null() {
                return None;
            }
            let from = GlobalLock(block).cast::<u16>();
            if from.is_null() {
                return None;
            }
            let max_units = GlobalSize(block) / size_of::<u16>();
            let text = if max_units == 0 {
                String::new()
            } else {
                super::decode_utf16_z(std::slice::from_raw_parts(from, max_units))
            };
            GlobalUnlock(block);
            Some(text)
        }
    }
}

/// Decodes a UTF-16 clipboard buffer up to the first NUL unit, or the end
/// of the slice when the producer forgot to NUL-terminate it.
#[cfg(any(windows, test))]
fn decode_utf16_z(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

#[cfg(windows)]
pub use system::{get, set};

#[cfg(test)]
mod tests {
    use super::decode_utf16_z;

    #[test]
    fn decodes_nul_terminated_and_unterminated_utf16_safely() {
        let terminated: Vec<u16> = "vigil\0trailing".encode_utf16().collect();
        assert_eq!(decode_utf16_z(&terminated), "vigil");

        // Missing NUL: stops at the block bound instead of reading past it.
        let unterminated: Vec<u16> = "no-nul".encode_utf16().collect();
        assert_eq!(decode_utf16_z(&unterminated), "no-nul");

        assert_eq!(decode_utf16_z(&[]), "");
        assert_eq!(decode_utf16_z(&[0, b'x' as u16]), "");

        // Surrogate pairs and invalid lone surrogates don't panic.
        let emoji: Vec<u16> = "a\u{1F600}b\0".encode_utf16().collect();
        assert_eq!(decode_utf16_z(&emoji), "a\u{1F600}b");
        assert_eq!(decode_utf16_z(&[0xD800, b'!' as u16]), "\u{FFFD}!");
    }
}
