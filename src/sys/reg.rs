use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::*;
use windows::core::{PCWSTR, Result};

use super::{Wide, text};

/// An open key below `HKEY_LOCAL_MACHINE`.
pub struct Key(HKEY);

impl Key {
    pub fn create(path: &str) -> Result<Self> {
        let path = Wide::new(path);
        let mut key = HKEY::default();
        // SAFETY: `path` and `key` outlive the call.
        let result = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                path.ptr(),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
                None,
                &mut key,
                None,
            )
        };
        result.ok().map(|()| Self(key))
    }

    pub fn open(path: &str) -> Option<Self> {
        let path = Wide::new(path);
        let mut key = HKEY::default();
        // SAFETY: `path` and `key` outlive the call.
        let result =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.ptr(), None, KEY_READ | KEY_WOW64_64KEY, &mut key) };
        (result == ERROR_SUCCESS).then_some(Self(key))
    }

    fn set(&self, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
        let name = Wide::new(name);
        // SAFETY: the key is open and `name` outlives the call.
        unsafe { RegSetValueExW(self.0, name.ptr(), None, kind, Some(data)) }.ok()
    }

    pub fn set_u32(&self, name: &str, value: u32) -> Result<()> {
        self.set(name, REG_DWORD, &value.to_le_bytes())
    }

    pub fn set_u64(&self, name: &str, value: u64) -> Result<()> {
        self.set(name, REG_QWORD, &value.to_le_bytes())
    }

    pub fn set_text(&self, name: &str, value: &str) -> Result<()> {
        self.set(name, REG_SZ, Wide::new(value).bytes())
    }

    pub fn set_bytes(&self, name: &str, value: &[u8]) -> Result<()> {
        self.set(name, REG_BINARY, value)
    }

    fn get(&self, name: &str, wanted: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let name = Wide::new(name);
        let mut size = 0;
        // SAFETY: first asks for the size, then fills a buffer of exactly that size.
        unsafe {
            RegGetValueW(self.0, PCWSTR::null(), name.ptr(), wanted, None, None, Some(&mut size)).ok().ok()?;
            let mut data = vec![0u8; size as usize];
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                name.ptr(),
                wanted,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
            data.truncate(size as usize);
            Some(data)
        }
    }

    pub fn u32(&self, name: &str) -> Option<u32> {
        self.get(name, RRF_RT_REG_DWORD)?.try_into().ok().map(u32::from_le_bytes)
    }

    pub fn text(&self, name: &str) -> Option<String> {
        let data = self.get(name, RRF_RT_REG_SZ)?;
        let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        Some(text(&units))
    }

    /// The names of the keys directly below this one.
    pub fn children(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            // SAFETY: the buffer and its length match.
            let result = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut length,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if result != ERROR_SUCCESS {
                break;
            }
            names.push(text(&name));
        }
        names
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: nobody else closes this key.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// Deletes a key with everything in it. One that is not there is fine.
pub fn delete(path: &str) -> Result<()> {
    let wide = Wide::new(path);
    // SAFETY: `wide` outlives both calls.
    let result: WIN32_ERROR = unsafe {
        match RegDeleteTreeW(HKEY_LOCAL_MACHINE, wide.ptr()) {
            ERROR_SUCCESS => RegDeleteKeyExW(HKEY_LOCAL_MACHINE, wide.ptr(), KEY_WOW64_64KEY.0, None),
            other => other,
        }
    };
    if result == ERROR_FILE_NOT_FOUND { Ok(()) } else { result.ok() }
}
