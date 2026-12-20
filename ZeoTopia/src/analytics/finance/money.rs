/// Format the existing two-decimal sheet currencies without a floating-point conversion.
pub(in crate::analytics) fn money(amount: i128, currency: &str) -> String {
    let symbol = match currency {
        "INR" => "₹",
        "USD" => "$",
        _ => currency,
    };
    let sign = if amount < 0 { "-" } else { "" };
    let digits = (amount.unsigned_abs() / 100).to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',')
        }
        grouped.push(c);
    }
    format!("{sign}{symbol}{grouped}.{:02}", amount.unsigned_abs() % 100)
}

#[cfg(test)]
mod tests {
    use super::money;
    #[test]
    fn formats_signed_minor_units_without_precision_loss() {
        assert_eq!(money(-5, "INR"), "-₹0.05");
        assert_eq!(
            money(9_007_199_254_740_993, "USD"),
            "$90,071,992,547,409.93"
        );
    }
}
