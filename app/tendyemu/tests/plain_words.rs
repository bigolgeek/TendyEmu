//! UI1: what the screen says for a message the code builds.

use tendyemu::app::plain_words;

#[test]
fn a_message_reaches_the_screen_in_plain_words() {
    assert_eq!(plain_words("refused: no pinned dump"), "No pinned dump");
    assert_eq!(
        plain_words("cannot load: refused: bad size"),
        "Cannot load: bad size"
    );
    assert_eq!(
        plain_words("refused: not a recognised ROM (x.bin)"),
        "TendyEmu does not recognise this file as a game (x.bin)"
    );
    // A leading file name keeps its spelling.
    assert_eq!(plain_words("x.zip has no game"), "x.zip has no game");
    assert_eq!(plain_words(""), "");
}
