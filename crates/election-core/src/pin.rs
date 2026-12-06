//! 4-digit voter PIN policy (pure rules, no I/O).
//!
//! See `docs/software-plan.md` section 5.1 and `docs/implementation-tasks.md` M4 decision 8.

use std::fmt;

use crate::domain::CivilDate;

/// Generic rejection message shared by every PIN policy rule.
pub const PIN_POLICY_MESSAGE: &str =
    "Choose a different 4-digit PIN (avoid repeated digits, sequences, or your birthdate).";

/// Error returned when a proposed voter PIN violates policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PinError;

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PIN_POLICY_MESSAGE)
    }
}

impl std::error::Error for PinError {}

/// Validates a voter's chosen 4-digit PIN against the policy in M4 decision 8.
///
/// Rejects:
/// - anything other than 4 ASCII digits
/// - all digits equal (`0000`, `1111`, ...)
/// - ascending or descending runs (`0123`..`6789`, `9876`..`3210`)
/// - `ABAB` and `AABB` patterns
/// - keypad lines `2580` and `0852`
/// - the voter's birth year (`YYYY`), `MMDD`, or `DDMM`
pub fn validate_pin(pin: &str, birth_date: CivilDate) -> Result<(), PinError> {
    let bytes = pin.as_bytes();
    if bytes.len() != 4 || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err(PinError);
    }
    let [a, b, c, d] = [bytes[0], bytes[1], bytes[2], bytes[3]];

    // All equal (`AAAA`), `ABAB`, or `AABB`.
    if (a == b && b == c && c == d) || (a == c && b == d) || (a == b && c == d) {
        return Err(PinError);
    }

    // Ascending or descending runs of 4 consecutive digits.
    let ascending = b == a + 1 && c == b + 1 && d == c + 1;
    let descending = a == b + 1 && b == c + 1 && c == d + 1;
    if ascending || descending {
        return Err(PinError);
    }

    // Keypad vertical center lines.
    if pin == "2580" || pin == "0852" {
        return Err(PinError);
    }

    // Voter's birth year, MMDD, or DDMM.
    let year = format!("{:04}", birth_date.year());
    let mmdd = format!("{:02}{:02}", birth_date.month(), birth_date.day());
    let ddmm = format!("{:02}{:02}", birth_date.day(), birth_date.month());
    if pin == year || pin == mmdd || pin == ddmm {
        return Err(PinError);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn exhaustive_four_digit_pin_policy() {
        let birth = CivilDate::new(1990, 4, 27).unwrap();
        let mut accepted = 0usize;
        let mut rejected = Vec::new();

        for n in 0..=9999u16 {
            let pin = format!("{n:04}");
            match validate_pin(&pin, birth) {
                Ok(()) => accepted += 1,
                Err(err) => {
                    assert_eq!(err.to_string(), PIN_POLICY_MESSAGE);
                    rejected.push(pin);
                }
            }
        }

        assert!(
            accepted >= 9500,
            "expected at least 9500 valid PINs, got {accepted}"
        );

        for expected_rejected in [
            "0000", "7777", "0123", "1234", "6789", "3210", "9876", "1212", "1122", "2580", "0852",
            "1990", "0427", "2704",
        ] {
            assert!(
                rejected.contains(&expected_rejected.to_owned()),
                "expected {expected_rejected} to be rejected"
            );
        }

        // Non-obvious PINs stay valid.
        assert!(validate_pin("4829", birth).is_ok());
        assert!(validate_pin("9051", birth).is_ok());

        // Non-4-digit or non-ASCII-digit inputs are rejected.
        for bad in ["", "123", "12345", "12a4", "１２３４", " 123"] {
            assert_eq!(validate_pin(bad, birth), Err(PinError));
        }
    }

    proptest! {
        #[test]
        fn accepted_pin_is_always_four_ascii_digits(
            s in ".*",
            year in 1920u16..=2010u16,
            month in 1u8..=12u8,
            day in 1u8..=28u8,
        ) {
            let birth = CivilDate::new(year, month, day).unwrap();
            if validate_pin(&s, birth).is_ok() {
                prop_assert_eq!(s.len(), 4);
                prop_assert!(s.bytes().all(|b| b.is_ascii_digit()));
            }
        }
    }
}
