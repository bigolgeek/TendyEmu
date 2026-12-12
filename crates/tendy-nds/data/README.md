# Nintendo DS save table

# Ported from SkyEmu (MIT), commit e339dc73ef72f2a941c2d75b288ef90c47ecbcbf; upstream path src/nds_rom_database.h.

`nds_rom_database.h` is the ROM/save database SkyEmu uses, taken verbatim from the commit above
(6,779 rows). It is a table of facts — game code, ROM size, save-chip type — not emulator code.

The file's own notice is reproduced at its top and in `LICENSE`: MIT, copyright (c) 2016-2022
melonDS team, because the rows were adapted from melonDS's originally GPL list and relicensed by
the melonDS team for use in SkyEmu. SkyEmu's own licence, kept at
`docs/third-party/skyemu-MIT.txt`, is MIT, copyright (c) 2021 Skyler "Sky" Saleh.

`crates/tendy-nds/src/save.rs` parses the table at first use and keeps the game code and the save
type; the ROM-size column is not needed because the image is already in memory.
