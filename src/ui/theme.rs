//! The look. Titanium turns straw, plum and then blue as it gets hotter, and so does the force on
//! the wheel. Red is only ever the emergency stop, green only ever "connected".

use super::canvas::{Color, Face, Font, font};

pub const ASPHALT: Color = Color::hex(0x1C1E22);
pub const CARBON: Color = Color::hex(0x25282D);
pub const RAISED: Color = Color::hex(0x31353C);
pub const LINE: Color = Color::hex(0x3B4048);
pub const DIM: Color = Color::hex(0x949BA5);
pub const TITANIUM: Color = Color::hex(0xC9CDD3);
pub const BRIGHT: Color = Color::hex(0xF2F3F5);

pub const STRAW: Color = Color::hex(0xE8C37A);
pub const PLUM: Color = Color::hex(0xB5628F);
pub const HOT: Color = Color::hex(0x5B8DEF);
pub const RED: Color = Color::hex(0xE5484D);
pub const GREEN: Color = Color::hex(0x3FB27F);

pub const HEADLINE: Font = font(Face::SignBold, 27.0);
pub const HUGE: Font = font(Face::SignBold, 50.0);
pub const NUMBER: Font = font(Face::Sign, 24.0);
pub const VALUE: Font = font(Face::Sign, 15.0);
pub const STRONG: Font = font(Face::TextBold, 14.0);
pub const BODY: Font = font(Face::Text, 14.0);
pub const SMALL: Font = font(Face::Text, 12.5);

/// The colour of a force, 0 (none) to 1 (all the wheel may do).
pub fn temper(heat: f32) -> Color {
    let heat = heat.clamp(0.0, 1.0);
    if heat < 0.55 { STRAW.mix(PLUM, heat / 0.55) } else { PLUM.mix(HOT, (heat - 0.55) / 0.45) }
}
