//! Allowlist-based AST SQL validator and single-statement enforcer (SQLite dialect).
//!
//! Core principle:
//!   The LLM (or compiler) proposes SQL. This validator parses the COMPLETE input
//!   into an AST using `sqlparser::dialect::SQLiteDialect`, verifies that EXACTLY
//!   one read-only `SELECT` query exists (no stacked queries, no empty/trailing junk,
//!   no regex/semicolon counting), recursively enforces table/column/function allowlists
//!   across every CTE, subquery, join, and compound branch, and fails closed on every
//!   unknown or unsupported AST node.
//!
//! Supported SQL syntax:
//! - Single `SELECT` statement (optional single trailing semicolon + comments/whitespace).
//! - Non-recursive CTEs (`WITH name [(cols)] AS (SELECT ...)`).
//! - Compound set ops (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`).
//! - `FROM` authorized unqualified tables, derived subqueries, and explicit joins
//!   (`INNER`, `LEFT [OUTER]`, `RIGHT [OUTER]`, `FULL [OUTER]`, `CROSS`).
//! - `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT`, `OFFSET`.
//! - Safe scalar/aggregate functions on the explicit allowlist (unqualified only).
//! - Safe operators, `CASE`, `CAST` (to SQLite numeric/text types), `IN`, `BETWEEN`,
//!   `EXISTS`, scalar subqueries, `IS [NOT] NULL/TRUE/FALSE`, `LIKE`, and `?` placeholders.
//!
//! Explicitly rejected operations (fail closed):
//! - Empty input, multiple/stacked statements, duplicate semicolons (`SELECT 1;;`),
//!   or malformed trailing SQL.
//! - DDL (`CREATE`, `DROP`, `ALTER`, `TRUNCATE`), DML (`INSERT`, `UPDATE`, `DELETE`, `MERGE`),
//!   `PRAGMA`, `ATTACH`, `DETACH`, transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`),
//!   `VACUUM`, `ANALYZE`, `REINDEX`, `EXPLAIN`, and unknown statement variants.
//! - `WITH RECURSIVE` CTEs and `LATERAL` derived tables.
//! - Schema-qualified tables (`main.s1`, `temp.s1`) and SQLite system tables (`sqlite_*`).
//! - Table-valued functions (`generate_series`, `pragma_table_info`, `json_each`, etc.).
//! - Window functions (`OVER`), `SELECT INTO`, `NATURAL` / `ASOF` joins, and unknown AST nodes.
//! - Unauthorized functions (`load_extension`, `sqlite_version`, `randomblob`, `zeroblob`,
//!   `printf`, `char`, `eval`, etc.).
//! - Implicit rowid pseudo-columns (`rowid`, `_rowid_`, `oid`) unless explicitly authorized.
//!
//! Remaining limitations:
//! - AST validation complements — never replaces — the independent SQLite-native authorizer,
//!   read-only connection flags, resource limits, and VM progress-handler timeout in `executor.rs`.
//! - Expression typing beyond structural allowlisting is enforced by the typed plan compiler
//!   and SQLite's own runtime semantics.

use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    BinaryOperator, CastKind, DataType, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, GroupByExpr, Ident, JoinConstraint, JoinOperator, ObjectName, OrderByExpr,
    Query, Select, SelectItem, SetExpr, SetOperator, SetQuantifier, Statement, TableFactor,
    TableWithJoins, UnaryOperator, Value, With,
};
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};
use thiserror::Error;

/// Default bounds protecting CPU and memory during AST validation and SQLite execution.
#[derive(Debug, Clone)]
pub struct SqlValidationLimits {
    pub max_sql_bytes: usize,
    pub max_ast_depth: usize,
    pub max_tables: usize,
    pub max_joins: usize,
    pub max_ctes: usize,
    pub max_compound_branches: usize,
    pub max_in_list_items: usize,
    pub max_placeholders: usize,
}

impl Default for SqlValidationLimits {
    fn default() -> Self {
        Self {
            max_sql_bytes: 16_384,
            max_ast_depth: 16,
            max_tables: 8,
            max_joins: 6,
            max_ctes: 6,
            max_compound_branches: 8,
            max_in_list_items: 128,
            max_placeholders: 64,
        }
    }
}

/// Authorized schema contract passed independently to BOTH the AST validator
/// and SQLite's native authorizer callback.
#[derive(Debug, Clone)]
pub struct AuthorizedSchema {
    /// Lowercase authorized base table name -> lowercase authorized column names.
    tables: BTreeMap<String, BTreeSet<String>>,
}

impl AuthorizedSchema {
    /// Build an empty deny-by-default schema.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            tables: BTreeMap::new(),
        }
    }

    /// Authorize one unqualified base table and its exact allowed columns (case-insensitive).
    #[must_use]
    pub fn with_table(
        mut self,
        table: impl AsRef<str>,
        columns: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Self {
        let tbl = table.as_ref().trim().to_ascii_lowercase();
        let cols: BTreeSet<String> = columns
            .into_iter()
            .map(|c| c.as_ref().trim().to_ascii_lowercase())
            .filter(|c| !c.is_empty())
            .collect();
        self.tables.insert(tbl, cols);
        self
    }

    /// Return the authorized columns for an unqualified base table, if allowed.
    #[must_use]
    pub fn table_columns(&self, table: &str) -> Option<&BTreeSet<String>> {
        self.tables.get(&table.to_ascii_lowercase())
    }

    /// Check whether `(table, column)` is explicitly authorized (used by SQLite authorizer).
    #[must_use]
    pub fn is_authorized_column(&self, table: &str, column: &str) -> bool {
        let tbl = table.to_ascii_lowercase();
        if tbl.starts_with("sqlite_") {
            return false;
        }
        let col = column.to_ascii_lowercase();
        self.tables
            .get(&tbl)
            .is_some_and(|cols| cols.contains(&col))
    }

    /// Check whether `table` is an authorized base table.
    #[must_use]
    pub fn is_authorized_table(&self, table: &str) -> bool {
        let tbl = table.to_ascii_lowercase();
        !tbl.starts_with("sqlite_") && self.tables.contains_key(&tbl)
    }
}

/// Typed validation errors emitted before any SQL ever reaches SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SqlValidationError {
    #[error("SQL input is empty or contains only whitespace/comments")]
    EmptyQuery,

    #[error("SQL input exceeds maximum allowed length of {max} bytes")]
    QueryTooLong { max: usize },

    #[error("SQL input must contain exactly one statement (found {found})")]
    MultipleStatements { found: usize },

    #[error("SQL contains unexpected or duplicate semicolons / trailing tokens")]
    InvalidTerminator,

    #[error("SQL parsing failed: {reason}")]
    ParseError { reason: String },

    #[error("forbidden SQL statement: {kind}")]
    ForbiddenStatement { kind: String },

    #[error("unsupported SQL syntax: {reason}")]
    UnsupportedSyntax { reason: String },

    #[error("unauthorized table reference: {table}")]
    UnauthorizedTable { table: String },

    #[error("unauthorized column reference: {column}")]
    UnauthorizedColumn { column: String },

    #[error("unauthorized or unknown SQL function: {function}")]
    UnauthorizedFunction { function: String },

    #[error("SQL complexity limit exceeded: {reason}")]
    LimitExceeded { reason: String },
}

/// Proof-carrying validated single-statement read-only SQL query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSql {
    /// Canonical single-statement SQL (without trailing semicolon) passed to `prepare`.
    pub sql: String,
    /// Number of `?` positional placeholders found in the validated AST.
    pub placeholder_count: usize,
    /// Distinct authorized base tables referenced by the query.
    pub referenced_tables: BTreeSet<String>,
}

/// Exact case-insensitive allowlist of safe read-only SQLite scalar and aggregate functions.
///
/// Reused independently by SQLite's native authorizer callback in `executor.rs`.
#[must_use]
pub fn is_allowed_function(raw_name: &str) -> bool {
    matches!(
        raw_name.to_ascii_lowercase().as_str(),
        "abs"
            | "avg"
            | "coalesce"
            | "count"
            | "date"
            | "ifnull"
            | "iif"
            | "length"
            | "like"
            | "lower"
            | "ltrim"
            | "max"
            | "min"
            | "nullif"
            | "round"
            | "rtrim"
            | "strftime"
            | "substr"
            | "substring"
            | "sum"
            | "total"
            | "trim"
            | "upper"
    )
}

/// Validate complete SQL text against the SQLite AST allowlist and single-statement contract.
///
/// Always fails closed. Callers must pass `validated.sql` directly into single-statement
/// `Connection::prepare`, never batch execution.
pub fn validate_sql(
    raw_sql: &str,
    authz: &AuthorizedSchema,
    limits: &SqlValidationLimits,
) -> Result<ValidatedSql, SqlValidationError> {
    if raw_sql.len() > limits.max_sql_bytes {
        return Err(SqlValidationError::QueryTooLong {
            max: limits.max_sql_bytes,
        });
    }
    if raw_sql.contains('\0') {
        return Err(SqlValidationError::ParseError {
            reason: "NUL byte disallowed in SQL".to_owned(),
        });
    }

    let dialect = SQLiteDialect {};

    // Token-level single-statement check handles semicolons inside strings,
    // quoted identifiers, and comments accurately — zero regex or naive splitting.
    let tokens = Tokenizer::new(&dialect, raw_sql)
        .tokenize()
        .map_err(|err| SqlValidationError::ParseError {
            reason: err.to_string(),
        })?;

    let significant: Vec<&Token> = tokens
        .iter()
        .filter(|t| !matches!(t, Token::Whitespace(_) | Token::EOF))
        .collect();

    if significant.is_empty() {
        return Err(SqlValidationError::EmptyQuery);
    }

    let semi_positions: Vec<usize> = significant
        .iter()
        .enumerate()
        .filter_map(|(idx, tok)| matches!(tok, Token::SemiColon).then_some(idx))
        .collect();

    if semi_positions.len() > 1 {
        return Err(SqlValidationError::MultipleStatements {
            found: semi_positions.len(),
        });
    }
    if let Some(&pos) = semi_positions.first() {
        if pos == 0 {
            return Err(SqlValidationError::InvalidTerminator);
        }
        if pos != significant.len() - 1 {
            return Err(SqlValidationError::MultipleStatements { found: 2 });
        }
    }

    // Parse full SQL into AST statements using SQLite dialect.
    let mut statements =
        Parser::parse_sql(&dialect, raw_sql).map_err(|err| SqlValidationError::ParseError {
            reason: err.to_string(),
        })?;

    if statements.is_empty() {
        return Err(SqlValidationError::EmptyQuery);
    }
    if statements.len() != 1 {
        return Err(SqlValidationError::MultipleStatements {
            found: statements.len(),
        });
    }

    let stmt = statements.remove(0);
    let Statement::Query(query) = stmt else {
        return Err(SqlValidationError::ForbiddenStatement {
            kind: statement_kind_label(&stmt).to_owned(),
        });
    };

    let mut ctx = ValidationContext {
        authz,
        limits,
        placeholder_count: 0,
        table_count: 0,
        join_count: 0,
        cte_count: 0,
        compound_count: 0,
        referenced_tables: BTreeSet::new(),
    };

    let empty_ctes: BTreeMap<String, RelationCols> = BTreeMap::new();
    let empty_outer: Vec<RelationScope> = Vec::new();
    let _projected = ctx.validate_query(&query, &empty_ctes, &empty_outer, 0)?;

    // Emit canonical AST string (guarantees parser and SQLite receive the exact validated query,
    // eliminating comment/trailing-token parser discrepancies!).
    let normalized_sql = query.to_string();

    Ok(ValidatedSql {
        sql: normalized_sql,
        placeholder_count: ctx.placeholder_count,
        referenced_tables: ctx.referenced_tables,
    })
}

/// Column knowledge for a CTE or derived subquery.
#[derive(Debug, Clone)]
enum RelationCols {
    /// Exact lowercase column/alias set.
    Known(BTreeSet<String>),
}

/// A visible FROM table/CTE/derived alias in a single SELECT scope.
#[derive(Debug, Clone)]
struct RelationScope {
    alias: String,
    cols: RelationCols,
}

struct ValidationContext<'a> {
    authz: &'a AuthorizedSchema,
    limits: &'a SqlValidationLimits,
    placeholder_count: usize,
    table_count: usize,
    join_count: usize,
    cte_count: usize,
    compound_count: usize,
    referenced_tables: BTreeSet<String>,
}

impl ValidationContext<'_> {
    fn bump_depth(&self, depth: usize) -> Result<usize, SqlValidationError> {
        let next = depth.saturating_add(1);
        if next > self.limits.max_ast_depth {
            return Err(SqlValidationError::LimitExceeded {
                reason: format!("AST nesting depth exceeds {}", self.limits.max_ast_depth),
            });
        }
        Ok(next)
    }

    fn validate_query(
        &mut self,
        query: &Query,
        visible_ctes: &BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        depth: usize,
    ) -> Result<BTreeSet<String>, SqlValidationError> {
        let next_depth = self.bump_depth(depth)?;

        if !query.locks.is_empty()
            || query.for_clause.is_some()
            || query.settings.is_some()
            || query.format_clause.is_some()
            || query.fetch.is_some()
        {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "unsupported query clause modifier".to_owned(),
            });
        }

        let mut local_ctes = visible_ctes.clone();
        if let Some(with) = &query.with {
            self.validate_with(with, &mut local_ctes, outer_scopes, next_depth)?;
        }

        let projected =
            self.validate_set_expr(&query.body, &local_ctes, outer_scopes, next_depth)?;

        if let Some(order_by) = &query.order_by {
            if order_by.interpolate.is_some() {
                return Err(SqlValidationError::UnsupportedSyntax {
                    reason: "unsupported ORDER BY INTERPOLATE".to_owned(),
                });
            }
            for ord in &order_by.exprs {
                self.validate_order_by_expr(
                    ord,
                    &local_ctes,
                    outer_scopes,
                    &projected,
                    next_depth,
                )?;
            }
        }

        if let Some(limit) = &query.limit {
            self.validate_limit_offset_expr(limit)?;
        }
        if let Some(offset) = &query.offset {
            if offset.rows != sqlparser::ast::OffsetRows::None {
                return Err(SqlValidationError::UnsupportedSyntax {
                    reason: "unsupported OFFSET ROWS clause".to_owned(),
                });
            }
            self.validate_limit_offset_expr(&offset.value)?;
        }
        if !query.limit_by.is_empty() {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "LIMIT BY is not permitted".to_owned(),
            });
        }

        Ok(projected)
    }

    fn validate_with(
        &mut self,
        with: &With,
        local_ctes: &mut BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        depth: usize,
    ) -> Result<(), SqlValidationError> {
        if with.recursive {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "WITH RECURSIVE CTEs are not permitted".to_owned(),
            });
        }

        for cte in &with.cte_tables {
            self.cte_count = self.cte_count.saturating_add(1);
            if self.cte_count > self.limits.max_ctes {
                return Err(SqlValidationError::LimitExceeded {
                    reason: format!("CTE count exceeds {}", self.limits.max_ctes),
                });
            }
            if cte.from.is_some() || cte.materialized.is_some() {
                return Err(SqlValidationError::UnsupportedSyntax {
                    reason: "unsupported CTE modifier".to_owned(),
                });
            }
            let cte_name = cte.alias.name.value.to_ascii_lowercase();
            if cte_name.starts_with("sqlite_") {
                return Err(SqlValidationError::UnauthorizedTable { table: cte_name });
            }
            // Disallow shadowing an authorized physical table name to avoid ambiguity.
            if self.authz.is_authorized_table(&cte_name) {
                return Err(SqlValidationError::UnsupportedSyntax {
                    reason: format!("CTE '{cte_name}' must not shadow base table"),
                });
            }

            let mut cte_cols = self.validate_query(&cte.query, local_ctes, outer_scopes, depth)?;
            if !cte.alias.columns.is_empty() {
                cte_cols = cte
                    .alias
                    .columns
                    .iter()
                    .map(|c| c.name.value.to_ascii_lowercase())
                    .collect();
            }
            local_ctes.insert(cte_name, RelationCols::Known(cte_cols));
        }

        Ok(())
    }

    fn validate_set_expr(
        &mut self,
        body: &SetExpr,
        visible_ctes: &BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        depth: usize,
    ) -> Result<BTreeSet<String>, SqlValidationError> {
        let next_depth = self.bump_depth(depth)?;
        match body {
            SetExpr::Select(select) => {
                self.validate_select(select, visible_ctes, outer_scopes, next_depth)
            }
            SetExpr::Query(inner) => {
                self.validate_query(inner, visible_ctes, outer_scopes, next_depth)
            }
            SetExpr::SetOperation {
                op,
                set_quantifier,
                left,
                right,
            } => {
                self.compound_count = self.compound_count.saturating_add(1);
                if self.compound_count > self.limits.max_compound_branches {
                    return Err(SqlValidationError::LimitExceeded {
                        reason: format!(
                            "compound query branches exceed {}",
                            self.limits.max_compound_branches
                        ),
                    });
                }
                if !matches!(
                    op,
                    SetOperator::Union | SetOperator::Intersect | SetOperator::Except
                ) {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: format!("unsupported set operator {op}"),
                    });
                }
                if !matches!(
                    set_quantifier,
                    SetQuantifier::All | SetQuantifier::Distinct | SetQuantifier::None
                ) {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "unsupported set quantifier".to_owned(),
                    });
                }
                let left_cols =
                    self.validate_set_expr(left, visible_ctes, outer_scopes, next_depth)?;
                let _right_cols =
                    self.validate_set_expr(right, visible_ctes, outer_scopes, next_depth)?;
                Ok(left_cols)
            }
            _ => Err(SqlValidationError::UnsupportedSyntax {
                reason:
                    "only SELECT, parenthesized queries, and UNION/INTERSECT/EXCEPT are permitted"
                        .to_owned(),
            }),
        }
    }

    fn validate_select(
        &mut self,
        select: &Select,
        visible_ctes: &BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        depth: usize,
    ) -> Result<BTreeSet<String>, SqlValidationError> {
        if select.into.is_some()
            || select.top.is_some()
            || !select.cluster_by.is_empty()
            || !select.distribute_by.is_empty()
            || !select.sort_by.is_empty()
            || !select.lateral_views.is_empty()
            || select.qualify.is_some()
            || !select.named_window.is_empty()
            || select.prewhere.is_some()
            || select.value_table_mode.is_some()
            || select.connect_by.is_some()
        {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "unsupported SELECT modifier clause".to_owned(),
            });
        }

        // 1. Build lexical FROM scope first so every column reference is strictly checked.
        let mut local_scopes: Vec<RelationScope> = Vec::new();
        let mut join_on_exprs: Vec<&Expr> = Vec::new();
        for twj in &select.from {
            self.collect_table_with_joins(
                twj,
                visible_ctes,
                outer_scopes,
                &mut local_scopes,
                &mut join_on_exprs,
                depth,
            )?;
        }

        let mut combined_scopes = Vec::with_capacity(local_scopes.len() + outer_scopes.len());
        combined_scopes.extend(local_scopes.iter().cloned());
        combined_scopes.extend(outer_scopes.iter().cloned());

        // Validate JOIN ON predicates against local+outer scope.
        for on_expr in join_on_exprs {
            self.validate_expr(
                on_expr,
                visible_ctes,
                &combined_scopes,
                &BTreeSet::new(),
                depth,
            )?;
        }

        // 2. Validate projections and gather output aliases.
        let mut projected: BTreeSet<String> = BTreeSet::new();
        if select.projection.is_empty() {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "SELECT projection must not be empty".to_owned(),
            });
        }

        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr) => {
                    self.validate_expr(
                        expr,
                        visible_ctes,
                        &combined_scopes,
                        &BTreeSet::new(),
                        depth,
                    )?;
                    if let Some(name) = inferred_projection_name(expr) {
                        projected.insert(name);
                    }
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    let alias_lower = alias.value.to_ascii_lowercase();
                    if alias_lower.starts_with("sqlite_") {
                        return Err(SqlValidationError::UnauthorizedColumn {
                            column: alias_lower,
                        });
                    }
                    self.validate_expr(
                        expr,
                        visible_ctes,
                        &combined_scopes,
                        &BTreeSet::new(),
                        depth,
                    )?;
                    projected.insert(alias_lower);
                }
                SelectItem::Wildcard(_) => {
                    if local_scopes.is_empty() {
                        return Err(SqlValidationError::UnsupportedSyntax {
                            reason: "wildcard SELECT requires an authorized FROM table".to_owned(),
                        });
                    }
                    for rel in &local_scopes {
                        let RelationCols::Known(cols) = &rel.cols;
                        projected.extend(cols.iter().cloned());
                    }
                }
                SelectItem::QualifiedWildcard(name, _) => {
                    let qual = single_unqualified_name(name, "wildcard qualifier")?;
                    let Some(rel) = local_scopes.iter().find(|r| r.alias == qual) else {
                        return Err(SqlValidationError::UnauthorizedTable { table: qual });
                    };
                    let RelationCols::Known(cols) = &rel.cols;
                    projected.extend(cols.iter().cloned());
                }
            }
        }

        // 3. Validate WHERE, GROUP BY, HAVING.
        if let Some(selection) = &select.selection {
            self.validate_expr(
                selection,
                visible_ctes,
                &combined_scopes,
                &BTreeSet::new(),
                depth,
            )?;
        }

        match &select.group_by {
            GroupByExpr::Expressions(exprs, modifiers) => {
                if !modifiers.is_empty() {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "GROUP BY modifiers are not permitted".to_owned(),
                    });
                }
                for expr in exprs {
                    self.validate_expr(expr, visible_ctes, &combined_scopes, &projected, depth)?;
                }
            }
            GroupByExpr::All(_) => {
                return Err(SqlValidationError::UnsupportedSyntax {
                    reason: "GROUP BY ALL is not permitted".to_owned(),
                });
            }
        }

        if let Some(having) = &select.having {
            self.validate_expr(having, visible_ctes, &combined_scopes, &projected, depth)?;
        }

        Ok(projected)
    }

    fn collect_table_with_joins<'b>(
        &mut self,
        twj: &'b TableWithJoins,
        visible_ctes: &BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        local_scopes: &mut Vec<RelationScope>,
        join_on_exprs: &mut Vec<&'b Expr>,
        depth: usize,
    ) -> Result<(), SqlValidationError> {
        self.collect_table_factor(
            &twj.relation,
            visible_ctes,
            outer_scopes,
            local_scopes,
            join_on_exprs,
            depth,
        )?;

        for join in &twj.joins {
            self.join_count = self.join_count.saturating_add(1);
            if self.join_count > self.limits.max_joins {
                return Err(SqlValidationError::LimitExceeded {
                    reason: format!("join count exceeds {}", self.limits.max_joins),
                });
            }

            let constraint = match &join.join_operator {
                JoinOperator::Inner(c)
                | JoinOperator::LeftOuter(c)
                | JoinOperator::RightOuter(c)
                | JoinOperator::FullOuter(c) => Some(c),
                JoinOperator::CrossJoin => None,
                _ => {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "unsupported join operator (NATURAL/ASOF/SEMI/ANTI denied)"
                            .to_owned(),
                    });
                }
            };

            self.collect_table_factor(
                &join.relation,
                visible_ctes,
                outer_scopes,
                local_scopes,
                join_on_exprs,
                depth,
            )?;

            if let Some(c) = constraint {
                match c {
                    JoinConstraint::On(expr) => join_on_exprs.push(expr),
                    JoinConstraint::Using(cols) => {
                        for col_ident in cols {
                            let col_name = col_ident.value.to_ascii_lowercase();
                            let matches_count = local_scopes
                                .iter()
                                .filter(|r| match &r.cols {
                                    RelationCols::Known(cs) => cs.contains(&col_name),
                                })
                                .count();
                            if matches_count < 2 {
                                return Err(SqlValidationError::UnauthorizedColumn {
                                    column: col_name,
                                });
                            }
                        }
                    }
                    JoinConstraint::None => {}
                    JoinConstraint::Natural => {
                        return Err(SqlValidationError::UnsupportedSyntax {
                            reason: "NATURAL JOIN is not permitted".to_owned(),
                        });
                    }
                }
            }
        }

        Ok(())
    }

    fn collect_table_factor<'b>(
        &mut self,
        factor: &'b TableFactor,
        visible_ctes: &BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        local_scopes: &mut Vec<RelationScope>,
        join_on_exprs: &mut Vec<&'b Expr>,
        depth: usize,
    ) -> Result<(), SqlValidationError> {
        let next_depth = self.bump_depth(depth)?;
        match factor {
            TableFactor::Table {
                name,
                alias,
                args,
                with_hints,
                version,
                partitions,
                ..
            } => {
                if args.is_some()
                    || !with_hints.is_empty()
                    || version.is_some()
                    || !partitions.is_empty()
                {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "table-valued functions and table hints are not permitted"
                            .to_owned(),
                    });
                }

                self.table_count = self.table_count.saturating_add(1);
                if self.table_count > self.limits.max_tables {
                    return Err(SqlValidationError::LimitExceeded {
                        reason: format!("table reference count exceeds {}", self.limits.max_tables),
                    });
                }

                // Reject schema qualifiers (main.s1, temp.s1) and sqlite_* system tables!
                let tbl_name = single_unqualified_name(name, "table name")?;
                if tbl_name.starts_with("sqlite_") {
                    return Err(SqlValidationError::UnauthorizedTable { table: tbl_name });
                }

                let cols = if let Some(cte_cols) = visible_ctes.get(&tbl_name) {
                    cte_cols.clone()
                } else if let Some(base_cols) = self.authz.table_columns(&tbl_name) {
                    self.referenced_tables.insert(tbl_name.clone());
                    RelationCols::Known(base_cols.clone())
                } else {
                    return Err(SqlValidationError::UnauthorizedTable { table: tbl_name });
                };

                let effective_alias = alias
                    .as_ref()
                    .map_or(tbl_name, |a| a.name.value.to_ascii_lowercase());
                local_scopes.push(RelationScope {
                    alias: effective_alias,
                    cols,
                });
                Ok(())
            }
            TableFactor::Derived {
                lateral,
                subquery,
                alias,
            } => {
                if *lateral {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "LATERAL derived tables are not permitted".to_owned(),
                    });
                }
                let projected =
                    self.validate_query(subquery, visible_ctes, outer_scopes, next_depth)?;
                let mut cols = projected;
                let effective_alias = match alias {
                    Some(a) => {
                        if !a.columns.is_empty() {
                            cols = a
                                .columns
                                .iter()
                                .map(|c| c.name.value.to_ascii_lowercase())
                                .collect();
                        }
                        a.name.value.to_ascii_lowercase()
                    }
                    None => "__derived".to_owned(),
                };
                local_scopes.push(RelationScope {
                    alias: effective_alias,
                    cols: RelationCols::Known(cols),
                });
                Ok(())
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => self.collect_table_with_joins(
                table_with_joins,
                visible_ctes,
                outer_scopes,
                local_scopes,
                join_on_exprs,
                next_depth,
            ),
            _ => Err(SqlValidationError::UnsupportedSyntax {
                reason: "unsupported FROM relation variant".to_owned(),
            }),
        }
    }

    fn validate_order_by_expr(
        &mut self,
        ord: &OrderByExpr,
        visible_ctes: &BTreeMap<String, RelationCols>,
        outer_scopes: &[RelationScope],
        projected: &BTreeSet<String>,
        depth: usize,
    ) -> Result<(), SqlValidationError> {
        if ord.with_fill.is_some() {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "ORDER BY WITH FILL is not permitted".to_owned(),
            });
        }
        // Allow ordinal integer positions (e.g. `ORDER BY 1 ASC`).
        if let Expr::Value(Value::Number(raw, _)) = &ord.expr
            && raw.parse::<u64>().is_ok()
        {
            return Ok(());
        }
        self.validate_expr(&ord.expr, visible_ctes, outer_scopes, projected, depth)
    }

    fn validate_limit_offset_expr(&mut self, expr: &Expr) -> Result<(), SqlValidationError> {
        match expr {
            Expr::Value(Value::Number(raw, false)) if raw.parse::<u64>().is_ok() => Ok(()),
            Expr::Value(Value::Placeholder(ph)) => self.record_placeholder(ph),
            _ => Err(SqlValidationError::UnsupportedSyntax {
                reason: "LIMIT/OFFSET must be a non-negative integer literal or '?'".to_owned(),
            }),
        }
    }

    fn record_placeholder(&mut self, raw: &str) -> Result<(), SqlValidationError> {
        if raw != "?" {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: "only positional '?' placeholders are permitted".to_owned(),
            });
        }
        self.placeholder_count = self.placeholder_count.saturating_add(1);
        if self.placeholder_count > self.limits.max_placeholders {
            return Err(SqlValidationError::LimitExceeded {
                reason: format!("placeholder count exceeds {}", self.limits.max_placeholders),
            });
        }
        Ok(())
    }

    fn validate_expr(
        &mut self,
        expr: &Expr,
        visible_ctes: &BTreeMap<String, RelationCols>,
        scopes: &[RelationScope],
        projected_aliases: &BTreeSet<String>,
        depth: usize,
    ) -> Result<(), SqlValidationError> {
        let next_depth = self.bump_depth(depth)?;
        match expr {
            Expr::Identifier(ident) => {
                let name = ident.value.to_ascii_lowercase();
                if name.starts_with("sqlite_") {
                    return Err(SqlValidationError::UnauthorizedColumn { column: name });
                }
                if projected_aliases.contains(&name) {
                    return Ok(());
                }
                if scopes.iter().any(|s| match &s.cols {
                    RelationCols::Known(cols) => cols.contains(&name),
                }) {
                    return Ok(());
                }
                Err(SqlValidationError::UnauthorizedColumn { column: name })
            }
            Expr::CompoundIdentifier(parts) => {
                if parts.len() != 2 {
                    return Err(SqlValidationError::UnauthorizedColumn {
                        column: parts
                            .iter()
                            .map(|p| p.value.as_str())
                            .collect::<Vec<_>>()
                            .join("."),
                    });
                }
                let qual = parts[0].value.to_ascii_lowercase();
                let col = parts[1].value.to_ascii_lowercase();
                if qual.starts_with("sqlite_") || col.starts_with("sqlite_") {
                    return Err(SqlValidationError::UnauthorizedColumn {
                        column: format!("{qual}.{col}"),
                    });
                }
                let Some(rel) = scopes.iter().find(|s| s.alias == qual) else {
                    return Err(SqlValidationError::UnauthorizedTable { table: qual });
                };
                let RelationCols::Known(cols) = &rel.cols;
                if cols.contains(&col) {
                    Ok(())
                } else {
                    Err(SqlValidationError::UnauthorizedColumn {
                        column: format!("{qual}.{col}"),
                    })
                }
            }
            Expr::Value(val) => match val {
                Value::Number(_, _)
                | Value::SingleQuotedString(_)
                | Value::Boolean(_)
                | Value::Null => Ok(()),
                Value::Placeholder(ph) => self.record_placeholder(ph),
                _ => Err(SqlValidationError::UnsupportedSyntax {
                    reason: "unsupported literal type".to_owned(),
                }),
            },
            Expr::BinaryOp { left, op, right } => {
                if !matches!(
                    op,
                    BinaryOperator::Plus
                        | BinaryOperator::Minus
                        | BinaryOperator::Multiply
                        | BinaryOperator::Divide
                        | BinaryOperator::Modulo
                        | BinaryOperator::Eq
                        | BinaryOperator::NotEq
                        | BinaryOperator::Lt
                        | BinaryOperator::LtEq
                        | BinaryOperator::Gt
                        | BinaryOperator::GtEq
                        | BinaryOperator::And
                        | BinaryOperator::Or
                        | BinaryOperator::StringConcat
                ) {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: format!("unsupported binary operator '{op}'"),
                    });
                }
                self.validate_expr(left, visible_ctes, scopes, projected_aliases, next_depth)?;
                self.validate_expr(right, visible_ctes, scopes, projected_aliases, next_depth)
            }
            Expr::UnaryOp { op, expr } => {
                if !matches!(
                    op,
                    UnaryOperator::Plus | UnaryOperator::Minus | UnaryOperator::Not
                ) {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: format!("unsupported unary operator '{op}'"),
                    });
                }
                self.validate_expr(expr, visible_ctes, scopes, projected_aliases, next_depth)
            }
            Expr::Nested(inner)
            | Expr::IsNull(inner)
            | Expr::IsNotNull(inner)
            | Expr::IsTrue(inner)
            | Expr::IsFalse(inner)
            | Expr::IsNotTrue(inner)
            | Expr::IsNotFalse(inner) => {
                self.validate_expr(inner, visible_ctes, scopes, projected_aliases, next_depth)
            }
            Expr::Between {
                expr, low, high, ..
            } => {
                self.validate_expr(expr, visible_ctes, scopes, projected_aliases, next_depth)?;
                self.validate_expr(low, visible_ctes, scopes, projected_aliases, next_depth)?;
                self.validate_expr(high, visible_ctes, scopes, projected_aliases, next_depth)
            }
            Expr::InList { expr, list, .. } => {
                if list.len() > self.limits.max_in_list_items {
                    return Err(SqlValidationError::LimitExceeded {
                        reason: format!("IN list exceeds {} items", self.limits.max_in_list_items),
                    });
                }
                self.validate_expr(expr, visible_ctes, scopes, projected_aliases, next_depth)?;
                for item in list {
                    self.validate_expr(item, visible_ctes, scopes, projected_aliases, next_depth)?;
                }
                Ok(())
            }
            Expr::InSubquery { expr, subquery, .. } => {
                self.validate_expr(expr, visible_ctes, scopes, projected_aliases, next_depth)?;
                let _ = self.validate_query(subquery, visible_ctes, scopes, next_depth)?;
                Ok(())
            }
            Expr::Exists { subquery, .. } | Expr::Subquery(subquery) => {
                let _ = self.validate_query(subquery, visible_ctes, scopes, next_depth)?;
                Ok(())
            }
            Expr::Case {
                operand,
                conditions,
                results,
                else_result,
            } => {
                if let Some(op) = operand {
                    self.validate_expr(op, visible_ctes, scopes, projected_aliases, next_depth)?;
                }
                for cond in conditions {
                    self.validate_expr(cond, visible_ctes, scopes, projected_aliases, next_depth)?;
                }
                for res in results {
                    self.validate_expr(res, visible_ctes, scopes, projected_aliases, next_depth)?;
                }
                if let Some(el) = else_result {
                    self.validate_expr(el, visible_ctes, scopes, projected_aliases, next_depth)?;
                }
                Ok(())
            }
            Expr::Cast {
                kind,
                expr,
                data_type,
                ..
            } => {
                if !matches!(kind, CastKind::Cast) {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "only standard CAST(...) is permitted".to_owned(),
                    });
                }
                if !matches!(
                    data_type,
                    DataType::Integer(_)
                        | DataType::Int(_)
                        | DataType::BigInt(_)
                        | DataType::Real
                        | DataType::Float(_)
                        | DataType::Double
                        | DataType::Text
                        | DataType::Numeric(_)
                ) {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: format!("disallowed CAST target type '{data_type}'"),
                    });
                }
                self.validate_expr(expr, visible_ctes, scopes, projected_aliases, next_depth)
            }
            Expr::Like {
                expr,
                pattern,
                escape_char,
                ..
            } => {
                if escape_char.is_some() {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "custom LIKE ESCAPE is not permitted".to_owned(),
                    });
                }
                self.validate_expr(expr, visible_ctes, scopes, projected_aliases, next_depth)?;
                self.validate_expr(pattern, visible_ctes, scopes, projected_aliases, next_depth)
            }
            Expr::Function(func) => {
                self.validate_function(func, visible_ctes, scopes, projected_aliases, next_depth)
            }
            _ => Err(SqlValidationError::UnsupportedSyntax {
                reason: "disallowed or unknown SQL expression variant".to_owned(),
            }),
        }
    }

    fn validate_function(
        &mut self,
        func: &Function,
        visible_ctes: &BTreeMap<String, RelationCols>,
        scopes: &[RelationScope],
        projected_aliases: &BTreeSet<String>,
        depth: usize,
    ) -> Result<(), SqlValidationError> {
        // Must be unqualified single identifier (blocks schema.func(...)).
        let fn_name = single_unqualified_name(&func.name, "function name")?;
        if !is_allowed_function(&fn_name) {
            return Err(SqlValidationError::UnauthorizedFunction { function: fn_name });
        }
        if func.over.is_some()
            || !func.within_group.is_empty()
            || !matches!(func.parameters, FunctionArguments::None)
            || func.uses_odbc_syntax
        {
            return Err(SqlValidationError::UnsupportedSyntax {
                reason: format!("unsupported modifier on function '{fn_name}'"),
            });
        }

        if let Some(filter) = &func.filter {
            self.validate_expr(filter, visible_ctes, scopes, projected_aliases, depth)?;
        }

        match &func.args {
            FunctionArguments::None => Ok(()),
            FunctionArguments::List(arg_list) => {
                if !arg_list.clauses.is_empty() {
                    return Err(SqlValidationError::UnsupportedSyntax {
                        reason: "function argument clauses (e.g. ORDER BY inside aggregate) are not permitted".to_owned(),
                    });
                }
                if arg_list.args.len() > 8 {
                    return Err(SqlValidationError::LimitExceeded {
                        reason: "function argument count exceeds 8".to_owned(),
                    });
                }
                for arg in &arg_list.args {
                    match arg {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => {
                            self.validate_expr(e, visible_ctes, scopes, projected_aliases, depth)?;
                        }
                        FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => {
                            if fn_name != "count" {
                                return Err(SqlValidationError::UnsupportedSyntax {
                                    reason: format!(
                                        "wildcard argument only allowed in COUNT(), not {fn_name}"
                                    ),
                                });
                            }
                        }
                        _ => {
                            return Err(SqlValidationError::UnsupportedSyntax {
                                reason: "unsupported function argument syntax".to_owned(),
                            });
                        }
                    }
                }
                Ok(())
            }
            FunctionArguments::Subquery(_) => Err(SqlValidationError::UnsupportedSyntax {
                reason: "subquery function argument syntax is not permitted".to_owned(),
            }),
        }
    }
}

fn single_unqualified_name(name: &ObjectName, label: &str) -> Result<String, SqlValidationError> {
    if name.0.len() != 1 {
        return Err(SqlValidationError::UnauthorizedTable {
            table: format!("qualified {label} '{name}' is not permitted"),
        });
    }
    let ident: &Ident = &name.0[0];
    Ok(ident.value.to_ascii_lowercase())
}

fn inferred_projection_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Identifier(ident) => Some(ident.value.to_ascii_lowercase()),
        Expr::CompoundIdentifier(parts) => parts.last().map(|p| p.value.to_ascii_lowercase()),
        _ => None,
    }
}

fn statement_kind_label(stmt: &Statement) -> &'static str {
    match stmt {
        Statement::CreateTable { .. }
        | Statement::CreateIndex { .. }
        | Statement::CreateView { .. }
        | Statement::CreateTrigger { .. }
        | Statement::CreateVirtualTable { .. }
        | Statement::CreateSchema { .. }
        | Statement::CreateDatabase { .. }
        | Statement::CreateFunction { .. } => "DDL_CREATE",
        Statement::Drop { .. } => "DDL_DROP",
        Statement::AlterTable { .. } | Statement::AlterIndex { .. } => "DDL_ALTER",
        Statement::Truncate { .. } => "DDL_TRUNCATE",
        Statement::Insert { .. } => "DML_INSERT",
        Statement::Update { .. } => "DML_UPDATE",
        Statement::Delete { .. } => "DML_DELETE",
        Statement::Merge { .. } => "DML_MERGE",
        Statement::Pragma { .. } => "PRAGMA",
        Statement::AttachDatabase { .. } => "ATTACH",
        Statement::StartTransaction { .. }
        | Statement::Commit { .. }
        | Statement::Rollback { .. }
        | Statement::Savepoint { .. }
        | Statement::ReleaseSavepoint { .. } => "TRANSACTION",
        Statement::Analyze { .. } => "ANALYZE",
        Statement::Explain { .. } => "EXPLAIN",
        _ => "DISALLOWED_STATEMENT",
    }
}
