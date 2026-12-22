use std::collections::BTreeMap;

use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::calculation::{
    CalendarEvent, build_dense_series, check_calendar_budgets, compare_with_preceding,
    compute_rolling_windows, compute_running_totals, format_days, parse_inclusive_range,
    parse_iso_date_days, select_best_windows,
};
use zeo_engine::analytics::{
    AnalyticsError, ExactRational, ExactValue, GraphLimits, UndefinedReason,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn case_b_events() -> TestResult<Vec<CalendarEvent>> {
    let costs = BTreeMap::from([("p1", 40_i128), ("p2", 30), ("p3", 20), ("p4", 50)]);
    let raw = [
        ("2026-07-01", "East", "p2", 1_i128, 55_i128, "Delivered"),
        ("2026-07-07", "East", "p3", 1, 60, "Delivered"),
        ("2026-07-08", "East", "p1", 1, 120, "Delivered"),
        ("2026-07-11", "East", "p2", 2, 90, "Delivered"),
        ("2026-07-14", "East", "p3", 1, 90, "Delivered"),
        ("2026-07-01", "West", "p4", 1, 220, "Delivered"),
        ("2026-09-30", "West", "p4", 1, 200, "Delivered"),
        ("2026-07-12", "West", "p1", 1, 999, "Cancelled"),
        ("2026-06-30", "East", "p1", 1, 999, "Delivered"),
        ("2026-10-01", "West", "p1", 1, 999, "Delivered"),
    ];
    let mut out = Vec::new();
    for &(date_s, city, sku, units, net, status) in &raw {
        if status != "Delivered" {
            continue;
        }
        let day = parse_iso_date_days(date_s).ok_or("bad date")?;
        let unit_cost = *costs.get(sku).ok_or("bad sku")?;
        out.push(CalendarEvent {
            partition_key: city.to_owned(),
            day,
            revenue: ExactRational::from_i128(net),
            cost: ExactRational::from_i128(units * unit_cost),
            order_count: 1,
        });
    }
    Ok(out)
}

#[test]
fn phase_5_case_b_all_172_windows_match_independent_enumeration() -> TestResult {
    let events = case_b_events()?;
    let (start, end_excl) = parse_inclusive_range("2026-07-01", "2026-09-30")?;
    let series = build_dense_series(
        &events,
        start,
        end_excl,
        &GraphLimits::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!(series.total_days, 92);
    assert_eq!(
        series.partitions,
        vec!["East".to_owned(), "West".to_owned()]
    );

    let windows = compute_rolling_windows(
        &series,
        7,
        &GraphLimits::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!(windows.len(), 172);
    assert_eq!(windows.iter().filter(|w| w.is_empty).count(), 156);

    // Cross-check EVERY window against an independent direct event filter.
    for w in &windows {
        let mut d_orders = 0_u64;
        let mut d_rev = ExactRational::ZERO;
        let mut d_cost = ExactRational::ZERO;
        for ev in &events {
            if ev.partition_key == w.partition_key
                && ev.day >= w.start_day
                && ev.day <= w.end_day_inclusive
            {
                d_orders += ev.order_count;
                d_rev = d_rev.checked_add(ev.revenue)?;
                d_cost = d_cost.checked_add(ev.cost)?;
            }
        }
        assert_eq!(w.order_count, d_orders);
        assert_eq!(w.revenue, d_rev);
        assert_eq!(w.cost, d_cost);
        assert_eq!(w.profit, d_rev.checked_sub(d_cost)?);
    }

    // Winner: East, 2026-07-08..=2026-07-14 (orders 3, rev 300, cost 120, profit 180).
    let winners = select_best_windows(&windows);
    assert_eq!(winners.len(), 1);
    let win = &winners[0];
    assert_eq!(win.partition_key, "East");
    assert_eq!(format_days(win.start_day), "2026-07-08");
    assert_eq!(format_days(win.end_day_inclusive), "2026-07-14");
    assert_eq!(win.order_count, 3);
    assert_eq!(win.revenue, ExactRational::from_i128(300));
    assert_eq!(win.cost, ExactRational::from_i128(120));
    assert_eq!(win.profit, ExactRational::from_i128(180));
    assert_eq!((win.active_days, win.empty_days), (3, 4));

    // Preceding window: East 2026-07-01..=2026-07-07, profit 65, growth 23/13 = 176.92%.
    let cmp = compare_with_preceding(win, &windows);
    let prev = cmp.preceding.ok_or("missing predecessor")?;
    assert_eq!(format_days(prev.start_day), "2026-07-01");
    assert_eq!(format_days(prev.end_day_inclusive), "2026-07-07");
    assert_eq!(prev.order_count, 2);
    assert_eq!(prev.profit, ExactRational::from_i128(65));
    assert_eq!(cmp.abs_profit_change, Some(ExactRational::from_i128(115)));
    assert_eq!(cmp.growth, ExactValue::Ratio(ExactRational::new(23, 13)?));

    // Running totals for East match exact end-of-period values.
    let running = compute_running_totals(&series)?;
    let east_last = running
        .iter()
        .rev()
        .find(|p| p.partition_key == "East")
        .ok_or("missing east running total")?;
    assert_eq!(east_last.cumulative_orders, 5);
    assert_eq!(east_last.cumulative_revenue, ExactRational::from_i128(415));
    assert_eq!(east_last.cumulative_cost, ExactRational::from_i128(170));
    assert_eq!(east_last.cumulative_profit, ExactRational::from_i128(245));
    Ok(())
}

#[test]
fn phase_5_calendar_boundaries_leap_day_and_growth_edge_cases() -> TestResult {
    let cancel = CancellationToken::new();
    let limits = GraphLimits::default();

    // 1. Six-day range with width 7 yields zero complete windows.
    let (s6, e6) = parse_inclusive_range("2026-07-01", "2026-07-06")?;
    let ev6 = vec![CalendarEvent {
        partition_key: "East".to_owned(),
        day: s6,
        revenue: ExactRational::from_i128(100),
        cost: ExactRational::from_i128(40),
        order_count: 1,
    }];
    let ser6 = build_dense_series(&ev6, s6, e6, &limits, &cancel)?;
    assert!(compute_rolling_windows(&ser6, 7, &limits, &cancel)?.is_empty());

    // 2. Seven-day range with width 7 yields exactly 1 window, and day-one winner keeps OutOfRange predecessor.
    let (s7, e7) = parse_inclusive_range("2026-07-01", "2026-07-07")?;
    let ser7 = build_dense_series(&ev6, s7, e7, &limits, &cancel)?;
    let w7 = compute_rolling_windows(&ser7, 7, &limits, &cancel)?;
    assert_eq!(w7.len(), 1);
    let cmp7 = compare_with_preceding(&w7[0], &w7);
    assert!(cmp7.preceding.is_none());
    assert_eq!(
        cmp7.growth,
        ExactValue::Undefined(UndefinedReason::OutOfRange)
    );

    // 3. Leap day (2024-02-29) counts properly in rolling windows.
    let (sl, el) = parse_inclusive_range("2024-02-26", "2024-03-03")?;
    let ev_leap = vec![CalendarEvent {
        partition_key: "A".to_owned(),
        day: parse_iso_date_days("2024-02-29").ok_or("bad leap day")?,
        revenue: ExactRational::from_i128(50),
        cost: ExactRational::from_i128(10),
        order_count: 1,
    }];
    let ser_l = build_dense_series(&ev_leap, sl, el, &limits, &cancel)?;
    assert_eq!(ser_l.total_days, 7);
    let wl = compute_rolling_windows(&ser_l, 7, &limits, &cancel)?;
    assert_eq!(wl.len(), 1);
    assert_eq!(wl[0].profit, ExactRational::from_i128(40));

    // 4. Zero prior profit -> ZeroDenominator; negative prior profit -> NegativeBaseGrowth.
    let (sp, ep) = parse_inclusive_range("2026-07-01", "2026-07-02")?;
    let ev_zero = vec![CalendarEvent {
        partition_key: "Z".to_owned(),
        day: sp + 1,
        revenue: ExactRational::from_i128(10),
        cost: ExactRational::ZERO,
        order_count: 1,
    }];
    let ser_z = build_dense_series(&ev_zero, sp, ep, &limits, &cancel)?;
    let wz = compute_rolling_windows(&ser_z, 1, &limits, &cancel)?;
    let cmp_z = compare_with_preceding(&wz[1], &wz);
    assert_eq!(cmp_z.abs_profit_change, Some(ExactRational::from_i128(10)));
    assert_eq!(
        cmp_z.growth,
        ExactValue::Undefined(UndefinedReason::ZeroDenominator)
    );

    let ev_neg = vec![
        CalendarEvent {
            partition_key: "N".to_owned(),
            day: sp,
            revenue: ExactRational::from_i128(10),
            cost: ExactRational::from_i128(30),
            order_count: 1,
        },
        CalendarEvent {
            partition_key: "N".to_owned(),
            day: sp + 1,
            revenue: ExactRational::from_i128(20),
            cost: ExactRational::ZERO,
            order_count: 1,
        },
    ];
    let ser_n = build_dense_series(&ev_neg, sp, ep, &limits, &cancel)?;
    let wn = compute_rolling_windows(&ser_n, 1, &limits, &cancel)?;
    let cmp_n = compare_with_preceding(&wn[1], &wn);
    assert_eq!(cmp_n.abs_profit_change, Some(ExactRational::from_i128(40)));
    assert_eq!(
        cmp_n.growth,
        ExactValue::Undefined(UndefinedReason::NegativeBaseGrowth)
    );

    // 5. Reject 1900–2100 daily range immediately before allocation.
    assert!(matches!(
        check_calendar_budgets(1, 73_049, 3, Some(7), &limits),
        Err(AnalyticsError::LimitExceeded { .. })
    ));
    Ok(())
}
