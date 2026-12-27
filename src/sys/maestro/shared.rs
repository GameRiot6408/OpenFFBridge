//! The memory and events this program shares with HIDMaestro's driver.
//!
//! The driver runs inside a Windows service and may not create global objects itself, so they are
//! all made here first. The layouts are HIDMaestro's (`driver.h` and `hm_contract.h`, protocol 4).

use std::sync::atomic::{AtomicU32, Ordering::*, fence};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Memory::*;
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::*;
use windows::core::Result;

use crate::core::numbers::{Correction, Numbers};
use crate::core::pid::BLOCK_FREE;
use crate::core::wheel::REPORT_LEN;
use crate::sys::{Handle, Wide};

/// Windows itself, administrators and the service that hosts the driver. Everyone may look.
const OBJECTS: &str = "O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;LS)(A;;GR;;;WD)";
const OWNER_PIPE: &str = "O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;LS)";

const EVENT_RIGHTS: u32 = 0x0002 | 0x0010_0000 | 0x0002_0000; // set, wait, read owner

/// Access rules for a new object, from their text form.
pub struct Security {
    descriptor: PSECURITY_DESCRIPTOR,
}

impl Security {
    pub fn new(rules: &str) -> Result<Self> {
        let rules = Wide::new(rules);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: Windows allocates the descriptor, `Drop` frees it.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(rules.ptr(), 1, &mut descriptor, None)? };
        Ok(Self { descriptor })
    }

    /// Valid as long as `self`.
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor.0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: allocated by Windows for us.
        unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
    }
}

/// A named piece of memory that the driver has mapped too.
struct Section {
    _mapping: Handle,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    size: usize,
}

// SAFETY: the view is plain memory. Who writes what, and in which order, is up to the users below.
unsafe impl Send for Section {}
unsafe impl Sync for Section {}

impl Section {
    /// Makes it, or takes over what an earlier program left behind under the same name.
    fn create(name: &str, size: usize, security: &Security) -> Result<Self> {
        let (name, attributes) = (Wide::new(name), security.attributes());
        // SAFETY: a new mapping backed by the page file, mapped in full.
        unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                Some(&attributes),
                PAGE_READWRITE,
                0,
                size as u32,
                name.ptr(),
            )?;
            let mapping = Handle(mapping);
            let view = MapViewOfFile(mapping.0, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size);
            if view.Value.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            Ok(Self { _mapping: mapping, view, size })
        }
    }

    fn clear(&self) {
        // SAFETY: the view is `size` bytes long.
        unsafe { self.at(0).write_bytes(0, self.size) };
    }

    fn at(&self, offset: usize) -> *mut u8 {
        debug_assert!(offset < self.size);
        // SAFETY: inside the view.
        unsafe { self.view.Value.cast::<u8>().add(offset) }
    }

    /// `offset` has to be a multiple of four, as views are page aligned.
    fn word(&self, offset: usize) -> &AtomicU32 {
        debug_assert!(offset.is_multiple_of(4) && offset + 4 <= self.size);
        // SAFETY: aligned, inside the view, and only ever used as an atomic by both sides.
        unsafe { AtomicU32::from_ptr(self.at(offset).cast()) }
    }

    fn write(&self, offset: usize, bytes: &[u8]) {
        debug_assert!(offset + bytes.len() <= self.size);
        // SAFETY: inside the view, and the source is a separate slice.
        unsafe { self.at(offset).copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
    }

    fn read(&self, offset: usize, bytes: &mut [u8]) {
        debug_assert!(offset + bytes.len() <= self.size);
        // SAFETY: inside the view. The driver may write at the same time, which the callers notice
        // by checking the sequence number afterwards.
        unsafe { bytes.as_mut_ptr().copy_from_nonoverlapping(self.at(offset), bytes.len()) };
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: mapped by us, unmapped once.
        let _ = unsafe { UnmapViewOfFile(self.view) };
    }
}

fn event(name: &str, security: &Security) -> Result<Handle> {
    let (name, attributes) = (Wide::new(name), security.attributes());
    // SAFETY: a new auto-reset event that is not set.
    unsafe { CreateEventExW(Some(&attributes), name.ptr(), CREATE_EVENT(0), EVENT_RIGHTS) }.map(Handle)
}

mod input {
    pub const SIZE: usize = 362;
    pub const LENGTH: usize = 4;
    pub const DATA: usize = 8;
    pub const EXTENDED_LENGTH: usize = 278;
}

mod output {
    pub const SLOTS: usize = 64;
    pub const SLOT: usize = 264;
    pub const HEADER: usize = 8;
    pub const SIZE: usize = HEADER + SLOTS * SLOT;
    pub const MOST: usize = 256;
    pub const FROM_GAME: u8 = 0;
    /// The driver answered these already.
    pub const FEATURE: u8 = 1;
    pub const NEW_EFFECT: u8 = 0x11;
}

mod version {
    pub const SIZE: usize = 64;
    pub const LAYOUT: usize = 0;
    pub const OUR_OLDEST: usize = 4;
    pub const OUR_NEWEST: usize = 8;
    pub const OUR_VERSION: usize = 12;
    pub const DRIVER: usize = 20;
    pub const DRIVER_OLDEST: usize = 36;
    pub const TAG: usize = 48;
    pub const DRIVER_ERROR: usize = 56;
}

mod state {
    pub const SIZE: usize = 40;
    pub const ENABLED: usize = 4;
    pub const MEMORY: usize = 12;
    pub const EFFECTS: usize = 14;
    pub const MANAGEMENT: usize = 15;
    pub const EFFECT: usize = 16;
    pub const FLAGS: usize = 17;
    /// One bit for each effect number that is taken, and how many are.
    pub const TAKEN: usize = 20;
    pub const COUNT: usize = 24;
}

/// The version of HIDMaestro's own library whose protocol this follows.
pub const PROTOCOL: u32 = 4;
pub const FOLLOWS: [u16; 3] = [2, 4, 3];

/// Everything for one virtual wheel.
pub struct Channel {
    input: Section,
    input_event: Handle,
    sequence: AtomicU32,
    output: Section,
    output_event: OnceLock<Handle>,
    output_name: String,
    seen: AtomicU32,
    state: Section,
    numbers: Mutex<Numbers>,
    version: Section,
    /// Windows closes these when this program ends, however it ends. That is how the driver knows
    /// to let go of the pedals.
    _owner: Vec<Handle>,
}

impl Channel {
    pub fn create(index: u32, tag: u64) -> Result<Self> {
        let security = Security::new(OBJECTS)?;
        let named = |what: &str| format!(r"Global\HIDMaestro{what}{index}");

        let owner = (0..2).map(|i| owner_pipe(index, i == 0)).collect::<Result<Vec<_>>>()?;
        let input = Section::create(&named("Input"), input::SIZE, &security)?;
        // A driver that is still running remembers the last number it saw, so count on from there.
        let last = input.word(0).load(Acquire);
        input.clear();

        let version = Section::create(&named("Version"), version::SIZE, &security)?;
        version.clear();
        version.word(version::LAYOUT).store(1, Relaxed);
        version.word(version::OUR_OLDEST).store(PROTOCOL, Relaxed);
        version.word(version::OUR_NEWEST).store(PROTOCOL, Relaxed);
        version.write(version::OUR_VERSION, &FOLLOWS.map(u16::to_le_bytes).concat());
        version.write(version::TAG, &tag.to_le_bytes());

        let output = Section::create(&named("Output"), output::SIZE, &security)?;
        output.clear();
        let state = Section::create(&named("PidState"), state::SIZE, &security)?;
        state.clear();

        // Last, because the driver takes this event as the sign that everything else is there.
        let input_event = event(&named("InputEvent"), &security)?;
        let channel = Self {
            input,
            input_event,
            sequence: AtomicU32::new((last | 1).wrapping_add(1)),
            output,
            output_event: OnceLock::new(),
            output_name: named("OutputEvent"),
            seen: AtomicU32::new(0),
            state,
            numbers: Mutex::default(),
            version,
            _owner: owner,
        };
        channel.offer_force_feedback();
        Ok(channel)
    }

    /// Hands a new input report to the driver, which sends it to every program that listens.
    pub fn submit(&self, report: &[u8; REPORT_LEN]) {
        // An odd number means "being written". The driver reads again until it finds the same even
        // number before and after.
        let writing = self.sequence.load(Relaxed) | 1;
        self.input.word(0).store(writing, Relaxed);
        fence(Release);
        self.input.write(input::LENGTH, &(REPORT_LEN as u32).to_le_bytes());
        self.input.write(input::DATA, report);
        self.input.write(input::EXTENDED_LENGTH, &[0; 4]);
        let done = match writing.wrapping_add(1) {
            0 => 2,
            n => n,
        };
        self.input.word(0).store(done, Release);
        self.sequence.store(done, Relaxed);
        // SAFETY: the event lives as long as `self`.
        let _ = unsafe { SetEvent(self.input_event.0) };
    }

    /// Waits for the game to send something, then passes on every report that arrived.
    pub fn receive(&self, seconds: f64, take: &mut dyn FnMut(u8, &[u8])) {
        let milliseconds = (seconds * 1000.0) as u32;
        match self.output_event() {
            // SAFETY: the event is not closed before `self`.
            Some(event) => _ = unsafe { WaitForSingleObject(event, milliseconds) },
            None => std::thread::sleep(std::time::Duration::from_millis(4)),
        }

        let head = self.output.word(0).load(Acquire);
        let mut seen = self.seen.load(Relaxed);
        if head.wrapping_sub(seen) > output::SLOTS as u32 {
            // Too slow by a whole ring. The oldest reports are gone.
            seen = head.wrapping_sub(output::SLOTS as u32);
        }
        while seen != head {
            let number = seen.wrapping_add(1);
            let slot = output::HEADER + (seen as usize % output::SLOTS) * output::SLOT;
            let stamp = self.output.word(slot);
            if stamp.load(Acquire) != number {
                // Reserved but not written yet. The next signal brings it.
                break;
            }
            let mut head = [0; 4];
            self.output.read(slot + 4, &mut head);
            let mut data = [0; output::MOST];
            let length = usize::from(u16::from_le_bytes([head[2], head[3]])).min(output::MOST);
            self.output.read(slot + 8, &mut data[..length]);
            fence(Acquire);
            if stamp.load(Relaxed) == number {
                let mut numbers = self.numbers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                match (head[0], head[1]) {
                    (output::FROM_GAME, id) => {
                        self.correct(numbers.command(id, &data[..length]));
                        take(id, &data[..length]);
                    }
                    (output::FEATURE, output::NEW_EFFECT) => {
                        let correction = numbers.created(self.state.word(state::TAKEN).load(Acquire));
                        self.correct(correction);
                        if let Some(slot) = correction.replaced {
                            take(BLOCK_FREE, &[slot]);
                        }
                    }
                    _ => {}
                }
            }
            seen = number;
        }
        self.seen.store(seen, Relaxed);
    }

    /// Brings the driver's list of effect numbers in order.
    fn correct(&self, correction: Correction) {
        let (taken, count) = (self.state.word(state::TAKEN), self.state.word(state::COUNT));
        if correction.free != 0 {
            let before = taken.fetch_and(!correction.free, SeqCst);
            count.fetch_sub((before & correction.free).count_ones(), SeqCst);
        }
        if correction.take != 0 {
            let before = taken.fetch_or(correction.take, SeqCst);
            count.fetch_add((!before & correction.take).count_ones(), SeqCst);
        }
    }

    /// The driver makes this event when it starts, so it is looked up on first use.
    fn output_event(&self) -> Option<HANDLE> {
        if self.output_event.get().is_none() {
            let name = Wide::new(&self.output_name);
            // SAFETY: opening by name.
            let event = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, name.ptr()) }.ok()?;
            let _ = self.output_event.set(Handle(event));
        }
        self.output_event.get().map(|event| event.0)
    }

    /// Tells games how many effects the wheel can hold.
    fn offer_force_feedback(&self) {
        self.write_state(|s| {
            s.write(state::ENABLED, &[1]);
            s.write(state::MEMORY, &4096u16.to_le_bytes());
            s.write(state::EFFECTS, &[32]);
            s.write(state::MANAGEMENT, &[1]);
        });
    }

    pub fn publish(&self, effect: u8, flags: u8) {
        self.write_state(|s| {
            s.write(state::EFFECT, &[effect]);
            s.write(state::FLAGS, &[flags]);
        });
    }

    /// The driver writes here as well, so taking the odd number has to be one step.
    fn write_state(&self, write: impl FnOnce(&Section)) {
        let word = self.state.word(0);
        let mut seen = word.load(Relaxed);
        let mut patience = 1_000;
        let writing = loop {
            if seen & 1 == 1 && patience > 0 {
                patience -= 1;
                std::hint::spin_loop();
                seen = word.load(Relaxed);
                continue;
            }
            let next = seen.wrapping_add(1) | 1;
            match word.compare_exchange(seen, next, SeqCst, Relaxed) {
                Ok(_) => break next,
                Err(now) => seen = now,
            }
        };
        write(&self.state);
        word.store(writing.wrapping_add(1), SeqCst);
    }

    /// The oldest and newest protocol the driver speaks, once it has started.
    pub fn driver_protocols(&self) -> Option<(u32, u32)> {
        let newest = self.version.word(version::DRIVER).load(Acquire);
        (newest != 0).then(|| (self.version.word(version::DRIVER_OLDEST).load(Relaxed), newest))
    }

    /// Which setting the driver could not read, if it refused to start.
    pub fn driver_error(&self) -> u32 {
        self.version.word(version::DRIVER_ERROR).load(Acquire)
    }
}

fn owner_pipe(index: u32, first: bool) -> Result<Handle> {
    let security = Security::new(OWNER_PIPE)?;
    let (name, attributes) = (Wide::new(format!(r"\\.\pipe\HIDMaestroOwner{index}")), security.attributes());
    let only = if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
    // SAFETY: a new pipe that nobody reads from.
    let pipe = unsafe {
        CreateNamedPipeW(
            name.ptr(),
            PIPE_ACCESS_OUTBOUND | only,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            2,
            0,
            0,
            0,
            Some(&attributes),
        )
    };
    if pipe.is_invalid() { Err(windows::core::Error::from_thread()) } else { Ok(Handle(pipe)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: u32 = 61;

    /// Plays the driver's side of the shared memory. Needs administrator rights, like the program.
    fn driver() -> Option<(Channel, Section, Section, Handle)> {
        let channel = match Channel::create(PLACE, 7) {
            Ok(channel) => channel,
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => return None,
            Err(e) => panic!("{e}"),
        };
        let security = Security::new(OBJECTS).unwrap();
        let input = Section::create(&format!(r"Global\HIDMaestroInput{PLACE}"), input::SIZE, &security).unwrap();
        let output = Section::create(&format!(r"Global\HIDMaestroOutput{PLACE}"), output::SIZE, &security).unwrap();
        let bell = event(&format!(r"Global\HIDMaestroOutputEvent{PLACE}"), &security).unwrap();
        Some((channel, input, output, bell))
    }

    fn publish(output: &Section, bell: &Handle, number: u32, source: u8, id: u8, data: &[u8]) {
        let slot = output::HEADER + ((number - 1) as usize % output::SLOTS) * output::SLOT;
        output.write(slot + 4, &[source, id, data.len() as u8, 0]);
        output.write(slot + 8, data);
        output.word(slot).store(number, Release);
        output.word(0).store(number, Release);
        // SAFETY: a live event.
        unsafe { SetEvent(bell.0) }.unwrap();
    }

    #[test]
    fn both_sides_of_the_shared_memory_agree() {
        let Some((channel, input, output, bell)) = driver() else { return };

        let mut report = [0; REPORT_LEN];
        report[..3].copy_from_slice(&[1, 2, 3]);
        let before = input.word(0).load(Acquire);
        channel.submit(&report);
        let after = input.word(0).load(Acquire);
        assert!(after.is_multiple_of(2) && after > before, "{before} to {after}");
        let mut seen = [0; REPORT_LEN];
        input.read(input::DATA, &mut seen);
        assert_eq!((seen, input.word(input::LENGTH).load(Acquire)), (report, REPORT_LEN as u32));

        let mut got = Vec::new();
        publish(&output, &bell, 1, 0, 0x15, &[1, 0x88, 0x13]);
        publish(&output, &bell, 2, 1, 0x13, &[9]);
        publish(&output, &bell, 3, 0, 0x1A, &[1, 1, 1]);
        channel.receive(0.5, &mut |id, data| got.push((id, data.to_vec())));
        assert_eq!(got, [(0x15, vec![1, 0x88, 0x13]), (0x1A, vec![1, 1, 1])], "feature reports are not for us");

        // A program that was away for a moment only misses the oldest ones.
        (4..=200).for_each(|n| publish(&output, &bell, n, 0, 0x15, &[n as u8]));
        got.clear();
        channel.receive(0.5, &mut |id, data| got.push((id, data.to_vec())));
        assert_eq!((got.len(), got.last()), (output::SLOTS, Some(&(0x15, vec![200]))));

        // The driver took numbers 1 to 3. The game gives one back, then resets the wheel.
        channel.state.word(state::TAKEN).store(0b111, Release);
        channel.state.word(state::COUNT).store(3, Release);
        let taken = || (channel.state.word(state::TAKEN).load(Acquire), channel.state.word(state::COUNT).load(Acquire));
        use crate::core::pid::{DEVICE_CONTROL, SET_EFFECT};
        publish(&output, &bell, 201, 0, SET_EFFECT, &[2, 1]);
        publish(&output, &bell, 202, 0, BLOCK_FREE, &[1]);
        publish(&output, &bell, 203, 0, BLOCK_FREE, &[1]);
        channel.receive(0.5, &mut |_, _| {});
        assert_eq!(taken(), (0b110, 2));
        publish(&output, &bell, 204, 0, DEVICE_CONTROL, &[4]);
        channel.receive(0.5, &mut |_, _| {});
        assert_eq!(taken(), (0b100, 1), "number 3 may be a new one, made after the reset");

        assert_eq!(channel.driver_protocols(), None);
        channel.version.word(version::DRIVER).store(4, Release);
        assert_eq!(channel.driver_protocols(), Some((0, 4)));
        channel.publish(3, 0b11_0010);
        assert_eq!(channel.state.word(state::EFFECT).load(Acquire) & 0xFFFF, 0x3203);
        assert_eq!(channel.state.word(0).load(Acquire) % 2, 0);
    }
}
