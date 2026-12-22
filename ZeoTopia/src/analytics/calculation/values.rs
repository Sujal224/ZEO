//! Lossless exact decimal, reduced rational, precision, and null/undefined value types.
//!
//! Intermediate calculations stay exact (checked `i128` coefficients and reduced rationals).
//! Rounding occurs ONLY at the presentation boundary (ties away from zero).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum fractional decimal scale stored directly in [`ExactDecimal`].
pub const MAX_EXACT_SCALE: u8 = 18;
/// Maximum exponent magnitude accepted in strict decimal token parsing.
const MAX_DECIMAL_EXPONENT: i32 = 30;
/// Maximum input decimal token length accepted during import.
pub const MAX_DECIMAL_TOKEN_LEN: usize = 64;

/// Provenance classification describing whether a value or column is lossless.
///
/// Defaults to [`Self::LegacyFloat`] so previously persisted `REAL` schemas can
/// never silently receive an `"exact"` label.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrecisionStatus {
    Exact,
    Approximate,
    #[default]
    LegacyFloat,
}

/// Explicit cause when a cell or derived field is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NullReason {
    Blank,
    MissingLookup,
    InvalidDate,
    InvalidNumber,
    FormulaUnavailable,
}

/// Explicit cause when a numeric result is mathematically or economically undefined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndefinedReason {
    ZeroDenominator,
    NegativeBaseGrowth,
    OutOfRange,
    EmptyPopulation,
    AmbiguousTie,
    DomainError,
}

/// Errors returned by exact decimal and rational parsing/arithmetic.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ValueError {
    #[error("invalid decimal token")]
    InvalidDecimal,

    #[error("decimal scale exceeds {MAX_EXACT_SCALE}")]
    ScaleExceeded,

    #[error("checked integer arithmetic overflow")]
    Overflow,

    #[error("division by zero")]
    ZeroDenominator,
}

/// Exact base-10 decimal represented as `coeff × 10^(-scale)` with `0 <= scale <= 18`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactDecimal {
    pub coeff: i128,
    pub scale: u8,
}

impl ExactDecimal {
    /// Zero with scale `0`.
    pub const ZERO: Self = Self { coeff: 0, scale: 0 };

    /// Construct from an `i64` integer (exact, scale `0`).
    #[must_use]
    pub const fn from_i64(v: i64) -> Self {
        Self {
            coeff: v as i128,
            scale: 0,
        }
    }

    /// Construct from a raw `coeff` and `scale`, validating bounds and normalizing trailing zeros.
    pub fn new(coeff: i128, scale: u8) -> Result<Self, ValueError> {
        if scale > MAX_EXACT_SCALE {
            return Err(ValueError::ScaleExceeded);
        }
        Ok(Self { coeff, scale }.normalized())
    }

    /// Parse a strict ASCII decimal token (`[+-]?(\d+(\.\d+)?|\.\d+)([eE][+-]?\d+)?`).
    /// Rejects `NaN`, `Inf`, empty strings, whitespace, and exponents beyond bounded limits.
    pub fn parse(raw: &str) -> Result<Self, ValueError> {
        let s = raw.trim();
        if s.is_empty() || s.len() > MAX_DECIMAL_TOKEN_LEN {
            return Err(ValueError::InvalidDecimal);
        }
        let lower = s.to_ascii_lowercase();
        if matches!(lower.as_str(), "nan" | "inf" | "+inf" | "-inf" | "infinity") {
            return Err(ValueError::InvalidDecimal);
        }

        let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
            (true, r)
        } else if let Some(r) = s.strip_prefix('+') {
            (false, r)
        } else {
            (false, s)
        };
        if rest.is_empty() {
            return Err(ValueError::InvalidDecimal);
        }

        let (mantissa, exp) = if let Some((m, e)) = rest.split_once(['e', 'E']) {
            if e.is_empty() {
                return Err(ValueError::InvalidDecimal);
            }
            let parsed_exp = e.parse::<i32>().map_err(|_| ValueError::InvalidDecimal)?;
            if parsed_exp.abs() > MAX_DECIMAL_EXPONENT {
                return Err(ValueError::Overflow);
            }
            (m, parsed_exp)
        } else {
            (rest, 0)
        };

        let (int_part, frac_part) = match mantissa.split_once('.') {
            Some((i, f)) => {
                if f.contains('.') || (i.is_empty() && f.is_empty()) {
                    return Err(ValueError::InvalidDecimal);
                }
                (i, f)
            }
            None => (mantissa, ""),
        };

        if (int_part.is_empty() && frac_part.is_empty())
            || !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(ValueError::InvalidDecimal);
        }

        let mut digits = String::with_capacity(int_part.len() + frac_part.len());
        digits.push_str(int_part);
        digits.push_str(frac_part);

        let trimmed_digits = digits.trim_start_matches('0');
        if trimmed_digits.is_empty() {
            return Ok(Self::ZERO);
        }

        let raw_scale = i32::try_from(frac_part.len()).map_err(|_| ValueError::Overflow)?;
        let mut net_scale = raw_scale.checked_sub(exp).ok_or(ValueError::Overflow)?;

        // Strip trailing zeros before applying scale shift so e.g. 1.2300e+2 becomes 123 (scale 0).
        let mut coeff_str = trimmed_digits;
        while net_scale > 0 && coeff_str.ends_with('0') {
            coeff_str = &coeff_str[..coeff_str.len() - 1];
            net_scale -= 1;
        }

        let mut coeff: i128 = coeff_str
            .parse::<i128>()
            .map_err(|_| ValueError::Overflow)?;

        if net_scale < 0 {
            let shift = u32::try_from(-net_scale).map_err(|_| ValueError::Overflow)?;
            let factor = 10_i128.checked_pow(shift).ok_or(ValueError::Overflow)?;
            coeff = coeff.checked_mul(factor).ok_or(ValueError::Overflow)?;
            net_scale = 0;
        }

        // If trailing zeros still exist and scale > MAX_EXACT_SCALE, reject honestly.
        let scale = u8::try_from(net_scale).map_err(|_| ValueError::ScaleExceeded)?;
        if scale > MAX_EXACT_SCALE {
            return Err(ValueError::ScaleExceeded);
        }

        if neg {
            coeff = coeff.checked_neg().ok_or(ValueError::Overflow)?;
        }
        Ok(Self { coeff, scale }.normalized())
    }

    /// True if value equals zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.coeff == 0
    }

    /// Strip trailing fractional zeros without changing numeric value.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.coeff == 0 {
            self.scale = 0;
            return self;
        }
        while self.scale > 0 && self.coeff % 10 == 0 {
            self.coeff /= 10;
            self.scale -= 1;
        }
        self
    }

    /// Align two decimals to a common scale with checked integer scaling.
    pub fn align(self, other: Self) -> Result<(i128, i128, u8), ValueError> {
        match self.scale.cmp(&other.scale) {
            Ordering::Equal => Ok((self.coeff, other.coeff, self.scale)),
            Ordering::Less => {
                let diff = u32::from(other.scale - self.scale);
                let factor = 10_i128.checked_pow(diff).ok_or(ValueError::Overflow)?;
                let a = self.coeff.checked_mul(factor).ok_or(ValueError::Overflow)?;
                Ok((a, other.coeff, other.scale))
            }
            Ordering::Greater => {
                let diff = u32::from(self.scale - other.scale);
                let factor = 10_i128.checked_pow(diff).ok_or(ValueError::Overflow)?;
                let b = other
                    .coeff
                    .checked_mul(factor)
                    .ok_or(ValueError::Overflow)?;
                Ok((self.coeff, b, self.scale))
            }
        }
    }

    /// Checked exact addition (`0.1 + 0.2 == 0.3`).
    pub fn checked_add(self, other: Self) -> Result<Self, ValueError> {
        let (a, b, scale) = self.align(other)?;
        let coeff = a.checked_add(b).ok_or(ValueError::Overflow)?;
        Ok(Self { coeff, scale }.normalized())
    }

    /// Checked exact subtraction.
    pub fn checked_sub(self, other: Self) -> Result<Self, ValueError> {
        let (a, b, scale) = self.align(other)?;
        let coeff = a.checked_sub(b).ok_or(ValueError::Overflow)?;
        Ok(Self { coeff, scale }.normalized())
    }

    /// Checked exact multiplication (normalizing trailing zeros to keep scale compact).
    pub fn checked_mul(self, other: Self) -> Result<Self, ValueError> {
        let coeff = self
            .coeff
            .checked_mul(other.coeff)
            .ok_or(ValueError::Overflow)?;
        let scale = self
            .scale
            .checked_add(other.scale)
            .ok_or(ValueError::ScaleExceeded)?;
        let mut out = Self { coeff, scale };
        // Normalize trailing zeros before checking MAX_EXACT_SCALE.
        while out.scale > 0 && out.coeff != 0 && out.coeff % 10 == 0 {
            out.coeff /= 10;
            out.scale -= 1;
        }
        if out.coeff == 0 {
            return Ok(Self::ZERO);
        }
        if out.scale > MAX_EXACT_SCALE {
            return Err(ValueError::ScaleExceeded);
        }
        Ok(out)
    }

    /// Checked exact comparison (aligning scales safely).
    pub fn checked_cmp(self, other: Self) -> Result<Ordering, ValueError> {
        let (a, b, _) = self.align(other)?;
        Ok(a.cmp(&b))
    }

    /// Convert losslessly to an [`ExactRational`].
    pub fn to_rational(self) -> Result<ExactRational, ValueError> {
        let den = 10_i128
            .checked_pow(u32::from(self.scale))
            .ok_or(ValueError::Overflow)?;
        ExactRational::new(self.coeff, den)
    }

    /// Canonical unrounded decimal string (e.g. `"0.3"`, `"-120.5"`, `"0"`).
    #[must_use]
    pub fn to_canonical_string(self) -> String {
        let n = self.normalized();
        if n.coeff == 0 {
            return "0".to_owned();
        }
        let neg = n.coeff < 0;
        let digits = n.coeff.unsigned_abs().to_string();
        let scale = usize::from(n.scale);
        let mut out = String::with_capacity(digits.len() + scale + 3);
        if neg {
            out.push('-');
        }
        if scale == 0 {
            out.push_str(&digits);
        } else if digits.len() <= scale {
            out.push_str("0.");
            for _ in 0..(scale - digits.len()) {
                out.push('0');
            }
            out.push_str(&digits);
        } else {
            let split = digits.len() - scale;
            out.push_str(&digits[..split]);
            out.push('.');
            out.push_str(&digits[split..]);
        }
        out
    }

    /// Round to `decimals` places using exact ties-away-from-zero for display only.
    pub fn format_rounded(self, decimals: u8) -> Result<String, ValueError> {
        self.to_rational()?.format_decimal(decimals)
    }
}

/// Reduced exact rational `num / den` with invariant `den > 0` and `gcd(|num|, den) == 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactRational {
    num: i128,
    den: i128,
}

impl ExactRational {
    /// Zero (`0 / 1`).
    pub const ZERO: Self = Self { num: 0, den: 1 };
    /// One (`1 / 1`).
    pub const ONE: Self = Self { num: 1, den: 1 };

    /// Construct a reduced rational, enforcing positive denominator and rejecting `den == 0`.
    pub fn new(num: i128, den: i128) -> Result<Self, ValueError> {
        if den == 0 {
            return Err(ValueError::ZeroDenominator);
        }
        if num == 0 {
            return Ok(Self::ZERO);
        }
        let neg = (num < 0) ^ (den < 0);
        let abs_n = num.unsigned_abs();
        let abs_d = den.unsigned_abs();
        let g = gcd_u128(abs_n, abs_d);
        let rn = abs_n / g;
        let rd = abs_d / g;
        let den_i = i128::try_from(rd).map_err(|_| ValueError::Overflow)?;
        let num_mag = i128::try_from(rn).map_err(|_| ValueError::Overflow)?;
        let num_i = if neg {
            num_mag.checked_neg().ok_or(ValueError::Overflow)?
        } else {
            num_mag
        };
        Ok(Self {
            num: num_i,
            den: den_i,
        })
    }

    /// Numerator accessor (reduced).
    #[must_use]
    pub const fn num(self) -> i128 {
        self.num
    }

    /// Positive denominator accessor (reduced).
    #[must_use]
    pub const fn den(self) -> i128 {
        self.den
    }

    /// Construct from an exact integer.
    #[must_use]
    pub const fn from_i128(v: i128) -> Self {
        Self { num: v, den: 1 }
    }

    /// True if equal to zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.num == 0
    }

    /// Exact checked addition with pre-cancellation to prevent unnecessary overflow.
    pub fn checked_add(self, other: Self) -> Result<Self, ValueError> {
        let g = gcd_u128(self.den.unsigned_abs(), other.den.unsigned_abs());
        let g_i = i128::try_from(g).map_err(|_| ValueError::Overflow)?;
        let a_scale = other.den / g_i;
        let b_scale = self.den / g_i;
        let term1 = self.num.checked_mul(a_scale).ok_or(ValueError::Overflow)?;
        let term2 = other.num.checked_mul(b_scale).ok_or(ValueError::Overflow)?;
        let num = term1.checked_add(term2).ok_or(ValueError::Overflow)?;
        let den = b_scale.checked_mul(other.den).ok_or(ValueError::Overflow)?;
        Self::new(num, den)
    }

    /// Exact checked subtraction.
    pub fn checked_sub(self, other: Self) -> Result<Self, ValueError> {
        let neg = other.num.checked_neg().ok_or(ValueError::Overflow)?;
        self.checked_add(Self {
            num: neg,
            den: other.den,
        })
    }

    /// Exact checked multiplication with cross-cancellation.
    pub fn checked_mul(self, other: Self) -> Result<Self, ValueError> {
        if self.num == 0 || other.num == 0 {
            return Ok(Self::ZERO);
        }
        let g1 = i128::try_from(gcd_u128(self.num.unsigned_abs(), other.den.unsigned_abs()))
            .map_err(|_| ValueError::Overflow)?;
        let g2 = i128::try_from(gcd_u128(other.num.unsigned_abs(), self.den.unsigned_abs()))
            .map_err(|_| ValueError::Overflow)?;
        let num = (self.num / g1)
            .checked_mul(other.num / g2)
            .ok_or(ValueError::Overflow)?;
        let den = (self.den / g2)
            .checked_mul(other.den / g1)
            .ok_or(ValueError::Overflow)?;
        Self::new(num, den)
    }

    /// Exact checked division (returns `Err(ValueError::ZeroDenominator)` if `other == 0`).
    pub fn checked_div(self, other: Self) -> Result<Self, ValueError> {
        if other.num == 0 {
            return Err(ValueError::ZeroDenominator);
        }
        let inv = Self::new(other.den, other.num)?;
        self.checked_mul(inv)
    }

    /// Exact overflow-resistant comparison using sign, Euclidean quotient, and
    /// GCD-cancelled remainders (never falls back to `f64`).
    pub fn checked_cmp(self, other: Self) -> Result<Ordering, ValueError> {
        match self.num.cmp(&0).cmp(&other.num.cmp(&0)) {
            Ordering::Equal => {
                if self.num == 0 {
                    return Ok(Ordering::Equal);
                }
                let neg = self.num < 0;
                let a_n = self.num.unsigned_abs();
                let a_d = self.den.unsigned_abs();
                let b_n = other.num.unsigned_abs();
                let b_d = other.den.unsigned_abs();

                let mag_ord = match (a_n / a_d).cmp(&(b_n / b_d)) {
                    Ordering::Equal => {
                        let a_r = a_n % a_d;
                        let b_r = b_n % b_d;
                        if a_r == 0 || b_r == 0 {
                            a_r.cmp(&b_r)
                        } else {
                            let gr = gcd_u128(a_r, b_r);
                            let gd = gcd_u128(a_d, b_d);
                            let lhs = (a_r / gr)
                                .checked_mul(b_d / gd)
                                .ok_or(ValueError::Overflow)?;
                            let rhs = (b_r / gr)
                                .checked_mul(a_d / gd)
                                .ok_or(ValueError::Overflow)?;
                            lhs.cmp(&rhs)
                        }
                    }
                    ord => ord,
                };
                Ok(if neg { mag_ord.reverse() } else { mag_ord })
            }
            ord => Ok(ord),
        }
    }

    /// Serialize exact reduced fraction string (e.g. `"23/60"`, `"4/5"`, `"-3"`).
    #[must_use]
    pub fn to_fraction_string(self) -> String {
        if self.den == 1 {
            self.num.to_string()
        } else {
            format!("{}/{}", self.num, self.den)
        }
    }

    /// Format as a rounded decimal string using exact integer long division
    /// (ties away from zero; never touches `f64`).
    pub fn format_decimal(self, decimals: u8) -> Result<String, ValueError> {
        let neg = self.num < 0;
        let abs_n = self.num.unsigned_abs();
        let abs_d = self.den.unsigned_abs();

        let int_part = abs_n / abs_d;
        let mut rem = abs_n % abs_d;
        let mut digits = Vec::with_capacity(usize::from(decimals));

        for _ in 0..decimals {
            rem = rem.checked_mul(10).ok_or(ValueError::Overflow)?;
            digits.push(u8::try_from(rem / abs_d).unwrap_or(0));
            rem %= abs_d;
        }

        // Exact ties-away-from-zero rounding check: 2 * rem >= abs_d.
        let round_up = rem
            .checked_mul(2)
            .map_or(rem >= abs_d.div_ceil(2), |twice| twice >= abs_d);
        let mut int_final = int_part;
        if round_up {
            let mut carry = true;
            for d in digits.iter_mut().rev() {
                if !carry {
                    break;
                }
                if *d == 9 {
                    *d = 0;
                } else {
                    *d += 1;
                    carry = false;
                }
            }
            if carry {
                int_final = int_final.checked_add(1).ok_or(ValueError::Overflow)?;
            }
        }

        let all_zero = int_final == 0 && digits.iter().all(|&d| d == 0);
        let mut out = String::with_capacity(32);
        if neg && !all_zero {
            out.push('-');
        }
        out.push_str(&int_final.to_string());
        if decimals > 0 {
            out.push('.');
            for d in digits {
                out.push((b'0' + d) as char);
            }
        }
        Ok(out)
    }

    /// Format a fractional ratio (`23/60`) as a rounded percentage string (`"38.33%"`).
    pub fn format_percent(self, decimals: u8) -> Result<String, ValueError> {
        let scaled = self.checked_mul(Self::from_i128(100))?;
        Ok(format!("{}%", scaled.format_decimal(decimals)?))
    }
}

/// Typed exact runtime value preserving distinction between real zero, missing, undefined, and unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExactValue {
    Exact(ExactDecimal),
    Ratio(ExactRational),
    Int(i64),
    Bool(bool),
    Text(String),
    Date(i64),
    Missing(NullReason),
    Undefined(UndefinedReason),
    Unavailable(String),
}

const fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}
