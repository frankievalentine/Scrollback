//! The heading type. Headings are set in Geist, and some of their letters
//! in Geist Pixel. Which ones is never random: every letter has a fixed rank
//! from its place in the text, so a heading looks the same each time it is
//! drawn, and a larger share only adds letters to a smaller one. The older a
//! session, the larger the share.

use crate::theme::{PIXEL_FONT, SHOW_FONT};
use gpui::{font, Hsla, SharedString, StyledText, TextRun};
use std::ops::Range;

/// How much of a day's heading is in pixels: more, the longer ago it was.
pub fn share_for_day(day: &str) -> f32 {
    match day {
        "Today" => 0.2,
        "Yesterday" => 0.45,
        _ => 0.8,
    }
}

/// A session's title carries fewer pixel letters than its day's heading, as
/// it is longer and has to be read.
pub fn share_for_title(day: &str) -> f32 {
    share_for_day(day) * 0.45
}

fn rank(text: &str, at: usize, length: usize) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    let place = format!("#{at}#{length}");
    for c in text.chars().flat_map(char::to_lowercase).chain(place.chars()) {
        hash = (hash ^ c as u32).wrapping_mul(16_777_619);
    }
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(1_540_483_477);
    hash ^ (hash >> 15)
}

/// Join single characters' ranges into runs.
fn joined(ranges: impl IntoIterator<Item = Range<usize>>) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match runs.last_mut() {
            Some(last) if last.end == range.start => last.end = range.end,
            _ => runs.push(range),
        }
    }
    runs
}

/// The byte ranges of `text` to draw in pixels: `share` of its letters and
/// digits, and always at least one.
pub fn some_letters(text: &str, share: f32) -> Vec<Range<usize>> {
    let length = text.encode_utf16().count();
    let mut letters: Vec<(u32, Range<usize>)> = text
        .char_indices()
        .enumerate()
        .filter(|(_, (_, c))| c.is_ascii_alphanumeric())
        .map(|(at, (byte, c))| (rank(text, at, length), byte..byte + c.len_utf8()))
        .collect();
    letters.sort_by_key(|(rank, _)| *rank);
    let count = ((letters.len() as f32 * share).round() as usize).max(1);
    letters.truncate(count);
    let mut chosen: Vec<Range<usize>> = letters.into_iter().map(|(_, range)| range).collect();
    chosen.sort_by_key(|range| range.start);
    joined(chosen)
}

/// The units in a figure, such as the `h` and `min` of "2 h 31 min".
pub fn units(value: &str) -> Vec<Range<usize>> {
    joined(
        value
            .char_indices()
            .filter(|(_, c)| c.is_alphabetic())
            .map(|(byte, c)| byte..byte + c.len_utf8()),
    )
}

/// The byte ranges of the characters at `matches`, which are in order.
pub fn matched(text: &str, matches: &[u32]) -> Vec<Range<usize>> {
    joined(
        text.char_indices()
            .enumerate()
            .filter(|(at, _)| matches.binary_search(&(*at as u32)).is_ok())
            .map(|(_, (byte, c))| byte..byte + c.len_utf8()),
    )
}

/// `text` in the heading font, with `pixels` of it in the pixel font. The
/// size and line height come from the element around it.
pub fn mixed(text: impl Into<SharedString>, pixels: &[Range<usize>], color: Hsla) -> StyledText {
    let text: SharedString = text.into();
    let run = |len: usize, family: &'static str| TextRun {
        len,
        font: font(family),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::new();
    let mut at = 0;
    for range in pixels {
        if range.start > at {
            runs.push(run(range.start - at, SHOW_FONT));
        }
        runs.push(run(range.len(), PIXEL_FONT));
        at = range.end;
    }
    if text.len() > at {
        runs.push(run(text.len() - at, SHOW_FONT));
    }
    StyledText::new(text).with_runs(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters(ranges: &[Range<usize>]) -> usize {
        ranges.iter().map(|range| range.len()).sum()
    }

    #[test]
    fn a_heading_always_turns_the_same_letters() {
        assert_eq!(some_letters("Yesterday", 0.45), some_letters("Yesterday", 0.45));
        assert_eq!(letters(&some_letters("Yesterday", 0.45)), 4);
        assert_eq!(letters(&some_letters("Today", 0.01)), 1);
        assert!(some_letters("", 0.5).is_empty());
        assert!(some_letters("…", 0.5).is_empty());
    }

    #[test]
    fn a_larger_share_only_adds_letters() {
        let text = "Cursor pagination for list endpoints";
        let few = some_letters(text, 0.2);
        let many = some_letters(text, 0.6);
        for range in few.iter().flat_map(|range| range.clone()) {
            assert!(many.iter().any(|wider| wider.contains(&range)));
        }
    }

    #[test]
    fn ranges_fall_on_whole_characters() {
        let text = "Größe änderte sich — «naïve»";
        for range in some_letters(text, 0.9).into_iter().chain(units(text)) {
            assert!(text.get(range).is_some());
        }
        assert_eq!(matched("aéb", &[1, 2]), vec![1..4]);
    }

    #[test]
    fn units_are_the_letters_of_a_figure() {
        assert_eq!(units("2 h 31 min"), vec![2..3, 7..10]);
        assert_eq!(units("121k"), vec![3..4]);
        assert!(units("7").is_empty());
    }
}
