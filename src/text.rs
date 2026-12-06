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

/// Decimal floats: optional sign, digits with an optional fraction (at least one digit),
/// optional exponent. No spaces, no hex. Correctly rounded. Also exactly what `str` prints for the
/// values that aren't finite, `inf`, `-inf` (or `+inf`) and `NaN`, so every Float round-trips
/// (#18); other spellings (`Infinity`, `nan`) aren't accepted.
pub fn parse_float(s: &str) -> Option<f64> {
    match s {
        "inf" | "+inf" => return Some(f64::INFINITY),
        "-inf" => return Some(f64::NEG_INFINITY),
        "NaN" => return Some(f64::NAN),
        _ => {}
    }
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

// ---- M1 strings: slices, find, replace, case (mirrored in runtime/trine_rt.h) ----

/// The byte offset of character `i` (`i` may be the length: the end).
fn char_byte(s: &str, i: usize) -> usize {
    s.char_indices().nth(i).map_or(s.len(), |(b, _)| b)
}

/// `s[lo:hi]` in characters; None unless 0 <= lo <= hi <= the length.
pub fn slice(s: &str, lo: i64, hi: i64) -> Option<&str> {
    let n = s.chars().count() as i64;
    if lo < 0 || hi < lo || hi > n {
        return None;
    }
    Some(&s[char_byte(s, lo as usize)..char_byte(s, hi as usize)])
}

/// The message for a slice out of bounds (the same in every engine).
pub fn slice_error(lo: i64, hi: Option<i64>, what: &str, len: i64) -> String {
    let neg = neg_hint(lo.min(hi.unwrap_or(0)));
    match hi {
        Some(h) => format!("slice [{}:{}] is out of bounds for a {} of length {}{}", lo, h, what, len, neg),
        None => format!("slice [{}:] is out of bounds for a {} of length {}{}", lo, what, len, neg),
    }
}

/// Added to an out-of-bounds message for a negative index (the same in every engine).
pub fn neg_hint(i: i64) -> &'static str {
    if i < 0 {
        " (Trine has no negative indexes: the last one is len - 1)"
    } else {
        ""
    }
}

/// The character index of the first `sub` in `s` (an empty `sub` is found at 0).
pub fn find(s: &str, sub: &str) -> Option<i64> {
    s.find(sub).map(|b| s[..b].chars().count() as i64)
}

/// Every `old` replaced by `new`, left to right; None when `old` is empty.
pub fn replace(s: &str, old: &str, new: &str) -> Option<String> {
    (!old.is_empty()).then(|| s.replace(old, new))
}
