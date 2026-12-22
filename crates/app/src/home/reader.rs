//! The conversation view: one session read top to bottom as a chat. What was
//! asked sits at the right, the agent's answer at the left, and the work in
//! between folds into one line. Headings come from the session's summary.

use super::turns::{lines_of, opening, steps_of, turns_of, work_line, Line, Show, Step, Turn};
use super::{clock, compact_number, counted, day_label, facts, numbered, outcome_mark, Home};
use crate::heading;
use crate::markdown::{self, Mark};
use crate::theme::{mono, text, Theme};
use crate::ui::{self, OneLine, Reachable};
use gpui::{
    div, list, prelude::*, px, svg, AnyElement, ClipboardItem, Context, Div, FontWeight,
    HighlightStyle, ListAlignment, ListOffset, ListState, SharedString, Stateful, StyledText, Window,
};
use scrollback_core::transcript::{self, Block, Call, Lines, Span};
use scrollback_core::{Harness, Summary};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// How wide the conversation is, and the room kept beside it: at the left
/// for the marks that jump between prompts.
const COLUMN: f32 = 680.;
const BESIDE: f32 = 56.;
/// How tall the bar above the conversation is.
const BAR: f32 = 56.;

/// Finding text in the open conversation.
#[derive(Default)]
struct Find {
    query: String,
    /// Blocks holding the text, in order.
    matches: Vec<usize>,
    /// Which of them is showing.
    current: usize,
}

/// A session's conversation as read from disk.
type Read = (Vec<Block>, Vec<Span>);

pub(super) struct Reading {
    /// Index into `Home::sessions`.
    pub index: usize,
    /// The folder it was held in, which paths are shown from.
    cwd: String,
    /// `None` while the session is being read from disk.
    blocks: Option<Vec<Block>>,
    /// When each block happened.
    spans: Vec<Span>,
    error: Option<String>,
    /// The block a search result pointed at; shown first and outlined.
    focus: Option<usize>,
    turns: Vec<Turn>,
    /// Where the summary's steps begin. Empty when it does not say.
    steps: Vec<Step>,
    show: Show,
    /// Turns whose work is unfolded.
    open: HashSet<usize>,
    /// Turns whose list of files is not as the current view first shows it:
    /// open among everything, closed among only the changes.
    turned: HashSet<usize>,
    /// Long prompts shown whole, by block.
    whole: HashSet<usize>,
    /// The message that was just copied.
    copied: Option<usize>,
    /// The mark in the rail under the pointer.
    peek: Option<usize>,
    /// The prompt last jumped to. It stays the current one until the reader
    /// scrolls, as the last few may not reach the top.
    aim: Rc<Cell<Option<usize>>>,
    /// A match to bring into view once its row has been measured: the row,
    /// and how far through its text the match is.
    settling: Cell<Option<(usize, f32)>>,
    /// Replies already parsed as markdown, by block index, so scrolling
    /// does not parse them again on every frame.
    parsed: RefCell<HashMap<usize, Rc<Vec<markdown::Node>>>>,
    lines: Vec<Line>,
    list: ListState,
    /// The find field, while it is open.
    find: Option<Find>,
}

impl Reading {
    fn new(index: usize, focus: Option<usize>) -> Reading {
        let aim = Rc::new(Cell::new(None));
        let list = ListState::new(2, ListAlignment::Top, px(1200.));
        let scrolled = aim.clone();
        list.set_scroll_handler(move |_, _, _| scrolled.set(None));
        Reading {
            index,
            cwd: String::new(),
            blocks: None,
            spans: Vec::new(),
            error: None,
            focus,
            turns: Vec::new(),
            steps: Vec::new(),
            show: Show::default(),
            open: HashSet::new(),
            turned: HashSet::new(),
            whole: HashSet::new(),
            copied: None,
            peek: None,
            aim,
            settling: Cell::new(None),
            parsed: RefCell::new(HashMap::new()),
            lines: vec![Line::Head, Line::Status],
            list,
            find: None,
        }
    }

    /// Cut the conversation into turns, under the summary's steps.
    fn group(&mut self, summary: Option<&Summary>, cwd: &str) {
        self.cwd = cwd.trim_end_matches('/').to_string();
        let Some(blocks) = &self.blocks else { return };
        self.steps = summary.map(|s| steps_of(s, blocks.len())).unwrap_or_default();
        self.turns = turns_of(blocks, &self.spans, &self.steps, cwd);
        self.open.clear();
        self.turned.clear();
        self.aim.set(None);
        self.lay_out();
    }

    /// A reply's markdown, parsed the first time it is shown.
    fn markdown(&self, block: usize, text: &str) -> Rc<Vec<markdown::Node>> {
        self.parsed
            .borrow_mut()
            .entry(block)
            .or_insert_with(|| Rc::new(markdown::parse(text)))
            .clone()
    }

    /// Work out the rows again, telling the list only about those that
    /// changed so the rest stay where they are.
    fn lay_out(&mut self) {
        let Some(blocks) = &self.blocks else { return };
        let lines = lines_of(blocks, &self.turns, &self.steps, self.show, &self.open);
        let same = |(a, b): &(&Line, &Line)| a == b;
        let before = self.lines.iter().zip(&lines).take_while(same).count();
        let after = self.lines[before..].iter().rev().zip(lines[before..].iter().rev()).take_while(same).count();
        self.list.splice(before..self.lines.len() - after, lines.len() - before - after);
        self.lines = lines;
    }

    fn show_only(&mut self, which: Show) {
        self.show = which;
        self.turned.clear();
        self.aim.set(None);
        self.lay_out();
        // Lists of files open or close with the view.
        for turn in 0..self.turns.len() {
            self.redo(Line::Files(turn));
        }
    }

    /// A row's height is about to change.
    fn redo(&self, wanted: Line) {
        if let Some(at) = self.lines.iter().position(|line| *line == wanted) {
            self.list.splice(at..at + 1, 1);
        }
    }

    fn line_of_block(&self, block: usize) -> Option<usize> {
        self.lines.iter().position(|line| match line {
            Line::Prompt(at) | Line::Part(at) | Line::Reply(at) | Line::Note(at) => *at == block,
            _ => false,
        })
    }

    /// Show a block, whatever it is folded into or filtered by.
    fn reveal(&mut self, block: usize) {
        if self.show != Show::Everything && self.line_of_block(block).is_none() {
            self.show = Show::Everything;
            self.turned.clear();
            self.lay_out();
        }
        if self.line_of_block(block).is_none() {
            if let Some(turn) = self.turns.iter().position(|turn| turn.work.contains(&block)) {
                self.open.insert(turn);
                self.lay_out();
                self.redo(Line::Work(turn));
            }
        }
        if let Some(line) = self.line_of_block(block) {
            self.aim.set(None);
            self.list.scroll_to(ListOffset { item_ix: line, offset_in_item: px(0.) });
        }
    }

    /// The turns that begin with a prompt, and the row each prompt is on.
    fn prompts(&self) -> Vec<(usize, usize)> {
        let mut turns = self.turns.iter().enumerate();
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(row, line)| match line {
                Line::Prompt(block) => {
                    turns.find(|(_, turn)| turn.prompt == Some(*block)).map(|(turn, _)| (turn, row))
                }
                _ => None,
            })
            .collect()
    }

    /// Which of the prompts is being read: the last to have come well up
    /// into the window.
    fn current_prompt(&self, prompts: &[(usize, usize)]) -> usize {
        if let Some(aim) = self.aim.get() {
            return aim.min(prompts.len().saturating_sub(1));
        }
        let view = self.list.viewport_bounds();
        let top = self.list.logical_scroll_top().item_ix;
        let end = self.list.bounds_for_item(self.lines.len() - 1);
        if view.size.height > px(0.) && top > 0 && end.is_some_and(|end| end.bottom() <= view.bottom() + px(4.)) {
            return prompts.len().saturating_sub(1);
        }
        let line = view.top() + view.size.height * 0.4;
        let reached = |row: usize| row <= top || self.list.bounds_for_item(row).is_some_and(|b| b.top() < line);
        prompts.iter().take_while(|(_, row)| reached(*row)).count().saturating_sub(1)
    }

    /// Go to one of the prompts, under its step's heading if it has one.
    fn jump(&mut self, prompt: usize) {
        let Some(&(_, row)) = self.prompts().get(prompt) else { return };
        let row = match self.lines[row - 1] {
            Line::Step(_) => row - 1,
            _ => row,
        };
        self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.) });
        self.aim.set(Some(prompt));
    }

    /// The find field's state, for the development key-press log.
    pub(super) fn dev_state(&self) -> String {
        let prompts = self.prompts();
        let mut state = format!("prompt={}/{} rows={} ", self.current_prompt(&prompts) + 1, prompts.len(), self.lines.len());
        if let Some(find) = &self.find {
            state.push_str(&format!(
                "find={:?} matches={} current={} at={:?} ",
                find.query,
                find.matches.len(),
                find.current,
                find.matches.get(find.current)
            ));
        }
        state
    }

    /// Look for the find text again, and show the first match.
    fn search(&mut self) {
        let Some(find) = self.find.as_mut() else { return };
        find.matches.clear();
        find.current = 0;
        if let Some(blocks) = self.blocks.as_ref().filter(|_| !find.query.trim().is_empty()) {
            find.matches = (0..blocks.len())
                .filter(|&at| !markdown::places(&block_text(&blocks[at], &self.cwd), find.query.trim()).is_empty())
                .collect();
        }
        self.show_match();
    }

    /// Bring the current match into view, opening whatever it is folded into.
    fn show_match(&mut self) {
        let Some(find) = &self.find else { return };
        let Some(&block) = find.matches.get(find.current) else { return };
        let words = self.blocks.as_ref().map(|blocks| block_text(&blocks[block], &self.cwd)).unwrap_or_default();
        let place = markdown::places(&words, find.query.trim()).first().map_or(0, |place| place.start);
        if opening(&words).is_some_and(|start| place + 1 >= start.len()) {
            self.whole.insert(block);
        }
        self.reveal(block);
        if let Some(line) = self.line_of_block(block) {
            self.list.splice(line..line + 1, 1);
            self.settling.set(Some((line, place as f32 / words.len().max(1) as f32)));
        }
    }

    /// In a tall row, scroll on to where the match is.
    fn settle_match(&self) {
        let Some((line, share)) = self.settling.take() else { return };
        let Some(bounds) = self.list.bounds_for_item(line) else { return };
        let down = bounds.size.height * share - self.list.viewport_bounds().size.height / 3.;
        if down > px(0.) {
            self.list.scroll_to(ListOffset { item_ix: line, offset_in_item: down });
        }
    }

    /// How found text in a block is picked out: in the accent colour where
    /// the current match is.
    fn mark(&self, block: usize, t: &Theme) -> Option<Mark> {
        let find = self.find.as_ref().filter(|find| !find.query.trim().is_empty())?;
        let current = find.matches.get(find.current) == Some(&block);
        let style = match current {
            true => HighlightStyle {
                color: Some(t.on_accent),
                background_color: Some(t.accent),
                ..Default::default()
            },
            false => HighlightStyle { background_color: Some(t.edge), ..Default::default() },
        };
        Some(Mark { text: find.query.trim().to_string(), style })
    }
}

/// A block's words, as they are shown, for finding in.
fn block_text(block: &Block, cwd: &str) -> String {
    match block {
        Block::Prompt(text) | Block::Reply(text) | Block::Note(text) => text.clone(),
        Block::Tools(calls) => calls
            .iter()
            .map(|call| {
                let (did, to) = described(call, cwd);
                format!("{did} {to}")
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// A tool call in words: what it did, and to what.
fn described(call: &Call, cwd: &str) -> (&'static str, String) {
    let target = call.target.as_deref().map(|target| match target.strip_prefix(cwd) {
        Some(inside) if inside.starts_with('/') && !cwd.is_empty() => &inside[1..],
        _ => target,
    });
    // A server's tools carry its name in front of their own.
    let name = call.name.rsplit("__").next().unwrap_or(&call.name);
    match (transcript::verb(&call.name), target) {
        (Some(verb), Some(target)) => (verb, target.to_string()),
        (_, Some(target)) => ("Used", format!("{name} {target}")),
        (_, None) => ("Used", name.to_string()),
    }
}

fn read_blocks(session: &scrollback_core::Session) -> anyhow::Result<Read> {
    let entries = transcript::entries(session)?;
    let spans = transcript::spans(&entries);
    Ok((transcript::blocks(entries), spans))
}

/// Text with what was found in it picked out.
fn found(text: impl Into<SharedString>, mark: Option<&Mark>) -> StyledText {
    let text: SharedString = text.into();
    let places = mark.map(|mark| (mark.places(&text), mark.style));
    let styled = StyledText::new(text);
    match places {
        Some((places, style)) => styled.with_highlights(places.into_iter().map(|place| (place, style))),
        None => styled,
    }
}

/// "+203 −3", in green and red.
fn changed(lines: Lines, t: &Theme) -> Div {
    let mut row = div().flex().flex_shrink_0().gap(px(7.)).font_family(mono()).text_size(px(text::CAPTION));
    if lines.added > 0 || lines.removed == 0 {
        row = row.child(div().text_color(t.added).child(format!("+{}", lines.added)));
    }
    if lines.removed > 0 {
        row = row.child(div().text_color(t.removed).child(format!("−{}", lines.removed)));
    }
    row
}

fn chevron(open: bool, t: &Theme) -> gpui::Svg {
    svg()
        .path(if open { "chevron-down.svg" } else { "chevron.svg" })
        .size(px(11.))
        .flex_shrink_0()
        .text_color(t.ink3)
}

impl Home {
    /// Open the selected session's transcript, reading it in the background.
    pub(super) fn open_transcript(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_session() else {
            return;
        };
        let session = self.sessions[index].clone();
        let key = session.key();
        let focus = self.selected_message().map(|hit| hit.block);
        self.reading = Some(Reading::new(index, focus));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let work = cx
                .background_executor()
                .spawn(async move { read_blocks(&session) });
            let result = work.await;
            this.update(cx, |this, cx| {
                // The list may have changed, and moved it, meanwhile.
                if let Some(&index) = this.by_key.get(&key) {
                    this.transcript_arrived(index, result, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Open the transcript and read it before returning. Used only by the
    /// development launch option, so the first frame already shows it.
    pub(super) fn open_transcript_now(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_session() else {
            return;
        };
        let result = read_blocks(&self.sessions[index]);
        let focus = self.selected_message().map(|hit| hit.block);
        self.reading = Some(Reading::new(index, focus));
        self.transcript_arrived(index, result, cx);
    }

    fn transcript_arrived(
        &mut self,
        index: usize,
        result: anyhow::Result<Read>,
        cx: &mut Context<Self>,
    ) {
        // The reader may have gone back, or opened another session, meanwhile.
        let Some(reading) = self.reading.as_mut().filter(|r| r.index == index) else {
            return;
        };
        match result {
            Ok((blocks, spans)) => {
                reading.blocks = Some(blocks);
                reading.spans = spans;
                let session = &self.sessions[index];
                reading.group(session.summary.as_ref(), &session.cwd);
                // Start at the message a search result pointed to.
                if let Some(block) = reading.focus {
                    reading.reveal(block);
                }
            }
            Err(err) => reading.error = Some(format!("{err:#}")),
        }
        cx.notify();
    }

    /// Cut the open conversation into steps again, after its summary changed.
    pub(super) fn regroup_transcript(&mut self, index: usize) {
        if let Some(reading) = self.reading.as_mut().filter(|r| r.index == index) {
            let session = &self.sessions[index];
            reading.group(session.summary.as_ref(), &session.cwd);
        }
    }

    /// Open the find field, or keep it open, in the transcript view.
    pub(super) fn open_find(&mut self, cx: &mut Context<Self>) {
        if let Some(reading) = self.reading.as_mut() {
            if reading.find.is_none() {
                reading.find = Some(Find::default());
            }
            cx.notify();
        }
    }

    /// Keys while the find field is open: typing, moving between matches,
    /// and closing it. Returns whether the key was the field's.
    /// Whether typing goes into the find field: a conversation is open and
    /// so is its find field.
    pub(super) fn finding(&self) -> bool {
        self.reading.as_ref().is_some_and(|reading| reading.find.is_some())
    }

    /// Typed text, into the find field when it is open.
    pub(super) fn type_into_find(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(reading) = self.reading.as_mut() else { return };
        let Some(find) = reading.find.as_mut() else { return };
        find.query.push_str(text);
        reading.search();
        cx.notify();
    }

    pub(super) fn find_key(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(reading) = self.reading.as_mut() else { return false };
        let Some(find) = reading.find.as_mut() else { return false };
        let mods = keystroke.modifiers;
        match keystroke.key.as_str() {
            "escape" => {
                reading.find = None;
            }
            "enter" | "down" | "up" => {
                let count = find.matches.len();
                if count > 0 {
                    let back = mods.shift || keystroke.key == "up";
                    find.current = match back {
                        true => (find.current + count - 1) % count,
                        false => (find.current + 1) % count,
                    };
                    reading.show_match();
                }
            }
            "backspace" => {
                if mods.secondary(cx) || mods.alt {
                    find.query.clear();
                } else {
                    find.query.pop();
                }
                reading.search();
            }
            _ => {
                if mods.secondary(cx) || mods.control || mods.function {
                    return false;
                }
                // Typed text arrives through `type_into_find`.
                return true;
            }
        }
        cx.notify();
        true
    }

    pub(super) fn close_transcript(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        cx.notify();
    }

    /// Change something about the open conversation, and draw it again.
    fn reading_changed(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Reading)) {
        if let Some(reading) = self.reading.as_mut() {
            change(reading);
            cx.notify();
        }
    }

    fn toggle_work(&mut self, turn: usize, cx: &mut Context<Self>) {
        self.reading_changed(cx, |reading| {
            if !reading.open.remove(&turn) {
                reading.open.insert(turn);
            }
            reading.lay_out();
            reading.redo(Line::Work(turn));
        });
    }

    fn toggle_files(&mut self, turn: usize, cx: &mut Context<Self>) {
        self.reading_changed(cx, |reading| {
            if !reading.turned.remove(&turn) {
                reading.turned.insert(turn);
            }
            reading.redo(Line::Files(turn));
        });
    }

    /// Unfold or fold the work of the turn being read.
    pub(super) fn toggle_current_turn(&mut self, cx: &mut Context<Self>) {
        let Some(reading) = &self.reading else { return };
        let prompts = reading.prompts();
        let turn = prompts.get(reading.current_prompt(&prompts)).map(|(turn, _)| *turn);
        if let Some(turn) = turn.filter(|&turn| reading.lines.contains(&Line::Work(turn))) {
            self.toggle_work(turn, cx);
        }
    }

    /// Go to the next or previous prompt.
    pub(super) fn move_prompt(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.reading_changed(cx, |reading| {
            let prompts = reading.prompts();
            // From the head of the page, the first is still to come.
            let at_head = reading.aim.get().is_none() && reading.list.logical_scroll_top().item_ix == 0;
            let next = match at_head {
                true => (delta - 1).max(0),
                false => reading.current_prompt(&prompts) as isize + delta,
            };
            reading.jump(next.clamp(0, prompts.len().max(1) as isize - 1) as usize);
        });
    }

    fn copy_message(&mut self, block: usize, cx: &mut Context<Self>) {
        self.reading_changed(cx, |reading| reading.copied = Some(block));
        let block = self.reading.as_ref().and_then(|r| r.blocks.as_ref()?.get(block));
        if let Some(Block::Prompt(words) | Block::Reply(words)) = block {
            cx.write_to_clipboard(ClipboardItem::new_string(words.clone()));
        }
    }

    /// Once a found message has been measured, scroll to the match in it.
    pub(super) fn settle_reader(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reading.as_ref().is_some_and(|reading| reading.settling.get().is_some()) {
            cx.on_next_frame(window, |this, _, cx| {
                if let Some(reading) = &this.reading {
                    reading.settle_match();
                    cx.notify();
                }
            });
        }
    }

    /// The conversation: a bar above it, the scrolling column, and a rail of
    /// marks at the left, one for each prompt.
    pub(super) fn reader(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(reading) = &self.reading else {
            return div();
        };
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(self.reader_bar(reading, t, cx))
            .child(
                div().flex_1().min_h(px(0.)).child(
                    list(
                        reading.list.clone(),
                        cx.processor(|this, ix: usize, window, cx| this.render_line(ix, window, cx)),
                    )
                    .size_full(),
                ),
            )
            .children(self.rail(reading, t, cx))
    }

    fn reader_bar(&self, reading: &Reading, t: &Theme, cx: &mut Context<Self>) -> Div {
        let session = &self.sessions[reading.index];
        let (fill, ink) = (t.fill, t.ink);
        let top = reading.list.logical_scroll_top();
        // Once the title has gone up out of sight, the bar carries it.
        let past = top.item_ix > 0 || top.offset_in_item > px(76.);
        let find = match &reading.find {
            None => div()
                .id("find")
                .reachable(t)
                .flex()
                .items_center()
                .text_color(t.ink3)
                .cursor_pointer()
                .hover(move |style| style.border_color(ink))
                .tooltip(ui::tip(ui::shortcut("F")))
                .on_click(cx.listener(|this, _, _, cx| this.open_find(cx)))
                .child("Find"),
            Some(find) => {
                let lit = self.window_active && (self.caret_lit || self.typed_at.elapsed() < ui::CARET_BLINK);
                let count = match (find.query.trim().is_empty(), find.matches.len()) {
                    (true, _) => String::new(),
                    (false, 0) => "none".to_string(),
                    (false, n) => format!("{}/{n}", find.current + 1),
                };
                div()
                    .id("find")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(0.)).child(ui::search_field(&find.query, "Find", lit, t)))
                    .child(ui::small_mono(text::SMALL, t).flex_shrink_0().child(count))
            }
        };
        let copied = self.copied.is_some() && self.copied == self.selected;
        div()
            .h(px(BAR))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(if self.narrow { 9. } else { 12. }))
            .px(px(if self.narrow { 14. } else { 20. }))
            .border_b_1()
            .border_color(t.line)
            .child(
                div()
                    .id("back")
                    .reachable(t)
                    .h(px(32.))
                    .pl(px(8.))
                    .pr(px(10.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(8.))
                    .text_color(t.ink2)
                    .cursor_pointer()
                    .hover(move |style| style.bg(fill).text_color(ink))
                    .tooltip(ui::tip("esc"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_transcript(cx)))
                    .child(svg().path("back.svg").size(px(16.)).flex_shrink_0().text_color(t.ink2))
                    .child("Sessions"),
            )
            .child(
                div().flex_1().min_w(px(0.)).flex().gap(px(10.)).when(past, |el| {
                    el.child(div().flex_shrink_0().text_color(t.edge).child("/")).child(
                        div()
                            .min_w(px(0.))
                            .one_line()
                            .font_weight(FontWeight::MEDIUM)
                            .child(session.display_title().to_string()),
                    )
                }),
            )
            .child(
                find.w(px(if self.narrow { 110. } else { 170. }))
                    .h(px(32.))
                    .px(px(13.))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_1()
                    .border_color(t.edge)
                    .text_size(px(text::SMALL)),
            )
            .child(
                ui::button("reader-export", false, t)
                    .on_click(cx.listener(|this, _, _, cx| this.export_selected(cx)))
                    .child("Export"),
            )
            .child(
                ui::button("reader-copy-resume", true, t)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_resume(cx)))
                    .tooltip(ui::tip(super::resume_command(session)))
                    .child(match (copied, session.harness) {
                        (true, _) => "Copied",
                        (_, Harness::Cursor | Harness::CopilotChat) => "Copy open command",
                        _ => "Copy resume command",
                    }),
            )
    }

    /// A short mark for each prompt, to jump by. A long conversation shows
    /// as many around the current one as fit.
    fn rail(&self, reading: &Reading, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let blocks = reading.blocks.as_ref()?;
        let prompts = reading.prompts();
        if prompts.len() < 2 {
            return None;
        }
        let now = reading.current_prompt(&prompts);
        let room = f32::from(reading.list.viewport_bounds().size.height).max(300.) - 60.;
        let pitch = (room / prompts.len() as f32).clamp(8., 15.);
        let fits = ((room / pitch) as usize).clamp(1, prompts.len());
        let first = now.saturating_sub(fits / 2).min(prompts.len() - fits);
        let mut rail = div().flex().flex_col();
        for (i, &(turn, row)) in prompts.iter().enumerate().skip(first).take(fits) {
            let current = i == now;
            let peeked = reading.peek == Some(i);
            let turn = &reading.turns[turn];
            let gap = i > first && pitch > 14. && matches!(reading.lines[row - 1], Line::Step(_));
            let bar = match (current, peeked) {
                (true, _) => t.accent,
                (_, true) => t.ink,
                _ => t.edge,
            };
            rail = rail.child(
                div()
                    .id(("prompt-mark", i))
                    .relative()
                    .when(gap, |el| el.mt(px(9.)))
                    .w(px(34.))
                    .h(px(pitch))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reading_changed(cx, |reading| reading.jump(i));
                    }))
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                        let over = *over;
                        this.reading_changed(cx, |reading| {
                            if over {
                                reading.peek = Some(i);
                            } else if reading.peek == Some(i) {
                                reading.peek = None;
                            }
                        });
                    }))
                    .child(div().h(px(2.)).w(px(if current || peeked { 20. } else { 12. })).rounded(px(2.)).bg(bar))
                    .when(peeked, |el| el.child(preview(blocks, turn, pitch, t))),
            );
        }
        Some(
            div()
                .absolute()
                .left(px(12.))
                .top(px(BAR))
                .bottom(px(0.))
                .flex()
                .flex_col()
                .justify_center()
                .child(rail),
        )
    }

    fn render_line(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &Theme::for_appearance(window.appearance());
        let Some(reading) = &self.reading else {
            return div().into_any_element();
        };
        let last = ix + 1 == reading.lines.len();
        let row = match (reading.lines.get(ix).copied(), reading.blocks.as_deref()) {
            (Some(Line::Head), _) => self.reader_head(reading, t, cx),
            (Some(Line::Step(step)), _) => step_heading(&reading.steps[step], t),
            (Some(Line::Prompt(at)), Some(blocks)) => self.prompt(reading, blocks, at, t, cx),
            (Some(Line::Work(turn)), _) => self.work(reading, turn, t, cx),
            (Some(Line::Part(at)), Some(blocks)) => part(reading, blocks, at, t),
            (Some(Line::Reply(at)), Some(blocks)) => self.reply(reading, blocks, at, t, cx),
            (Some(Line::Files(turn)), _) => {
                // A message above has room for its Copy button under it.
                let under_message = matches!(reading.lines[ix - 1], Line::Reply(_) | Line::Prompt(_));
                self.files(reading, turn, t, cx).when(!under_message, |el| el.pt(px(12.)))
            }
            (Some(Line::Note(at)), Some(blocks)) => note(reading, blocks, at, t),
            _ => {
                let status = match (&reading.error, &reading.blocks, reading.show) {
                    (Some(error), ..) => format!("The session could not be read: {error}"),
                    (_, None, _) => "Reading the session…".to_string(),
                    (_, _, Show::Changes) => "No changes to files were recorded in this session.".to_string(),
                    _ => "Nothing was said in this session.".to_string(),
                };
                div().pt(px(28.)).text_color(t.ink3).child(status)
            }
        };
        // Room under the last row, so it can be read clear of the edge.
        column(row.when(last, |el| el.pb(px(72.))), self.narrow).into_any_element()
    }

    fn reader_head(&self, reading: &Reading, t: &Theme, cx: &mut Context<Self>) -> Div {
        let session = &self.sessions[reading.index];
        let title = session.display_title().to_string();
        let share = heading::share_for_title(&day_label(session.updated_ms));
        let mut head = div()
            .flex()
            .flex_col()
            .pt(px(34.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(facts(session, t, true, false, false).flex_1().min_w(px(0.)))
                    .children(session.summary.as_ref().map(|summary| outcome_mark(summary, false, t))),
            )
            .child(
                div()
                    .pt(px(12.))
                    .text_size(px(text::DISPLAY))
                    .line_height(px(31.))
                    .child(heading::mixed(title.clone(), &heading::some_letters(&title, share), t.ink)),
            );
        if let Some(summary) = &session.summary {
            head = head.child(
                div()
                    .pt(px(10.))
                    .text_size(px(text::LEAD))
                    .line_height(px(23.))
                    .text_color(t.ink2)
                    .child(summary.summary.clone()),
            );
        }

        let mut figures = div()
            .pt(px(14.))
            .flex()
            .gap(px(18.))
            .font_family(mono())
            .text_size(px(text::CAPTION))
            .text_color(t.ink3)
            .child(div().flex_shrink_0().child(counted(session.user_turns as usize, "prompt")))
            .child(div().flex_shrink_0().child(format!("{} tokens", compact_number(session.tokens()))));
        if let Some(cost) = session.cost_usd {
            figures = figures.child(format!("${cost:.2}"));
        }
        if let Some(model) = &session.model {
            figures = figures.child(div().min_w(px(0.)).one_line().child(model.clone()));
        }
        let files: Vec<_> = reading.turns.iter().flat_map(|turn| turn.files.iter().cloned()).collect();
        if let Some(lines) = transcript::total(&files).filter(|_| !files.is_empty()) {
            figures = figures.child(div().flex().flex_shrink_0().gap(px(7.)).child(changed(lines, t)).child("lines"));
        }
        head = head.child(figures);

        if let Some(summary) = &session.summary {
            if !summary.open_ends.is_empty() {
                head = head.child(
                    div()
                        .mt(px(16.))
                        .px(px(14.))
                        .py(px(11.))
                        .flex()
                        .gap(px(12.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(t.edge)
                        .child(ui::small_mono(text::BODY, t).flex_shrink_0().child("Still open"))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .children(summary.open_ends.iter().cloned().map(|end| div().child(end))),
                        ),
                );
            }
            // A summary that does not place its steps in the conversation
            // still says what they were.
            if reading.blocks.is_some() && reading.steps.is_empty() && !summary.happened.is_empty() {
                head = head.child(numbered("What happened", &summary.happened, t).pt(px(18.)));
            }
        }
        let show = reading.show;
        head.child(div().pt(px(24.)).flex().gap(px(6.)).children(Show::ALL.into_iter().enumerate().map(
            |(i, (which, name))| {
                ui::choice(("show", i), name, show == which, t).on_click(cx.listener(move |this, _, _, cx| {
                    this.reading_changed(cx, |reading| reading.show_only(which));
                }))
            },
        )))
    }

    /// The Copy button under a message, there while the pointer is on it.
    fn copy_button(&self, reading: &Reading, at: usize, t: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let ink = t.ink;
        let copied = reading.copied == Some(at);
        div()
            .id(("copy", at))
            .cursor_pointer()
            .when(!copied, |el| el.opacity(0.).group_hover("message", |style| style.opacity(1.)))
            .hover(move |style| style.text_color(ink))
            .on_click(cx.listener(move |this, _, _, cx| this.copy_message(at, cx)))
            .child(if copied { "Copied" } else { "Copy" })
    }

    fn prompt(&self, reading: &Reading, blocks: &[Block], at: usize, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Block::Prompt(words) = &blocks[at] else { return div() };
        let words = words.trim();
        let start = opening(words);
        let whole = reading.whole.contains(&at);
        let long = start.is_some();
        let shown = start.filter(|_| !whole).unwrap_or_else(|| words.to_string());
        let mark = reading.mark(at, t);
        let when = reading.spans.get(at).map_or(0, |span| span.from_ms);
        // The day is said where it is not the one the page is headed with.
        let earlier = blocks[..at].iter().rposition(|block| matches!(block, Block::Prompt(_)));
        let before = match earlier {
            Some(block) => reading.spans.get(block).map_or(0, |span| span.from_ms),
            None => self.sessions[reading.index].updated_ms,
        };
        let time = match (when, day_label(when) == day_label(before)) {
            (..=0, _) => String::new(),
            (_, true) => clock(when),
            (_, false) => format!("{} {}", day_label(when), clock(when)),
        };
        div()
            .group("message")
            .pt(px(28.))
            .flex()
            .flex_col()
            .items_end()
            // At most four fifths of the column: a share of a width is not
            // known yet when text is measured, so it is said in pixels.
            .child(div().w_full().flex().justify_end().pl(px(40.)).child(
                div()
                    .min_w(px(0.))
                    .max_w(px(COLUMN * 0.8))
                    .px(px(16.))
                    .py(px(10.))
                    .rounded(px(18.))
                    .rounded_br(px(5.))
                    .bg(t.fill)
                    .border_1()
                    .border_color(if reading.focus == Some(at) { t.accent } else { t.fill })
                    .text_size(px(text::LEAD))
                    .line_height(px(22.))
                    .child(found(shown, mark.as_ref()))
                    .when(long, |el| {
                        el.child(
                            div()
                                .id(("more", at))
                                .reachable(t)
                                .pt(px(6.))
                                .text_size(px(text::SMALL))
                                .text_color(t.accent)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reading_changed(cx, |reading| {
                                        if !reading.whole.remove(&at) {
                                            reading.whole.insert(at);
                                        }
                                        reading.redo(Line::Prompt(at));
                                    });
                                }))
                                .child(if whole { "Show less" } else { "Show more" }),
                        )
                    }),
            ))
            .child(under(t).child(self.copy_button(reading, at, t, cx)).child(time))
    }

    fn reply(&self, reading: &Reading, blocks: &[Block], at: usize, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Block::Reply(words) = &blocks[at] else { return div() };
        let nodes = reading.markdown(at, words);
        div()
            .group("message")
            .pt(px(12.))
            .text_size(px(text::LEAD))
            .line_height(px(24.))
            .child(
                markdown::render(&nodes, t, t.ink, at, reading.mark(at, t).as_ref()).when(
                    reading.focus == Some(at),
                    |el| el.px(px(14.)).py(px(10.)).rounded(px(12.)).border_1().border_color(t.accent),
                ),
            )
            .child(under(t).child(self.copy_button(reading, at, t, cx)))
    }

    /// The line a turn's work is folded into.
    fn work(&self, reading: &Reading, at: usize, t: &Theme, cx: &mut Context<Self>) -> Div {
        let ink = t.ink;
        div().pt(px(6.)).flex().child(
            div()
                .id(("work", at))
                .reachable(t)
                .h(px(26.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(6.))
                .text_size(px(text::SMALL))
                .text_color(t.ink3)
                .cursor_pointer()
                .hover(move |style| style.text_color(ink))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_work(at, cx)))
                .child(work_line(&reading.turns[at]))
                .child(chevron(reading.open.contains(&at), t)),
        )
    }

    /// The files a turn changed, and by how much.
    fn files(&self, reading: &Reading, at: usize, t: &Theme, cx: &mut Context<Self>) -> Div {
        let files = &reading.turns[at].files;
        let open = (reading.show == Show::Changes) != reading.turned.contains(&at);
        let ink = t.ink;
        let mut list = div()
            .rounded(px(12.))
            .border_1()
            .border_color(t.line)
            .text_size(px(text::SMALL))
            .child(
                div()
                    .id(("files", at))
                    .reachable(t)
                    .h(px(38.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(12.))
                    .text_color(t.ink2)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(ink))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_files(at, cx)))
                    .child(chevron(open, t))
                    .child(div().flex_1().child(format!("{} changed", counted(files.len(), "file"))))
                    .children(transcript::total(files).map(|lines| changed(lines, t))),
            );
        if open {
            for (path, lines) in files {
                list = list.child(
                    div()
                        .h(px(34.))
                        .pl(px(33.))
                        .pr(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .border_t_1()
                        .border_color(t.line)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .one_line()
                                .font_family(mono())
                                .text_size(px(text::CAPTION))
                                .child(ui::middle(path, 72)),
                        )
                        .children(lines.map(|lines| changed(lines, t))),
                );
            }
        }
        div().child(list)
    }
}

/// The conversation's column. In a narrow window it takes what is there.
fn column(content: Div, narrow: bool) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .pl(px(BESIDE))
        .pr(px(if narrow { 28. } else { BESIDE }))
        .child(div().w_full().min_w(px(0.)).max_w(px(COLUMN)).child(content))
}

/// The row of small things under a message.
fn under(t: &Theme) -> Div {
    div()
        .h(px(26.))
        .flex()
        .items_center()
        .gap(px(12.))
        .font_family(mono())
        .text_size(px(text::CAPTION))
        .text_color(t.ink3)
}

fn step_heading(step: &Step, t: &Theme) -> Div {
    div()
        .pt(px(40.))
        .pb(px(10.))
        .flex()
        .gap(px(12.))
        .border_b_1()
        .border_color(t.line)
        .text_color(t.ink2)
        .child(
            ui::small_mono(text::BODY, t)
                .flex_shrink_0()
                .child(step.number.map_or("+".to_string(), |n| n.to_string())),
        )
        .child(div().flex_1().min_w(px(0.)).child(step.title.clone()))
}

/// One block of a turn's work: what each tool did, or what the agent said
/// in between.
fn part(reading: &Reading, blocks: &[Block], at: usize, t: &Theme) -> Div {
    let mark = reading.mark(at, t);
    let body = match &blocks[at] {
        Block::Tools(calls) => div().children(calls.iter().map(|call| {
            let (did, to) = described(call, &reading.cwd);
            let to = to.split_whitespace().collect::<Vec<_>>().join(" ");
            div()
                .h(px(25.))
                .flex()
                .items_center()
                .gap(px(7.))
                .child(div().flex_shrink_0().child(found(did, mark.as_ref())))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .one_line()
                        .font_family(mono())
                        .text_size(px(text::CAPTION))
                        .text_color(t.ink)
                        .child(found(to, mark.as_ref())),
                )
                .children(call.lines.filter(|_| !call.failed).map(|lines| changed(lines, t)))
                .when(call.failed, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_color(t.ink)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("failed"),
                    )
                })
        })),
        Block::Reply(words) => {
            let nodes = reading.markdown(at, words);
            div().py(px(8.)).line_height(px(20.)).child(markdown::render(&nodes, t, t.ink2, at, mark.as_ref()))
        }
        Block::Note(words) | Block::Prompt(words) => {
            div().py(px(5.)).text_color(t.ink3).child(found(words.clone(), mark.as_ref()))
        }
    };
    div().child(
        div()
            .pl(px(14.))
            .border_l_1()
            .border_color(t.edge)
            .text_size(px(text::SMALL))
            .text_color(t.ink2)
            .child(body.when(reading.focus == Some(at), |el| {
                el.px(px(10.)).rounded(px(8.)).border_1().border_color(t.accent)
            })),
    )
}

/// How a turn ended, when it did not end by itself, between two rules.
fn note(reading: &Reading, blocks: &[Block], at: usize, t: &Theme) -> Div {
    let Block::Note(words) = &blocks[at] else { return div() };
    let mut letters = words.chars();
    let mut said: String = letters.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    said.push_str(letters.as_str());
    let when = reading.spans.get(at).map_or(0, |span| span.from_ms);
    if when > 0 {
        said.push_str(&format!(" · {}", clock(when)));
    }
    let rule = || div().flex_1().min_w(px(16.)).h(px(1.)).bg(t.line);
    div()
        .pt(px(26.))
        .flex()
        .items_center()
        .gap(px(14.))
        .font_family(mono())
        .text_size(px(text::CAPTION))
        .text_color(t.ink3)
        .child(rule())
        .child(div().min_w(px(0.)).max_w(px(COLUMN * 0.8)).child(found(said, reading.mark(at, t).as_ref())))
        .child(rule())
}

/// What a mark in the rail stands for: the prompt, and how the answer to it
/// begins.
fn preview(blocks: &[Block], turn: &Turn, pitch: f32, t: &Theme) -> Div {
    let words = |at: Option<usize>| match at.map(|at| &blocks[at]) {
        Some(Block::Prompt(text) | Block::Reply(text) | Block::Note(text)) => {
            scrollback_core::squash(&text.replace(['`', '*', '#'], ""), 72)
        }
        _ => String::new(),
    };
    let answer = words(turn.after.clone().next());
    const TALL: f32 = 120.;
    // As tall as it could need, so that the box is centred on its mark.
    div()
        .absolute()
        .left(px(32.))
        .top(px((pitch - TALL) / 2.))
        .h(px(TALL))
        .flex()
        .items_center()
        .child(
            div()
                .w(px(270.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(t.edge)
                .bg(t.bg)
                .text_size(px(text::SMALL))
                .line_height(px(19.))
                .child(div().one_line().font_weight(FontWeight::SEMIBOLD).child(words(turn.prompt)))
                .when(!answer.is_empty(), |el| {
                    el.child(div().text_color(t.ink2).line_clamp(2).text_ellipsis().child(answer))
                }),
        )
}
