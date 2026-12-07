//! One achievement condition: the parser and the value/comparison primitives.
//!
//! The text syntax follows the public condition syntax table
//! (<https://docs.retroachievements.org/developer-docs/condition-syntax.html>): a flag prefix
//! such as `P:` or `R:`, the value modifiers `d`/`p`/`b`/`~`, a memory reference
//! (`0xH1234`) and a comparison operator with a value or a second memory reference. A trailing
//! `.N.` is the condition's hit-count target, the same `.N.` the service's own text output uses.
//!
//! The arithmetic operators (`* / % + - & ^`) are the AddSource/SubSource modifiers from
//! <https://docs.retroachievements.org/developer-docs/flags/addsource.html>. Flags this slice
//! does not evaluate are refused at parse time rather than silently ignored.

use super::memory::{History, MemRef, Modifiers, Reader, Size};

/// The logical flag a condition carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flag {
    #[default]
    None,
    PauseIf,
    ResetIf,
    AddSource,
    SubSource,
    AddHits,
    SubHits,
    Measured,
    /// `Measured%`: the same as Measured, shown as a percentage.
    MeasuredPercent,
    MeasuredIf,
    Trigger,
}

impl Flag {
    /// The one- or two-character prefix the flag is written with, per the syntax table.
    pub fn from_prefix(prefix: &str) -> Option<Flag> {
        Some(match prefix {
            "P:" => Flag::PauseIf,
            "R:" => Flag::ResetIf,
            "A:" => Flag::AddSource,
            "B:" => Flag::SubSource,
            "C:" => Flag::AddHits,
            "D:" => Flag::SubHits,
            "M:" => Flag::Measured,
            "G:" => Flag::MeasuredPercent,
            "Q:" => Flag::MeasuredIf,
            "T:" => Flag::Trigger,
            _ => return None,
        })
    }

    /// Whether the condition adds to or subtracts from the value accumulator.
    pub fn is_source(self) -> bool {
        matches!(self, Flag::AddSource | Flag::SubSource)
    }
}

/// The operator between the two operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// No operator: a source condition with only a value.
    None,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    And,
    Xor,
}

impl Op {
    fn from_text(text: &str) -> Option<(Op, &str)> {
        for (token, op) in [
            ("!=", Op::Ne),
            (">=", Op::Ge),
            ("<=", Op::Le),
            ("==", Op::Eq),
            ("=", Op::Eq),
            (">", Op::Gt),
            ("<", Op::Lt),
            ("*", Op::Mul),
            ("/", Op::Div),
            ("%", Op::Mod),
            ("+", Op::Add),
            ("-", Op::Sub),
            ("&", Op::And),
            ("^", Op::Xor),
        ] {
            if let Some(rest) = text.strip_prefix(token) {
                return Some((op, rest));
            }
        }
        None
    }

    /// Whether a comparison with this operator is true.
    pub fn compare(self, left: i64, right: i64) -> bool {
        match self {
            Op::None => left != 0,
            Op::Eq => left == right,
            Op::Ne => left != right,
            Op::Lt => left < right,
            Op::Le => left <= right,
            Op::Gt => left > right,
            Op::Ge => left >= right,
            _ => false,
        }
    }

    /// The AddSource/SubSource arithmetic the operator names.
    pub fn arithmetic(self, left: i64, right: i64) -> i64 {
        match self {
            Op::Add => left.wrapping_add(right),
            Op::Sub => left.wrapping_sub(right),
            Op::Mul => left.wrapping_mul(right),
            Op::Div if right == 0 => 0,
            Op::Div => left / right,
            Op::Mod if right == 0 => 0,
            Op::Mod => left % right,
            Op::And => left & right,
            Op::Xor => left ^ right,
            _ => left,
        }
    }
}

/// One side of a condition: a memory read or a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Memory(MemRef),
    Value(i64),
}

/// One condition line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Condition {
    pub flag: Flag,
    pub left: Operand,
    pub op: Op,
    pub right: Option<Operand>,
    /// The hit-count target; 0 means the condition must simply be true.
    pub hits: u32,
}

impl Condition {
    /// Parses one condition line. `Err` is a player-readable reason, not a panic.
    pub fn parse(text: &str) -> Result<Condition, String> {
        let text = text.trim();
        let (body, hits) = split_hits(text)?;
        let (flag, body) = match body.get(..2) {
            Some(prefix) if prefix.ends_with(':') => match Flag::from_prefix(prefix) {
                Some(flag) => (flag, &body[2..]),
                None => {
                    return Err(format!(
                        "unsupported flag {prefix}: this build evaluates P R A B C D M G Q T"
                    ));
                }
            },
            _ => (Flag::None, body),
        };
        let (left, rest) = parse_memory(body, true)?;
        let rest = rest.trim_start();
        if rest.is_empty() {
            if flag == Flag::None {
                return Err("a condition needs a comparison or a source flag".to_string());
            }
            return Ok(Condition {
                flag,
                left,
                op: Op::None,
                right: None,
                hits,
            });
        }
        let (op, rest) =
            Op::from_text(rest).ok_or_else(|| format!("not a comparison operator: {rest}"))?;
        let rest = rest.trim();
        if rest.is_empty() {
            return Err("the operator needs a right-hand value".to_string());
        }
        let (right, tail) = parse_operand(rest, false)?;
        if !tail.trim().is_empty() {
            return Err(format!("left over after the condition: {}", tail.trim()));
        }
        Ok(Condition {
            flag,
            left,
            op,
            right: Some(right),
            hits,
        })
    }

    /// Reads one operand through the frame's history.
    pub fn read(
        &self,
        operand: Operand,
        history: &mut History,
        reader: &mut dyn Reader,
    ) -> Option<i64> {
        match operand {
            Operand::Memory(reference) => history.read(reader, reference),
            Operand::Value(value) => Some(value),
        }
    }
}

/// Splits RA's trailing `.N.` hit target off a condition.
fn split_hits(text: &str) -> Result<(&str, u32), String> {
    let Some(rest) = text.strip_suffix('.') else {
        return Ok((text, 0));
    };
    let digits = rest.len() - rest.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        // A lone trailing dot is `0.` — the editor's "no hit target" text.
        return Ok((rest, 0));
    }
    let (before, target) = rest.split_at(rest.len() - digits);
    let Some(before) = before.strip_suffix('.') else {
        // Not a `.N.` suffix; the trailing dot is just punctuation this parser drops.
        return Ok((text.strip_suffix('.').unwrap_or(text), 0));
    };
    let hits = target
        .parse()
        .map_err(|_| format!("not a hit count: {target}"))?;
    Ok((before, hits))
}

/// Parses a memory reference at the start of `text`, returning it and the rest.
fn parse_memory(text: &str, required: bool) -> Result<(Operand, &str), String> {
    let mut modifiers = Modifiers::default();
    let mut rest = text;
    loop {
        match rest.as_bytes().first() {
            Some(b'~') => modifiers.invert = true,
            Some(b'd') => modifiers.delta = true,
            Some(b'p') => modifiers.prior = true,
            Some(b'b') => modifiers.bcd = true,
            _ => break,
        }
        rest = &rest[1..];
    }
    match parse_operand(rest, required)? {
        (Operand::Memory(mut reference), tail) => {
            reference.modifiers = modifiers;
            Ok((Operand::Memory(reference), tail))
        }
        (operand, tail) => {
            if modifiers != Modifiers::default() {
                return Err("a value modifier needs a memory reference".to_string());
            }
            Ok((operand, tail))
        }
    }
}

/// Parses a memory reference or a literal. On the left of a condition the operand must be a
/// memory reference; on the right a plain `0x` number is a literal, and a size letter or a value
/// modifier makes it a memory reference (RA's own text form).
fn parse_operand(text: &str, required: bool) -> Result<(Operand, &str), String> {
    let Some(after) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) else {
        // A decimal literal, right side only.
        if required {
            return Err(format!("not a memory reference: {text}"));
        }
        let digits = text
            .split(|c: char| !(c.is_ascii_digit() || c == '-'))
            .next()
            .unwrap_or_default();
        if digits.is_empty() || digits == "-" {
            return Err(format!("not a value: {text}"));
        }
        let value = digits
            .parse()
            .map_err(|_| format!("not a value: {digits}"))?;
        return Ok((Operand::Value(value), &text[digits.len()..]));
    };
    let (size, digits) = match after.as_bytes().first().and_then(|b| Size::from_letter(*b)) {
        Some(size) => (size, &after[1..]),
        None => {
            if required {
                (Size::Word, after)
            } else {
                // A bare `0x1234` on the right is a literal in RA's text syntax.
                let len = after.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
                let value = i64::from_str_radix(&after[..len], 16)
                    .map_err(|_| format!("not a value: 0x{after}"))?;
                return Ok((Operand::Value(value), &after[len..]));
            }
        }
    };
    let len = digits.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
    if len == 0 || len > 8 {
        return Err(format!("not an address: 0x{digits}"));
    }
    let addr = u32::from_str_radix(&digits[..len], 16)
        .map_err(|_| format!("not an address: 0x{digits}"))?;
    Ok((
        Operand::Memory(MemRef {
            addr,
            size,
            modifiers: Modifiers::default(),
        }),
        &digits[len..],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_byte_comparison_parses() {
        let condition = Condition::parse("0xH1234=5").unwrap();
        assert_eq!(condition.flag, Flag::None);
        assert!(matches!(condition.left, Operand::Memory(_)));
        assert_eq!(condition.op, Op::Eq);
        assert_eq!(condition.right, Some(Operand::Value(5)));
        assert_eq!(condition.hits, 0);
    }

    #[test]
    fn every_documented_comparison_operator_parses() {
        for text in ["=", "!=", "<", "<=", ">", ">="] {
            let condition = Condition::parse(&format!("0xH1234{text}5")).unwrap();
            assert_ne!(condition.op, Op::None, "{text}");
        }
    }

    #[test]
    fn the_size_letters_and_the_bare_word_parse() {
        for (text, size) in [
            ("0xH1234=1", Size::Byte),
            ("0x1234=1", Size::Word),
            ("0xW1234=1", Size::ThreeByte),
            ("0xX1234=1", Size::Dword),
            ("0xI1234=1", Size::WordBe),
            ("0xJ1234=1", Size::ThreeByteBe),
            ("0xG1234=1", Size::DwordBe),
            ("0xK1234=1", Size::BitCount),
            ("0xL1234=1", Size::Lower4),
            ("0xU1234=1", Size::Upper4),
            ("0xT1234=1", Size::Bit(7)),
        ] {
            let condition = Condition::parse(text).unwrap();
            let Operand::Memory(reference) = condition.left else {
                panic!("{text} did not parse as memory");
            };
            assert_eq!(reference.size, size, "{text}");
        }
    }

    #[test]
    fn the_modifiers_are_read_before_the_reference() {
        let condition = Condition::parse("d~b0xH1234=1").unwrap();
        let Operand::Memory(reference) = condition.left else {
            panic!();
        };
        assert!(reference.modifiers.delta);
        assert!(reference.modifiers.invert);
        assert!(reference.modifiers.bcd);
        assert!(!reference.modifiers.prior);
    }

    #[test]
    fn the_flag_prefixes_map_to_the_documented_flags() {
        for (text, flag) in [
            ("P:", Flag::PauseIf),
            ("R:", Flag::ResetIf),
            ("A:", Flag::AddSource),
            ("B:", Flag::SubSource),
            ("C:", Flag::AddHits),
            ("D:", Flag::SubHits),
            ("M:", Flag::Measured),
            ("G:", Flag::MeasuredPercent),
            ("Q:", Flag::MeasuredIf),
            ("T:", Flag::Trigger),
        ] {
            let condition = Condition::parse(&format!("{text}0xH1234=1")).unwrap();
            assert_eq!(condition.flag, flag, "{text}");
        }
    }

    #[test]
    fn a_right_hand_memory_reference_needs_its_size_letter() {
        let condition = Condition::parse("0xH1234>0xH1235").unwrap();
        assert!(matches!(condition.right, Some(Operand::Memory(_))));
        let condition = Condition::parse("0xH1234>0x1235").unwrap();
        assert_eq!(condition.right, Some(Operand::Value(0x1235)));
    }

    #[test]
    fn the_hit_target_is_the_trailing_dot_number() {
        assert_eq!(Condition::parse("0xH1234=1.5.").unwrap().hits, 5);
        assert_eq!(Condition::parse("0xH1234=1.").unwrap().hits, 0);
        assert_eq!(Condition::parse("0xH1234=1").unwrap().hits, 0);
    }

    #[test]
    fn arithmetic_operators_parse_for_source_conditions() {
        let condition = Condition::parse("A:0xH1234*2").unwrap();
        assert_eq!(condition.op, Op::Mul);
        assert_eq!(condition.right, Some(Operand::Value(2)));
    }

    #[test]
    fn unsupported_flags_are_refused_rather_than_ignored() {
        assert!(Condition::parse("Z:0xH1234=1").is_err());
        assert!(Condition::parse("K:0xH1234=1").is_err());
    }

    #[test]
    fn the_arithmetic_operators_follow_the_addsource_doc() {
        assert_eq!(Op::Div.arithmetic(7, 2), 3);
        assert_eq!(Op::Div.arithmetic(7, 0), 0);
        assert_eq!(Op::Mod.arithmetic(43, 20), 3);
        assert_eq!(Op::Mod.arithmetic(43, 0), 0);
        assert_eq!(Op::And.arithmetic(0xFF, 0x3F), 0x3F);
        assert_eq!(Op::Xor.arithmetic(0xF0, 0x3C), 0xCC);
    }
}
