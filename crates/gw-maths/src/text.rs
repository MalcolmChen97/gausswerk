//! Numbers as text, as the app shows them.

/// A count of splats, triangles or faces in groups of three digits:
/// 1234567 → "1 234 567". The gaps are no-break spaces (egui's default font
/// has no thin space), so a count never wraps across lines.
pub fn format_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() * 2);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('\u{a0}');
        }
        out.push(digit);
    }
    out
}

/// A length in the scene's units as meters or centimeters, if the scene's
/// scale is known (~units_per_meter~, as the document has it),
/// else in units: "25.0 cm", "2.500 m", "0.1234 units".
pub fn format_length(length: f32, units_per_meter: Option<f32>) -> String {
    match units_per_meter {
        Some(u) => {
            let meters = length / u;
            // Where it would round to "100.0 cm", meters instead.
            if meters.abs() < 0.9995 {
                format!("{:.1} cm", meters * 100.0)
            } else {
                format!("{meters:.3} m")
            }
        }
        None => format!("{length:.4} units"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_in_thousands() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1\u{a0}000");
        assert_eq!(format_count(65_536), "65\u{a0}536");
        assert_eq!(format_count(1_234_567), "1\u{a0}234\u{a0}567");
    }
}
