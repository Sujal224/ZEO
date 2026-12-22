use zeo_engine::analytics::calculation::{
    ScenarioError, simulate_fixed_cost_discount, solve_irr_bounded, solve_parity_discount,
    substitution_residual,
};
use zeo_engine::analytics::{ExactRational, ExactValue, PrecisionStatus, UndefinedReason};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn phase_6_case_b_simulation_exact_parity_and_followup() -> TestResult {
    let r = ExactRational::from_i128(300);
    let c = ExactRational::from_i128(120);
    let p = ExactRational::from_i128(65);

    // 1. Additional 5% discount keeping cost fixed.
    let sim5 = simulate_fixed_cost_discount(r, c, ExactRational::new(5, 100)?)?;
    assert_eq!(sim5.revenue, ExactRational::from_i128(285));
    assert_eq!(sim5.cost, c);
    assert_eq!(sim5.profit, ExactRational::from_i128(165));
    assert_eq!(sim5.margin, ExactValue::Ratio(ExactRational::new(11, 19)?));
    assert_eq!(sim5.baseline_profit, ExactRational::from_i128(180));

    // 2. Exact affine parity discount: d = 23/60 (~38.33%) with ZERO residual.
    let parity = solve_parity_discount(r, c, p)?;
    assert_eq!(parity.discount_rate, ExactRational::new(23, 60)?);
    assert_eq!(parity.discount_rate.format_percent(2)?, "38.33%");
    assert_eq!(parity.simulated_revenue, ExactRational::from_i128(185));
    assert_eq!(parity.simulated_profit, p);
    assert_eq!(
        parity.margin,
        ExactValue::Ratio(ExactRational::new(13, 37)?)
    );
    assert_eq!(parity.substitution_residual, ExactRational::ZERO);

    // 3. Rounded 38.33% leaves a nonzero 0.01 residual.
    let rounded_res = substitution_residual(r, c, p, ExactRational::new(3833, 10_000)?)?;
    assert_eq!(rounded_res.format_decimal(2)?, "0.01");
    assert!(!rounded_res.is_zero());

    // 4. Follow-up at 10% leaves baseline and parity untouched.
    let sim10 = simulate_fixed_cost_discount(r, c, ExactRational::new(10, 100)?)?;
    assert_eq!(sim10.revenue, ExactRational::from_i128(270));
    assert_eq!(sim10.profit, ExactRational::from_i128(150));
    assert_eq!(sim10.margin, ExactValue::Ratio(ExactRational::new(5, 9)?));
    assert_eq!(sim10.baseline_revenue, r);
    Ok(())
}

#[test]
fn phase_6_domain_errors_endpoints_and_allowlisted_irr_adapter() -> TestResult {
    let r = ExactRational::from_i128(300);
    let c = ExactRational::from_i128(120);

    // Invalid discount domains.
    assert_eq!(
        simulate_fixed_cost_discount(r, c, ExactRational::new(-1, 100)?),
        Err(ScenarioError::RateOutOfDomain)
    );
    assert_eq!(
        simulate_fixed_cost_discount(r, c, ExactRational::new(105, 100)?),
        Err(ScenarioError::RateOutOfDomain)
    );

    // 100% discount endpoint yields zero revenue and undefined margin.
    let sim100 = simulate_fixed_cost_discount(r, c, ExactRational::ONE)?;
    assert_eq!(sim100.revenue, ExactRational::ZERO);
    assert_eq!(sim100.profit, ExactRational::from_i128(-120));
    assert_eq!(
        sim100.margin,
        ExactValue::Undefined(UndefinedReason::ZeroDenominator)
    );

    // Inversion domain guards (no clipping).
    assert_eq!(
        solve_parity_discount(ExactRational::ZERO, c, ExactRational::ZERO),
        Err(ScenarioError::ZeroRevenue)
    );
    assert_eq!(
        solve_parity_discount(ExactRational::from_i128(-50), c, ExactRational::ZERO),
        Err(ScenarioError::NegativeRevenue)
    );
    assert!(matches!(
        solve_parity_discount(r, c, ExactRational::from_i128(250)),
        Err(ScenarioError::Infeasible { .. })
    ));
    assert!(matches!(
        solve_parity_discount(r, c, ExactRational::from_i128(-200)),
        Err(ScenarioError::Infeasible { .. })
    ));

    // Allowlisted IRR adapter: unique root passes with Approximate label and tight residual.
    let irr = solve_irr_bounded(&[-100.0, 110.0], 0.1)?;
    assert_eq!(irr.precision, PrecisionStatus::Approximate);
    assert!((irr.rate - 0.1).abs() < 1e-9);
    assert!(irr.abs_npv_residual <= irr.tolerance);

    // Invalid sign convention & ambiguous multiple roots return typed errors.
    assert!(matches!(
        solve_irr_bounded(&[100.0, 50.0], 0.1),
        Err(ScenarioError::FinanceSolver(ref msg)) if msg == "invalid_sign_convention"
    ));
    assert!(matches!(
        solve_irr_bounded(&[-100.0, 230.0, -132.0], 0.1),
        Err(ScenarioError::FinanceSolver(ref msg)) if msg.starts_with("ambiguous_roots:")
    ));
    Ok(())
}
