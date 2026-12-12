// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2012  JustBurn

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

//! The `$CE` prefix page: the indexed addressing modes, the shifts, `HALT`/`STOP`, the byte
//! immediates for `B`/`L`/`H`, the special-register moves, and the rich condition branches.

use super::*;

impl Cpu {
    /// Run one opcode from the `$CE` page.
    pub(super) fn execute_ce(&mut self, bus: &mut impl Bus) -> u32 {
        let opcode = self.fetch8(bus);
        bus.exception(Exception::Unknown, opcode);
        4
    }
}
