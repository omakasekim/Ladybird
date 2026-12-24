//! Comparing versions of Ladybird.

/// (major, minor) of a version like `0.6.0`.
pub fn major_minor(v: &str) -> Option<(u32, u32)> {
    let mut it = v.split(['.', '-', '+']);
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

/// All three numbers, in the order of releases; `None` for anything else.
pub fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut parts = v.split('.');
    let mut next = || parts.next()?.parse().ok();
    let n = [next()?, next()?, next()?];
    parts.next().is_none().then_some(n)
}

/// Whether `a` can have things in its files and its protocol that `b` does not know: a later
/// first or second number. The last one only counts small changes. False when one is no version.
///
/// ```
/// use lb_common::version::newer;
/// assert!(newer("0.10.0", "0.9.3") && newer("1.0.0", "0.9.3"));
/// assert!(!newer("0.9.3", "0.9.0") && !newer("dev", "0.9.0"));
/// ```
pub fn newer(a: &str, b: &str) -> bool {
    matches!((major_minor(a), major_minor(b)), (Some(a), Some(b)) if a > b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert_eq!(major_minor("0.6.0"), Some((0, 6)));
        assert_eq!(major_minor("1.10-rc1"), Some((1, 10)));
        assert!(newer("1.0.0", "0.99.0"));
        assert_eq!(major_minor("dev"), None);
    }

    #[test]
    fn versions_have_three_numbers() {
        assert!(numbers("1.10.0") > numbers("1.9.9"));
        assert!(numbers("2.0.0") > numbers("1.99.99"));
        for v in ["", "1", "1.2", "1.2.3.4", "1.2.x", "1.2.3-rc1"] {
            assert_eq!(numbers(v), None, "{v}");
        }
    }
}
