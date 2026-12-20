//! Safe local parser for compound `WHERE` boolean filter trees, `HAVING` predicates,
//! and `top N` / `bottom N` ranking clauses.
//!
//! Fails closed: any unrecognized token, mismatched parenthesis, type mismatch,
//! depth > `max_filter_depth` (8), or predicate count > `max_filter_predicates` (32)
//! returns `Err` so no restriction is ever silently dropped.

use crate::analytics::planner::{matches_col_name, norm_key, unique};
use crate::analytics::{
    AnalyticsError, AnalyticsLimits, ColumnType, DatasetColumnSchema, DatasetSheetSchema,
    FilterExpression, FilterOp, FilterSpec, FilterValue, HavingPredicate, SortDirection,
    TextMatchMode,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    LParen,
    RParen,
    Comma,
    Ident(String),
    Str(String),
    Num(String),
    Op(String),
}

/// Parse a compound boolean `FilterExpression` over `sheet` columns.
pub(crate) fn parse_filter_expression(
    raw: &str,
    sheet: &DatasetSheetSchema,
    limits: &AnalyticsLimits,
) -> Result<FilterExpression, AnalyticsError> {
    let tokens = tokenize(raw)?;
    if tokens.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "empty filter expression".to_owned(),
        });
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        sheet,
        limits,
        predicates: 0,
    };
    let expr = parser.parse_or(1)?;
    if parser.pos != tokens.len() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "unexpected trailing tokens in filter expression".to_owned(),
        });
    }
    Ok(expr)
}

/// Parse one or more `AND`-separated `HAVING` predicates targeting projected measure alias `metric_alias`.
pub(crate) fn parse_having_clause(
    raw: &str,
    metric_alias: &str,
    metric_col_type: ColumnType,
) -> Result<Vec<HavingPredicate>, AnalyticsError> {
    let tokens = tokenize(raw)?;
    if tokens.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "empty HAVING clause".to_owned(),
        });
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let Some(Tok::Ident(field_raw)) = tokens.get(pos) else {
            return Err(AnalyticsError::InvalidPlan {
                reason: "HAVING predicate must start with field alias".to_owned(),
            });
        };
        let f_norm = norm_key(field_raw);
        let alias_norm = norm_key(metric_alias);
        if f_norm != alias_norm && !matches!(f_norm.as_str(), "metric" | "value" | "total") {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("unknown HAVING field '{field_raw}'"),
            });
        }
        pos += 1;
        let op = match tokens.get(pos) {
            Some(Tok::Op(s)) => parse_cmp_op(s)?,
            _ => {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "HAVING predicate requires comparison operator".to_owned(),
                });
            }
        };
        pos += 1;
        let val = match tokens.get(pos) {
            Some(tok) => parse_literal(tok, metric_col_type)?,
            None => {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "HAVING predicate requires literal value".to_owned(),
                });
            }
        };
        pos += 1;
        out.push(HavingPredicate {
            field: metric_alias.to_owned(),
            op,
            value: val,
        });
        if pos == tokens.len() {
            break;
        }
        if matches!(tokens.get(pos), Some(Tok::Ident(kw)) if kw.eq_ignore_ascii_case("and")) {
            pos += 1;
        } else {
            return Err(AnalyticsError::InvalidPlan {
                reason: "unexpected token in HAVING clause".to_owned(),
            });
        }
    }
    Ok(out)
}

/// Extract optional leading/inline `top N` or `bottom N` ranking clause, returning `(direction, limit, residual)`.
pub(crate) fn extract_ranking(
    raw: &str,
    max_limit: u32,
) -> Result<Option<(SortDirection, u32, String)>, AnalyticsError> {
    let words: Vec<&str> = raw.split_whitespace().collect();
    for idx in 0..words.len().saturating_sub(1) {
        let dir = match words[idx].to_ascii_lowercase().as_str() {
            "top" | "highest" => Some(SortDirection::Desc),
            "bottom" | "lowest" => Some(SortDirection::Asc),
            _ => None,
        };
        if let Some(direction) = dir
            && let Ok(n) = words[idx + 1]
                .trim_end_matches(['?', '.', ','])
                .parse::<u32>()
        {
            if n == 0 || n > max_limit {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "ranking limit must be between 1 and max_query_limit".to_owned(),
                });
            }
            let mut residual = Vec::with_capacity(words.len() - 2);
            for (i, w) in words.iter().enumerate() {
                if i != idx && i != idx + 1 {
                    residual.push(*w);
                }
            }
            return Ok(Some((direction, n, residual.join(" "))));
        }
    }
    Ok(None)
}

struct Parser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    sheet: &'a DatasetSheetSchema,
    limits: &'a AnalyticsLimits,
    predicates: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<&'a Tok> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn check_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }

    fn bump_depth(&self, depth: usize) -> Result<usize, AnalyticsError> {
        if depth > self.limits.max_filter_depth {
            return Err(AnalyticsError::LimitExceeded {
                reason: format!(
                    "filter nesting depth exceeds {}",
                    self.limits.max_filter_depth
                ),
            });
        }
        Ok(depth + 1)
    }

    fn bump_predicate(&mut self) -> Result<(), AnalyticsError> {
        self.predicates = self.predicates.saturating_add(1);
        if self.predicates > self.limits.max_filter_predicates {
            return Err(AnalyticsError::LimitExceeded {
                reason: format!(
                    "filter predicate count exceeds {}",
                    self.limits.max_filter_predicates
                ),
            });
        }
        Ok(())
    }

    fn parse_or(&mut self, depth: usize) -> Result<FilterExpression, AnalyticsError> {
        let next = self.bump_depth(depth)?;
        let mut items = vec![self.parse_and(next)?];
        while self.check_kw("or") {
            self.bump();
            items.push(self.parse_and(next)?);
        }
        if items.len() == 1 {
            items.pop().ok_or_else(|| AnalyticsError::InvalidPlan {
                reason: "empty OR branch".to_owned(),
            })
        } else {
            Ok(FilterExpression::Or { items })
        }
    }

    fn parse_and(&mut self, depth: usize) -> Result<FilterExpression, AnalyticsError> {
        let next = self.bump_depth(depth)?;
        let mut items = vec![self.parse_not(next)?];
        while self.check_kw("and") {
            self.bump();
            items.push(self.parse_not(next)?);
        }
        if items.len() == 1 {
            items.pop().ok_or_else(|| AnalyticsError::InvalidPlan {
                reason: "empty AND branch".to_owned(),
            })
        } else {
            Ok(FilterExpression::And { items })
        }
    }

    fn parse_not(&mut self, depth: usize) -> Result<FilterExpression, AnalyticsError> {
        let next = self.bump_depth(depth)?;
        if self.check_kw("not") {
            self.bump();
            let inner = self.parse_not(next)?;
            return Ok(FilterExpression::Not {
                item: Box::new(inner),
            });
        }
        self.parse_primary(next)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<FilterExpression, AnalyticsError> {
        if matches!(self.peek(), Some(Tok::LParen)) {
            self.bump();
            let expr = self.parse_or(depth)?;
            if !matches!(self.bump(), Some(Tok::RParen)) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "missing closing parenthesis in filter expression".to_owned(),
                });
            }
            return Ok(expr);
        }

        let Some(Tok::Ident(raw_col)) = self.bump() else {
            return Err(AnalyticsError::InvalidPlan {
                reason: "expected column name in filter expression".to_owned(),
            });
        };
        let norm = norm_key(raw_col);
        let col: &DatasetColumnSchema = unique(
            self.sheet
                .columns
                .iter()
                .filter(|c| matches_col_name(c, &norm)),
        )
        .ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: format!("unknown or ambiguous filter column '{raw_col}'"),
        })?;
        self.bump_predicate()?;

        if self.check_kw("is") {
            self.bump();
            let negated = if self.check_kw("not") {
                self.bump();
                true
            } else {
                false
            };
            if !self.check_kw("null") {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "expected NULL after IS [NOT]".to_owned(),
                });
            }
            self.bump();
            return Ok(FilterExpression::Predicate(FilterSpec {
                column: col.id.clone(),
                op: if negated {
                    FilterOp::IsNotNull
                } else {
                    FilterOp::IsNull
                },
                value: None,
            }));
        }

        let negated = if self.check_kw("not") {
            self.bump();
            true
        } else {
            false
        };

        if self.check_kw("between") {
            self.bump();
            let low = match self.bump() {
                Some(tok) => parse_literal(tok, col.col_type)?,
                None => {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "BETWEEN requires lower bound".to_owned(),
                    });
                }
            };
            if !self.check_kw("and") {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "BETWEEN requires AND keyword".to_owned(),
                });
            }
            self.bump();
            let high = match self.bump() {
                Some(tok) => parse_literal(tok, col.col_type)?,
                None => {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "BETWEEN requires upper bound".to_owned(),
                    });
                }
            };
            return Ok(FilterExpression::Between {
                column: col.id.clone(),
                low,
                high,
                negated,
            });
        }

        if self.check_kw("in") {
            self.bump();
            if !matches!(self.bump(), Some(Tok::LParen)) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "IN requires parenthesized value list".to_owned(),
                });
            }
            let mut values = Vec::new();
            loop {
                let tok = self.bump().ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "unterminated IN list".to_owned(),
                })?;
                values.push(parse_literal(tok, col.col_type)?);
                match self.bump() {
                    Some(Tok::Comma) => continue,
                    Some(Tok::RParen) => break,
                    _ => {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "expected ',' or ')' inside IN list".to_owned(),
                        });
                    }
                }
            }
            if values.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "IN list must not be empty".to_owned(),
                });
            }
            return Ok(FilterExpression::In {
                column: col.id.clone(),
                values,
                negated,
            });
        }

        if self.check_kw("contains") || self.check_kw("like") {
            let is_like = self.check_kw("like");
            self.bump();
            let pattern = expect_string(self.bump())?;
            return Ok(FilterExpression::TextMatch {
                column: col.id.clone(),
                mode: if is_like {
                    TextMatchMode::Like
                } else {
                    TextMatchMode::Contains
                },
                pattern,
                negated,
            });
        }

        if self.check_kw("starts") {
            self.bump();
            if !self.check_kw("with") {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "expected WITH after STARTS".to_owned(),
                });
            }
            self.bump();
            let pattern = expect_string(self.bump())?;
            return Ok(FilterExpression::TextMatch {
                column: col.id.clone(),
                mode: TextMatchMode::StartsWith,
                pattern,
                negated,
            });
        }

        if self.check_kw("ends") {
            self.bump();
            if !self.check_kw("with") {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "expected WITH after ENDS".to_owned(),
                });
            }
            self.bump();
            let pattern = expect_string(self.bump())?;
            return Ok(FilterExpression::TextMatch {
                column: col.id.clone(),
                mode: TextMatchMode::EndsWith,
                pattern,
                negated,
            });
        }

        if negated {
            return Err(AnalyticsError::InvalidPlan {
                reason: "NOT must precede IN, BETWEEN, CONTAINS, STARTS WITH, ENDS WITH, or LIKE"
                    .to_owned(),
            });
        }

        let op = match self.bump() {
            Some(Tok::Op(s)) => parse_cmp_op(s)?,
            _ => {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("expected comparison operator after column '{raw_col}'"),
                });
            }
        };
        let value = match self.bump() {
            Some(tok) => parse_literal(tok, col.col_type)?,
            None => {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "expected literal value after comparison operator".to_owned(),
                });
            }
        };
        Ok(FilterExpression::Predicate(FilterSpec {
            column: col.id.clone(),
            op,
            value: Some(value),
        }))
    }
}

fn parse_cmp_op(raw: &str) -> Result<FilterOp, AnalyticsError> {
    match raw {
        "=" | "==" => Ok(FilterOp::Eq),
        "!=" | "<>" => Ok(FilterOp::Ne),
        ">" => Ok(FilterOp::Gt),
        ">=" => Ok(FilterOp::Gte),
        "<" => Ok(FilterOp::Lt),
        "<=" => Ok(FilterOp::Lte),
        _ => Err(AnalyticsError::InvalidPlan {
            reason: format!("unsupported comparison operator '{raw}'"),
        }),
    }
}

fn expect_string(tok: Option<&Tok>) -> Result<String, AnalyticsError> {
    match tok {
        Some(Tok::Str(s)) => Ok(s.clone()),
        Some(Tok::Ident(s)) => Ok(s.clone()),
        _ => Err(AnalyticsError::InvalidPlan {
            reason: "text matching requires a string value".to_owned(),
        }),
    }
}

fn parse_literal(tok: &Tok, col_type: ColumnType) -> Result<FilterValue, AnalyticsError> {
    match (tok, col_type) {
        (Tok::Str(s), ColumnType::Date | ColumnType::String) => Ok(FilterValue::Text(s.clone())),
        (Tok::Ident(s), ColumnType::String) => Ok(FilterValue::Text(s.clone())),
        (Tok::Ident(s), ColumnType::Boolean) => match s.to_ascii_lowercase().as_str() {
            "true" => Ok(FilterValue::Bool(true)),
            "false" => Ok(FilterValue::Bool(false)),
            _ => Err(AnalyticsError::InvalidPlan {
                reason: "boolean filter requires true or false".to_owned(),
            }),
        },
        (Tok::Num(n), ColumnType::IntegerMinorUnits | ColumnType::Integer) => n
            .parse::<i64>()
            .map(FilterValue::Integer)
            .map_err(|_| AnalyticsError::InvalidPlan {
                reason: "invalid integer literal".to_owned(),
            }),
        (Tok::Num(n), ColumnType::Decimal) => n
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(FilterValue::Decimal)
            .ok_or_else(|| AnalyticsError::InvalidPlan {
                reason: "invalid decimal literal".to_owned(),
            }),
        (Tok::Num(n), ColumnType::Date | ColumnType::String) => Ok(FilterValue::Text(n.clone())),
        _ => Err(AnalyticsError::InvalidPlan {
            reason: "filter literal type does not match column type".to_owned(),
        }),
    }
}

fn tokenize(raw: &str) -> Result<Vec<Tok>, AnalyticsError> {
    let mut chars = raw.chars().peekable();
    let mut toks = Vec::new();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '(' {
            chars.next();
            toks.push(Tok::LParen);
            continue;
        }
        if c == ')' {
            chars.next();
            toks.push(Tok::RParen);
            continue;
        }
        if c == ',' {
            chars.next();
            toks.push(Tok::Comma);
            continue;
        }
        if c == '\'' || c == '"' {
            let quote = c;
            chars.next();
            let mut s = String::new();
            let mut closed = false;
            for ch in chars.by_ref() {
                if ch == quote {
                    closed = true;
                    break;
                }
                s.push(ch);
            }
            if !closed {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "unterminated string literal in filter".to_owned(),
                });
            }
            toks.push(Tok::Str(s));
            continue;
        }
        if matches!(c, '=' | '!' | '<' | '>') {
            let mut op = String::new();
            op.push(c);
            chars.next();
            if let Some(&next) = chars.peek()
                && matches!(next, '=' | '>')
            {
                op.push(next);
                chars.next();
            }
            toks.push(Tok::Op(op));
            continue;
        }
        if c.is_ascii_digit() || c == '-' {
            let mut num = String::new();
            num.push(c);
            chars.next();
            while let Some(&next) = chars.peek() {
                if next.is_ascii_digit() || next == '.' || (num.len() == 4 && next == '-') {
                    num.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            // Treat YYYY-MM-DD unquoted dates as strings.
            if num.len() == 10 && num.as_bytes()[4] == b'-' && num.as_bytes()[7] == b'-' {
                toks.push(Tok::Str(num));
            } else if num.len() == 4
                && matches!(chars.peek(), Some('-'))
                && num.chars().all(|ch| ch.is_ascii_digit())
            {
                while let Some(&next) = chars.peek() {
                    if next.is_ascii_digit() || next == '-' {
                        num.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                toks.push(Tok::Str(num));
            } else {
                toks.push(Tok::Num(num));
            }
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            let mut ident = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_alphanumeric() || next == '_' {
                    ident.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            toks.push(Tok::Ident(ident));
            continue;
        }
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("unexpected character '{c}' in filter clause"),
        });
    }
    Ok(toks)
}
