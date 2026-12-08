//! Where a favourite goes among its siblings: a number between its
//! neighbours', so a move changes only the one that moved.

/// The order for an item placed among `siblings` (`(id, order)`, in order):
/// before one, after one, or, with neither, at the end.
pub fn place(
    siblings: &[(String, f64)],
    before: Option<&str>,
    after: Option<&str>,
) -> Result<f64, String> {
    let at = |id: &str| {
        siblings
            .iter()
            .position(|(s, _)| s == id)
            .ok_or_else(|| format!("no favourite `{id}` beside it"))
    };
    let (low, high) = match (before, after) {
        (Some(_), Some(_)) => return Err("move it before one or after one, not both".into()),
        (Some(b), None) => {
            let i = at(b)?;
            (i.checked_sub(1).map(|j| siblings[j].1), Some(siblings[i].1))
        }
        (None, Some(a)) => {
            let i = at(a)?;
            (Some(siblings[i].1), siblings.get(i + 1).map(|s| s.1))
        }
        (None, None) => (siblings.last().map(|s| s.1), None),
    };
    Ok(match (low, high) {
        (None, None) => 1.0,
        (Some(l), None) => l + 1.0,
        (None, Some(h)) => h - 1.0,
        (Some(l), Some(h)) => f64::midpoint(l, h),
    })
}

#[cfg(test)]
mod tests {
    use super::place;

    fn sibs(list: &[(&str, f64)]) -> Vec<(String, f64)> {
        list.iter().map(|(id, o)| ((*id).to_owned(), *o)).collect()
    }

    #[test]
    fn an_item_goes_between_its_neighbours_or_at_an_end() {
        let s = sibs(&[("a", 1.0), ("b", 2.0), ("c", 3.0)]);
        assert_eq!(place(&[], None, None), Ok(1.0));
        assert_eq!(place(&s, None, None), Ok(4.0));
        assert_eq!(place(&s, Some("a"), None), Ok(0.0));
        assert_eq!(place(&s, Some("b"), None), Ok(1.5));
        assert_eq!(place(&s, None, Some("b")), Ok(2.5));
        assert_eq!(place(&s, None, Some("c")), Ok(4.0));
        assert!(place(&s, Some("z"), None).is_err());
        assert!(place(&s, Some("a"), Some("b")).is_err());
    }
}
