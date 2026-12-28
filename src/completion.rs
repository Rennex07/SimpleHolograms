//! Completion for the greedy edit argument, without replacing its earlier words.

use crate::data::LineEdit;

pub const EDITS: [&str; 5] = [
    "addline",
    "setline",
    "removeline",
    "insertbefore",
    "insertafter",
];

/// Shorthands that add a row which is not text.
pub const ROW_EDITS: [&str; 3] = ["additem", "addblock", "addspace"];

/// The registry is far longer than a suggestion list can show.
const MAX_ITEMS: usize = 100;

/// Completes `<name> <option> [value]`, where values follow the option `add`.
pub fn options(
    input: &str,
    holograms: &[(String, usize)],
    options: &[&str],
    values: &[&str],
) -> (usize, Vec<String>) {
    let start = word_start(input);
    let previous: Vec<_> = input[..start].split_whitespace().collect();
    let candidates: Vec<String> = match previous.as_slice() {
        [] => holograms.iter().map(|(name, _)| name.clone()).collect(),
        [_] => options.iter().map(|option| option.to_string()).collect(),
        [_, "add"] => values.iter().map(|value| value.to_string()).collect(),
        _ => Vec::new(),
    };
    (start, matching(candidates, &input[start..]))
}

fn word_start(input: &str) -> usize {
    input
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8())
}

fn matching(candidates: Vec<String>, prefix: &str) -> Vec<String> {
    let prefix = prefix.to_lowercase();
    candidates
        .into_iter()
        .filter(|value| value.to_lowercase().starts_with(&prefix))
        .collect()
}

pub fn suggestions(
    input: &str,
    editing: bool,
    holograms: &[(String, usize)],
    allowed_edits: &[&str],
) -> (usize, Vec<String>) {
    let start = word_start(input);
    let previous: Vec<_> = input[..start].split_whitespace().collect();
    let candidates: Vec<String> = match previous.as_slice() {
        [] => holograms.iter().map(|(name, _)| name.clone()).collect(),
        [name]
            if editing
                && holograms
                    .iter()
                    .any(|(known, _)| known.eq_ignore_ascii_case(name)) =>
        {
            allowed_edits.iter().map(|edit| edit.to_string()).collect()
        }
        [_, edit] if editing && edit.eq_ignore_ascii_case("additem") => {
            let prefix = input[start..].to_lowercase();
            crate::rows::item_names()
                .skip(1)
                .filter(|name| name.starts_with(&prefix))
                .take(MAX_ITEMS)
                .map(str::to_string)
                .collect()
        }
        [name, edit]
            if editing
                && allowed_edits
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(edit)) =>
        {
            let count = holograms
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(name))
                .map(|(_, count)| *count);
            match (count, LineEdit::parse(edit)) {
                (Some(count), Some(edit)) if edit != LineEdit::Add => {
                    let first = usize::from(edit != LineEdit::InsertAfter);
                    let last =
                        count + usize::from(matches!(edit, LineEdit::Set | LineEdit::InsertBefore));
                    (first..=last).map(|line| line.to_string()).collect()
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    };
    (start, matching(candidates, &input[start..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(input: &str) -> (usize, Vec<String>) {
        suggestions(
            input,
            true,
            &[("spawn".into(), 2), ("欢迎".into(), 1)],
            &EDITS,
        )
    }

    #[test]
    fn completes_items_and_options() {
        assert_eq!(complete("spawn additem diamond_sw").1, ["diamond_sword"]);
        assert_eq!(complete("spawn additem ").1.len(), MAX_ITEMS);
        let holograms = [("spawn".to_string(), 2)];
        let page = |input| options(input, &holograms, &["add", "remove"], &["PAGE:"]);
        assert_eq!(page("sp").1, ["spawn"]);
        assert_eq!(page("spawn r"), (6, vec!["remove".into()]));
        assert_eq!(page("spawn add p").1, ["PAGE:"]);
        assert!(page("spawn remove ").1.is_empty());
    }

    #[test]
    fn completes_names_and_every_edit_operation() {
        assert_eq!(complete("sp"), (0, vec!["spawn".into()]));
        assert_eq!(
            complete("spawn "),
            (6, EDITS.iter().map(|s| s.to_string()).collect())
        );
        assert_eq!(complete("spawn ins").1, ["insertbefore", "insertafter"]);
        assert_eq!(complete("SPAWN SET").1, ["setline"]);
    }

    #[test]
    fn line_numbers_follow_the_operation_bounds() {
        assert_eq!(complete("spawn setline ").1, ["1", "2", "3"]);
        assert_eq!(complete("spawn removeline ").1, ["1", "2"]);
        assert_eq!(complete("spawn insertbefore ").1, ["1", "2", "3"]);
        assert_eq!(complete("spawn insertafter ").1, ["0", "1", "2"]);
        assert!(complete("spawn addline ").1.is_empty());
        assert!(complete("spawn setline 1 new text").1.is_empty());
    }

    #[test]
    fn replaces_only_the_current_word_even_with_unicode_and_extra_spaces() {
        let input = "欢迎  set";
        let (start, values) = complete(input);
        assert_eq!(&input[start..], "set");
        assert_eq!(values, ["setline"]);
        assert_eq!(complete("spawn removeline 2").1, ["2"]);
    }

    #[test]
    fn unknown_names_and_disallowed_edits_offer_no_followups() {
        assert!(complete("missing ").1.is_empty());
        assert!(complete("spawn missing ").1.is_empty());
        let names = [("spawn".into(), 2)];
        assert_eq!(
            suggestions("spawn ", true, &names, &["addline"]).1,
            ["addline"]
        );
        assert!(
            suggestions("spawn removeline ", true, &names, &["addline"])
                .1
                .is_empty()
        );
        assert!(suggestions("spawn ", false, &names, &EDITS).1.is_empty());
    }
}
