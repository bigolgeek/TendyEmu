// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! Sign extension for the V810's short immediates.

pub fn sign_extend(value: u32, size: u8) -> u32 {
    // Arithmetic right shift on signed integer types, logical on unsigned, so a signed type
    // does the extension in one move.
    let value = value as i32;
    let result = (value << (32 - size)) >> (32 - size);

    result as u32
}

#[allow(dead_code)]
pub fn sign_extend_16(value: u16, size: u8) -> i16 {
    let value = value as i16;

    (value << (16 - size)) >> (16 - size)
}
