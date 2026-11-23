//! Choose which checkout patches a dependency when several match.
//!
//! A `--pick` value names a checkout by its label, or by any contiguous run
//! of whole label components (`r-wt` picks `work/r-wt`, `work` picks
//! `work/r`). When no candidate matches whole components, any substring of a
//! label does (`extract-substrate` picks `w/rust-support--extract-substrate`).
//! It must select exactly one candidate.

use crate::scan::Checkout;

#[derive(Debug, PartialEq, Eq)]
pub enum Selection<'a> {
    /// Nothing matched: the dependency is left on its pin.
    None,
    /// Exactly one checkout: use it.
    One(&'a Checkout),
    /// More than one and no pick decides: the caller must ask.
    Ambiguous(Vec<&'a Checkout>),
    /// The pick matched no candidate.
    UnknownPick,
}

pub fn select<'a>(candidates: &'a [Checkout], pick: Option<&str>) -> Selection<'a> {
    if candidates.is_empty() {
        return Selection::None;
    }
    let matched: Vec<&Checkout> = match pick {
        None => candidates.iter().collect(),
        Some(pick) => matching(candidates, pick),
    };
    match matched.as_slice() {
        [] => Selection::UnknownPick,
        [one] => Selection::One(one),
        _ => Selection::Ambiguous(matched),
    }
}

/// The candidates `pick` names: those it matches by whole components, or,
/// when there are none, those whose label contains it.
pub fn matching<'a>(candidates: &'a [Checkout], pick: &str) -> Vec<&'a Checkout> {
    let whole: Vec<&Checkout> = candidates
        .iter()
        .filter(|c| picks(&c.label, pick))
        .collect();
    if !whole.is_empty() || pick.is_empty() {
        return whole;
    }
    candidates
        .iter()
        .filter(|c| c.label.contains(pick))
        .collect()
}

/// Whether `pick` is a contiguous run of `label`'s whole components.
pub fn picks(label: &str, pick: &str) -> bool {
    let pick: Vec<&str> = pick.split('/').filter(|c| !c.is_empty()).collect();
    let label: Vec<&str> = label.split('/').collect();
    !pick.is_empty() && label.windows(pick.len()).any(|run| run == pick.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn co(label: &str) -> Checkout {
        Checkout {
            path: PathBuf::from("/h").join(label),
            label: label.into(),
            remotes: vec![],
        }
    }

    #[test]
    fn test_select_single_candidate_without_pick() {
        let c = [co("r")];

        assert_eq!(select(&c, None), Selection::One(&c[0]));
    }

    #[test]
    fn test_select_no_candidates_is_none() {
        assert_eq!(select(&[], None), Selection::None);
        assert_eq!(select(&[], Some("r")), Selection::None);
    }

    #[test]
    fn test_select_many_without_pick_is_ambiguous() {
        let c = [co("r"), co("r-wt")];

        assert_eq!(select(&c, None), Selection::Ambiguous(vec![&c[0], &c[1]]));
    }

    #[test]
    fn test_select_pick_by_full_label() {
        let c = [co("work/r"), co("work/r-wt")];

        assert_eq!(select(&c, Some("work/r-wt")), Selection::One(&c[1]));
    }

    #[test]
    fn test_select_pick_by_trailing_components() {
        let c = [co("work/r"), co("play/r-wt")];

        assert_eq!(select(&c, Some("r-wt")), Selection::One(&c[1]));
    }

    #[test]
    fn test_select_pick_by_leading_or_middle_components() {
        let c = [co("dev/r"), co("wt/r"), co("a/mid/r")];

        assert_eq!(select(&c, Some("dev")), Selection::One(&c[0]));
        assert_eq!(select(&c, Some("mid")), Selection::One(&c[2]));
        assert_eq!(select(&c, Some("a/mid")), Selection::One(&c[2]));
        assert_eq!(select(&c, Some("de")), Selection::One(&c[0]));
    }

    #[test]
    fn test_select_pick_falls_back_to_a_substring_of_the_label() {
        let c = [
            co("w/rust-support"),
            co("w/rust-support--extract-substrate"),
        ];

        assert_eq!(select(&c, Some("extract-substrate")), Selection::One(&c[1]));
    }

    #[test]
    fn test_select_whole_component_match_beats_a_substring_match() {
        let c = [
            co("w/rust-support"),
            co("w/rust-support--extract-substrate"),
        ];

        assert_eq!(select(&c, Some("rust-support")), Selection::One(&c[0]));
    }

    #[test]
    fn test_select_substring_matching_several_is_ambiguous() {
        let c = [co("w/r--a1"), co("w/r--a2"), co("w/q")];

        assert_eq!(
            select(&c, Some("--a")),
            Selection::Ambiguous(vec![&c[0], &c[1]])
        );
    }

    #[test]
    fn test_select_pick_matches_whole_components_only() {
        let c = [co("work/r"), co("work/xr")];

        assert_eq!(select(&c, Some("r")), Selection::One(&c[0]));
    }

    #[test]
    fn test_select_pick_matching_several_is_still_ambiguous() {
        let c = [co("a/r"), co("b/r")];

        assert_eq!(
            select(&c, Some("r")),
            Selection::Ambiguous(vec![&c[0], &c[1]])
        );
    }

    #[test]
    fn test_select_pick_matching_nothing_is_unknown() {
        let c = [co("r"), co("r-wt")];

        assert_eq!(select(&c, Some("zzz")), Selection::UnknownPick);
    }

    #[test]
    fn test_select_pick_must_match_even_a_single_candidate() {
        let c = [co("r")];

        assert_eq!(select(&c, Some("zzz")), Selection::UnknownPick);
    }
}
