use std::cmp::Reverse;

use crate::{Error, Format};

use super::{POSTGRES_NAN, POSTGRES_NEGATIVE_INFINITY, POSTGRES_POSITIVE_INFINITY};

const POSTGRES_POSITIVE: u16 = 0x0000;
const POSTGRES_NEGATIVE: u16 = 0x4000;

/// Number of decimal digits in one base-10000 digit of the binary format.
const DIGITS_PER_GROUP: usize = 4;

/// Orders NUMERIC values of any size and precision, just like Postgres.
///
/// [`super::Numeric`] is limited to 28 digits: larger values don't decode and
/// longer fractions are rounded, so neither can be sorted correctly.
// N.B. The order of the variants and fields is the sort order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum NumericSortKey {
    NegativeInfinity,
    Negative(Reverse<Magnitude>),
    Zero,
    Positive(Magnitude),
    PositiveInfinity,
    NaN,
}

/// Absolute value of a non-zero number: `0.{digits} * 10^exponent`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Magnitude {
    exponent: i64,
    /// Decimal digits, without leading and trailing zeros.
    digits: Vec<u8>,
}

impl NumericSortKey {
    /// Decode the sort key from the value Postgres sent us.
    pub fn decode(bytes: &[u8], encoding: Format) -> Result<Self, Error> {
        match encoding {
            Format::Text => Self::decode_text(bytes),
            Format::Binary => Self::decode_binary(bytes),
        }
    }

    /// `integer_digits` is the number of digits before the decimal point.
    fn from_digits(negative: bool, mut digits: Vec<u8>, integer_digits: i64) -> Self {
        let Some(first) = digits.iter().position(|digit| *digit != 0) else {
            return Self::Zero;
        };
        let last = digits
            .iter()
            .rposition(|digit| *digit != 0)
            .unwrap_or(first);

        digits.truncate(last + 1);
        digits.drain(..first);

        let magnitude = Magnitude {
            exponent: integer_digits - first as i64,
            digits,
        };

        if negative {
            Self::Negative(Reverse(magnitude))
        } else {
            Self::Positive(magnitude)
        }
    }

    fn decode_text(bytes: &[u8]) -> Result<Self, Error> {
        let (negative, number) = match bytes {
            [b'-', number @ ..] => (true, number),
            [b'+', number @ ..] => (false, number),
            number => (false, number),
        };

        if number.eq_ignore_ascii_case(b"nan") {
            return Ok(Self::NaN);
        }

        if number.eq_ignore_ascii_case(b"infinity") || number.eq_ignore_ascii_case(b"inf") {
            return Ok(if negative {
                Self::NegativeInfinity
            } else {
                Self::PositiveInfinity
            });
        }

        // Postgres accepts an exponent, like `1.5e3`, but never sends one.
        let (number, exponent) = match number
            .iter()
            .position(|byte| byte.eq_ignore_ascii_case(&b'e'))
        {
            Some(position) => {
                #[allow(clippy::unnecessary_lazy_evaluations)]
                let exponent = str::from_utf8(&number[position + 1..])
                    .ok()
                    // Like Postgres, which allows much less, keep it small
                    // enough to never overflow.
                    .and_then(|exponent| exponent.parse::<i32>().ok())
                    .ok_or_else(|| Error::UnexpectedPayload)?;
                (&number[..position], i64::from(exponent))
            }
            None => (number, 0),
        };

        let mut digits = Vec::with_capacity(number.len());
        let mut integer_digits = None;

        for byte in number {
            match byte {
                b'0'..=b'9' => digits.push(byte - b'0'),
                b'.' if integer_digits.is_none() => integer_digits = Some(digits.len()),
                _ => return Err(Error::UnexpectedPayload),
            }
        }

        if digits.is_empty() {
            return Err(Error::UnexpectedPayload);
        }

        #[allow(clippy::unnecessary_lazy_evaluations)]
        let integer_digits = (integer_digits.unwrap_or(digits.len()) as i64)
            .checked_add(exponent)
            .ok_or_else(|| Error::UnexpectedPayload)?;

        Ok(Self::from_digits(negative, digits, integer_digits))
    }

    fn decode_binary(bytes: &[u8]) -> Result<Self, Error> {
        let Some((
            &[n1, n2, w1, w2, s1, s2, _, _], // Display scale isn't part of the value.
            groups,
        )) = bytes.split_first_chunk::<8>()
        else {
            return Err(Error::WrongSizeBinary(bytes.len()));
        };

        let ndigits = usize::from(u16::from_be_bytes([n1, n2]));
        let weight = i16::from_be_bytes([w1, w2]);
        let sign = u16::from_be_bytes([s1, s2]);

        let negative = match sign {
            POSTGRES_NAN => return Ok(Self::NaN),
            POSTGRES_POSITIVE_INFINITY => return Ok(Self::PositiveInfinity),
            POSTGRES_NEGATIVE_INFINITY => return Ok(Self::NegativeInfinity),
            POSTGRES_POSITIVE => false,
            POSTGRES_NEGATIVE => true,
            _ => return Err(Error::UnexpectedPayload),
        };

        if groups.len() != ndigits * 2 {
            return Err(Error::UnexpectedPayload);
        }

        let mut digits = Vec::with_capacity(ndigits * DIGITS_PER_GROUP);
        for group in groups.as_chunks::<2>().0 {
            let group = u16::from_be_bytes(*group);
            if group > 9999 {
                return Err(Error::UnexpectedPayload);
            }
            digits.extend([
                (group / 1000) as u8,
                (group / 100 % 10) as u8,
                (group / 10 % 10) as u8,
                (group % 10) as u8,
            ]);
        }

        let integer_digits = (i64::from(weight) + 1) * DIGITS_PER_GROUP as i64;

        Ok(Self::from_digits(negative, digits, integer_digits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> NumericSortKey {
        NumericSortKey::decode(value.as_bytes(), Format::Text).unwrap()
    }

    fn binary(weight: i16, sign: u16, groups: &[u16]) -> NumericSortKey {
        let mut bytes = (groups.len() as u16).to_be_bytes().to_vec();
        bytes.extend(weight.to_be_bytes());
        bytes.extend(sign.to_be_bytes());
        bytes.extend(0_u16.to_be_bytes());
        for group in groups {
            bytes.extend(group.to_be_bytes());
        }
        NumericSortKey::decode(&bytes, Format::Binary).unwrap()
    }

    #[test]
    fn test_order() {
        let huge = format!("1{}", "0".repeat(1000));
        let huger = format!("1{}1", "0".repeat(999));
        let tiny = format!("0.{}1", "0".repeat(1000));
        let sorted = [
            "-Infinity",
            &format!("-{huger}"),
            &format!("-{huge}"),
            "-100.5",
            "-100",
            "-99.99",
            "-1",
            "-0.1",
            &format!("-{tiny}"),
            "0",
            &tiny,
            "0.01",
            "0.1",
            "0.11",
            "0.2",
            "1",
            // Equal when rounded to 28 digits.
            "1.00000000000000000000000000000000000001",
            "1.00000000000000000000000000000000000002",
            "9.99",
            "10",
            "10.01",
            "99",
            "100",
            &huge,
            &huger,
            "Infinity",
            "NaN",
        ];

        for (i, left) in sorted.iter().enumerate() {
            for (j, right) in sorted.iter().enumerate() {
                assert_eq!(
                    text(left).cmp(&text(right)),
                    i.cmp(&j),
                    "{left} <=> {right}"
                );
            }
        }
    }

    #[test]
    fn test_equal() {
        assert_eq!(text("0"), text("-0.000"));
        assert_eq!(text("1.0"), text("001"));
        assert_eq!(text("+1.50"), text("1.5"));
        assert_eq!(text("100"), text("100.00"));
        assert_eq!(text("-inf"), text("-Infinity"));
        assert_eq!(text("1e3"), text("1000"));
        assert_eq!(text("1.5E+2"), text("150"));
        assert_eq!(text("-25e-3"), text("-0.025"));
        assert_eq!(text("0e10"), text("0"));
        assert!(text("0.0001e-2147483648") < text("1e-2147483648"));
    }

    #[test]
    fn test_binary_matches_text() {
        assert_eq!(binary(0, POSTGRES_POSITIVE, &[]), text("0"));
        assert_eq!(binary(0, POSTGRES_POSITIVE, &[1]), text("1"));
        assert_eq!(binary(0, POSTGRES_NEGATIVE, &[9999]), text("-9999"));
        assert_eq!(binary(1, POSTGRES_POSITIVE, &[1, 2345]), text("12345"));
        assert_eq!(binary(0, POSTGRES_POSITIVE, &[1, 5000]), text("1.5"));
        assert_eq!(binary(-1, POSTGRES_POSITIVE, &[100]), text("0.01"));
        assert_eq!(binary(-2, POSTGRES_NEGATIVE, &[1]), text("-0.00000001"));
        assert_eq!(
            binary(10, POSTGRES_POSITIVE, &[12]),
            text(&format!("12{}", "0".repeat(40)))
        );
        assert_eq!(binary(0, POSTGRES_NAN, &[]), text("NaN"));
        assert_eq!(binary(0, POSTGRES_POSITIVE_INFINITY, &[]), text("Infinity"));
        assert_eq!(
            binary(0, POSTGRES_NEGATIVE_INFINITY, &[]),
            text("-Infinity")
        );
    }

    #[test]
    fn test_invalid() {
        for value in [
            "",
            "-",
            ".",
            "1.2.3",
            "abc",
            "e5",
            "1e",
            "1e+",
            "1e5.0",
            "1e9999999999",
        ] {
            assert!(
                NumericSortKey::decode(value.as_bytes(), Format::Text).is_err(),
                "{value}"
            );
        }

        for value in [
            &[][..],
            &[0, 1, 0, 0, 0, 0, 0, 0],             // Missing digit.
            &[0, 1, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF], // Not base 10000.
            &[0, 0, 0, 0, 0x12, 0x34, 0, 0],       // Unknown sign.
        ] {
            assert!(
                NumericSortKey::decode(value, Format::Binary).is_err(),
                "{value:?}"
            );
        }
    }
}
