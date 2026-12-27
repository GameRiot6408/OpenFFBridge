//! Living side by side with other programs that use HIDMaestro, such as PadForge.
//!
//! Each program holds named pipes that say "this wheel is mine and I am alive", and lists its
//! wheels in the registry. Without them, another program would take this one's wheel for a
//! leftover and remove it. The names and rules are HIDMaestro's.

use std::process;
use std::sync::OnceLock;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, WAIT_TIMEOUT};
use windows::Win32::Security::{CreateWellKnownSid, PSID, SECURITY_MAX_SID_SIZE, WinBuiltinAdministratorsSid};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, WaitNamedPipeW};
use windows::Win32::System::Threading::*;
use windows::core::{Error, GUID};

use super::shared::{FOLLOWS, Security};
use crate::sys::{Handle, Wide, explain, reg};

const RECORDS: &str = r"SOFTWARE\HIDMaestroOwners";
const RULES: &str = "O:BAD:P(A;;0x00100080;;;SY)(A;;0x00100080;;;BA)(A;;0x00100080;;;LS)";
const MOST_WHEELS: u32 = 64;

/// Proof that this program is alive and owns one virtual wheel.
pub struct Claims {
    pub index: u32,
    record: String,
    _pipes: [Handle; 3],
}

impl Claims {
    /// Takes the first free place. `taken` are places a device still sits on.
    pub fn take(token: &str, taken: &[u32]) -> Result<Self, String> {
        let id = format!("{:?}", GUID::new().map_err(explain("Could not start the virtual wheel"))?).replace('-', "");
        let id = id.to_lowercase();
        let owner = claim(&format!("Owner.{id}")).ok_or_else(|| {
            explain("Windows refused to start the virtual wheel. Run OpenFFBridge as administrator")(
                Error::from_thread(),
            )
        })?;
        let identity = claim(&format!("Identity.{token}"))
            .ok_or("The virtual wheel is already running in another OpenFFBridge window.")?;
        let (index, place) = (0..MOST_WHEELS)
            .filter(|n| !taken.contains(n) && !is_held(&format!("HIDMaestroOwner{n}")))
            .find_map(|n| claim(&format!("Index.{n}")).map(|pipe| (n, pipe)))
            .ok_or("All places for virtual controllers are taken.")?;

        let claims = Self { index, record: format!(r"{RECORDS}\{id}"), _pipes: [owner, identity, place] };
        claims.write_record(token).map_err(explain("Could not register the virtual wheel"))?;
        Ok(claims)
    }

    fn write_record(&self, token: &str) -> windows::core::Result<()> {
        let record = reg::Key::create(&self.record)?;
        record.set_u32("Pid", process::id())?;
        record.set_text("Image", &std::env::current_exe().unwrap_or_default().to_string_lossy())?;
        record.set_u64("StartTime", start_time())?;
        record.set_text("SdkVersion", &FOLLOWS.map(|n| n.to_string()).join("."))?;
        let wheel = reg::Key::create(&format!(r"{}\Controllers\{token}", self.record))?;
        wheel.set_u32("TransportIndex", self.index)?;
        wheel.set_text("Backend", "umdf")?;
        wheel.set_text("Profile", "openffbridge")
    }

    pub fn note_device(&self, token: &str, instance: &str) {
        if let Ok(wheel) = reg::Key::create(&format!(r"{}\Controllers\{token}", self.record)) {
            let _ = wheel.set_text("InstanceId", instance);
        }
    }
}

impl Drop for Claims {
    fn drop(&mut self) {
        let _ = reg::delete(&self.record);
    }
}

/// Whether the program that made this wheel is still running.
pub fn is_owner_alive(token: &str) -> bool {
    is_held(&format!(r"ProtectedPrefix\Administrators\HIDMaestro.Identity.{token}"))
}

/// Whether any other program has a wheel right now.
pub fn others_running() -> bool {
    reg::Key::open(RECORDS)
        .map(|records| records.children())
        .unwrap_or_default()
        .iter()
        .any(|id| is_held(&format!(r"ProtectedPrefix\Administrators\HIDMaestro.Owner.{id}")))
}

/// Only administrators can make pipes below this prefix, so nobody else can fake a claim.
fn claim(name: &str) -> Option<Handle> {
    let security = Security::new(RULES).ok()?;
    let name = Wide::new(format!(r"\\.\pipe\ProtectedPrefix\Administrators\HIDMaestro.{name}"));
    let attributes = security.attributes();
    // SAFETY: a new pipe that nobody uses. It fails if the name is taken, which is the point.
    let pipe = unsafe {
        CreateNamedPipeW(
            name.ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            0,
            0,
            Some(&attributes),
        )
    };
    (!pipe.is_invalid()).then_some(Handle(pipe))
}

fn is_held(pipe: &str) -> bool {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    let name = Wide::new(format!(r"\\.\pipe\{pipe}"));
    // SAFETY: only asks, opens nothing. A pipe that exists answers with a timeout.
    unsafe { WaitNamedPipeW(name.ptr(), 1).as_bool() || GetLastError() != ERROR_FILE_NOT_FOUND }
}

fn start_time() -> u64 {
    let mut times = [FILETIME::default(); 4];
    let [start, exit, kernel, user] = &mut times;
    // SAFETY: four valid out pointers.
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), start, exit, kernel, user) };
    u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime)
}

/// Programs that use HIDMaestro take turns for whatever can only happen once at a time.
pub struct Turn(Handle);

impl Turn {
    /// While a virtual device is made or removed. Windows itself has crashed when two programs did
    /// that at the same moment.
    pub fn at_devices() -> Option<Self> {
        Self::at("Pnp")
    }

    pub fn at_the_driver() -> Option<Self> {
        Self::at("Deploy")
    }

    fn at(what: &str) -> Option<Self> {
        open_namespace()?;
        let name = Wide::new(format!(r"HIDMaestro.Admin\{what}"));
        // SAFETY: a mutex of our own, or the existing one.
        unsafe {
            let mutex = Handle(CreateMutexW(None, false, name.ptr()).ok()?);
            (WaitForSingleObject(mutex.0, 60_000) != WAIT_TIMEOUT).then_some(Self(mutex))
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // SAFETY: taken in `at` on this thread.
        let _ = unsafe { ReleaseMutex(self.0.0) };
    }
}

/// The shared locks live in a namespace that only administrators can open.
fn open_namespace() -> Option<()> {
    static OPEN: OnceLock<bool> = OnceLock::new();
    let open = OPEN.get_or_init(|| {
        let (boundary_name, alias) = (Wide::new("HIDMaestro"), Wide::new("HIDMaestro.Admin"));
        let Ok(security) = Security::new("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)") else { return false };
        let attributes = security.attributes();
        let mut sid = [0u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(8)];
        let mut size = size_of_val(&sid) as u32;
        let sid = PSID(sid.as_mut_ptr().cast());
        // SAFETY: the buffer is as large as any SID. The namespace stays open until the program
        // ends, which is what the lock needs.
        unsafe {
            let mut boundary = CreateBoundaryDescriptorW(boundary_name.ptr(), 0);
            if boundary.is_invalid()
                || CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(sid), &mut size).is_err()
                || AddSIDToBoundaryDescriptor(&mut boundary, sid).is_err()
            {
                return false;
            }
            let mut namespace = HANDLE::default();
            for _ in 0..8 {
                namespace = CreatePrivateNamespaceW(Some(&attributes), boundary.0, alias.ptr());
                if namespace.0.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                    namespace = OpenPrivateNamespaceW(boundary.0, alias.ptr());
                }
                if !namespace.0.is_null() {
                    break;
                }
            }
            DeleteBoundaryDescriptor(boundary);
            !namespace.0.is_null()
        }
    });
    open.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_belongs_to_one_program_at_a_time() {
        const NAME: &str = "HM_0FFB0FFB0FFB0FFB";
        let first = match Claims::take(NAME, &[0]) {
            Ok(claims) => claims,
            // Only administrators may do this, and tests also have to run without.
            Err(_) => return,
        };
        assert!(first.index > 0, "place 0 is taken");
        assert!(is_owner_alive(NAME) && others_running());
        assert!(Claims::take(NAME, &[]).is_err());
        drop(first);
        assert!(!is_owner_alive(NAME));
    }
}
