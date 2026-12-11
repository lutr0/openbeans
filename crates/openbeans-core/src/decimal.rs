use std::{cmp::Ordering, fmt, str::FromStr};

use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DecimalError {
    #[error("invalid decimal")]
    Invalid,
    #[error("decimal exceeds eighteen fractional digits")]
    Scale,
    #[error("decimal overflow")]
    Overflow,
    #[error("division by zero")]
    DivisionByZero,
    #[error("division has no exact decimal result at supported precision")]
    Inexact,
}

/// A canonical base-ten number. Trailing fractional zeros are not significant.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Decimal {
    mantissa: i128,
    scale: u8,
}

impl Decimal {
    pub const MAX_SCALE: u8 = 18;
    pub const ZERO: Self = Self {
        mantissa: 0,
        scale: 0,
    };
    pub const ONE: Self = Self {
        mantissa: 1,
        scale: 0,
    };

    pub fn new(mut mantissa: i128, mut scale: u8) -> Result<Self, DecimalError> {
        if mantissa == 0 {
            return Ok(Self::ZERO);
        }
        while scale > 0 && mantissa % 10 == 0 {
            mantissa /= 10;
            scale -= 1;
        }
        if scale > Self::MAX_SCALE {
            return Err(DecimalError::Scale);
        }
        Ok(Self { mantissa, scale })
    }

    pub const fn mantissa(self) -> i128 {
        self.mantissa
    }

    pub const fn scale(self) -> u8 {
        self.scale
    }

    pub const fn is_zero(self) -> bool {
        self.mantissa == 0
    }

    pub fn parse_str(input: &str) -> Result<Self, DecimalError> {
        Self::parse(input, false)
    }

    pub(crate) fn parse_rounded(input: &str) -> Result<Self, DecimalError> {
        Self::parse(input, true)
    }

    fn parse(input: &str, round: bool) -> Result<Self, DecimalError> {
        let (negative, digits) = match input.trim().as_bytes() {
            [b'-', rest @ ..] => (true, rest),
            [b'+', rest @ ..] => (false, rest),
            rest => (false, rest),
        };
        let point = digits.iter().position(|&byte| byte == b'.');
        let (integer, fractional) = match point {
            Some(point) => (&digits[..point], &digits[point + 1..]),
            None => (digits, &[][..]),
        };
        if (integer.is_empty() && fractional.is_empty())
            || !fractional.iter().all(u8::is_ascii_digit)
        {
            return Err(DecimalError::Invalid);
        }
        let (kept, discarded) = fractional.split_at(fractional.len().min(Self::MAX_SCALE.into()));
        if !round && discarded.iter().any(|&byte| byte != b'0') {
            return Err(DecimalError::Scale);
        }
        let round_up = discarded.split_first().is_some_and(|(&first, rest)| {
            first > b'5'
                || (first == b'5'
                    && (kept[kept.len() - 1] & 1 != 0 || rest.iter().any(|&byte| byte != b'0')))
        });
        // Remove zeros, including those produced by a carry, before building the mantissa.
        let trailing = if round_up { b'9' } else { b'0' };
        let scale = kept
            .iter()
            .rposition(|&byte| byte != trailing)
            .map_or(0, |index| index + 1);

        let mut mantissa = 0i128;
        let mut width = 0usize;
        let mut grouped = false;
        let mut push_digit = |byte: u8| {
            let digit = i128::from(byte - b'0');
            mantissa = mantissa
                .checked_mul(10)
                .and_then(|value| value.checked_add(if negative { -digit } else { digit }))
                .ok_or(DecimalError::Overflow)?;
            Ok(())
        };
        for &byte in integer {
            match byte {
                b'0'..=b'9' => {
                    push_digit(byte)?;
                    width += 1;
                }
                b',' if width == 3 || (!grouped && (1..3).contains(&width)) => {
                    grouped = true;
                    width = 0;
                }
                _ => return Err(DecimalError::Invalid),
            }
        }
        if grouped && width != 3 {
            return Err(DecimalError::Invalid);
        }
        for &byte in &kept[..scale] {
            push_digit(byte)?;
        }
        if round_up {
            mantissa = mantissa
                .checked_add(if negative { -1 } else { 1 })
                .ok_or(DecimalError::Overflow)?;
        }
        Ok(Self {
            mantissa,
            scale: scale as u8,
        })
    }

    fn rescale(self, scale: u8) -> Option<i128> {
        self.mantissa
            .checked_mul(10i128.pow(u32::from(scale - self.scale)))
    }

    fn wide(self, scale: u8) -> BigInt {
        BigInt::from(self.mantissa) * BigInt::from(10).pow(u32::from(scale - self.scale))
    }

    fn from_wide(mut value: BigInt, mut scale: u8) -> Result<Self, DecimalError> {
        while scale > 0 && (&value % 10u8).is_zero() {
            value /= 10u8;
            scale -= 1;
        }
        if scale > Self::MAX_SCALE {
            return Err(DecimalError::Scale);
        }
        Self::new(value.to_i128().ok_or(DecimalError::Overflow)?, scale)
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, DecimalError> {
        let scale = self.scale.max(rhs.scale);
        if let Some((lhs, rhs)) = self.rescale(scale).zip(rhs.rescale(scale))
            && let Some(value) = lhs.checked_add(rhs)
        {
            return Self::new(value, scale);
        }
        Self::from_wide(self.wide(scale) + rhs.wide(scale), scale)
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self, DecimalError> {
        let scale = self.scale.max(rhs.scale);
        if let Some((lhs, rhs)) = self.rescale(scale).zip(rhs.rescale(scale))
            && let Some(value) = lhs.checked_sub(rhs)
        {
            return Self::new(value, scale);
        }
        Self::from_wide(self.wide(scale) - rhs.wide(scale), scale)
    }

    pub fn checked_mul(self, rhs: Self) -> Result<Self, DecimalError> {
        let scale = self.scale + rhs.scale;
        if let Some(value) = self.mantissa.checked_mul(rhs.mantissa) {
            return Self::new(value, scale);
        }
        Self::from_wide(BigInt::from(self.mantissa) * rhs.mantissa, scale)
    }

    /// Multiplies exactly before rounding to the supported scale, ties to even.
    pub fn mul_rounded_to_max_scale(self, rhs: Self) -> Result<Self, DecimalError> {
        let scale = self.scale + rhs.scale;
        if scale <= Self::MAX_SCALE {
            return self.checked_mul(rhs);
        }

        let factor = 10i128.pow(u32::from(scale - Self::MAX_SCALE));
        let half = factor / 2;
        if let Some(product) = self.mantissa.checked_mul(rhs.mantissa) {
            let quotient = product / factor;
            let remainder = product % factor;
            let rounded =
                if remainder.abs() > half || (remainder.abs() == half && quotient & 1 != 0) {
                    quotient + remainder.signum()
                } else {
                    quotient
                };
            return Self::new(rounded, Self::MAX_SCALE);
        }

        let product = BigInt::from(self.mantissa) * rhs.mantissa;
        let remainder = (&product % factor)
            .to_i128()
            .expect("remainder fits in the divisor's type");
        let mut quotient = product / factor;
        if remainder.abs() > half || (remainder.abs() == half && quotient.bit(0)) {
            quotient += remainder.signum();
        }
        Self::from_wide(quotient, Self::MAX_SCALE)
    }

    pub fn checked_div(self, rhs: Self) -> Result<Self, DecimalError> {
        if rhs.is_zero() {
            return Err(DecimalError::DivisionByZero);
        }
        let common = self.scale.max(rhs.scale);
        if let Some((lhs, rhs)) = self.rescale(common).zip(rhs.rescale(common))
            && lhs.checked_rem(rhs) == Some(0)
        {
            return Ok(Self {
                mantissa: lhs.checked_div(rhs).ok_or(DecimalError::Overflow)?,
                scale: 0,
            });
        }
        let scale = Self::MAX_SCALE;
        let shift = scale + rhs.scale - self.scale;
        let factor = 10i128.pow(u32::from(shift));
        if let Some(lhs) = self.mantissa.checked_mul(factor) {
            return match lhs.checked_rem(rhs.mantissa) {
                Some(0) => Self::new(lhs / rhs.mantissa, scale),
                Some(_) => Err(DecimalError::Inexact),
                None => Self::from_wide(-BigInt::from(lhs), scale),
            };
        }
        let lhs = BigInt::from(self.mantissa) * factor;
        if !(&lhs % rhs.mantissa).is_zero() {
            return Err(DecimalError::Inexact);
        }
        Self::from_wide(lhs / rhs.mantissa, scale)
    }

    /// Allocates `quantity / available` of this amount, truncating only as needed
    /// to make both the allocation and the remaining amount representable.
    pub(crate) fn checked_proportional_part(
        self,
        quantity: Self,
        available: Self,
    ) -> Result<Self, DecimalError> {
        if available.is_zero() {
            return Err(DecimalError::DivisionByZero);
        }
        if quantity == available {
            return Ok(self);
        }
        if quantity.is_zero() || self.is_zero() {
            return Ok(Self::ZERO);
        }

        let shift = i32::from(Self::MAX_SCALE) + i32::from(available.scale)
            - i32::from(self.scale)
            - i32::from(quantity.scale);
        let factor = 10i128.pow(shift.unsigned_abs());
        let mut numerator = BigInt::from(self.mantissa) * quantity.mantissa;
        let mut denominator = BigInt::from(available.mantissa);
        if shift >= 0 {
            numerator *= factor;
        } else {
            denominator *= factor;
        }
        let mut quotient = numerator / denominator;
        for scale in (0..=Self::MAX_SCALE).rev() {
            if let Some(mantissa) = quotient.to_i128() {
                let part = Self::new(mantissa, scale)?;
                if self.checked_sub(part).is_ok() {
                    return Ok(part);
                }
            }
            quotient /= 10u8;
        }
        Err(DecimalError::Overflow)
    }

    pub fn checked_neg(self) -> Result<Self, DecimalError> {
        Ok(Self {
            mantissa: self.mantissa.checked_neg().ok_or(DecimalError::Overflow)?,
            ..self
        })
    }

    pub fn checked_abs(self) -> Result<Self, DecimalError> {
        if self.mantissa < 0 {
            self.checked_neg()
        } else {
            Ok(self)
        }
    }

    /// Approximation for chart geometry only.
    pub fn to_f64(self) -> f64 {
        self.mantissa as f64 / 10f64.powi(i32::from(self.scale))
    }

    fn write_number(self, out: &mut impl fmt::Write, min_decimals: u8, group: bool) -> fmt::Result {
        if self.mantissa < 0 {
            out.write_char('-')?;
        }
        let mut buffer = itoa::Buffer::new();
        let digits = buffer.format(self.mantissa.unsigned_abs());
        let scale = usize::from(self.scale);
        let split = digits.len().saturating_sub(scale);
        if split == 0 {
            out.write_char('0')?;
        } else if group {
            for (i, byte) in digits[..split].bytes().enumerate() {
                if i != 0 && (split - i).is_multiple_of(3) {
                    out.write_char(',')?;
                }
                out.write_char(char::from(byte))?;
            }
        } else {
            out.write_str(&digits[..split])?;
        }
        if scale != 0 || min_decimals != 0 {
            out.write_char('.')?;
            for _ in digits.len()..scale {
                out.write_char('0')?;
            }
            if scale != 0 {
                out.write_str(&digits[split..])?;
            }
            for _ in scale..usize::from(min_decimals) {
                out.write_char('0')?;
            }
        }
        Ok(())
    }

    pub fn format_display(self, min_decimals: u8) -> String {
        let mut output = String::new();
        self.write_number(&mut output, min_decimals, true)
            .expect("formatting a String cannot fail");
        output
    }
}

impl From<i64> for Decimal {
    fn from(value: i64) -> Self {
        Self {
            mantissa: i128::from(value),
            scale: 0,
        }
    }
}

impl FromStr for Decimal {
    type Err = DecimalError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse_str(value)
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_number(formatter, 0, false)
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let scale = self.scale.max(other.scale);
        if let Some((lhs, rhs)) = self.rescale(scale).zip(other.rescale(scale)) {
            lhs.cmp(&rhs)
        } else {
            self.wide(scale).cmp(&other.wide(scale))
        }
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DecimalVisitor;

        impl serde::de::Visitor<'_> for DecimalVisitor {
            type Value = Decimal;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an exact decimal string")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Decimal::parse_str(value).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(DecimalVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    #[test]
    fn canonical_parse_and_grouped_format() {
        assert_eq!(d("+1,234,567.560000000000000").to_string(), "1234567.56");
        assert_eq!(d("12345.67").format_display(2), "12,345.67");
        assert_eq!(d("-42.5").format_display(2), "-42.50");
        assert_eq!(d(".00001").format_display(2), "0.00001");
        assert_eq!(d("-0.00"), Decimal::ZERO);
        assert_eq!(
            d("-00000000000000000000000000000000000000000000000.1"),
            d("-.1")
        );
        for input in [
            "", ".", "1e3", "1,2.6", "1000,000", "1,,234", "1.2,000", "1.2.3",
        ] {
            assert_eq!(
                input.parse::<Decimal>(),
                Err(DecimalError::Invalid),
                "{input}"
            );
        }
        assert_eq!(
            "1.0000000000000000006".parse::<Decimal>(),
            Err(DecimalError::Scale)
        );
    }

    #[test]
    fn parses_and_rounds_broker_precision_to_even() {
        for (input, expected) in [
            ("55.54838709677419", "55.54838709677419"),
            ("55.5000000000000000000000", "55.5"),
            ("55.548387096774193548", "55.548387096774193548"),
            ("55.54838709677419354838", "55.548387096774193548"),
            ("1.000000000000000002500", "1.000000000000000002"),
            ("1.000000000000000002501", "1.000000000000000003"),
            ("-1.0000000000000000035", "-1.000000000000000004"),
            ("-0.0000000000000000005", "0"),
            ("99.9999999999999999995", "100"),
            (
                "999999999999999999999.9999999999999999995",
                "1000000000000000000000",
            ),
        ] {
            assert_eq!(Decimal::parse_rounded(input).unwrap().to_string(), expected);
        }
        let max = i128::MAX;
        let boundary = format!("{max}.0000000000000000001");
        assert_eq!(Decimal::parse_rounded(&boundary).unwrap().mantissa(), max);
        assert_eq!(
            Decimal::parse_rounded(&format!("{max}.0000000000000000006")),
            Err(DecimalError::Overflow)
        );
    }

    #[test]
    fn rounds_products_to_even_without_intermediate_overflow() {
        for (lhs, rhs, expected) in [
            (
                "31.000000000001",
                "55.54838709677419",
                "1722.000000000055438387",
            ),
            ("0.000000000000000001", "0.5", "0"),
            ("0.000000000000000003", "0.5", "0.000000000000000002"),
            ("-0.000000000000000003", "0.5", "-0.000000000000000002"),
            ("-0.000000000000000003", "0.6", "-0.000000000000000002"),
            (
                "99999999999999999999.999999999999999999",
                "1.000000000000000001",
                "100000000000000000099.999999999999999999",
            ),
        ] {
            assert_eq!(d(lhs).mul_rounded_to_max_scale(d(rhs)), Ok(d(expected)));
        }
        let max = Decimal::new(i128::MAX, 0).unwrap();
        assert_eq!(
            max.mul_rounded_to_max_scale(d("2")),
            Err(DecimalError::Overflow)
        );
    }

    #[test]
    fn arithmetic_never_rounds_or_wraps() {
        assert_eq!(d("0.1").checked_add(d("0.2")), Ok(d("0.3")));
        assert_eq!(d("1.1").checked_sub(d("-0.025")), Ok(d("1.125")));
        assert_eq!(d("-3.25").checked_mul(d("0.4")), Ok(d("-1.3")));
        assert_eq!(d("12.56").checked_div(d("2.5")), Ok(d("5.024")));
        assert_eq!(d("-1").checked_div(d("8")), Ok(d("-0.125")));
        assert_eq!(d("1").checked_div(d("3")), Err(DecimalError::Inexact));
        assert_eq!(
            d("1").checked_div(Decimal::ZERO),
            Err(DecimalError::DivisionByZero)
        );
        let extreme = Decimal::new(i128::MAX, 0).unwrap();
        let min = Decimal::new(i128::MIN, 0).unwrap();
        assert_eq!(d(&i128::MIN.to_string()), min);
        assert_eq!(d(&i128::MAX.to_string()), extreme);
        assert_eq!(min.checked_sub(min), Ok(Decimal::ZERO));
        assert_eq!(min.checked_abs(), Err(DecimalError::Overflow));
        assert_eq!(min.checked_div(d("-1")), Err(DecimalError::Overflow));
        assert_eq!(
            extreme.checked_add(Decimal::ONE),
            Err(DecimalError::Overflow)
        );
        assert_eq!(extreme.checked_sub(d(".1")), Err(DecimalError::Overflow));
        assert_eq!(extreme.checked_div(extreme), Ok(Decimal::ONE));
        let scaled = Decimal::new(i128::MAX, 1).unwrap();
        assert_eq!(scaled.checked_mul(d("10")), Ok(extreme));
        assert_eq!(extreme.checked_div(d("10")), Ok(scaled));
        assert!(extreme > scaled && min < d("-1.01"));
        assert_eq!(
            d("-.000000000000000001").checked_mul(d(".1")),
            Err(DecimalError::Scale)
        );
    }
}
