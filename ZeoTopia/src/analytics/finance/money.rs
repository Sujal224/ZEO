//! Checked fixed-scale minor-unit money arithmetic, currency conversion rules,
//! boundary rounding, and safe JavaScript integer serialization (`ExcelIntelligence.md`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::analytics::AnalyticsError;

/// Largest integer exactly representable as an IEEE-754 `f64` (`2^53 - 1`).
/// Values with `|v| > JS_MAX_SAFE_INTEGER` MUST serialize as JSON strings so browser
/// clients never lose precision when decoding financial totals.
pub const JS_MAX_SAFE_INTEGER: i128 = 9_007_199_254_740_991;

/// Integer minor-unit wrapper that serializes as a JSON number within JavaScript's
/// safe integer range and as a canonical decimal string outside `±(2^53 - 1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SafeIntJson(pub i128);

impl SafeIntJson {
    #[must_use]
    pub const fn new(value: i128) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> i128 {
        self.0
    }

    #[must_use]
    pub const fn is_js_safe(self) -> bool {
        self.0 >= -JS_MAX_SAFE_INTEGER && self.0 <= JS_MAX_SAFE_INTEGER
    }
}

impl From<i128> for SafeIntJson {
    fn from(value: i128) -> Self {
        Self(value)
    }
}

impl From<i64> for SafeIntJson {
    fn from(value: i64) -> Self {
        Self(i128::from(value))
    }
}

impl Serialize for SafeIntJson {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if self.is_js_safe() {
            let safe = i64::try_from(self.0).map_err(serde::ser::Error::custom)?;
            serializer.serialize_i64(safe)
        } else {
            serializer.serialize_str(&self.0.to_string())
        }
    }
}

impl<'de> Deserialize<'de> for SafeIntJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Int(i64),
            Str(String),
        }

        match Repr::deserialize(deserializer)? {
            Repr::Int(v) => Ok(Self(i128::from(v))),
            Repr::Str(s) => s
                .trim()
                .parse::<i128>()
                .map(Self)
                .map_err(serde::de::Error::custom),
        }
    }
}

/// Reporting-boundary rounding convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundingMode {
    /// Standard commercial rounding: ties round away from zero (e.g., `2.5 -> 3`, `-2.5 -> -3`).
    #[default]
    HalfAwayFromZero,
    /// Banker's rounding: ties round to the nearest even digit.
    HalfEven,
}

/// Explicit currency conversion rule required before combining amounts across currencies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurrencyConversionRule {
    pub from_currency: String,
    pub to_currency: String,
    /// Multiplier such that `to_amount = from_amount * rate`. Must be finite and > 0.
    pub rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<String>,
}

/// Checked fixed-scale monetary amount stored in integer minor units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoneyAmount {
    pub minor_units: i128,
    pub currency: String,
    pub minor_unit_digits: u8,
}

impl MoneyAmount {
    pub fn new(minor_units: i128, currency: impl Into<String>, minor_unit_digits: u8) -> Self {
        Self {
            minor_units,
            currency: currency.into().trim().to_ascii_uppercase(),
            minor_unit_digits: minor_unit_digits.min(6),
        }
    }

    pub fn checked_add(&self, other: &Self) -> Result<Self, AnalyticsError> {
        self.ensure_compatible(other)?;
        let sum = self
            .minor_units
            .checked_add(other.minor_units)
            .ok_or_else(|| AnalyticsError::LimitExceeded {
                reason: "monetary addition overflowed i128 minor units".to_owned(),
            })?;
        Ok(Self::new(sum, &self.currency, self.minor_unit_digits))
    }

    pub fn checked_sub(&self, other: &Self) -> Result<Self, AnalyticsError> {
        self.ensure_compatible(other)?;
        let diff = self
            .minor_units
            .checked_sub(other.minor_units)
            .ok_or_else(|| AnalyticsError::LimitExceeded {
                reason: "monetary subtraction overflowed i128 minor units".to_owned(),
            })?;
        Ok(Self::new(diff, &self.currency, self.minor_unit_digits))
    }

    pub fn ensure_compatible(&self, other: &Self) -> Result<(), AnalyticsError> {
        if self.currency != other.currency {
            return Err(AnalyticsError::AmbiguousSchema {
                reason: format!(
                    "incompatible currencies '{}' and '{}' without an explicit conversion rule",
                    self.currency, other.currency
                ),
            });
        }
        if self.minor_unit_digits != other.minor_unit_digits {
            return Err(AnalyticsError::AmbiguousSchema {
                reason: format!(
                    "incompatible minor unit scales ({} vs {}) for currency '{}'",
                    self.minor_unit_digits, other.minor_unit_digits, self.currency
                ),
            });
        }
        Ok(())
    }

    /// Convert this amount into `target_currency` using an explicit conversion rule.
    /// Rejects incompatible currencies when no valid matching rule exists.
    pub fn convert_to(
        &self,
        target_currency: &str,
        target_digits: u8,
        rules: &[CurrencyConversionRule],
        rounding: RoundingMode,
    ) -> Result<Self, AnalyticsError> {
        let target = target_currency.trim().to_ascii_uppercase();
        let target_digits = target_digits.min(6);
        if self.currency == target && self.minor_unit_digits == target_digits {
            return Ok(self.clone());
        }
        if self.currency == target {
            let scaled = rescale_minor_units(
                self.minor_units,
                self.minor_unit_digits,
                target_digits,
                rounding,
            )?;
            return Ok(Self::new(scaled, target, target_digits));
        }

        let rule = rules
            .iter()
            .find(|r| {
                r.from_currency.trim().eq_ignore_ascii_case(&self.currency)
                    && r.to_currency.trim().eq_ignore_ascii_case(&target)
            })
            .ok_or_else(|| AnalyticsError::AmbiguousSchema {
                reason: format!(
                    "incompatible currencies '{}' and '{}' without an explicit conversion rule",
                    self.currency, target
                ),
            })?;

        if !rule.rate.is_finite() || rule.rate <= 0.0 {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!(
                    "invalid currency conversion rate from '{}' to '{}'",
                    self.currency, target
                ),
            });
        }

        let src_scale = 10_f64.powi(i32::from(self.minor_unit_digits));
        let dst_scale = 10_f64.powi(i32::from(target_digits));
        let major = (self.minor_units as f64) / src_scale;
        let converted = major * rule.rate * dst_scale;
        let rounded = round_f64_to_i128(converted, rounding)?;
        Ok(Self::new(rounded, target, target_digits))
    }

    #[must_use]
    pub fn format_display(&self) -> String {
        format_minor_units(self.minor_units, &self.currency, self.minor_unit_digits)
    }
}

/// Rescale integer minor units between decimal precisions with checked arithmetic.
pub fn rescale_minor_units(
    value: i128,
    from_digits: u8,
    to_digits: u8,
    rounding: RoundingMode,
) -> Result<i128, AnalyticsError> {
    if from_digits == to_digits {
        return Ok(value);
    }
    if to_digits > from_digits {
        let factor = 10_i128
            .checked_pow(u32::from(to_digits - from_digits))
            .ok_or_else(|| AnalyticsError::LimitExceeded {
                reason: "minor unit scale overflow".to_owned(),
            })?;
        value
            .checked_mul(factor)
            .ok_or_else(|| AnalyticsError::LimitExceeded {
                reason: "monetary rescale overflowed i128".to_owned(),
            })
    } else {
        let divisor = 10_i128
            .checked_pow(u32::from(from_digits - to_digits))
            .ok_or_else(|| AnalyticsError::LimitExceeded {
                reason: "minor unit scale overflow".to_owned(),
            })?;
        checked_div_round_i128(value, divisor, rounding)
    }
}

/// Checked integer division with explicit tie-breaking rounding at the reporting boundary.
pub fn checked_div_round_i128(
    numerator: i128,
    denominator: i128,
    mode: RoundingMode,
) -> Result<i128, AnalyticsError> {
    if denominator == 0 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "division by zero in monetary calculation".to_owned(),
        });
    }
    let neg = (numerator < 0) ^ (denominator < 0);
    let num = numerator.unsigned_abs();
    let den = denominator.unsigned_abs();
    let q = num / den;
    let rem = num % den;
    let twice_rem = rem.saturating_mul(2);

    let inc = if twice_rem > den {
        1_u128
    } else if twice_rem < den {
        0_u128
    } else {
        match mode {
            RoundingMode::HalfAwayFromZero => 1_u128,
            RoundingMode::HalfEven => u128::from(!q.is_multiple_of(2)),
        }
    };

    let mag = q
        .checked_add(inc)
        .ok_or_else(|| AnalyticsError::LimitExceeded {
            reason: "rounded quotient overflowed".to_owned(),
        })?;
    let signed = i128::try_from(mag).map_err(|_| AnalyticsError::LimitExceeded {
        reason: "rounded quotient overflowed i128".to_owned(),
    })?;
    Ok(if neg { -signed } else { signed })
}

/// Round a finite `f64` at the reporting boundary to `decimals` decimal places.
#[must_use]
pub fn round_f64(value: f64, decimals: u8, mode: RoundingMode) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let factor = 10_f64.powi(i32::from(decimals.min(10)));
    let scaled = value * factor;
    let rounded = match mode {
        RoundingMode::HalfAwayFromZero => {
            if scaled >= 0.0 {
                (scaled + 0.5).floor()
            } else {
                (scaled - 0.5).ceil()
            }
        }
        RoundingMode::HalfEven => scaled.round_ties_even(),
    };
    let out = rounded / factor;
    if out == 0.0 { 0.0 } else { out }
}

/// Round a finite `f64` to an exact `i128` using the configured rounding mode.
pub fn round_f64_to_i128(value: f64, mode: RoundingMode) -> Result<i128, AnalyticsError> {
    if !value.is_finite() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "non-finite monetary value cannot be rounded".to_owned(),
        });
    }
    let rounded = match mode {
        RoundingMode::HalfAwayFromZero => {
            if value >= 0.0 {
                (value + 0.5).floor()
            } else {
                (value - 0.5).ceil()
            }
        }
        RoundingMode::HalfEven => value.round_ties_even(),
    };
    if rounded < (i128::MIN as f64) || rounded > (i128::MAX as f64) {
        return Err(AnalyticsError::LimitExceeded {
            reason: "monetary conversion overflowed i128".to_owned(),
        });
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(rounded as i128)
}

/// Format an integer minor-unit amount with exact decimal digits and thousand separators.
#[must_use]
pub fn format_minor_units(amount: i128, currency: &str, minor_unit_digits: u8) -> String {
    let symbol = match currency {
        "INR" => "₹",
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        other => other,
    };
    let sign = if amount < 0 { "-" } else { "" };
    let digits_scale = minor_unit_digits.min(6);
    let scale = 10_u128.pow(u32::from(digits_scale));
    let abs = amount.unsigned_abs();
    let major = (abs / scale).to_string();
    let mut grouped = String::with_capacity(major.len() + major.len() / 3);
    for (i, c) in major.chars().enumerate() {
        if i > 0 && (major.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if digits_scale == 0 {
        format!("{sign}{symbol}{grouped}")
    } else {
        let frac = abs % scale;
        let width = usize::from(digits_scale);
        format!("{sign}{symbol}{grouped}.{frac:0width$}")
    }
}

/// Format a ratio as a percentage rounded at the reporting boundary (e.g., `0.4 -> "40.00%"`).
#[must_use]
pub fn format_percentage(ratio: f64, decimals: u8, mode: RoundingMode) -> String {
    let pct = round_f64(ratio * 100.0, decimals, mode);
    let width = usize::from(decimals.min(6));
    format!("{pct:.width$}%")
}

/// Format a dimensionless ratio rounded at the reporting boundary (e.g., `1.5 -> "1.50x"`).
#[must_use]
pub fn format_ratio(value: f64, decimals: u8, mode: RoundingMode) -> String {
    let rounded = round_f64(value, decimals, mode);
    let width = usize::from(decimals.min(6));
    format!("{rounded:.width$}x")
}

/// Format the existing two-decimal sheet currencies without a floating-point conversion.
pub(in crate::analytics) fn money(amount: i128, currency: &str) -> String {
    format_minor_units(amount, currency, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_signed_minor_units_without_precision_loss() {
        assert_eq!(money(-5, "INR"), "-₹0.05");
        assert_eq!(
            money(9_007_199_254_740_993, "USD"),
            "$90,071,992,547,409.93"
        );
    }

    #[test]
    fn safe_int_json_serializes_unsafe_integers_as_strings() {
        let safe = SafeIntJson::new(JS_MAX_SAFE_INTEGER);
        assert_eq!(
            serde_json::to_string(&safe).ok().as_deref(),
            Some("9007199254740991")
        );

        let unsafe_pos = SafeIntJson::new(JS_MAX_SAFE_INTEGER + 1);
        assert_eq!(
            serde_json::to_string(&unsafe_pos).ok().as_deref(),
            Some("\"9007199254740992\"")
        );

        let unsafe_neg = SafeIntJson::new(-JS_MAX_SAFE_INTEGER - 2);
        assert_eq!(
            serde_json::to_string(&unsafe_neg).ok().as_deref(),
            Some("\"-9007199254740993\"")
        );
    }
}
