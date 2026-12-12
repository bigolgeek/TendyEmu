//! The gated real-dump test (`03-game-and-watch.md` §9, slice S5).
//!
//! No dump ships with this repository and none is committed, so the test skips unless the user
//! points at one: `GNW_ROM` names a single `.gnw`, or `TENDY_TEST_ROMS` a folder to scan. The gate
//! is the same one `crates/tendy-gb/tests/inertness.rs` uses: a missing variable is a failure unless
//! `TENDY_SKIP_ROM_TESTS` says the machine has no dumps, and a folder with no Game & Watch dump in
//! it prints the skip sentence and passes.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::Machine;
use tendy_gnw::display;
use tendy_gnw::{Gnw, model};

/// The dump to run: `GNW_ROM` names one file directly (`03-game-and-watch.md` §9), otherwise the
/// folder `TENDY_TEST_ROMS` names is scanned. `None` means the skip is allowed.
fn roms() -> Option<PathBuf> {
    if let Some(file) = std::env::var_os("GNW_ROM") {
        let path = PathBuf::from(file);
        assert!(
            path.is_file(),
            "GNW_ROM names {}, which is not a file",
            path.display()
        );
        return Some(path);
    }
    match std::env::var_os("TENDY_TEST_ROMS") {
        Some(dir) => Some(PathBuf::from(dir)),
        None if std::env::var_os("TENDY_SKIP_ROM_TESTS").is_some() => {
            println!("skipped: neither GNW_ROM nor TENDY_TEST_ROMS is set");
            None
        }
        None => panic!(
            "neither GNW_ROM nor TENDY_TEST_ROMS is set: point GNW_ROM at a .gnw dump (or \
             TENDY_TEST_ROMS at the folder holding your dumps), or set TENDY_SKIP_ROM_TESTS=1 to \
             run without dumps"
        ),
    }
}

/// The dump to run out of `path`: the file itself when `GNW_ROM` named one, else the first `.gnw`
/// in the folder whose CRC-32 is one of the sixteen models this build runs.
fn a_dump(path: &Path) -> Option<(PathBuf, Vec<u8>, &'static model::Model)> {
    if path.is_file() {
        let bytes = fs::read(path).ok()?;
        let model = model::by_crc(tendy_core::crc32(&bytes))?;
        return Some((path.to_path_buf(), bytes, model));
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(path)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gnw"))
        })
        .collect();
    paths.sort();
    for path in paths {
        let bytes = fs::read(&path).ok()?;
        if let Some(model) = model::by_crc(tendy_core::crc32(&bytes)) {
            return Some((path, bytes, model));
        }
    }
    None
}

#[test]
fn user_dump_runs_600_frames() {
    let Some(source) = roms() else {
        return;
    };
    let Some((path, bytes, model)) = a_dump(&source) else {
        println!(
            "skipped: no .gnw dump in {} has a CRC-32 this build's sixteen models know",
            source.display()
        );
        return;
    };

    let mut machine = Gnw::new(&bytes, model).expect("a dump opens as the model its CRC names");
    machine.set_sample_rate(48_000);
    assert_eq!(machine.model().id, model.id);

    // Ten seconds of play. A good dump decodes every opcode it runs, and the picture is the
    // model's own glass.
    for _ in 0..600 {
        machine.run_frame();
    }
    assert_eq!(
        machine.illegal_ops(),
        0,
        "{} ran 600 frames with an illegal opcode",
        path.display()
    );
    let panel = display::panel(model.id).expect("every model in the table has a panel");
    let (width, height) = {
        let frame = machine.frame();
        (frame.width, frame.height)
    };
    assert_eq!(
        (width, height),
        (u32::from(panel.width), u32::from(panel.height))
    );

    // The beeper's queue drains without overrunning and its samples stay inside a centred signal.
    let mut audio = vec![0.0f32; 4_096];
    let mut drained = 0;
    while machine.drain_audio(&mut audio) > 0 {
        for sample in &audio {
            assert!(sample.is_finite() && sample.abs() <= 1.0, "a beeper sample");
        }
        drained += 1;
        assert!(drained < 10_000, "the beeper drains");
    }

    // A state taken here comes back byte for byte, and the run continues from it.
    let saved = machine.save_state();
    machine.run_frame();
    machine
        .load_state(&saved)
        .expect("a state this build wrote");
    assert_eq!(machine.save_state(), saved);
    let latch = machine.frame_checksum();
    machine.run_frame();
    machine
        .load_state(&saved)
        .expect("a state this build wrote");
    assert_eq!(machine.frame_checksum(), latch);

    println!(
        "{} ran 600 frames as {} ({} bytes of state)",
        path.display(),
        model.name,
        saved.len()
    );
}
