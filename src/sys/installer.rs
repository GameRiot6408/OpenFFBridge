//! Downloads HidHide from its official page and installs it.
//!
//! OpenFFBridge runs as administrator, so nothing is started unless its checksum matches and Windows
//! confirms the publisher's signature.

use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::core::{Error, GUID, HSTRING, PCWSTR, w};

use super::{Wide, explain, hidhide, trust};
use crate::core::hiding::{LATEST_RELEASE, Release};

const PUBLISHER: &str = "Nefarius Software Solutions";
/// The real one is about 5 MB. Anything far bigger is not it.
const LARGEST: usize = 100 << 20;
/// Seconds that HidHide has to be working before its installer is no longer waited for.
const READY_AFTER: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installed {
    Ready,
    RestartNeeded,
}

/// `progress` gets a line for the user and how far the download is, 0..1.
pub fn install_hidhide(progress: &dyn Fn(&str, f32)) -> Result<Installed, String> {
    progress("Looking for the newest version…", 0.0);
    let page = download(LATEST_RELEASE, &|_| {})?;
    let release = Release::parse(&String::from_utf8_lossy(&page))
        .ok_or("HidHide's page does not list an installer right now. Try again later.")?;

    let bytes = download(&release.url, &|part| progress("Downloading HidHide…", part))?;
    progress("Checking the download…", 1.0);
    if release.sha256.is_some_and(|expected| expected != trust::sha256(&bytes)) {
        return Err("The download is damaged. Nothing was installed. Please try again.".into());
    }

    let name = GUID::new().map_err(explain("Could not start the installation"))?;
    let folder = std::env::temp_dir().join(format!("OpenFFBridge-{name:?}"));
    let result = (|| {
        let write = |e: std::io::Error| format!("Could not save the download: {e}");
        fs::create_dir(&folder).map_err(write)?;
        let file = folder.join(&release.file);
        File::create_new(&file).and_then(|mut f| f.write_all(&bytes)).map_err(write)?;
        // Held open without letting anyone write, so it cannot be swapped between check and start.
        let _held = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&file).map_err(write)?;
        if fs::read(&file).map_err(write)? != bytes
            || !trust::publisher(&file).is_some_and(|name| name.starts_with(PUBLISHER))
        {
            return Err("Windows could not confirm that the download comes from HidHide's publisher. \
                 Nothing was installed."
                .into());
        }

        progress("Installing HidHide. This can take a minute…", 1.0);
        let mut setup = Command::new(&file)
            .args(["/exenoui", "/qn", "/norestart"])
            .spawn()
            .map_err(|e| format!("The HidHide installer did not start: {e}"))?;
        let mut ready = 0;
        let status = loop {
            if let Some(status) = setup.try_wait().map_err(|e| format!("The HidHide installer got lost: {e}"))? {
                break status;
            }
            sleep(Duration::from_secs(1));
            // Its last step sets up its updater, and that can hang. Everything that counts is there by
            // then, so it may finish on its own.
            ready = if hidhide::state() == hidhide::State::Ready { ready + 1 } else { 0 };
            if ready == READY_AFTER {
                return Ok(Installed::Ready);
            }
        };
        match status.code() {
            Some(0) => Ok(Installed::Ready),
            Some(3010 | 1641) => Ok(Installed::RestartNeeded),
            Some(1618) => Err("Windows is installing something else right now. Try again when it is done.".into()),
            code => Err(format!("The HidHide installer stopped with code {}.", code.unwrap_or(-1))),
        }
    })();
    let _ = fs::remove_dir_all(&folder);
    result
}

struct Http(*mut c_void);

impl Http {
    fn check(handle: *mut c_void) -> windows::core::Result<Self> {
        if handle.is_null() { Err(Error::from_thread()) } else { Ok(Self(handle)) }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn download(url: &str, progress: &dyn Fn(f32)) -> Result<Vec<u8>, String> {
    let failed = explain("Could not reach GitHub. Check your internet connection");
    let address = url.strip_prefix("https://").and_then(|rest| rest.split_once('/'));
    let (host, path) = address.ok_or("Only secure downloads are allowed.")?;
    let (host, path) = (Wide::new(host), Wide::new(format!("/{path}")));
    let agent = HSTRING::from(concat!("OpenFFBridge/", env!("CARGO_PKG_VERSION")));

    // SAFETY: the handles outlive their use and every length matches its buffer.
    unsafe {
        let session = WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        let session = Http::check(session).map_err(&failed)?;
        let connection = Http::check(WinHttpConnect(session.0, host.ptr(), 443, 0)).map_err(&failed)?;
        let request = WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            path.ptr(),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        let request = Http::check(request).map_err(&failed)?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(&failed)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(&failed)?;

        let number = |what: u32| {
            let (mut value, mut size) = (0u32, 4u32);
            let place = std::ptr::from_mut(&mut value).cast();
            let what = what | WINHTTP_QUERY_FLAG_NUMBER;
            WinHttpQueryHeaders(request.0, what, PCWSTR::null(), Some(place), &mut size, std::ptr::null_mut())
                .ok()
                .map(|()| value)
        };
        match number(WINHTTP_QUERY_STATUS_CODE) {
            Some(200) => {}
            code => return Err(format!("GitHub answered with code {}. Try again later.", code.unwrap_or(0))),
        }
        let expected = number(WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or(0) as usize;

        let mut bytes = Vec::with_capacity(expected.min(LARGEST));
        let mut chunk = vec![0u8; 64 << 10];
        loop {
            let mut read = 0;
            WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read).map_err(&failed)?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
            if bytes.len() > LARGEST {
                return Err("The download is far bigger than it should be. Nothing was installed.".into());
            }
            progress(bytes.len() as f32 / expected.max(bytes.len()) as f32);
        }
        if bytes.len() < expected {
            return Err("The download stopped half way. Please try again.".into());
        }
        Ok(bytes)
    }
}
