//! Text basics (#46), shared by the interpreter and the VM. The native runtime implements the
//! same rules (`trine_rt.h`, "text basics"); the differential fuzzer compares them.

/// Optional sign, then one or more ASCII digits; `None` if anything else or out of range.
pub fn parse_int(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let (neg, digits) = match b.first() {
        Some(b'-') => (true, &b[1..]),
        Some(b'+') => (false, &b[1..]),
        _ => (false, b),
    };
    if digits.is_empty() || !digits.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut v: i64 = 0;
    for &c in digits {
        let d = (c - b'0') as i64;
        v = v.checked_mul(10)?;
        v = if neg { v.checked_sub(d)? } else { v.checked_add(d)? };
    }
    Some(v)
}

/// Decimal floats only: optional sign, digits with an optional fraction (at least one digit),
/// optional exponent. No spaces, no "inf"/"nan", no hex. Correctly rounded.
pub fn parse_float(s: &str) -> Option<f64> {
    if !float_syntax(s.as_bytes()) {
        return None;
    }
    s.parse::<f64>().ok()
}

pub fn float_syntax(b: &[u8]) -> bool {
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == b.len()
}

/// ASCII whitespace (space, tab, newline, carriage return) removed from both ends.
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
}

/// `x` with exactly `d` decimals (0..=17), correctly rounded; NaN and infinities as `str` shows them.
pub fn format_float(x: f64, d: i64) -> Option<String> {
    if !(0..=17).contains(&d) {
        return None;
    }
    Some(if x.is_nan() {
        "NaN".into()
    } else if x.is_infinite() {
        if x > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{:.*}", d as usize, x)
    })
}
