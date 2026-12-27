//! The numbers of a game's effects.
//!
//! HIDMaestro's driver hands them out, 32 at most. But it does not notice when Windows' force
//! feedback library returns one, and once it has none left, that library crashes, and the game with
//! it. So they are watched here: returned numbers become free again, and when all are taken, the
//! effect that has been idle for the longest time gives up its own.

use super::pid::{BLOCK_FREE, DEVICE_CONTROL, OPERATION, SET_EFFECT, SET_RAMP};

pub const MOST: u8 = 32;

#[derive(Clone, Debug, Default)]
pub struct Numbers {
    /// One bit for each number a game has done something with.
    used: u32,
    playing: u32,
    touched: [u32; MOST as usize],
    clock: u32,
    /// This one was made free although its effect still exists.
    lent: Option<u8>,
}

/// What to do with the driver's list of taken numbers, one bit for each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Correction {
    pub free: u32,
    pub take: u32,
    /// An idle effect lost its number to a new one.
    pub replaced: Option<u8>,
}

fn bit(slot: u8) -> u32 {
    1u32.checked_shl(u32::from(slot.wrapping_sub(1))).unwrap_or(0)
}

impl Numbers {
    /// Takes in one command of a game.
    pub fn command(&mut self, id: u8, data: &[u8]) -> Correction {
        let mut correction = Correction::default();
        match (id, data) {
            (BLOCK_FREE, [slot, ..]) => {
                correction.free = bit(*slot);
                self.used &= !bit(*slot);
                self.playing &= !bit(*slot);
                // There is a really free one now, so the borrowed one goes back.
                if let Some(lent) = self.lent.take().filter(|lent| lent != slot) {
                    correction.take = bit(lent);
                }
            }
            // A reset. Only what was in use by then, as the game may have new effects already.
            (DEVICE_CONTROL, [4, ..]) => {
                correction.free = std::mem::take(&mut self.used);
                (self.playing, self.lent) = (0, None);
            }
            (DEVICE_CONTROL, [2 | 3, ..]) => self.playing = 0,
            (SET_EFFECT..=SET_RAMP | OPERATION, [slot @ 1..=MOST, rest @ ..]) => {
                self.used |= bit(*slot);
                self.clock = self.clock.wrapping_add(1);
                self.touched[usize::from(slot - 1)] = self.clock;
                match (id, rest) {
                    (OPERATION, [1, ..]) => self.playing |= bit(*slot),
                    (OPERATION, [2, ..]) => self.playing = bit(*slot),
                    (OPERATION, [3, ..]) => self.playing &= !bit(*slot),
                    _ => {}
                }
            }
            _ => {}
        }
        correction
    }

    /// A game made a new effect. `taken` is the driver's list right after it.
    pub fn created(&mut self, taken: u32) -> Correction {
        let mut correction =
            Correction { replaced: self.lent.filter(|lent| taken & bit(*lent) != 0), ..Default::default() };
        if correction.replaced.is_some() {
            self.lent = None;
        }
        // Whatever is new is not idle, it just had no time to do anything.
        self.clock = self.clock.wrapping_add(1);
        for slot in (1..=MOST).filter(|slot| taken & !self.used & bit(*slot) != 0 || Some(*slot) == correction.replaced)
        {
            self.touched[usize::from(slot - 1)] = self.clock;
        }
        if taken == u32::MAX {
            let idle = |slot: &u8| (self.playing & bit(*slot) != 0, self.touched[usize::from(slot - 1)]);
            self.lent = (1..=MOST).min_by_key(idle);
            correction.free = self.lent.map_or(0, bit);
        }
        correction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the driver does: the lowest free number.
    fn create(taken: &mut u32, n: &mut Numbers) -> (u8, Option<u8>) {
        let slot = taken.trailing_ones() as u8 + 1;
        assert!(slot <= MOST, "the game would crash now");
        *taken |= bit(slot);
        let c = n.created(*taken);
        *taken = *taken & !c.free | c.take;
        n.command(SET_EFFECT, &[slot, 1]);
        (slot, c.replaced)
    }

    fn command(taken: &mut u32, n: &mut Numbers, id: u8, data: &[u8]) {
        let c = n.command(id, data);
        *taken = *taken & !c.free | c.take;
    }

    #[test]
    fn returned_numbers_can_be_used_again() {
        let (mut taken, mut n) = (0, Numbers::default());
        for _ in 0..100 {
            assert_eq!(create(&mut taken, &mut n), (1, None));
            command(&mut taken, &mut n, BLOCK_FREE, &[1]);
        }
        assert_eq!(taken, 0);
    }

    #[test]
    fn a_reset_only_frees_what_was_there_before() {
        let (mut taken, mut n) = (0, Numbers::default());
        create(&mut taken, &mut n);
        create(&mut taken, &mut n);
        // Made after the reset, but the driver was faster than we are.
        taken |= bit(3);
        command(&mut taken, &mut n, DEVICE_CONTROL, &[4]);
        assert_eq!(taken, bit(3));
    }

    #[test]
    fn a_game_that_never_cleans_up_goes_on_working() {
        let (mut taken, mut n) = (0, Numbers::default());
        for slot in 1..=31 {
            assert_eq!(create(&mut taken, &mut n), (slot, None));
        }
        command(&mut taken, &mut n, OPERATION, &[1, 1, 1]);
        assert_eq!(create(&mut taken, &mut n), (32, None));
        // The first one plays, so the others go, the oldest first.
        for slot in 2..=20 {
            assert_eq!(create(&mut taken, &mut n), (slot, Some(slot)));
        }
    }

    #[test]
    fn a_borrowed_number_goes_back_when_another_one_is_returned() {
        let (mut taken, mut n) = (0, Numbers::default());
        (0..32).for_each(|_| _ = create(&mut taken, &mut n));
        assert_eq!(taken, !bit(1), "number 1 would be next");
        command(&mut taken, &mut n, BLOCK_FREE, &[7]);
        assert_eq!(taken, !bit(7));
        assert_eq!(create(&mut taken, &mut n), (7, None));
    }

    #[test]
    fn nonsense_does_no_harm() {
        let mut n = Numbers::default();
        for data in [&[][..], &[0], &[33], &[255, 1]] {
            for id in 0..=255 {
                n.command(id, data);
            }
        }
        assert_eq!(n.used, 0);
    }
}
