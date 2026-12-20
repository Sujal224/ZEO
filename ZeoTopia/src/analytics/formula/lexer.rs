//! Bounded Excel formula lexer supporting relative/absolute/mixed references,
//! quoted sheet names, operators, strings, booleans, and external reference detection.

use crate::analytics::formula::ast::letters_to_col_index;

pub(crate) const MAX_FORMULA_CHARS: usize = 4_096;
pub(crate) const MAX_FORMULA_TOKENS: usize = 512;

/// Lexer error distinguishing external workbook references from syntax failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LexError {
    ExternalReference,
    Syntax(String),
}

/// Token emitted by the formula lexer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token {
    Number(f64),
    String(String),
    Bool(bool),
    /// Unquoted identifier (function name, sheet name before `!`, or cell reference like `A1`/`$B$2`).
    Ident(String),
    /// Single-quoted sheet name `'Q1 Sales'` (must be followed by `!`).
    QuotedSheet(String),
    Bang,
    Colon,
    Comma,
    LParen,
    RParen,
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Percent,
    Amp,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
}

/// Tokenize an Excel formula string (with or without leading `=`).
pub(crate) fn tokenize(raw: &str) -> Result<Vec<Token>, LexError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_FORMULA_CHARS {
        return Err(LexError::Syntax("formula exceeds length limit".to_owned()));
    }
    let body = trimmed.strip_prefix('=').unwrap_or(trimmed).trim();
    if body.is_empty() {
        return Err(LexError::Syntax("empty formula".to_owned()));
    }

    // Detect external workbook syntax `[Book.xlsx]Sheet1!A1` or `[1]Sheet1!A1` outside double quotes.
    let bytes = body.as_bytes();
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < chars.len() {
        if tokens.len() >= MAX_FORMULA_TOKENS {
            return Err(LexError::Syntax("formula exceeds token limit".to_owned()));
        }
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '[' || c == ']' {
            return Err(LexError::ExternalReference);
        }
        // Double-quoted string literal with "" escaping.
        if c == '"' {
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '"' {
                    if i + 1 < chars.len() && chars[i + 1] == '"' {
                        s.push('"');
                        i += 2;
                    } else {
                        closed = true;
                        i += 1;
                        break;
                    }
                } else {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err(LexError::Syntax("unterminated string literal".to_owned()));
            }
            tokens.push(Token::String(s));
            continue;
        }
        // Single-quoted sheet name `'Sheet Name'!A1` (with `''` escaping).
        if c == '\'' {
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        s.push('\'');
                        i += 2;
                    } else {
                        closed = true;
                        i += 1;
                        break;
                    }
                } else {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err(LexError::Syntax("unterminated sheet name".to_owned()));
            }
            if s.contains('[') || s.contains(']') || s.contains("://") {
                return Err(LexError::ExternalReference);
            }
            tokens.push(Token::QuotedSheet(s));
            continue;
        }

        // Numeric literal (digits or leading dot followed by digit).
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            let mut saw_dot = c == '.';
            i += 1;
            while i < chars.len() {
                let ch = chars[i];
                if ch.is_ascii_digit() {
                    i += 1;
                } else if ch == '.' && !saw_dot {
                    saw_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                let exp_start = i;
                i += 1;
                if i < chars.len() && matches!(chars[i], '+' | '-') {
                    i += 1;
                }
                let digits_start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i == digits_start {
                    i = exp_start;
                }
            }
            let num_str: String = chars[start..i].iter().collect();
            let val = num_str
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| LexError::Syntax("invalid numeric literal".to_owned()))?;
            tokens.push(Token::Number(val));
            continue;
        }

        // Multi-char comparison operators.
        if c == '<' {
            if i + 1 < chars.len() && chars[i + 1] == '>' {
                tokens.push(Token::Ne);
                i += 2;
            } else if i + 1 < chars.len() && chars[i + 1] == '=' {
                tokens.push(Token::Lte);
                i += 2;
            } else {
                tokens.push(Token::Lt);
                i += 1;
            }
            continue;
        }
        if c == '>' {
            if i + 1 < chars.len() && chars[i + 1] == '=' {
                tokens.push(Token::Gte);
                i += 2;
            } else {
                tokens.push(Token::Gt);
                i += 1;
            }
            continue;
        }

        match c {
            '!' => {
                tokens.push(Token::Bang);
                i += 1;
                continue;
            }
            ':' => {
                tokens.push(Token::Colon);
                i += 1;
                continue;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
                continue;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
                continue;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
                continue;
            }
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
                continue;
            }
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
                continue;
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
                continue;
            }
            '/' => {
                tokens.push(Token::Slash);
                i += 1;
                continue;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
                continue;
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
                continue;
            }
            '&' => {
                tokens.push(Token::Amp);
                i += 1;
                continue;
            }
            '=' => {
                tokens.push(Token::Eq);
                i += 1;
                continue;
            }
            _ => {}
        }

        // Identifier, function name (may contain `.` like `REGISTER.ID`), or cell reference (`$A$1`).
        if c.is_ascii_alphabetic() || c == '$' || c == '_' {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '$' | '_' | '.'))
            {
                i += 1;
            }
            let raw_ident: String = chars[start..i].iter().collect();
            if raw_ident.eq_ignore_ascii_case("true") {
                tokens.push(Token::Bool(true));
            } else if raw_ident.eq_ignore_ascii_case("false") {
                tokens.push(Token::Bool(false));
            } else {
                tokens.push(Token::Ident(raw_ident));
            }
            continue;
        }

        // Unused slice reference guard check not needed; reject unknown character cleanly.
        let _ = bytes.len();
        return Err(LexError::Syntax(format!(
            "unexpected character '{c}' in formula"
        )));
    }

    Ok(tokens)
}

/// Parse an A1-style cell token (`A1`, `$A1`, `A$1`, `$A$1`) into `(col, row, abs_col, abs_row)`.
pub(crate) fn parse_cell_token(raw: &str) -> Option<(u32, u32, bool, bool)> {
    let mut s = raw;
    let abs_col = if let Some(rest) = s.strip_prefix('$') {
        s = rest;
        true
    } else {
        false
    };
    let col_len = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    if col_len == 0 || col_len > 3 {
        return None;
    }
    let (col_str, mut rest) = s.split_at(col_len);
    let col = letters_to_col_index(col_str)?;

    let abs_row = if let Some(after) = rest.strip_prefix('$') {
        rest = after;
        true
    } else {
        false
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row_1based: u32 = rest.parse().ok()?;
    if row_1based == 0 || row_1based > 1_048_576 {
        return None;
    }
    Some((col, row_1based - 1, abs_col, abs_row))
}
