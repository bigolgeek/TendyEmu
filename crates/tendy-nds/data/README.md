# Nintendo DS save table

# Ported from SkyEmu (MIT), commit e339dc73ef72f2a941c2d75b288ef90c47ecbcbf; upstream path src/nds_rom_database.h.

`nds_rom_database.h` is the ROM/save database SkyEmu uses, taken verbatim from the commit above
(6,779 rows). It is a table of facts — game code, ROM size, save-chip type — not emulator code.
The rows were adapted by the melonDS team from melonDS's originally GPL table and relicensed under
the MIT text in `LICENSE`, which is reproduced at the top of the header itself.

`crates/tendy-nds/src/save.rs` parses the table at first use and keeps the game code and the save
type; the ROM-size column is not needed because the image is already in memory.
