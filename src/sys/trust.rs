//! Checking who made a downloaded program before it is started.

use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Security::WinTrust::*;
use windows::core::GUID;

use super::{Wide, text};

/// The publisher in a file's signature, if Windows trusts it and the file was not changed since.
pub fn publisher(file: &Path) -> Option<String> {
    let path = Wide::new(file);
    let mut about = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.ptr(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut about },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut policy = GUID::from_u128(0x00aac56b_cd44_11d0_8cc2_00c04fc295ee);
    let nobody = HWND(std::ptr::without_provenance_mut(usize::MAX));
    // SAFETY: every structure outlives the calls. What Windows found out is read before it is freed.
    unsafe {
        let is_trusted = WinVerifyTrust(nobody, &mut policy, std::ptr::from_mut(&mut data).cast()) == 0;
        let name = if is_trusted { signer(&data) } else { None };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(nobody, &mut policy, std::ptr::from_mut(&mut data).cast());
        name
    }
}

/// # Safety
/// `data` must hold the state of a check that has not been closed yet.
unsafe fn signer(data: &WINTRUST_DATA) -> Option<String> {
    // SAFETY: each step checks what the one before returned.
    unsafe {
        let state = WTHelperProvDataFromStateData(data.hWVTStateData);
        if state.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(state, 0, false, 0);
        if signer.is_null() {
            return None;
        }
        let certificate = WTHelperGetProvCertFromChain(signer, 0).as_ref()?;
        let mut name = [0; 256];
        CertGetNameStringW(certificate.pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut name));
        Some(text(&name)).filter(|name| !name.is_empty())
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    let mut hash = [0; 32];
    // SAFETY: plain buffers.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut hash) };
    if status.is_err() { String::new() } else { hash.iter().map(|b| format!("{b:02x}")).collect() }
}
