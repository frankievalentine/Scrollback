//! How a conversation is laid out for reading. The blocks of a session are
//! cut into turns: what was asked, the work the agent did, what it said when
//! it was done, and the files it changed. The work folds into one line.

use scrollback_core::transcript::{self, worked, Block, Call, Lines, Span};
use scrollback_core::Summary;
use std::collections::HashSet;
use std::ops::Range;

/// One stretch of the conversation under a heading from the summary.
pub(super) struct Step {
    /// The step's number in the summary, or `None` for what came after the
    /// summary was written.
    pub number: Option<usize>,
    pub title: String,
    /// The block it begins at.
    pub start: usize,
}

/// A prompt and everything that came of it. A turn that runs through several
/// of the summary's steps is cut at each, so that every heading has its own
/// work and answer under it; only the first piece then has the prompt.
#[derive(Default)]
pub(super) struct Turn {
    pub blocks: Range<usize>,
    pub prompt: Option<usize>,
    /// Blocks folded into the work line: up to and including the last tool.
    pub work: Range<usize>,
    /// What came after the work: the answer, and how the turn ended.
    pub after: Range<usize>,
    pub calls: usize,
    pub failed: usize,
    /// Whether it was cut short.
    pub stopped: bool,
    /// Time worked, in milliseconds; 0 where that is not recorded.
    pub took_ms: i64,
    pub files: Vec<(String, Option<Lines>)>,
}

/// Which parts of the conversation are showing.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Show {
    #[default]
    Everything,
    Messages,
    Changes,
}

impl Show {
    pub const ALL: [(Show, &'static str); 3] =
        [(Show::Everything, "Everything"), (Show::Messages, "Only messages"), (Show::Changes, "Only changes")];
}

/// One row of the reader's list. Numbers are indexes into the reader's
/// blocks, turns and steps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Line {
    Head,
    /// Shown instead of a conversation: it is being read, could not be, or
    /// has nothing to show.
    Status,
    Step(usize),
    Prompt(usize),
    /// The folded line of a turn's work.
    Work(usize),
    /// A block of that work, while it is open.
    Part(usize),
    Reply(usize),
    Files(usize),
    Note(usize),
}

/// Where each of the summary's steps begins in a transcript of `count`
/// blocks. Blocks added since the summary was written get a step of their
/// own at the end. Empty when the summary does not place its steps.
pub(super) fn steps_of(summary: &Summary, count: usize) -> Vec<Step> {
    let starts = &summary.step_starts;
    if count == 0 || starts.is_empty() || starts.len() != summary.happened.len() {
        return Vec::new();
    }
    // What the summary covered; everything, for one that did not record it.
    let covered = match summary.blocks_seen {
        0 => count,
        seen => seen.min(count),
    };
    let mut steps = Vec::new();
    let mut from = 0;
    for (i, title) in summary.happened.iter().enumerate() {
        // The first step takes in whatever came before it.
        let start = if i == 0 { 0 } else { starts[i].min(covered).max(from) };
        steps.push(Step { number: Some(i + 1), title: title.clone(), start });
        from = start;
    }
    if covered < count {
        steps.push(Step { number: None, title: "Since this summary was written".to_string(), start: covered });
    }
    steps
}

pub(super) fn turns_of(blocks: &[Block], spans: &[Span], steps: &[Step], cwd: &str) -> Vec<Turn> {
    let mut cuts: Vec<usize> = (0..blocks.len()).filter(|&i| matches!(blocks[i], Block::Prompt(_))).collect();
    cuts.extend(steps.iter().map(|step| step.start).filter(|&start| start < blocks.len()));
    if !blocks.is_empty() {
        cuts.push(0);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.iter()
        .enumerate()
        .map(|(i, &from)| {
            let to = cuts.get(i + 1).copied().unwrap_or(blocks.len());
            turn(blocks, spans, from..to, cwd)
        })
        .collect()
}

fn turn(blocks: &[Block], spans: &[Span], range: Range<usize>, cwd: &str) -> Turn {
    let prompt = matches!(blocks[range.start], Block::Prompt(_)).then_some(range.start);
    let begin = range.start + prompt.is_some() as usize;
    let is_tools = |i: &usize| matches!(blocks[*i], Block::Tools(_));
    let end = (begin..range.end).rev().find(is_tools).map_or(begin, |last| last + 1);
    let calls: Vec<&Call> = blocks[begin..end]
        .iter()
        .flat_map(|block| match block {
            Block::Tools(calls) => calls.as_slice(),
            _ => &[],
        })
        .collect();
    let mut took_ms = 0;
    let mut last = 0;
    for span in spans.get(range.clone()).unwrap_or(&[]) {
        took_ms += worked(last, span.from_ms) + span.active_ms;
        last = span.until_ms.max(last);
    }
    Turn {
        prompt,
        work: begin..end,
        after: end..range.end,
        calls: calls.len(),
        failed: calls.iter().filter(|call| call.failed).count(),
        stopped: blocks[end..range.end].iter().any(|block| match block {
            Block::Note(note) => note.contains("interrupt") || note.contains("aborted"),
            _ => false,
        }),
        took_ms,
        files: transcript::files_changed(cwd, calls),
        blocks: range,
    }
}

/// The rows to show, after the head. `open` holds the turns whose work is
/// unfolded.
pub(super) fn lines_of(blocks: &[Block], turns: &[Turn], steps: &[Step], show: Show, open: &HashSet<usize>) -> Vec<Line> {
    let mut lines = vec![Line::Head];
    let mut steps = steps.iter().enumerate().peekable();
    let mut asked = None;
    for (i, turn) in turns.iter().enumerate() {
        if show == Show::Changes {
            // A turn cut in two still shows what was asked, once.
            asked = turn.prompt.or(asked);
            if !turn.files.is_empty() {
                lines.extend(asked.take().map(Line::Prompt));
                lines.push(Line::Files(i));
            }
            continue;
        }
        while let Some((step, _)) = steps.next_if(|(_, step)| step.start <= turn.blocks.start) {
            lines.push(Line::Step(step));
        }
        lines.extend(turn.prompt.map(Line::Prompt));
        if show == Show::Messages {
            lines.extend(turn.work.clone().filter(|&at| matches!(blocks[at], Block::Reply(_))).map(Line::Reply));
        } else if !turn.work.is_empty() {
            lines.push(Line::Work(i));
            if open.contains(&i) {
                lines.extend(turn.work.clone().map(Line::Part));
            }
        }
        let mut files = (show == Show::Everything && !turn.files.is_empty()).then_some(Line::Files(i));
        for at in turn.after.clone() {
            match blocks[at] {
                Block::Note(_) => {
                    lines.extend(files.take());
                    lines.push(Line::Note(at));
                }
                _ => lines.push(Line::Reply(at)),
            }
        }
        lines.extend(files);
    }
    lines.extend(steps.filter(|_| show != Show::Changes).map(|(step, _)| Line::Step(step)));
    if lines.len() == 1 {
        lines.push(Line::Status);
    }
    lines
}

/// The start of a long prompt, or `None` for one short enough to show whole.
pub(super) fn opening(text: &str) -> Option<String> {
    const LETTERS: usize = 240;
    const ROWS: usize = 4;
    let mut rows = 1;
    let mut cut = None;
    for (count, (at, c)) in text.trim_end().char_indices().enumerate() {
        rows += (c == '\n') as usize;
        if count >= LETTERS || rows > ROWS {
            cut = Some(at);
            break;
        }
    }
    let head = &text[..cut?];
    // End between words, unless that would lose most of it.
    let end = match text[head.len()..].starts_with(char::is_whitespace) {
        true => head.len(),
        false => head.rfind(char::is_whitespace).filter(|end| end * 2 > head.len()).unwrap_or(head.len()),
    };
    Some(format!("{}…", head[..end].trim_end()))
}

/// "40 s", "6 min", "1 h 12 min"
pub(super) fn took(ms: i64) -> String {
    match ms {
        ..60_000 => format!("{} s", (ms / 1000).max(1)),
        _ => super::duration_label(ms),
    }
}

/// "Worked for 6 min · 8 steps · 1 failed"
pub(super) fn work_line(turn: &Turn) -> String {
    let mut parts = Vec::new();
    if turn.took_ms > 0 {
        let verb = if turn.stopped { "Stopped after" } else { "Worked for" };
        parts.push(format!("{verb} {}", took(turn.took_ms)));
    }
    parts.push(super::counted(turn.calls, "step"));
    if turn.failed > 0 {
        parts.push(format!("{} failed", turn.failed));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools(names: &[(&str, &str)]) -> Block {
        Block::Tools(
            names
                .iter()
                .map(|(name, target)| Call {
                    name: name.to_string(),
                    target: Some(target.to_string()),
                    lines: Some(Lines { added: 2, removed: 1 }),
                    ..Call::default()
                })
                .collect(),
        )
    }

    fn conversation() -> Vec<Block> {
        vec![
            Block::Prompt("fix it".into()),           // 0
            Block::Reply("looking".into()),           // 1
            tools(&[("Read", "/p/a"), ("Edit", "/p/a")]), // 2
            Block::Reply("half done".into()),         // 3
            tools(&[("Bash", "cargo test")]),         // 4
            Block::Reply("done".into()),              // 5
            Block::Prompt("and this".into()),         // 6
            tools(&[("Edit", "/p/b")]),               // 7
            Block::Note("you interrupted the agent".into()), // 8
        ]
    }

    fn step(number: usize, start: usize) -> Step {
        Step { number: Some(number), title: String::new(), start }
    }

    #[test]
    fn work_folds_and_the_answer_stays() {
        let blocks = conversation();
        let turns = turns_of(&blocks, &[], &[], "/p");
        assert_eq!(turns.len(), 2);
        assert_eq!((turns[0].work.clone(), turns[0].after.clone()), (1..5, 5..6));
        assert_eq!(turns[0].files, [("a".to_string(), Some(Lines { added: 2, removed: 1 }))]);
        assert!(turns[1].stopped && !turns[0].stopped);

        let none = HashSet::new();
        let all = lines_of(&blocks, &turns, &[], Show::Everything, &none);
        assert_eq!(
            all,
            [
                Line::Head,
                Line::Prompt(0),
                Line::Work(0),
                Line::Reply(5),
                Line::Files(0),
                Line::Prompt(6),
                Line::Work(1),
                Line::Files(1),
                Line::Note(8)
            ]
        );
        // Every block is on show once its work is open.
        let open = lines_of(&blocks, &turns, &[], Show::Everything, &HashSet::from([0, 1]));
        let shown = open.iter().filter(|l| matches!(l, Line::Prompt(_) | Line::Part(_) | Line::Reply(_) | Line::Note(_)));
        assert_eq!(shown.count(), blocks.len());
        // Only messages leaves none of them out, even those between tools.
        let messages = lines_of(&blocks, &turns, &[], Show::Messages, &none);
        assert_eq!(messages.iter().filter(|l| matches!(l, Line::Reply(_))).count(), 3);
        assert!(!messages.iter().any(|l| matches!(l, Line::Work(_) | Line::Files(_))));
    }

    #[test]
    fn a_long_turn_is_cut_at_the_steps_in_it() {
        let blocks = conversation();
        let steps = [step(1, 0), step(2, 4), step(3, 6)];
        let turns = turns_of(&blocks, &[], &steps, "/p");
        assert_eq!(turns.iter().map(|t| t.prompt).collect::<Vec<_>>(), [Some(0), None, Some(6)]);
        let lines = lines_of(&blocks, &turns, &steps, Show::Everything, &HashSet::new());
        assert_eq!(lines[1..4], [Line::Step(0), Line::Prompt(0), Line::Work(0)]);
        assert_eq!(lines.iter().filter(|l| matches!(l, Line::Step(_))).count(), 3);
        let changes = lines_of(&blocks, &turns, &steps, Show::Changes, &HashSet::new());
        assert_eq!(changes, [Line::Head, Line::Prompt(0), Line::Files(0), Line::Prompt(6), Line::Files(2)]);
    }

    #[test]
    fn time_worked_leaves_out_long_pauses() {
        let at = |from: i64, until: i64| Span { from_ms: from * 1000, until_ms: until * 1000, active_ms: (until - from) * 1000 };
        let blocks = &conversation()[..3];
        let turns = turns_of(blocks, &[at(100, 100), at(130, 130), at(4000, 4030)], &[], "/p");
        assert_eq!(turns[0].took_ms, 60_000);
        assert_eq!(work_line(&turns[0]), "Worked for 1 min · 2 steps");
        assert_eq!(work_line(&turns_of(blocks, &[], &[], "/p")[0]), "2 steps");
    }

    #[test]
    fn long_prompts_are_cut_between_words() {
        assert_eq!(opening("short"), None);
        assert_eq!(opening("1\n2\n3\n4"), None);
        assert_eq!(opening("one\ntwo\nthree\nfour\nfive").as_deref(), Some("one\ntwo\nthree\nfour…"));
        let long = "word ".repeat(100);
        let cut = opening(&long).unwrap();
        assert!(cut.ends_with("word…") && cut.chars().count() <= 241);
    }
}
