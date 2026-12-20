//! Bounded recursive-descent parser for Excel formulas producing `FormulaExpression`.

use crate::analytics::formula::ast::{
    CellRef, FormulaBinaryOp, FormulaExpression, FormulaUnaryOp, RangeRef,
};
use crate::analytics::formula::lexer::{LexError, Token, parse_cell_token, tokenize};

const MAX_AST_DEPTH: usize = 32;
const MAX_CALL_ARGS: usize = 64;

/// Parse error separating external references from general syntax failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParseError {
    ExternalReference,
    Syntax(String),
}

impl From<LexError> for ParseError {
    fn from(value: LexError) -> Self {
        match value {
            LexError::ExternalReference => Self::ExternalReference,
            LexError::Syntax(msg) => Self::Syntax(msg),
        }
    }
}

/// Parse an Excel formula string into a bounded `FormulaExpression` AST.
pub(crate) fn parse_formula(raw: &str) -> Result<FormulaExpression, ParseError> {
    let tokens = tokenize(raw)?;
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let expr = parser.parse_comparison(1)?;
    if parser.pos != tokens.len() {
        return Err(ParseError::Syntax(
            "unexpected trailing token in formula".to_owned(),
        ));
    }
    Ok(expr)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn peek_next(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos + 1)
    }

    fn bump(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn check_depth(depth: usize) -> Result<usize, ParseError> {
        if depth > MAX_AST_DEPTH {
            return Err(ParseError::Syntax(
                "formula nesting depth limit exceeded".to_owned(),
            ));
        }
        Ok(depth + 1)
    }

    fn parse_comparison(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        let mut left = self.parse_concat(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Eq) => Some(FormulaBinaryOp::Eq),
            Some(Token::Ne) => Some(FormulaBinaryOp::Ne),
            Some(Token::Lt) => Some(FormulaBinaryOp::Lt),
            Some(Token::Lte) => Some(FormulaBinaryOp::Lte),
            Some(Token::Gt) => Some(FormulaBinaryOp::Gt),
            Some(Token::Gte) => Some(FormulaBinaryOp::Gte),
            _ => None,
        } {
            self.bump();
            let right = self.parse_concat(depth)?;
            left = FormulaExpression::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_concat(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        let mut left = self.parse_additive(depth)?;
        while matches!(self.peek(), Some(Token::Amp)) {
            self.bump();
            let right = self.parse_additive(depth)?;
            left = FormulaExpression::Binary {
                op: FormulaBinaryOp::Concat,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        let mut left = self.parse_multiplicative(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Plus) => Some(FormulaBinaryOp::Add),
            Some(Token::Minus) => Some(FormulaBinaryOp::Sub),
            _ => None,
        } {
            self.bump();
            let right = self.parse_multiplicative(depth)?;
            left = FormulaExpression::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        let mut left = self.parse_power(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Star) => Some(FormulaBinaryOp::Mul),
            Some(Token::Slash) => Some(FormulaBinaryOp::Div),
            _ => None,
        } {
            self.bump();
            let right = self.parse_power(depth)?;
            left = FormulaExpression::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_power(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        let mut left = self.parse_unary(depth)?;
        while matches!(self.peek(), Some(Token::Caret)) {
            self.bump();
            let right = self.parse_unary(depth)?;
            left = FormulaExpression::Binary {
                op: FormulaBinaryOp::Pow,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        if let Some(op) = match self.peek() {
            Some(Token::Plus) => Some(FormulaUnaryOp::Plus),
            Some(Token::Minus) => Some(FormulaUnaryOp::Minus),
            _ => None,
        } {
            let next = Self::check_depth(depth)?;
            self.bump();
            let inner = self.parse_unary(next)?;
            return Ok(FormulaExpression::Unary {
                op,
                expr: Box::new(inner),
            });
        }
        let mut expr = self.parse_primary(depth)?;
        while matches!(self.peek(), Some(Token::Percent)) {
            self.bump();
            expr = FormulaExpression::Unary {
                op: FormulaUnaryOp::Percent,
                expr: Box::new(expr),
            };
        }
        Ok(expr)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<FormulaExpression, ParseError> {
        let next = Self::check_depth(depth)?;
        match self.peek() {
            Some(Token::Number(n)) => {
                let v = *n;
                self.bump();
                Ok(FormulaExpression::Number(v))
            }
            Some(Token::String(s)) => {
                let v = s.clone();
                self.bump();
                Ok(FormulaExpression::String(v))
            }
            Some(Token::Bool(b)) => {
                let v = *b;
                self.bump();
                Ok(FormulaExpression::Bool(v))
            }
            Some(Token::LParen) => {
                self.bump();
                let inner = self.parse_comparison(next)?;
                if !matches!(self.bump(), Some(Token::RParen)) {
                    return Err(ParseError::Syntax(
                        "missing closing parenthesis in formula".to_owned(),
                    ));
                }
                Ok(inner)
            }
            Some(Token::QuotedSheet(sheet_name)) => {
                let sheet = sheet_name.clone();
                self.bump();
                if !matches!(self.bump(), Some(Token::Bang)) {
                    return Err(ParseError::Syntax(
                        "expected '!' after quoted sheet name".to_owned(),
                    ));
                }
                self.parse_cell_or_range(Some(sheet))
            }
            Some(Token::Ident(name)) => {
                let ident = name.clone();
                // Sheet-qualified reference: `Sheet1!A1` or `Sheet1!A1:B5`.
                if matches!(self.peek_next(), Some(Token::Bang)) {
                    self.bump();
                    self.bump();
                    return self.parse_cell_or_range(Some(ident));
                }
                // Function call: `SUM(...)`.
                if matches!(self.peek_next(), Some(Token::LParen)) {
                    self.bump();
                    self.bump();
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            if args.len() >= MAX_CALL_ARGS {
                                return Err(ParseError::Syntax(
                                    "function argument limit exceeded".to_owned(),
                                ));
                            }
                            args.push(self.parse_comparison(next)?);
                            match self.peek() {
                                Some(Token::Comma) => {
                                    self.bump();
                                }
                                Some(Token::RParen) => break,
                                _ => {
                                    return Err(ParseError::Syntax(
                                        "expected ',' or ')' in function call".to_owned(),
                                    ));
                                }
                            }
                        }
                    }
                    self.bump(); // consume ')'
                    return Ok(FormulaExpression::Call {
                        name: ident.to_ascii_uppercase(),
                        args,
                    });
                }
                // Cell or range reference without sheet qualifier.
                self.parse_cell_or_range(None)
            }
            _ => Err(ParseError::Syntax(
                "unexpected token in formula expression".to_owned(),
            )),
        }
    }

    fn parse_cell_or_range(
        &mut self,
        sheet: Option<String>,
    ) -> Result<FormulaExpression, ParseError> {
        let Some(Token::Ident(start_raw)) = self.bump() else {
            return Err(ParseError::Syntax(
                "expected cell reference in formula".to_owned(),
            ));
        };
        let (col, row, abs_col, abs_row) = parse_cell_token(start_raw).ok_or_else(|| {
            ParseError::Syntax(format!("unsupported identifier or reference '{start_raw}'"))
        })?;
        let start_ref = CellRef {
            sheet: sheet.clone(),
            row,
            col,
            abs_row,
            abs_col,
        };

        if matches!(self.peek(), Some(Token::Colon)) {
            self.bump();
            let Some(Token::Ident(end_raw)) = self.bump() else {
                return Err(ParseError::Syntax(
                    "expected end cell reference after ':'".to_owned(),
                ));
            };
            let (ecol, erow, eabs_col, eabs_row) = parse_cell_token(end_raw).ok_or_else(|| {
                ParseError::Syntax(format!("invalid range end reference '{end_raw}'"))
            })?;
            let end_ref = CellRef {
                sheet: sheet.clone(),
                row: erow,
                col: ecol,
                abs_row: eabs_row,
                abs_col: eabs_col,
            };
            Ok(FormulaExpression::Range(RangeRef {
                sheet,
                start: start_ref,
                end: end_ref,
            }))
        } else {
            Ok(FormulaExpression::Cell(start_ref))
        }
    }
}
