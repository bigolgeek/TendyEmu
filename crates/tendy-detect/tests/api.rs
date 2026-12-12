//! The tendy-detect public API tests (DESIGN §8, #4).

use tendy_detect::{Refusal, SINGLE_FILE_LIMIT, single_file_refusal};

#[test]
fn refusal_not_a_rom_text() {
    assert_eq!(
        Refusal::not_a_rom("game.smc").to_string(),
        "refused: not a recognised ROM (game.smc)"
    );
}

#[test]
fn refusal_no_rom_inside_text() {
    assert_eq!(
        Refusal::no_rom_inside("roms.zip").to_string(),
        "refused: no ROM inside roms.zip"
    );
}

#[test]
fn a_file_over_the_single_file_limit_is_refused() {
    // #248: a disc is 1.36 GiB and fits; 1.5 GiB plus a byte does not. The check runs on the
    // length before the read, so the file is never opened.
    assert_eq!(single_file_refusal("disc.iso", 1_459_978_240), None);
    assert_eq!(single_file_refusal("disc.iso", SINGLE_FILE_LIMIT), None);
    assert_eq!(
        single_file_refusal("disc.iso", SINGLE_FILE_LIMIT + 1)
            .expect("one byte over the guard")
            .to_string(),
        "refused: disc.iso is 1.50 GB, over the 1.5 GB single-file limit"
    );
    assert_eq!(
        single_file_refusal("big.iso", 2 * 1024 * 1024 * 1024)
            .expect("2 GiB is over the guard")
            .to_string(),
        "refused: big.iso is 2.00 GB, over the 1.5 GB single-file limit"
    );
}
