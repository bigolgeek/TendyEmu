//! What the window draws goes through macroquad's built-in font (ProggyClean). It has ASCII,
//! Latin-1 and the euro sign; anything else shows as an empty box.

use std::path::Path;

fn drawable(c: char) -> bool {
    // U+FEFF is the byte order mark the cheat files are stripped of; it is never drawn.
    c <= '\u{ff}' || c == '\u{20ac}' || c == '\u{feff}'
}

/// Every code line (not a comment, not a unit test) of every source file under `dir`.
fn walk(dir: &Path, bad: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("a source folder") {
        let path = entry.expect("a folder entry").path();
        if path.is_dir() {
            walk(&path, bad);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("a source file");
        for (number, line) in text.lines().enumerate() {
            if line.starts_with("mod tests {") {
                break;
            }
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            let code = code.split(" // ").next().unwrap_or(code);
            let escaped = code.split("\\u{").skip(1).any(|rest| {
                rest.split_once('}')
                    .and_then(|(hex, _)| u32::from_str_radix(hex, 16).ok())
                    .and_then(char::from_u32)
                    .is_some_and(|c| !drawable(c))
            });
            if escaped || !code.chars().all(drawable) {
                bad.push(format!("{}:{}: {code}", path.display(), number + 1));
            }
        }
    }
}

/// The app's own strings and the core crates' error texts, which reach the screen as notices.
#[test]
fn no_string_uses_a_character_the_font_lacks() {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut bad = Vec::new();
    walk(&app.join("src"), &mut bad);
    for member in std::fs::read_dir(app.join("../../crates")).expect("the crates folder") {
        let src = member.expect("a crate").path().join("src");
        if src.is_dir() {
            walk(&src, &mut bad);
        }
    }
    assert!(bad.is_empty(), "these show as boxes:\n{}", bad.join("\n"));
}
