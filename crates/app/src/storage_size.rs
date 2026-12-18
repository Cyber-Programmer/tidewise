//! Sizes the way the Storage screen writes them (WBS 9.2a). Only Storage uses this; Clean up and Apps keep
//! `size_text::format_size`.
//!
//! Units are MB and GB only. The number is rounded first and the unit picked after, so "10.0 GB" and "1,000 MB" never
//! appear. Below 10 of a unit: one decimal. From 10: whole numbers with thousands commas. Anything above zero never
//! reads "0". Parts that are rounded are not adjusted to add up to the total: the exact bytes are in the technical
//! details.

/// "182 GB", "3.1 GB", "1,000 GB", "less than 1 MB".
pub fn storage_size(bytes: u64) -> String {
    if bytes == 0 {
        return "0 MB".to_string();
    }
    let tenths_of_mb = divide_rounded(bytes, 100_000);
    if tenths_of_mb == 0 {
        return "less than 1 MB".to_string();
    }
    if tenths_of_mb < 100 {
        return format!("{}.{} MB", tenths_of_mb / 10, tenths_of_mb % 10);
    }
    // Whole megabytes; 1,000 of them is a gigabyte, so that case is left to the gigabytes below.
    let megabytes = divide_rounded(bytes, 1_000_000);
    if megabytes < 1_000 {
        return format!("{megabytes} MB");
    }
    let tenths_of_gb = divide_rounded(bytes, 100_000_000);
    if tenths_of_gb < 100 {
        return format!("{}.{} GB", tenths_of_gb / 10, tenths_of_gb % 10);
    }
    format!("{} GB", with_commas(divide_rounded(bytes, 1_000_000_000)))
}

/// `number / unit` rounded to the nearest whole number, halves up. Cannot overflow.
fn divide_rounded(number: u64, unit: u64) -> u64 {
    number / unit + u64::from(number % unit >= unit / 2)
}

/// "18,446", with a comma between every three digits.
fn with_commas(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_zero_megabytes_and_a_little_is_never_zero() {
        assert_eq!(storage_size(0), "0 MB");
        assert_eq!(storage_size(1), "less than 1 MB");
        assert_eq!(storage_size(49_999), "less than 1 MB");
        assert_eq!(storage_size(50_000), "0.1 MB");
    }

    #[test]
    fn below_ten_of_a_unit_there_is_one_decimal() {
        assert_eq!(storage_size(1_250_000), "1.3 MB");
        assert_eq!(storage_size(9_940_000), "9.9 MB");
        assert_eq!(storage_size(3_100_000_000), "3.1 GB");
        assert_eq!(storage_size(9_940_000_000), "9.9 GB");
    }

    #[test]
    fn the_number_is_rounded_before_the_unit_is_chosen() {
        // 9.96 MB rounds to 10 MB, not "10.0 MB".
        assert_eq!(storage_size(9_960_000), "10 MB");
        assert_eq!(storage_size(999_400_000), "999 MB");
        // 999.9 MB is 1.0 GB, never "1,000 MB".
        assert_eq!(storage_size(999_900_000), "1.0 GB");
        assert_eq!(storage_size(999_500_000), "1.0 GB");
        // 9.96 GB is 10 GB, never "10.0 GB".
        assert_eq!(storage_size(9_960_000_000), "10 GB");
    }

    #[test]
    fn from_ten_there_are_whole_numbers_and_commas() {
        assert_eq!(storage_size(182_000_000_000), "182 GB");
        assert_eq!(storage_size(999_600_000_000), "1,000 GB");
        assert_eq!(storage_size(1_000_000_000_000), "1,000 GB");
        assert_eq!(storage_size(20_000_000_000_000), "20,000 GB");
    }

    #[test]
    fn the_largest_number_does_not_panic() {
        assert_eq!(storage_size(u64::MAX), "18,446,744,074 GB");
    }
}
