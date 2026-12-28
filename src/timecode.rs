//! Times as people read and type them: `1:02.500`, `1:00:00`, `62.5`.

pub fn format(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    let (h, m, s, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{ms:03}")
    } else {
        format!("{m}:{s:02}.{ms:03}")
    }
}

pub fn parse(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    parts.iter().try_fold(0.0, |total, part| {
        let n: f64 = part.trim().replace(',', ".").parse().ok()?;
        (n.is_finite() && n >= 0.0).then_some(total * 60.0 + n)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format(0.0), "0:00.000");
        assert_eq!(format(62.5), "1:02.500");
        assert_eq!(format(59.9996), "1:00.000");
        assert_eq!(format(3723.004), "1:02:03.004");
    }

    #[test]
    fn parses() {
        assert_eq!(parse("62.5"), Some(62.5));
        assert_eq!(parse(" 1:02,5 "), Some(62.5));
        assert_eq!(parse("1:02:03"), Some(3723.0));
        for bad in ["", "abc", "1:", "-5", "1:2:3:4", "inf"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }
}
