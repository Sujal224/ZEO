//! Phase 4.5.5 independent financial verification fixtures and deterministic property tests.

use zeo_engine::analytics::finance::ExpenseCategoryItem;
use zeo_engine::analytics::finance::{
    AccountKind, BalanceRatiosInput, CalculationProvenance, CashFlowPeriodInput,
    CurrencyConversionRule, DatedCashFlow, FinancialAssumptions, FinancialMetricKind,
    FinancialMetricValue, FinancialSummary, GrowthCadence, GrowthPeriodPoint,
    InvestmentSensitivityBase, JS_MAX_SAFE_INTEGER, MoneyAmount, ProfitabilityInput,
    ProfitabilitySensitivityBase, RoundingMode, SafeIntJson, SensitivityTarget, SolverError,
    VarianceInput, amortization_summary, build_investment_sensitivity,
    build_profitability_sensitivity, checked_div_round_i128, compute_cagr, compute_cash_flow,
    compute_expense_analysis, compute_period_growth, compute_profitability, compute_ratios,
    compute_variance, detect_missing_assumptions, discounted_payback, format_minor_units,
    investment_npv, irr_checked, round_f64, simple_payback, tvm, verify_financial_summary, xirr,
    xnpv,
};

/// Deterministic SplitMix64 PRNG so property tests need zero external crates and are 100% reproducible.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range_i128(&mut self, lo: i128, hi: i128) -> i128 {
        let span = u128::try_from(hi - lo + 1).unwrap_or(1);
        lo + i128::try_from(u128::from(self.next_u64()) % span).unwrap_or(0)
    }

    fn unit_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1_u64 << 53) as f64)
    }
}

#[test]
fn acceptance_fixtures_profitability_variance_and_irr_match_excel_exactly() {
    // 1. ₹100,000 revenue less ₹60,000 cost -> ₹40,000 gross profit and 40.00% gross margin.
    let prof = compute_profitability(
        &ProfitabilityInput {
            revenue: MoneyAmount::new(10_000_000, "INR", 2),
            cogs: Some(MoneyAmount::new(6_000_000, "INR", 2)),
            variable_costs: Some(MoneyAmount::new(5_000_000, "INR", 2)),
            operating_expenses: Some(MoneyAmount::new(1_500_000, "INR", 2)),
            fixed_costs: Some(MoneyAmount::new(2_500_000, "INR", 2)),
            interest_and_taxes: Some(MoneyAmount::new(500_000, "INR", 2)),
            order_count: Some(200),
            units_sold: Some(1_000.0),
            period: Some("2026-Q1".to_owned()),
        },
        RoundingMode::HalfAwayFromZero,
    );
    let Ok(prof) = prof else {
        panic!("profitability calculation should succeed");
    };
    let find = |kind: FinancialMetricKind| {
        prof.metrics
            .iter()
            .find(|m| m.kind == kind)
            .map(|m| &m.value)
    };
    assert_eq!(
        find(FinancialMetricKind::GrossProfit),
        Some(&FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(4_000_000),
            currency: "INR".to_owned(),
            minor_unit_digits: 2,
            formatted: "₹40,000.00".to_owned(),
        })
    );
    match find(FinancialMetricKind::GrossMargin) {
        Some(FinancialMetricValue::Percentage { ratio, formatted }) => {
            assert!((*ratio - 0.4).abs() < 1e-12);
            assert_eq!(formatted, "40.00%");
        }
        other => panic!("expected 40% gross margin, got {other:?}"),
    }
    assert_eq!(
        find(FinancialMetricKind::OperatingProfit),
        Some(&FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(2_500_000),
            currency: "INR".to_owned(),
            minor_unit_digits: 2,
            formatted: "₹25,000.00".to_owned(),
        })
    );
    assert_eq!(
        find(FinancialMetricKind::NetProfit),
        Some(&FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(2_000_000),
            currency: "INR".to_owned(),
            minor_unit_digits: 2,
            formatted: "₹20,000.00".to_owned(),
        })
    );
    assert_eq!(
        find(FinancialMetricKind::AverageOrderValue),
        Some(&FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(50_000),
            currency: "INR".to_owned(),
            minor_unit_digits: 2,
            formatted: "₹500.00".to_owned(),
        })
    );
    // Contribution = ₹50,000 over 1,000 units = ₹50/unit -> Fixed ₹25,000 / ₹50 = 500 units.
    match find(FinancialMetricKind::BreakEvenUnits) {
        Some(FinancialMetricValue::Quantity {
            value, formatted, ..
        }) => {
            assert!((*value - 500.0).abs() < 1e-9);
            assert_eq!(formatted, "500.00 units");
        }
        other => panic!("expected 500 break-even units, got {other:?}"),
    }

    // 2. ₹92,000 actual vs ₹80,000 budget (Expense) -> +₹12,000 and +15.00% overspend (unfavorable).
    let var = compute_variance(
        &VarianceInput {
            label: "Marketing".to_owned(),
            account_kind: AccountKind::Expense,
            actual: MoneyAmount::new(9_200_000, "INR", 2),
            budget: MoneyAmount::new(8_000_000, "INR", 2),
            period: Some("2026-Q1".to_owned()),
        },
        RoundingMode::HalfAwayFromZero,
    );
    let Ok(var) = var else {
        panic!("variance should succeed");
    };
    assert!(!var.favorable);
    assert_eq!(
        var.variance_amount.value,
        FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(1_200_000),
            currency: "INR".to_owned(),
            minor_unit_digits: 2,
            formatted: "₹12,000.00".to_owned(),
        }
    );
    match &var.variance_pct.value {
        FinancialMetricValue::Percentage { ratio, formatted } => {
            assert!((*ratio - 0.15).abs() < 1e-12);
            assert_eq!(formatted, "15.00%");
        }
        other => panic!("expected 15% overspend, got {other:?}"),
    }

    // 3. −₹100,000 followed by ₹110,000 one year later -> 10.00% IRR and 10.00% XIRR (365-day basis).
    let periodic_irr = irr_checked(&[-100_000.0, 110_000.0], 0.1);
    assert!(matches!(periodic_irr, Ok(r) if (r - 0.10).abs() < 1e-9));

    let dated = vec![
        DatedCashFlow {
            date: "2025-01-01".to_owned(),
            amount: -100_000.0,
        },
        DatedCashFlow {
            date: "2026-01-01".to_owned(),
            amount: 110_000.0,
        },
    ];
    let dated_xirr = xirr(&dated, 0.1);
    assert!(matches!(dated_xirr, Ok(r) if (r - 0.10).abs() < 1e-9));
    let dated_xnpv = xnpv(0.10, &dated);
    assert!(matches!(dated_xnpv, Ok(v) if v.abs() < 1e-6));

    // Irregular date fixture (including 2024 leap year: 2024-01-01 to 2024-07-01 = 182 days,
    // 2024-01-01 to 2025-07-01 = 547 days): verify XNPV(XIRR(cf), cf) == 0.
    let irregular = vec![
        DatedCashFlow {
            date: "2024-01-01".to_owned(),
            amount: -10_000.0,
        },
        DatedCashFlow {
            date: "2024-07-01".to_owned(),
            amount: 4_000.0,
        },
        DatedCashFlow {
            date: "2025-07-01".to_owned(),
            amount: 7_500.0,
        },
    ];
    let Ok(ir_rate) = xirr(&irregular, 0.1) else {
        panic!("irregular XIRR should converge");
    };
    let Ok(residual) = xnpv(ir_rate, &irregular) else {
        panic!("irregular XNPV should succeed");
    };
    assert!(residual.abs() < 1e-7);
}

#[test]
fn growth_expense_cash_flow_ratios_payback_and_sensitivity_work_with_strict_guards() {
    // MoM growth & CAGR
    let points = vec![
        GrowthPeriodPoint {
            period: "2026-01".to_owned(),
            amount: MoneyAmount::new(100_000, "USD", 2),
        },
        GrowthPeriodPoint {
            period: "2026-02".to_owned(),
            amount: MoneyAmount::new(121_000, "USD", 2),
        },
    ];
    let Ok(mom) =
        compute_period_growth(&points, GrowthCadence::Mom, RoundingMode::HalfAwayFromZero)
    else {
        panic!("MoM growth should succeed");
    };
    assert_eq!(mom.len(), 1);
    match &mom[0].growth_metric.value {
        FinancialMetricValue::Percentage { ratio, formatted } => {
            assert!((*ratio - 0.21).abs() < 1e-12);
            assert_eq!(formatted, "21.00%");
        }
        other => panic!("expected 21% MoM, got {other:?}"),
    }
    let Ok(cagr) = compute_cagr(
        &MoneyAmount::new(100_000, "USD", 2),
        &MoneyAmount::new(121_000, "USD", 2),
        2.0,
        RoundingMode::HalfAwayFromZero,
    ) else {
        panic!("CAGR should succeed");
    };
    match cagr.value {
        FinancialMetricValue::Percentage { ratio, formatted } => {
            assert!((ratio - 0.10).abs() < 1e-12);
            assert_eq!(formatted, "10.00%");
        }
        other => panic!("expected 10% CAGR, got {other:?}"),
    }

    // Expense shares & driver contribution
    let Ok((exp_total, drivers)) = compute_expense_analysis(
        &[
            ExpenseCategoryItem {
                category: "Cloud".to_owned(),
                amount: MoneyAmount::new(600_000, "USD", 2),
                prior_amount: Some(MoneyAmount::new(400_000, "USD", 2)),
            },
            ExpenseCategoryItem {
                category: "Payroll".to_owned(),
                amount: MoneyAmount::new(400_000, "USD", 2),
                prior_amount: Some(MoneyAmount::new(400_000, "USD", 2)),
            },
        ],
        RoundingMode::HalfAwayFromZero,
    ) else {
        panic!("expense analysis should succeed");
    };
    assert_eq!(exp_total.minor_units, 1_000_000);
    assert_eq!(drivers[0].contribution_to_total_change_pct, Some(1.0));
    assert_eq!(drivers[1].contribution_to_total_change_pct, Some(0.0));

    // Cash flow with opening balance
    let Ok(cf) = compute_cash_flow(
        &[
            CashFlowPeriodInput {
                period: "2026-Q1".to_owned(),
                inflows: MoneyAmount::new(500_000, "INR", 2),
                outflows: MoneyAmount::new(300_000, "INR", 2),
            },
            CashFlowPeriodInput {
                period: "2026-Q2".to_owned(),
                inflows: MoneyAmount::new(400_000, "INR", 2),
                outflows: MoneyAmount::new(450_000, "INR", 2),
            },
        ],
        Some(&MoneyAmount::new(100_000, "INR", 2)),
    ) else {
        panic!("cash flow should succeed");
    };
    assert_eq!(cf.total_net_cash_flow.minor_units, 150_000);
    assert_eq!(cf.ending_balance.minor_units, 250_000);

    // Ratios + undefined denominator protection
    let Ok((ratios, ids)) = compute_ratios(
        &BalanceRatiosInput {
            current_assets: Some(MoneyAmount::new(300_000, "USD", 2)),
            inventory: Some(MoneyAmount::new(100_000, "USD", 2)),
            current_liabilities: Some(MoneyAmount::new(150_000, "USD", 2)),
            net_income: Some(MoneyAmount::new(60_000, "USD", 2)),
            investment_cost: Some(MoneyAmount::new(200_000, "USD", 2)),
            total_assets: Some(MoneyAmount::new(600_000, "USD", 2)),
            shareholders_equity: Some(MoneyAmount::new(0, "USD", 2)), // zero denominator!
            period: None,
        },
        RoundingMode::HalfAwayFromZero,
    ) else {
        panic!("ratios should succeed");
    };
    assert!(!ids.is_empty());
    let roe = ratios.iter().find(|m| m.kind == FinancialMetricKind::Roe);
    assert!(matches!(
        roe.map(|m| &m.value),
        Some(FinancialMetricValue::Undefined { .. })
    ));

    // Incompatible currency rejection vs explicit conversion rule
    let inr = MoneyAmount::new(830_000, "INR", 2);
    let usd = MoneyAmount::new(10_000, "USD", 2);
    assert!(inr.checked_add(&usd).is_err());
    let converted = usd.convert_to(
        "INR",
        2,
        &[CurrencyConversionRule {
            from_currency: "USD".to_owned(),
            to_currency: "INR".to_owned(),
            rate: 83.0,
            as_of: Some("2026-01-01".to_owned()),
        }],
        RoundingMode::HalfAwayFromZero,
    );
    assert!(matches!(converted, Ok(m) if m.minor_units == 830_000 && m.currency == "INR"));

    // Solver diagnostics: InvalidSignConvention & AmbiguousRoots
    assert_eq!(
        irr_checked(&[100.0, 200.0], 0.1),
        Err(SolverError::InvalidSignConvention)
    );
    // -100 + 230/(1+r) - 132/(1+r)^2 = 0 has two roots: r = 10% and r = 20%!
    let ambig = irr_checked(&[-100.0, 230.0, -132.0], 0.15);
    match ambig {
        Err(SolverError::AmbiguousRoots { roots }) => {
            assert_eq!(roots.len(), 2);
            assert!((roots[0] - 0.10).abs() < 1e-4);
            assert!((roots[1] - 0.20).abs() < 1e-4);
        }
        other => panic!("expected AmbiguousRoots for multi-sign-change flows, got {other:?}"),
    }

    // Payback & Sensitivity
    let Ok(Some(spb)) = simple_payback(-1000.0, &[400.0, 400.0, 400.0]) else {
        panic!("simple payback should succeed");
    };
    assert!((spb - 2.5).abs() < 1e-9);
    let Ok(Some(dpb)) = discounted_payback(0.10, -1000.0, &[400.0, 400.0, 400.0, 400.0]) else {
        panic!("discounted payback should succeed");
    };
    assert!(dpb > spb);
    assert_eq!(simple_payback(-1000.0, &[100.0, 100.0]), Ok(None));

    let inv_sens = build_investment_sensitivity(
        &InvestmentSensitivityBase {
            initial_investment_t0: -1000.0,
            periodic_flows: vec![400.0, 400.0, 400.0],
            base_discount_rate: 0.10,
            currency: "USD".to_owned(),
            minor_unit_digits: 2,
        },
        &[0.08, 0.10, 0.12],
        Some(&[-0.05, 0.0, 0.05]),
        RoundingMode::HalfAwayFromZero,
    );
    assert!(matches!(inv_sens, Ok(t) if t.cells.len() == 9));

    let prof_sens = build_profitability_sensitivity(
        &ProfitabilitySensitivityBase {
            base_revenue_minor: 10_000_000,
            base_cogs_minor: 6_000_000,
            base_opex_minor: 1_500_000,
            currency: "INR".to_owned(),
            minor_unit_digits: 2,
        },
        SensitivityTarget::GrossMargin,
        &[-0.10, 0.0, 0.10],
        &[-0.05, 0.0, 0.05],
        RoundingMode::HalfAwayFromZero,
    );
    assert!(matches!(prof_sens, Ok(t) if t.cells.len() == 9 && t.base_formatted == "40.00%"));

    // Oversized sensitivity axis is rejected
    let too_many: Vec<f64> = (0..30).map(|i| f64::from(i) * 0.01).collect();
    assert!(
        build_investment_sensitivity(
            &InvestmentSensitivityBase {
                initial_investment_t0: -1000.0,
                periodic_flows: vec![500.0, 700.0],
                base_discount_rate: 0.10,
                currency: "USD".to_owned(),
                minor_unit_digits: 2,
            },
            &too_many,
            None,
            RoundingMode::HalfAwayFromZero,
        )
        .is_err()
    );

    // Missing material assumptions are reported explicitly
    let missing = detect_missing_assumptions(&FinancialAssumptions::default(), true, true, true);
    assert_eq!(missing.len(), 3);
}

#[test]
fn property_accounting_identities_hold_across_500_random_ledgers() {
    let mut rng = Rng::new(0x4555_0001);
    for case in 0..500 {
        let rev = rng.range_i128(-5_000_000, 50_000_000);
        let cogs = rng.range_i128(0, 30_000_000);
        let var_c = rng.range_i128(0, 20_000_000);
        let opex = rng.range_i128(0, 15_000_000);
        let it = rng.range_i128(-500_000, 5_000_000);

        let Ok(prof) = compute_profitability(
            &ProfitabilityInput {
                revenue: MoneyAmount::new(rev, "INR", 2),
                cogs: Some(MoneyAmount::new(cogs, "INR", 2)),
                variable_costs: Some(MoneyAmount::new(var_c, "INR", 2)),
                operating_expenses: Some(MoneyAmount::new(opex, "INR", 2)),
                fixed_costs: None,
                interest_and_taxes: Some(MoneyAmount::new(it, "INR", 2)),
                order_count: Some(u64::try_from(rng.range_i128(0, 500)).unwrap_or(0)),
                units_sold: None,
                period: None,
            },
            RoundingMode::HalfAwayFromZero,
        ) else {
            panic!("profitability failed on case {case}");
        };

        let get_minor = |kind: FinancialMetricKind| -> i128 {
            match prof
                .metrics
                .iter()
                .find(|m| m.kind == kind)
                .map(|m| &m.value)
            {
                Some(FinancialMetricValue::Money { minor_units, .. }) => minor_units.get(),
                other => panic!("missing money metric {kind:?}: {other:?}"),
            }
        };

        let gp = get_minor(FinancialMetricKind::GrossProfit);
        let op = get_minor(FinancialMetricKind::OperatingProfit);
        let np = get_minor(FinancialMetricKind::NetProfit);
        let contrib = get_minor(FinancialMetricKind::Contribution);

        assert_eq!(gp, rev - cogs, "case {case}: gross profit identity");
        assert_eq!(op, gp - opex, "case {case}: operating profit identity");
        assert_eq!(np, op - it, "case {case}: net profit identity");
        assert_eq!(contrib, rev - var_c, "case {case}: contribution identity");

        // Independent verifier must accept every generated summary
        let summary = FinancialSummary {
            result_id: format!("prop_{case}"),
            title: "Property Check".to_owned(),
            metrics: prof.metrics,
            missing_assumptions: Vec::new(),
            provenance: CalculationProvenance {
                result_id: format!("prop_{case}"),
                document_id: "doc_prop".to_owned(),
                revision: 1,
                sheet_id: "s1".to_owned(),
                currency: Some("INR".to_owned()),
                time_window: None,
                assumptions: FinancialAssumptions::default(),
                rounding_mode: RoundingMode::HalfAwayFromZero,
                rows_matched: 10,
                excluded_subtotals: 0,
                refund_rows_preserved: u64::from(rev < 0),
                missing_values_excluded: 0,
                identities_verified: prof.identities_verified,
                warnings: Vec::new(),
                source_locator: "Sheet1 (A1:E10)".to_owned(),
            },
            explanation: String::new(),
        };
        assert!(verify_financial_summary(&summary).is_ok());

        // Cash-flow cumulative identity over 4 random periods
        let opening = rng.range_i128(-1_000_000, 1_000_000);
        let mut expected_net = 0_i128;
        let mut cf_periods = Vec::new();
        for p in 0..4 {
            let inf = rng.range_i128(0, 5_000_000);
            let outf = rng.range_i128(0, 5_000_000);
            expected_net += inf - outf;
            cf_periods.push(CashFlowPeriodInput {
                period: format!("P{p}"),
                inflows: MoneyAmount::new(inf, "INR", 2),
                outflows: MoneyAmount::new(outf, "INR", 2),
            });
        }
        let Ok(cf) = compute_cash_flow(&cf_periods, Some(&MoneyAmount::new(opening, "INR", 2)))
        else {
            panic!("cash flow failed on case {case}");
        };
        assert_eq!(cf.total_net_cash_flow.minor_units, expected_net);
        assert_eq!(cf.ending_balance.minor_units, opening + expected_net);
    }
}

#[test]
fn property_rounding_and_safe_int_json_preserve_invariants() {
    let mut rng = Rng::new(0x4555_0002);
    for case in 0..500 {
        let num = rng.range_i128(-10_000_000_000, 10_000_000_000);
        let den = rng.range_i128(1, 100_000);

        for mode in [RoundingMode::HalfAwayFromZero, RoundingMode::HalfEven] {
            let Ok(q_pos) = checked_div_round_i128(num, den, mode) else {
                panic!("div round failed on case {case}");
            };
            let Ok(q_neg) = checked_div_round_i128(-num, den, mode) else {
                panic!("neg div round failed on case {case}");
            };
            // Sign-symmetry property: round(-a/b) == -round(a/b)
            assert_eq!(q_neg, -q_pos, "case {case}: sign symmetry for {mode:?}");

            // Exact quotient error <= 0.5
            let exact = (num as f64) / (den as f64);
            assert!(
                ((q_pos as f64) - exact).abs() <= 0.500_001,
                "case {case}: rounding bound violated"
            );

            let x = (rng.unit_f64() - 0.5) * 10_000.0;
            let r_pos = round_f64(x, 2, mode);
            let r_neg = round_f64(-x, 2, mode);
            assert!((r_pos + r_neg).abs() < 1e-12, "f64 rounding symmetry");
        }

        // Safe JS integer serialization round-trip (both inside and outside ±(2^53 - 1))
        let val = if case % 2 == 0 {
            rng.range_i128(-JS_MAX_SAFE_INTEGER, JS_MAX_SAFE_INTEGER)
        } else {
            let offset = rng.range_i128(1, 1_000_000_000_000);
            if case % 4 == 1 {
                JS_MAX_SAFE_INTEGER + offset
            } else {
                -JS_MAX_SAFE_INTEGER - offset
            }
        };
        let wrapped = SafeIntJson::new(val);
        let Ok(json_str) = serde_json::to_string(&wrapped) else {
            panic!("SafeIntJson serialization failed");
        };
        if wrapped.is_js_safe() {
            assert!(!json_str.starts_with('"'), "safe int should be JSON number");
        } else {
            assert!(
                json_str.starts_with('"'),
                "unsafe JS int must serialize as string"
            );
        }
        let Ok(decoded) = serde_json::from_str::<SafeIntJson>(&json_str) else {
            panic!("SafeIntJson deserialization failed for {json_str}");
        };
        assert_eq!(decoded.get(), val);

        // Minor-unit formatting never panics and preserves sign
        let formatted = format_minor_units(val, "INR", 2);
        assert_eq!(formatted.starts_with('-'), val < 0);
    }
}

#[test]
fn property_solver_convergence_and_tvm_inverses() {
    let mut rng = Rng::new(0x4555_0003);
    for case in 0..500 {
        // Construct conventional single-sign-change investments: t0 < 0, positive inflows summing > |t0|.
        let t0 = -(1_000.0 + rng.unit_f64() * 50_000.0);
        let n_periods = usize::try_from(rng.range_i128(2, 6)).unwrap_or(3);
        let mut periodic = Vec::with_capacity(n_periods);
        let mut flows = Vec::with_capacity(n_periods + 1);
        flows.push(t0);
        let target_total = (-t0) * (1.05 + rng.unit_f64() * 1.5);
        for _ in 0..n_periods {
            let cf = (target_total / (n_periods as f64)) * (0.6 + rng.unit_f64() * 0.8);
            periodic.push(cf);
            flows.push(cf);
        }

        let Ok(rate) = irr_checked(&flows, 0.1) else {
            panic!("conventional IRR failed to converge on case {case}: {flows:?}");
        };
        let Ok(npv_at_irr) = investment_npv(rate, t0, &periodic) else {
            panic!("NPV at IRR failed on case {case}");
        };
        assert!(
            npv_at_irr.abs() < 1e-4,
            "case {case}: NPV(IRR) = {npv_at_irr} not near zero"
        );

        // Discounted payback >= simple payback whenever rate > 0
        let test_rate = 0.05 + rng.unit_f64() * 0.15;
        if let (Ok(Some(spb)), Ok(Some(dpb))) = (
            simple_payback(t0, &periodic),
            discounted_payback(test_rate, t0, &periodic),
        ) {
            assert!(
                dpb + 1e-9 >= spb,
                "case {case}: discounted payback {dpb} < simple payback {spb}"
            );
        }

        // Dated XIRR convergence on irregular dates
        let mut dated = Vec::with_capacity(n_periods + 1);
        dated.push(DatedCashFlow {
            date: "2024-01-15".to_owned(),
            amount: t0,
        });
        for (idx, &cf) in periodic.iter().enumerate() {
            let year = 2024 + i32::try_from(idx + 1).unwrap_or(1);
            let month = u32::try_from(rng.range_i128(1, 12)).unwrap_or(6);
            let day = u32::try_from(rng.range_i128(1, 28)).unwrap_or(15);
            dated.push(DatedCashFlow {
                date: format!("{year:04}-{month:02}-{day:02}"),
                amount: cf,
            });
        }
        let Ok(xrate) = xirr(&dated, 0.1) else {
            panic!("conventional XIRR failed to converge on case {case}");
        };
        let Ok(xres) = xnpv(xrate, &dated) else {
            panic!("XNPV at XIRR failed on case {case}");
        };
        assert!(
            xres.abs() < 1e-4,
            "case {case}: XNPV(XIRR) = {xres} not near zero"
        );

        // TVM mutual inverse: PV(r, n, PMT(r, n, P, 0, 0), 0, 0) == P and amortization total_interest >= 0
        let principal = 1_000.0 + rng.unit_f64() * 100_000.0;
        let loan_rate = 0.002 + rng.unit_f64() * 0.03;
        let periods = u32::try_from(rng.range_i128(6, 60)).unwrap_or(12);
        let Ok(amort) = amortization_summary(loan_rate, periods, principal, 0.0, false) else {
            panic!("amortization failed on case {case}");
        };
        assert!(amort.total_interest >= -1e-6);
        let Some(pv_back) = tvm::pv(
            loan_rate,
            f64::from(periods),
            amort.periodic_payment,
            0.0,
            0.0,
        ) else {
            panic!("PV round-trip failed on case {case}");
        };
        assert!(
            (pv_back - principal).abs() < 1e-5,
            "case {case}: PV(PMT(P)) = {pv_back} != {principal}"
        );
    }
}
