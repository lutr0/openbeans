use crate::decimal::{Decimal, DecimalError};

use super::{Token, Tokens, precision, valid_commodity};

const MAX_GROUP_DEPTH: u8 = 32;

pub(super) struct Number {
    pub value: Decimal,
    pub precision: u8,
}

#[derive(Debug, thiserror::Error)]
enum Error<'a> {
    #[error("expected a number in arithmetic expression")]
    ExpectedNumber,
    #[error("invalid number {literal:?}: {error}")]
    Literal {
        literal: &'a str,
        error: DecimalError,
    },
    #[error("arithmetic operator {operator:?}: {error}")]
    Arithmetic { operator: char, error: DecimalError },
    #[error("expected ')' to close arithmetic group")]
    UnclosedGroup,
    #[error(
        "number expression nests more than {} parenthesized groups",
        MAX_GROUP_DEPTH
    )]
    Nesting,
}

pub(super) fn starts_with_number(input: &str) -> bool {
    matches!(
        input.trim_start().as_bytes().first(),
        Some(b'0'..=b'9' | b'.' | b'+' | b'-' | b'(')
    )
}

pub(super) fn number(tokens: &mut Tokens<'_>) -> Result<Number, String> {
    let mut expression = Expression { rest: tokens.rest };
    let number = expression.sum(0).map_err(|error| error.to_string())?;
    tokens.rest = expression.rest;
    Ok(number)
}

struct Expression<'a> {
    rest: &'a str,
}

impl<'a> Expression<'a> {
    fn sum(&mut self, depth: u8) -> Result<Number, Error<'a>> {
        let mut lhs = self.product(depth)?;
        loop {
            let rest = self.rest.trim_start();
            let operator = match rest.as_bytes().first() {
                Some(b'+') => '+',
                Some(b'-') => '-',
                _ => return Ok(lhs),
            };
            self.rest = &rest[1..];
            let rhs = self.product(depth)?;
            lhs.value = if operator == '+' {
                lhs.value.checked_add(rhs.value)
            } else {
                lhs.value.checked_sub(rhs.value)
            }
            .map_err(|error| Error::Arithmetic { operator, error })?;
            lhs.precision = lhs.precision.max(rhs.precision);
        }
    }

    fn product(&mut self, depth: u8) -> Result<Number, Error<'a>> {
        let mut lhs = self.unary(depth)?;
        loop {
            let rest = self.rest.trim_start();
            let operator = match rest.as_bytes().first() {
                Some(b'*') => '*',
                Some(b'/') => {
                    // A separate commodity like /ES is not a division operator.
                    if rest.len() != self.rest.len()
                        && matches!(Tokens::new(rest).peek(), Ok(Some(Token::Bare(symbol))) if valid_commodity(symbol))
                    {
                        return Ok(lhs);
                    }
                    '/'
                }
                _ => return Ok(lhs),
            };
            self.rest = &rest[1..];
            let rhs = self.unary(depth)?;
            // Preserve the preferred decimal scale as well as any exact fractional digits.
            let (value, preferred_precision) = if operator == '*' {
                (
                    lhs.value.checked_mul(rhs.value),
                    (lhs.precision + rhs.precision).min(Decimal::MAX_SCALE),
                )
            } else {
                (
                    lhs.value.checked_div(rhs.value),
                    lhs.precision.saturating_sub(rhs.precision),
                )
            };
            let value = value.map_err(|error| Error::Arithmetic { operator, error })?;
            lhs = Number {
                value,
                precision: preferred_precision.max(value.scale()),
            };
        }
    }

    fn unary(&mut self, depth: u8) -> Result<Number, Error<'a>> {
        let mut negatives = 0usize;
        let mut last_minus = None;
        let mut rest = self.rest.trim_start();
        loop {
            match rest.as_bytes().first() {
                Some(b'-') => {
                    negatives += 1;
                    last_minus = Some(rest);
                }
                Some(b'+') => last_minus = None,
                _ => break,
            }
            rest = rest[1..].trim_start();
        }
        self.rest = rest;
        let mut number = if let Some(group) = rest.strip_prefix('(') {
            if depth == MAX_GROUP_DEPTH {
                return Err(Error::Nesting);
            }
            self.rest = group;
            let value = self.sum(depth + 1)?;
            self.rest = self
                .rest
                .trim_start()
                .strip_prefix(')')
                .ok_or(Error::UnclosedGroup)?;
            value
        } else {
            let bytes = rest.as_bytes();
            let mut end = 0;
            while let Some(&byte) = bytes.get(end) {
                match byte {
                    b'0'..=b'9' | b'.' => end += 1,
                    b',' if end > 0
                        && bytes[end - 1].is_ascii_digit()
                        && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) =>
                    {
                        end += 1;
                    }
                    _ => break,
                }
            }
            if end == 0 {
                return Err(Error::ExpectedNumber);
            }
            self.rest = &rest[end..];
            let digits = &rest[..end];
            let value = if let Some(minus) = last_minus {
                negatives -= 1;
                let signed = &minus[..minus.len() - self.rest.len()];
                let value = if signed.len() == end + 1 {
                    Decimal::parse_rounded(signed)
                } else {
                    // Parsing the sign as part of the literal permits i128::MIN.
                    match Decimal::parse_rounded(digits) {
                        Ok(value) => value.checked_neg(),
                        Err(DecimalError::Overflow) => {
                            Decimal::parse_rounded(&format!("-{digits}"))
                        }
                        Err(error) => Err(error),
                    }
                };
                value.map_err(|error| Error::Literal {
                    literal: signed,
                    error,
                })?
            } else {
                Decimal::parse_rounded(digits).map_err(|error| Error::Literal {
                    literal: digits,
                    error,
                })?
            };
            Number {
                value,
                precision: precision(digits),
            }
        };
        if negatives != 0 {
            // Even a pair of negations can overflow at the first negation.
            let negative = number
                .value
                .checked_neg()
                .map_err(|error| Error::Arithmetic {
                    operator: '-',
                    error,
                })?;
            if !negatives.is_multiple_of(2) {
                number.value = negative;
            }
        }
        Ok(number)
    }
}
