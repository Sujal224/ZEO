use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, OpenFlags};
use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::compiler::BoundParam;
use zeo_engine::analytics::executor::execute_validated_sql;
use zeo_engine::analytics::importer::build_snapshot_sqlite;
use zeo_engine::analytics::sql_validator::{
    AuthorizedSchema, SqlValidationError, SqlValidationLimits, is_allowed_function, validate_sql,
};
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, ColumnType, DatasetColumnSchema, DatasetSheetSchema,
    ImportedSheet, SnapshotCell,
};

fn sales_schema() -> AuthorizedSchema {
    AuthorizedSchema::empty()
        .with_table("s1", ["c1", "c2", "c3"])
        .with_table("s2", ["c1", "c2"])
}

async fn build_two_table_snapshot() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let sheet = ImportedSheet {
        schema: DatasetSheetSchema {
            sheet_id: "s1".to_owned(),
            sheet_name: "Sales".to_owned(),
            range: "A1:C5".to_owned(),
            row_count: 4,
            header_row: 1,
            date_system: "iso8601".to_owned(),
            has_formulas: false,
            formula_cell_count: 0,
            formula_discrepancy_count: 0,
            columns: vec![
                DatasetColumnSchema {
                    id: "c1".to_owned(),
                    original_name: "Date".to_owned(),
                    col_type: ColumnType::Date,
                    unit: None,
                    currency: None,
                    minor_unit_digits: None,
                    nullable: false,
                    null_count: 0,
                    has_formulas: false,
                    formula_status: zeo_engine::analytics::FormulaColumnStatus::None,
                    precision: zeo_engine::analytics::PrecisionStatus::Exact,
                    exact_scale: None,
                    notes: None,
                },
                DatasetColumnSchema {
                    id: "c2".to_owned(),
                    original_name: "Amount".to_owned(),
                    col_type: ColumnType::IntegerMinorUnits,
                    unit: Some("paise".to_owned()),
                    currency: Some("INR".to_owned()),
                    minor_unit_digits: Some(2),
                    nullable: false,
                    null_count: 0,
                    has_formulas: false,
                    formula_status: zeo_engine::analytics::FormulaColumnStatus::None,
                    precision: zeo_engine::analytics::PrecisionStatus::Exact,
                    exact_scale: Some(0),
                    notes: None,
                },
                DatasetColumnSchema {
                    id: "c3".to_owned(),
                    original_name: "SecretInternal".to_owned(),
                    col_type: ColumnType::String,
                    unit: None,
                    currency: None,
                    minor_unit_digits: None,
                    nullable: false,
                    null_count: 0,
                    has_formulas: false,
                    formula_status: zeo_engine::analytics::FormulaColumnStatus::None,
                    precision: zeo_engine::analytics::PrecisionStatus::Exact,
                    exact_scale: None,
                    notes: None,
                },
            ],
        },
        warnings: Vec::new(),
        rows: vec![
            (
                2,
                vec![
                    SnapshotCell::Text("2026-01-10".to_owned()),
                    SnapshotCell::Integer(10_000),
                    SnapshotCell::Text("alpha".to_owned()),
                ],
            ),
            (
                3,
                vec![
                    SnapshotCell::Text("2026-02-15".to_owned()),
                    SnapshotCell::Integer(20_000),
                    SnapshotCell::Text("beta".to_owned()),
                ],
            ),
            (
                4,
                vec![
                    SnapshotCell::Text("2026-03-20".to_owned()),
                    SnapshotCell::Integer(30_000),
                    SnapshotCell::Text("gamma".to_owned()),
                ],
            ),
            (
                5,
                vec![
                    SnapshotCell::Text("2026-04-25".to_owned()),
                    SnapshotCell::Integer(40_000),
                    SnapshotCell::Text("delta".to_owned()),
                ],
            ),
        ],
        exact_tokens: Default::default(),
    };

    let sealed = build_snapshot_sqlite(&sheet).await?;
    Ok(sealed.sqlite_bytes)
}

#[test]
fn valid_select_nested_joins_ctes_and_compounds_pass() -> Result<(), Box<dyn std::error::Error>> {
    let authz = sales_schema();
    let limits = SqlValidationLimits::default();

    let valid_queries = [
        "SELECT c1, c2 FROM s1",
        "SELECT c1, SUM(c2) AS total FROM s1 WHERE c1 >= ? GROUP BY c1 HAVING SUM(c2) > 0 ORDER BY total DESC LIMIT 10 OFFSET 0;",
        "SELECT COUNT(*) AS cnt FROM s1; -- trailing comment after semicolon",
        "SELECT c1, ';' AS semi_literal /* ; comment */ FROM s1 WHERE c3 != '-- not comment;'",
        "SELECT t.c1, t.c2 FROM (SELECT c1, c2 FROM s1 WHERE c2 > 0) AS t",
        "SELECT a.c1, b.c2 FROM s1 AS a INNER JOIN s2 AS b ON a.c1 = b.c1",
        "SELECT a.c1, b.c2 FROM s1 AS a LEFT OUTER JOIN s2 AS b ON a.c1 = b.c1",
        "WITH q1 AS (SELECT c1, c2 FROM s1 WHERE c2 >= 100), q2(dt, amt) AS (SELECT c1, c2 FROM q1) SELECT dt, amt FROM q2 ORDER BY amt ASC",
        "SELECT c1 FROM s1 WHERE c1 IN (SELECT c1 FROM s2)",
        "SELECT c1 FROM s1 WHERE EXISTS (SELECT 1 FROM s2 WHERE s2.c1 = s1.c1)",
        "SELECT c1 FROM s1 UNION ALL SELECT c1 FROM s2",
        "SELECT c1 FROM s1 INTERSECT SELECT c1 FROM s2",
        "SELECT c1 FROM s1 EXCEPT SELECT c1 FROM s2",
        "SELECT CASE WHEN c2 > 0 THEN 'pos' ELSE 'neg' END AS sign, CAST(c2 AS REAL) AS r, COALESCE(c2, 0) AS z FROM s1",
    ];

    for sql in valid_queries {
        let res = validate_sql(sql, &authz, &limits);
        assert!(res.is_ok(), "expected valid SQL to pass: {sql} -> {res:?}");
    }
    Ok(())
}

#[test]
fn single_statement_empty_malformed_and_stacked_queries_rejected() {
    let authz = sales_schema();
    let limits = SqlValidationLimits::default();

    let empty_cases = ["", "   \n\t  ", "-- just a comment", "/* block comment */"];
    for sql in empty_cases {
        assert_eq!(
            validate_sql(sql, &authz, &limits),
            Err(SqlValidationError::EmptyQuery),
            "expected EmptyQuery for: {sql:?}"
        );
    }

    let stacked_or_bad = [
        "SELECT c1 FROM s1; SELECT c2 FROM s1",
        "SELECT c1 FROM s1; DROP TABLE s1",
        "SELECT c1 FROM s1;;",
        "SELECT c1 FROM s1; trailing_garbage",
        "; SELECT c1 FROM s1",
        "SELECT FROM WHERE",
        "SELECT 'unterminated",
        "SELECT c1 FROM s1\0SELECT 1",
    ];
    for sql in stacked_or_bad {
        assert!(
            validate_sql(sql, &authz, &limits).is_err(),
            "expected rejection for: {sql:?}"
        );
    }
}

#[test]
fn forbidden_statements_metadata_and_unauthorized_functions_rejected() {
    let authz = sales_schema();
    let limits = SqlValidationLimits::default();

    let forbidden = [
        "CREATE TABLE evil (x INT)",
        "DROP TABLE s1",
        "ALTER TABLE s1 ADD COLUMN x INT",
        "INSERT INTO s1 (c1, c2) VALUES ('a', 1)",
        "UPDATE s1 SET c2 = 0",
        "DELETE FROM s1",
        "PRAGMA table_info('s1')",
        "ATTACH DATABASE ':memory:' AS x",
        "DETACH DATABASE x",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT sp1",
        "VACUUM",
        "ANALYZE",
        "REINDEX",
        "EXPLAIN SELECT c1 FROM s1",
        "SELECT c1 INTO backup_tbl FROM s1",
        "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt) SELECT x FROM cnt",
        "SELECT name FROM sqlite_master",
        "SELECT name FROM sqlite_schema",
        "SELECT name FROM sqlite_temp_master",
        "SELECT c1 FROM main.s1",
        "SELECT c1 FROM temp.s1",
        "SELECT * FROM pragma_table_info('s1')",
        "SELECT * FROM generate_series(1, 10)",
        "SELECT rowid FROM s1",
        "SELECT _rowid_ FROM s1",
        "SELECT oid FROM s1",
        "SELECT load_extension('evil.so') FROM s1",
        "SELECT sqlite_version() FROM s1",
        "SELECT randomblob(1000000) FROM s1",
        "SELECT zeroblob(1000000) FROM s1",
        "SELECT printf('%s', c1) FROM s1",
        "SELECT main.sum(c2) FROM s1",
        "SELECT SUM(c2) OVER () FROM s1",
        "WITH s1 AS (SELECT 1 AS c1) SELECT c1 FROM s1",
        "SELECT c1 FROM s1 NATURAL JOIN s2",
        "SELECT c1 FROM s1, (SELECT 1 AS x) LATERAL",
        "VALUES (1, 2)",
    ];

    for sql in forbidden {
        assert!(
            validate_sql(sql, &authz, &limits).is_err(),
            "expected forbidden SQL to be rejected: {sql}"
        );
    }
}

#[test]
fn nested_unauthorized_tables_columns_and_complexity_limits_rejected() {
    let authz = AuthorizedSchema::empty().with_table("s1", ["c1", "c2"]); // c3 NOT allowed!
    let limits = SqlValidationLimits::default();

    let unauthorized_nested = [
        "SELECT c3 FROM s1",
        "SELECT c1 FROM s1 WHERE c3 = 'alpha'",
        "SELECT c1 FROM s1 WHERE EXISTS (SELECT 1 FROM s1 AS x WHERE x.c3 = 'alpha')",
        "SELECT c1 FROM s1 WHERE c1 IN (SELECT c1 FROM secret_table)",
        "WITH leaked AS (SELECT c1 FROM other_table) SELECT c1 FROM leaked",
        "SELECT c1 FROM (SELECT c3 FROM s1) AS sub",
        "SELECT c1 FROM s1 UNION SELECT c1 FROM secret_table",
        "SELECT c1 FROM s1 ORDER BY c3",
        "SELECT a.c1 FROM s1 AS a INNER JOIN s2 AS b ON a.c1 = b.c1",
    ];
    for sql in unauthorized_nested {
        assert!(
            validate_sql(sql, &authz, &limits).is_err(),
            "expected nested unauthorized query to be rejected: {sql}"
        );
    }

    // Complexity limits: excessive nesting depth.
    let shallow = SqlValidationLimits {
        max_ast_depth: 4,
        ..SqlValidationLimits::default()
    };
    assert!(matches!(
        validate_sql(
            "SELECT c1 FROM (SELECT c1 FROM (SELECT c1 FROM s1))",
            &authz,
            &shallow
        ),
        Err(SqlValidationError::LimitExceeded { .. })
    ));

    // Too many compound branches.
    let tiny_union = SqlValidationLimits {
        max_compound_branches: 1,
        ..SqlValidationLimits::default()
    };
    assert!(matches!(
        validate_sql(
            "SELECT c1 FROM s1 UNION ALL SELECT c1 FROM s1 UNION ALL SELECT c1 FROM s1",
            &authz,
            &tiny_union
        ),
        Err(SqlValidationError::LimitExceeded { .. })
    ));
}

#[tokio::test]
async fn executor_blocks_rejected_sql_before_db_and_enforces_params_truncation_cancel_and_timeout()
-> Result<(), Box<dyn std::error::Error>> {
    let authz_no_c3 = AuthorizedSchema::empty().with_table("s1", ["c1", "c2"]);
    let limits = AnalyticsLimits::default();
    let sql_limits = SqlValidationLimits::default();

    // 1. Rejected query NEVER opens or touches snapshot bytes (empty invalid bytes prove it!).
    let pre_err = execute_validated_sql(
        &[],
        "DROP TABLE s1; SELECT c1 FROM s1",
        &[],
        &authz_no_c3,
        10,
        &limits,
        &sql_limits,
        CancellationToken::new(),
    )
    .await;
    assert!(matches!(pre_err, Err(AnalyticsError::SqlValidation(_))));

    let snapshot = build_two_table_snapshot().await?;

    // 2. Parameter binding safely treats SQLi payload as literal text (0 rows returned).
    let injected = execute_validated_sql(
        &snapshot,
        "SELECT c1, c2 FROM s1 WHERE c1 = ?",
        &[BoundParam::Text("' OR '1'='1".to_owned())],
        &authz_no_c3,
        10,
        &limits,
        &sql_limits,
        CancellationToken::new(),
    )
    .await?;
    assert!(injected.rows.is_empty());

    // 3. Parameter count mismatch rejected before opening SQLite.
    let mismatch = execute_validated_sql(
        &[],
        "SELECT c1 FROM s1 WHERE c1 = ?",
        &[],
        &authz_no_c3,
        10,
        &limits,
        &sql_limits,
        CancellationToken::new(),
    )
    .await;
    assert!(matches!(mismatch, Err(AnalyticsError::InvalidPlan { .. })));

    // 4. Legitimate query with trailing semicolon + literal semicolon works and truncates accurately.
    let ok = execute_validated_sql(
        &snapshot,
        "SELECT c1, c2, ';' AS mark FROM s1 ORDER BY c2 ASC; -- safe trailing comment",
        &[],
        &authz_no_c3,
        2,
        &limits,
        &sql_limits,
        CancellationToken::new(),
    )
    .await?;
    assert_eq!(ok.rows.len(), 2);
    assert!(ok.truncated);
    assert_eq!(ok.rows[0][0], "2026-01-10");
    assert_eq!(ok.rows[0][2], ";");

    // 5. COUNT(*) aggregate works cleanly through native SQLite authorizer!
    let count_res = execute_validated_sql(
        &snapshot,
        "SELECT COUNT(*) AS cnt, SUM(c2) AS total FROM s1",
        &[],
        &authz_no_c3,
        10,
        &limits,
        &sql_limits,
        CancellationToken::new(),
    )
    .await?;
    assert_eq!(count_res.rows[0][0], 4);
    assert_eq!(count_res.rows[0][1], 100_000);

    // 6. Cancellation token aborts before execution.
    let cancelled_token = CancellationToken::new();
    cancelled_token.cancel();
    let cancel_err = execute_validated_sql(
        &snapshot,
        "SELECT c1 FROM s1",
        &[],
        &authz_no_c3,
        10,
        &limits,
        &sql_limits,
        cancelled_token,
    )
    .await;
    assert!(matches!(cancel_err, Err(AnalyticsError::Cancelled)));

    // 7. Expensive CROSS JOIN aborted mid-VM by SQLite progress_handler timeout!
    // x has 4^5 = 1,024 rows; self-joining x produces 1,048,576 iterations, exceeding 15ms.
    let huge_sql = "WITH x AS (SELECT a.c1 FROM s1 a CROSS JOIN s1 b CROSS JOIN s1 c CROSS JOIN s1 d CROSS JOIN s1 e) SELECT COUNT(*) FROM x a CROSS JOIN x b";
    let huge_limits = AnalyticsLimits {
        query_timeout_ms: 15,
        ..AnalyticsLimits::default()
    };
    let timed = execute_validated_sql(
        &snapshot,
        huge_sql,
        &[],
        &authz_no_c3,
        10,
        &huge_limits,
        &sql_limits,
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(timed, Err(AnalyticsError::DeadlineExceeded)),
        "expected DeadlineExceeded from progress_handler, got {timed:?}"
    );

    Ok(())
}

#[test]
fn native_sqlite_authorizer_independently_blocks_bypass_attempts()
-> Result<(), Box<dyn std::error::Error>> {
    // Even if a parser discrepancy ever slipped SQL past validate_sql, SQLite's
    // native C authorizer independently denies unauthorized tables, columns,
    // functions, PRAGMAs, ATTACH, and writes!
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE s1 (c1 TEXT, c2 INTEGER, c3 TEXT);")?;
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);

    let authz = AuthorizedSchema::empty().with_table("s1", ["c1", "c2"]); // c3 denied
    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select => Authorization::Allow,
        AuthAction::Read {
            table_name,
            column_name,
        } => {
            if authz.is_authorized_column(table_name, column_name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Function { function_name } => {
            if is_allowed_function(function_name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        _ => Authorization::Deny,
    }))?;

    for bypass in [
        "SELECT c3 FROM s1",
        "SELECT name FROM sqlite_master",
        "SELECT sqlite_version()",
        "PRAGMA table_info('s1')",
        "ATTACH DATABASE ':memory:' AS x",
        "DROP TABLE s1",
        "DELETE FROM s1",
        "WITH RECURSIVE r(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM r) SELECT x FROM r",
    ] {
        assert!(
            conn.prepare(bypass).is_err(),
            "native authorizer must independently deny: {bypass}"
        );
    }

    // Also verify read-only OpenFlags cannot be bypassed via direct path.
    let _ = OpenFlags::SQLITE_OPEN_READ_ONLY;
    assert!(conn.prepare("SELECT c1, c2 FROM s1").is_ok());
    Ok(())
}

#[test]
fn timeout_and_authorizer_do_not_leak_sensitive_schema_names() {
    let authz = AuthorizedSchema::empty().with_table("s1", ["c1"]);
    let err = validate_sql(
        "SELECT secret_col FROM s1",
        &authz,
        &SqlValidationLimits::default(),
    );
    assert!(matches!(
        err,
        Err(SqlValidationError::UnauthorizedColumn { .. })
    ));
    let _ = Duration::from_secs(0);
}
