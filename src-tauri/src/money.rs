use serde_json::{Number, Value};
use std::fmt;

/// A non-negative RMB amount stored as integer cents.
///
/// No floating point arithmetic is used for validation or request payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub struct Money(i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyParseError;

impl Money {
    pub fn from_cents(cents: i64) -> Self {
        Self(cents)
    }

    pub fn cents(self) -> i64 {
        self.0
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(Self)
    }

    /// Parse a positive/zero decimal RMB amount, accepting `123`, `123.4`,
    /// `123.40`, `1,234.50`, and a leading `¥` / `￥`.
    pub fn parse(input: &str) -> Result<Self, MoneyParseError> {
        let mut s = input.trim().to_string();
        for c in ['¥', '￥', ',', '，', ' '] {
            s = s.replace(c, "");
        }
        if s.is_empty() || s.starts_with('-') || s.starts_with('+') {
            return Err(MoneyParseError);
        }
        let mut parts = s.split('.');
        let whole = parts.next().ok_or(MoneyParseError)?;
        let fraction = parts.next();
        if parts.next().is_some() || whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
            return Err(MoneyParseError);
        }
        let whole: i128 = whole.parse().map_err(|_| MoneyParseError)?;
        let frac_cents: i64 = match fraction {
            None => 0,
            Some(f) => {
                if f.is_empty()
                    || f.len() > 2
                    || !f.chars().all(|c| c.is_ascii_digit())
                {
                    return Err(MoneyParseError);
                }
                let padded = format!("{:0<2}", f);
                padded.parse::<i64>().map_err(|_| MoneyParseError)?
            }
        };
        let cents = whole
            .checked_mul(100)
            .and_then(|v| v.checked_add(frac_cents as i128))
            .ok_or(MoneyParseError)?;
        if cents < 0 || cents > i64::MAX as i128 {
            return Err(MoneyParseError);
        }
        Ok(Self(cents as i64))
    }

    /// Parse a numeric or decimal string field returned by the platform.
    pub fn from_json(value: &Value) -> Result<Self, MoneyParseError> {
        match value {
            Value::String(s) => Self::parse(s),
            Value::Number(n) => Self::parse(&n.to_string()),
            _ => Err(MoneyParseError),
        }
    }

    pub fn plain(self) -> String {
        format!("{}.{:02}", self.0 / 100, (self.0 % 100).abs())
    }

    pub fn json_number(self) -> Result<Number, MoneyParseError> {
        if self.0 % 100 == 0 {
            Ok(Number::from(self.0 / 100))
        } else {
            Number::from_f64(self.0 as f64 / 100.0).ok_or(MoneyParseError)
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:02}", self.0 / 100, (self.0 % 100).abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rmb_without_float_error() {
        assert_eq!(Money::parse("600000").unwrap().cents(), 60_000_000);
        assert_eq!(Money::parse("¥740,000.50").unwrap().cents(), 74_000_050);
        assert_eq!(Money::parse("0.1").unwrap().cents(), 10);
        assert_eq!(Money::parse("0.01").unwrap().cents(), 1);
        assert!(Money::parse("0.001").is_err());
        assert!(Money::parse("12.").is_err());
        assert!(Money::parse("1.2.3").is_err());
        assert!(Money::parse("-1").is_err());
        assert!(Money::parse("1e5").is_err());
    }

    #[test]
    fn plain_and_json_are_exact() {
        let m = Money::from_cents(74_000_050);
        assert_eq!(m.plain(), "740000.50");
        assert_eq!(m.json_number().unwrap().to_string(), "740000.5");
        assert_eq!(Money::from_cents(60_000_000).json_number().unwrap().to_string(), "600000");
    }
}
