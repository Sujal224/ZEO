use std::collections::BTreeMap;
use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use zeo_engine::analytics::calculation::dates::{
    ExcelDateError, civil_from_days, days_from_civil, excel_serial_to_iso_date_checked,
    format_days, parse_iso_date_days, parse_iso_datetime_days, parse_strict_iso_date,
};
use zeo_engine::analytics::calculation::values::{
    ExactDecimal, ExactRational, ExactValue, NullReason, PrecisionStatus, UndefinedReason,
    ValueError,
};
use zeo_engine::analytics::importer::{import_workbook_csv, import_workbook_xlsx};
use zeo_engine::analytics::workbook::{
    EXACT_TOKENS_TABLE, build_workbook_snapshot_sqlite, read_exact_tokens, verify_workbook_snapshot,
};
use zeo_engine::analytics::{AnalyticsLimits, ColumnType, DatasetColumnSchema};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Synthetic Section 7 Products CSV (`p1..p4`).
pub const SECTION7_PRODUCTS_CSV: &str = "\
sku,category,unit_cost_inr
p1,Alpha,40
p2,Alpha,30
p3,Beta,20
p4,Gamma,50
";

/// Synthetic Section 7 Case A Orders CSV (`A1..A5`).
pub const SECTION7_CASE_A_ORDERS_CSV: &str = "\
order_id,sku,units,net_inr,status
A1,p1,3,300,Delivered
A2,p2,2,120,Delivered
A3,p3,2,200,Delivered
A4,p4,2,150,Delivered
A5,p4,1,999,Cancelled
";

/// Synthetic Section 7 Case B Orders CSV (`B1..B10`).
pub const SECTION7_CASE_B_ORDERS_CSV: &str = "\
order_id,order_date,city,sku,units,net_inr,status
B1,2026-07-01,East,p2,1,55,Delivered
B2,2026-07-07,East,p3,1,60,Delivered
B3,2026-07-08,East,p1,1,120,Delivered
B4,2026-07-11,East,p2,2,90,Delivered
B5,2026-07-14,East,p3,1,90,Delivered
B6,2026-07-01,West,p4,1,220,Delivered
B7,2026-09-30,West,p4,1,200,Delivered
B8,2026-07-12,West,p1,1,999,Cancelled
B9,2026-06-30,East,p1,1,999,Delivered
B10,2026-10-01,West,p1,1,999,Delivered
";

fn product_costs() -> BTreeMap<&'static str, (&'static str, i128)> {
    BTreeMap::from([
        ("p1", ("Alpha", 40)),
        ("p2", ("Alpha", 30)),
        ("p3", ("Beta", 20)),
        ("p4", ("Gamma", 50)),
    ])
}

#[test]
fn exact_decimal_arithmetic_parsing_and_rounding() -> TestResult {
    let d1 = ExactDecimal::parse("0.1")?;
    let d2 = ExactDecimal::parse("0.2")?;
    let sum = d1.checked_add(d2)?;
    assert_eq!(sum.to_canonical_string(), "0.3");
    assert_eq!(sum, ExactDecimal::parse("+0.3000")?);

    // Scientific notation and normalization.
    assert_eq!(
        ExactDecimal::parse("1.2300e+2")?.to_canonical_string(),
        "123"
    );
    assert_eq!(ExactDecimal::parse("5e-4")?.to_canonical_string(), "0.0005");
    assert_eq!(ExactDecimal::parse("-0.000")?.to_canonical_string(), "0");

    // Large decimal exceeding IEEE-754 f64 significand precision.
    let big = ExactDecimal::parse("123456789012345678.90")?;
    assert_eq!(big.to_canonical_string(), "123456789012345678.9");
    let big_plus = big.checked_add(ExactDecimal::parse("0.10")?)?;
    assert_eq!(big_plus.to_canonical_string(), "123456789012345679");

    // Multiplication normalizes trailing zeros before checking MAX_EXACT_SCALE.
    let p =
        ExactDecimal::parse("0.000000001")?.checked_mul(ExactDecimal::parse("0.0000000010")?)?;
    assert_eq!(p.to_canonical_string(), "0.000000000000000001");
    assert_eq!(p.scale, 18);
    assert_eq!(
        ExactDecimal::parse("0.0000000001")?.checked_mul(ExactDecimal::parse("0.0000000010")?),
        Err(ValueError::ScaleExceeded)
    );

    // Invalid tokens and bounds.
    for bad in [
        "",
        " ",
        "NaN",
        "inf",
        "-Infinity",
        "1..2",
        "abc",
        "1e",
        "1.0e31",
    ] {
        assert!(
            ExactDecimal::parse(bad).is_err(),
            "expected error for {bad:?}"
        );
    }
    assert_eq!(
        ExactDecimal::parse("0.1234567890123456789"),
        Err(ValueError::ScaleExceeded)
    );
    let too_long = "1".repeat(65);
    assert_eq!(
        ExactDecimal::parse(&too_long),
        Err(ValueError::InvalidDecimal)
    );

    // Ties away from zero rounding for display.
    assert_eq!(ExactDecimal::parse("2.5")?.format_rounded(0)?, "3");
    assert_eq!(ExactDecimal::parse("-2.5")?.format_rounded(0)?, "-3");
    assert_eq!(ExactDecimal::parse("0.005")?.format_rounded(2)?, "0.01");
    assert_eq!(ExactDecimal::parse("-0.005")?.format_rounded(2)?, "-0.01");
    assert_eq!(ExactDecimal::parse("-0.0001")?.format_rounded(2)?, "0.00");

    // Explicit typed non-value markers remain distinct from zero.
    assert_ne!(ExactValue::Int(0), ExactValue::Missing(NullReason::Blank));
    assert_ne!(
        ExactValue::Int(0),
        ExactValue::Undefined(UndefinedReason::ZeroDenominator)
    );
    Ok(())
}

#[test]
fn section7_case_a_exact_rationals() -> TestResult {
    let costs = product_costs();
    // (order_id, sku, units, net, status)
    let orders = [
        ("A1", "p1", 3_i128, 300_i128, "Delivered"),
        ("A2", "p2", 2, 120, "Delivered"),
        ("A3", "p3", 2, 200, "Delivered"),
        ("A4", "p4", 2, 150, "Delivered"),
        ("A5", "p4", 1, 999, "Cancelled"),
    ];

    let mut by_cat: BTreeMap<&str, (i128, i128)> = BTreeMap::new();
    let mut eligible_orders = 0usize;
    for &(_id, sku, units, net, status) in &orders {
        if status != "Delivered" {
            continue;
        }
        let Some(&(category, unit_cost)) = costs.get(sku) else {
            return Err("missing SKU in fixture".into());
        };
        eligible_orders += 1;
        let entry = by_cat.entry(category).or_insert((0, 0));
        entry.0 += net;
        entry.1 += units * unit_cost;
    }
    assert_eq!(eligible_orders, 4);

    let total_rev: i128 = by_cat.values().map(|v| v.0).sum();
    let total_cost: i128 = by_cat.values().map(|v| v.1).sum();
    let total_profit = total_rev - total_cost;
    assert_eq!((total_rev, total_cost, total_profit), (770, 320, 450));

    let total_profit_r = ExactRational::from_i128(total_profit);
    let mut share_sum = ExactRational::ZERO;
    let mut best_profit: Option<(&str, i128)> = None;
    let mut best_margin: Option<(&str, ExactRational)> = None;

    for (&cat, &(rev, cost)) in &by_cat {
        let profit = rev - cost;
        let margin = ExactRational::new(profit, rev)?;
        let share = ExactRational::new(profit, total_profit)?;
        share_sum = share_sum.checked_add(share)?;

        match cat {
            "Alpha" => {
                assert_eq!((rev, cost, profit), (420, 180, 240));
                assert_eq!(margin.to_fraction_string(), "4/7");
                assert_eq!(margin.format_percent(2)?, "57.14%");
                assert_eq!(share.to_fraction_string(), "8/15");
                assert_eq!(share.format_percent(2)?, "53.33%");
            }
            "Beta" => {
                assert_eq!((rev, cost, profit), (200, 40, 160));
                assert_eq!(margin.to_fraction_string(), "4/5");
                assert_eq!(margin.format_percent(2)?, "80.00%");
                assert_eq!(share.to_fraction_string(), "16/45");
                assert_eq!(share.format_percent(2)?, "35.56%");
            }
            "Gamma" => {
                assert_eq!((rev, cost, profit), (150, 100, 50));
                assert_eq!(margin.to_fraction_string(), "1/3");
                assert_eq!(margin.format_percent(2)?, "33.33%");
                assert_eq!(share.to_fraction_string(), "1/9");
                assert_eq!(share.format_percent(2)?, "11.11%");
            }
            other => return Err(format!("unexpected category {other}").into()),
        }

        if best_profit.is_none_or(|(_, p)| profit > p) {
            best_profit = Some((cat, profit));
        }
        if best_margin.is_none_or(|(_, m)| m.checked_cmp(margin).is_ok_and(|o| o.is_lt())) {
            best_margin = Some((cat, margin));
        }
    }

    assert_eq!(share_sum, ExactRational::ONE);
    assert_eq!(total_profit_r.num(), 450);
    assert_eq!(best_profit.map(|v| v.0), Some("Alpha"));
    assert_eq!(best_margin.map(|v| v.0), Some("Beta"));
    assert_eq!(
        ExactRational::ONE.checked_div(ExactRational::ZERO),
        Err(ValueError::ZeroDenominator)
    );
    Ok(())
}

#[test]
fn section7_case_b_independent_windows_and_exact_parity() -> TestResult {
    let costs = product_costs();
    // (order_id, date, city, sku, units, net, status)
    let raw_orders = [
        (
            "B1",
            "2026-07-01",
            "East",
            "p2",
            1_i128,
            55_i128,
            "Delivered",
        ),
        ("B2", "2026-07-07", "East", "p3", 1, 60, "Delivered"),
        ("B3", "2026-07-08", "East", "p1", 1, 120, "Delivered"),
        ("B4", "2026-07-11", "East", "p2", 2, 90, "Delivered"),
        ("B5", "2026-07-14", "East", "p3", 1, 90, "Delivered"),
        ("B6", "2026-07-01", "West", "p4", 1, 220, "Delivered"),
        ("B7", "2026-09-30", "West", "p4", 1, 200, "Delivered"),
        ("B8", "2026-07-12", "West", "p1", 1, 999, "Cancelled"),
        ("B9", "2026-06-30", "East", "p1", 1, 999, "Delivered"),
        ("B10", "2026-10-01", "West", "p1", 1, 999, "Delivered"),
    ];

    let start = parse_iso_date_days("2026-07-01").ok_or("bad start")?;
    let end_excl = parse_iso_date_days("2026-10-01").ok_or("bad end")?;
    let total_days = end_excl - start;
    assert_eq!(total_days, 92);

    let mut eligible: Vec<(i64, &str, i128, i128)> = Vec::new();
    for &(_id, date_s, city, sku, units, net, status) in &raw_orders {
        if status != "Delivered" {
            continue;
        }
        let d = parse_iso_date_days(date_s).ok_or("bad order date")?;
        if d < start || d >= end_excl {
            continue;
        }
        let Some(&(_cat, unit_cost)) = costs.get(sku) else {
            return Err("missing SKU".into());
        };
        eligible.push((d, city, net, units * unit_cost));
    }
    assert_eq!(eligible.len(), 7);

    let cities = ["East", "West"];
    let width = 7_i64;
    let mut total_windows = 0usize;
    let mut empty_windows = 0usize;
    let mut best_by_city: BTreeMap<&str, (i64, i128, i128, i128)> = BTreeMap::new();
    let mut global_best: Option<(&str, i64, usize, i128, i128, i128)> = None;

    for city in cities {
        // Implementation 2: dense daily buckets + rolling window sum.
        let n_days = usize::try_from(total_days)?;
        let mut daily = vec![(0usize, 0_i128, 0_i128); n_days];
        for &(d, c, rev, cost) in &eligible {
            if c == city {
                let idx = usize::try_from(d - start)?;
                daily[idx].0 += 1;
                daily[idx].1 += rev;
                daily[idx].2 += cost;
            }
        }

        let mut rolling = (0usize, 0_i128, 0_i128);
        for d in &daily[..usize::try_from(width)?] {
            rolling.0 += d.0;
            rolling.1 += d.1;
            rolling.2 += d.2;
        }

        let starts_count = usize::try_from(total_days - width + 1)?;
        assert_eq!(starts_count, 86);

        for offset in 0..starts_count {
            if offset > 0 {
                let drop_b = daily[offset - 1];
                let add_b = daily[offset + usize::try_from(width)? - 1];
                rolling.0 = rolling.0 - drop_b.0 + add_b.0;
                rolling.1 = rolling.1 - drop_b.1 + add_b.1;
                rolling.2 = rolling.2 - drop_b.2 + add_b.2;
            }

            let win_start = start + i64::try_from(offset)?;
            // Implementation 1: independent direct raw row filter.
            let mut direct = (0usize, 0_i128, 0_i128);
            for &(d, c, rev, cost) in &eligible {
                if c == city && d >= win_start && d < win_start + width {
                    direct.0 += 1;
                    direct.1 += rev;
                    direct.2 += cost;
                }
            }

            assert_eq!(
                rolling,
                direct,
                "rolling mismatch for {city} starting {}",
                format_days(win_start)
            );
            total_windows += 1;
            if direct.0 == 0 {
                empty_windows += 1;
            }

            let profit = direct.1 - direct.2;
            if best_by_city
                .get(city)
                .is_none_or(|&(_, _, _, p)| profit > p)
            {
                best_by_city.insert(city, (win_start, direct.1, direct.2, profit));
            }
            if global_best.is_none_or(|(_, _, _, _, _, p)| profit > p) {
                global_best = Some((city, win_start, direct.0, direct.1, direct.2, profit));
            }
        }
    }

    assert_eq!(total_windows, 172);
    assert_eq!(empty_windows, 156);

    let Some((win_city, win_start, win_orders, win_rev, win_cost, win_profit)) = global_best else {
        return Err("missing winner".into());
    };
    assert_eq!(win_city, "East");
    assert_eq!(format_days(win_start), "2026-07-08");
    assert_eq!(format_days(win_start + width - 1), "2026-07-14");
    assert_eq!(
        (win_orders, win_rev, win_cost, win_profit),
        (3, 300, 120, 180)
    );
    assert_eq!(
        best_by_city.get("West").map(|v| (format_days(v.0), v.3)),
        Some(("2026-07-01".to_owned(), 170))
    );

    let win_margin = ExactRational::new(win_profit, win_rev)?;
    assert_eq!(win_margin.to_fraction_string(), "3/5");
    assert_eq!(win_margin.format_percent(2)?, "60.00%");

    // Preceding East window: 2026-07-01..=2026-07-07 -> orders 2, rev 115, cost 50, profit 65.
    let (prev_rev, prev_cost, prev_profit) = (115_i128, 50_i128, 65_i128);
    let prev_margin = ExactRational::new(prev_profit, prev_rev)?;
    assert_eq!(prev_margin.to_fraction_string(), "13/23");
    assert_eq!(prev_margin.format_percent(2)?, "56.52%");
    assert_eq!(prev_rev - prev_cost, prev_profit);

    let growth = ExactRational::new(win_profit - prev_profit, prev_profit)?;
    assert_eq!(growth.to_fraction_string(), "23/13");
    assert_eq!(growth.format_percent(2)?, "176.92%");

    // Additional 5% discount on winning revenue, cost held fixed.
    let r = ExactRational::from_i128(win_rev);
    let c = ExactRational::from_i128(win_cost);
    let p = ExactRational::from_i128(prev_profit);
    let sim5_rev = r.checked_mul(ExactRational::ONE.checked_sub(ExactRational::new(5, 100)?)?)?;
    let sim5_profit = sim5_rev.checked_sub(c)?;
    let sim5_margin = sim5_profit.checked_div(sim5_rev)?;
    assert_eq!(
        (
            sim5_rev.to_fraction_string().as_str(),
            sim5_profit.to_fraction_string().as_str()
        ),
        ("285", "165")
    );
    assert_eq!(sim5_margin.to_fraction_string(), "11/19");
    assert_eq!(sim5_margin.format_percent(2)?, "57.89%");

    // Exact parity discount: d = (G - P) / R = 23/60.
    let d_exact = ExactRational::new(win_profit - prev_profit, win_rev)?;
    assert_eq!(d_exact.to_fraction_string(), "23/60");
    assert_eq!(d_exact.format_percent(2)?, "38.33%");

    let parity_rev = r.checked_mul(ExactRational::ONE.checked_sub(d_exact)?)?;
    let parity_profit = parity_rev.checked_sub(c)?;
    let parity_margin = parity_profit.checked_div(parity_rev)?;
    assert_eq!(parity_rev.to_fraction_string(), "185");
    assert_eq!(parity_profit, p);
    assert_eq!(parity_profit.checked_sub(p)?, ExactRational::ZERO);
    assert_eq!(parity_margin.to_fraction_string(), "13/37");
    assert_eq!(parity_margin.format_percent(2)?, "35.14%");

    // Rounded display discount 38.33% leaves a nonzero 0.01 residual.
    let d_rounded = ExactRational::new(3833, 10_000)?;
    let rounded_profit = r
        .checked_mul(ExactRational::ONE.checked_sub(d_rounded)?)?
        .checked_sub(c)?;
    let residual = rounded_profit.checked_sub(p)?;
    assert_eq!(rounded_profit.format_decimal(2)?, "65.01");
    assert_eq!(residual.format_decimal(2)?, "0.01");
    assert!(!residual.is_zero());

    // 10% follow-up keeps baseline and parity fixed.
    let sim10_rev = r.checked_mul(ExactRational::ONE.checked_sub(ExactRational::new(10, 100)?)?)?;
    let sim10_profit = sim10_rev.checked_sub(c)?;
    let sim10_margin = sim10_profit.checked_div(sim10_rev)?;
    assert_eq!(
        (
            sim10_rev.to_fraction_string().as_str(),
            sim10_profit.to_fraction_string().as_str()
        ),
        ("270", "150")
    );
    assert_eq!(sim10_margin.to_fraction_string(), "5/9");
    assert_eq!(sim10_margin.format_percent(2)?, "55.56%");
    Ok(())
}

#[test]
fn civil_dates_and_excel_epochs_are_strict() -> TestResult {
    assert_eq!(parse_strict_iso_date("2024-02-29"), Some((2024, 2, 29)));
    assert_eq!(parse_strict_iso_date("1969-12-31"), Some((1969, 12, 31)));
    for bad in [
        "2026-02-29",
        "2026-02-30",
        "2026-13-01",
        "2026-00-10",
        "2026-7-1",
        "2026-07-01T00:00:00Z",
    ] {
        assert_eq!(parse_strict_iso_date(bad), None, "expected None for {bad}");
    }
    assert_eq!(
        parse_iso_datetime_days("2026-07-01T14:30:00Z"),
        Some(days_from_civil(2026, 7, 1))
    );
    assert_eq!(civil_from_days(days_from_civil(1950, 1, 1)), (1950, 1, 1));

    // Excel 1900 epoch (with phantom leap day flag and pre-1970 preservation).
    assert_eq!(excel_serial_to_iso_date_checked(1.0, false)?, "1900-01-01");
    assert_eq!(excel_serial_to_iso_date_checked(59.0, false)?, "1900-02-28");
    assert_eq!(
        excel_serial_to_iso_date_checked(60.0, false),
        Err(ExcelDateError::Phantom1900LeapDay)
    );
    assert_eq!(excel_serial_to_iso_date_checked(61.0, false)?, "1900-03-01");
    assert_eq!(
        excel_serial_to_iso_date_checked(18_264.0, false)?,
        "1950-01-01"
    );
    assert_eq!(
        excel_serial_to_iso_date_checked(25_569.0, false)?,
        "1970-01-01"
    );
    assert_eq!(
        excel_serial_to_iso_date_checked(46_204.0, false)?,
        "2026-07-01"
    );

    // Excel 1904 epoch.
    assert_eq!(excel_serial_to_iso_date_checked(0.0, true)?, "1904-01-01");
    assert_eq!(
        excel_serial_to_iso_date_checked(24_107.0, true)?,
        "1970-01-01"
    );

    // Invalid serials.
    assert_eq!(
        excel_serial_to_iso_date_checked(f64::NAN, false),
        Err(ExcelDateError::InvalidSerial)
    );
    assert_eq!(
        excel_serial_to_iso_date_checked(0.0, false),
        Err(ExcelDateError::InvalidSerial)
    );
    assert_eq!(
        excel_serial_to_iso_date_checked(-1.0, true),
        Err(ExcelDateError::InvalidSerial)
    );
    Ok(())
}

#[tokio::test]
async fn csv_exact_tokens_snapshot_roundtrip_and_legacy_defaults() -> TestResult {
    let csv = "\
batch,event_date,amount
001,2026-07-01,0.1
002,2026-07-02,0.2
003,2026-07-03,123456789012345678.90
";
    let wb = import_workbook_csv(csv.as_bytes(), &AnalyticsLimits::default())?;
    let sheet = wb.sheets.first().ok_or("missing s1")?;

    // Leading-zero batch identifiers stay strings even without an "id"/"code" header.
    assert_eq!(sheet.schema.columns[0].col_type, ColumnType::String);
    assert_eq!(sheet.schema.columns[0].precision, PrecisionStatus::Exact);
    assert_eq!(sheet.schema.columns[1].col_type, ColumnType::Date);
    assert_eq!(sheet.schema.columns[2].col_type, ColumnType::Decimal);
    assert_eq!(sheet.schema.columns[2].precision, PrecisionStatus::Exact);
    // Normalized scale of "0.1", "0.2", and "123456789012345678.90" is 1.
    assert_eq!(sheet.schema.columns[2].exact_scale, Some(1));

    let sealed = build_workbook_snapshot_sqlite(&wb.sheets).await?;
    verify_workbook_snapshot(&sealed.sqlite_bytes, std::slice::from_ref(&sheet.schema)).await?;

    let tokens = read_exact_tokens(&sealed.sqlite_bytes, "s1", "c3")?;
    assert_eq!(tokens.get(&2).map(String::as_str), Some("0.1"));
    assert_eq!(tokens.get(&3).map(String::as_str), Some("0.2"));
    assert_eq!(
        tokens.get(&4).map(String::as_str),
        Some("123456789012345678.9")
    );
    assert_eq!(EXACT_TOKENS_TABLE, "_zeo_exact_tokens");

    // Verify invalid ISO calendar date emits INVALID_DATE_DETECTED warning.
    let bad_date_csv = "event_date,amount\n2026-07-01,10\n2026-02-30,20\n";
    let bad_wb = import_workbook_csv(bad_date_csv.as_bytes(), &AnalyticsLimits::default())?;
    assert!(
        bad_wb.sheets[0]
            .warnings
            .iter()
            .any(|w| w == "INVALID_DATE_DETECTED:c1"),
        "expected INVALID_DATE_DETECTED:c1, got {:?}",
        bad_wb.sheets[0].warnings
    );

    // Legacy JSON schema without `precision` MUST deserialize as LegacyFloat (never Exact).
    let legacy_json = r#"{
        "id": "c1",
        "original_name": "revenue",
        "col_type": "decimal",
        "unit": null,
        "currency": "INR",
        "minor_unit_digits": null,
        "nullable": false,
        "null_count": 0,
        "has_formulas": false,
        "formula_status": "none",
        "notes": null
    }"#;
    let legacy_col: DatasetColumnSchema = serde_json::from_str(legacy_json)?;
    assert_eq!(legacy_col.precision, PrecisionStatus::LegacyFloat);
    assert_eq!(legacy_col.exact_scale, None);

    // Legacy snapshot without `_zeo_exact_tokens` verifies cleanly and returns empty tokens.
    let mut legacy_sheet = sheet.clone();
    legacy_sheet.exact_tokens.clear();
    let legacy_sealed = build_workbook_snapshot_sqlite(&[legacy_sheet]).await?;
    verify_workbook_snapshot(
        &legacy_sealed.sqlite_bytes,
        std::slice::from_ref(&sheet.schema),
    )
    .await?;
    assert!(read_exact_tokens(&legacy_sealed.sqlite_bytes, "s1", "c3")?.is_empty());

    // Section 7 CSV fixtures import cleanly with exact decimal/integer inputs.
    let prod = import_workbook_csv(
        SECTION7_PRODUCTS_CSV.as_bytes(),
        &AnalyticsLimits::default(),
    )?;
    let case_a = import_workbook_csv(
        SECTION7_CASE_A_ORDERS_CSV.as_bytes(),
        &AnalyticsLimits::default(),
    )?;
    let case_b = import_workbook_csv(
        SECTION7_CASE_B_ORDERS_CSV.as_bytes(),
        &AnalyticsLimits::default(),
    )?;
    assert_eq!(prod.sheets[0].schema.row_count, 4);
    assert_eq!(case_a.sheets[0].schema.row_count, 5);
    assert_eq!(case_b.sheets[0].schema.row_count, 10);
    assert_eq!(
        case_b.sheets[0].schema.columns[1].col_type,
        ColumnType::Date
    );
    Ok(())
}

#[test]
fn xlsx_float_decimal_and_formula_columns_are_not_labeled_exact() -> TestResult {
    let xlsx_bytes = build_minimal_xlsx_with_float_and_formula()?;
    let wb = import_workbook_xlsx(&xlsx_bytes, &AnalyticsLimits::default())?;
    let sheet = wb.sheets.first().ok_or("missing s1")?;
    // c1 is binary float decimal, c2 is formula column -> neither may receive Exact label.
    assert_eq!(sheet.schema.columns[0].col_type, ColumnType::Decimal);
    assert_eq!(
        sheet.schema.columns[0].precision,
        PrecisionStatus::Approximate
    );
    assert_eq!(
        sheet.schema.columns[1].precision,
        PrecisionStatus::Approximate
    );
    assert!(sheet.schema.columns[1].has_formulas);
    Ok(())
}

fn build_minimal_xlsx_with_float_and_formula() -> TestResult<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(&mut buf);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    zip.start_file("[Content_Types].xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
    )?;

    zip.start_file("_rels/.rels", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
    )?;

    zip.start_file("xl/workbook.xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Data" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#,
    )?;

    zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
    )?;

    zip.start_file("xl/worksheets/sheet1.xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>price</t></is></c>
      <c r="B1" t="inlineStr"><is><t>doubled</t></is></c>
    </row>
    <row r="2">
      <c r="A2"><v>0.1</v></c>
      <c r="B2"><f>A2*2</f><v>0.2</v></c>
    </row>
    <row r="3">
      <c r="A3"><v>0.2</v></c>
      <c r="B3"><f>A3*2</f><v>0.4</v></c>
    </row>
  </sheetData>
</worksheet>"#,
    )?;

    zip.finish()?;
    Ok(buf.into_inner())
}

#[test]
fn exact_rational_cmp_handles_huge_denominators_without_overflow() -> TestResult {
    let huge = 1_i128 << 80;
    let a = ExactRational::new(huge, 3)?;
    let b = ExactRational::new(5, huge)?;
    assert_eq!(a.checked_cmp(b)?, std::cmp::Ordering::Greater);
    assert_eq!(b.checked_cmp(a)?, std::cmp::Ordering::Less);

    let neg_a = ExactRational::new(-huge, 3)?;
    let neg_b = ExactRational::new(-5, huge)?;
    assert_eq!(neg_a.checked_cmp(neg_b)?, std::cmp::Ordering::Less);
    assert_eq!(neg_b.checked_cmp(neg_a)?, std::cmp::Ordering::Greater);
    assert_eq!(a.checked_cmp(a)?, std::cmp::Ordering::Equal);
    Ok(())
}
