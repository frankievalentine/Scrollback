//! The activity view: what the last week, month, quarter or everything came
//! to. A short written digest is at the top; then time, estimated cost and
//! tokens, by day and by project, tool and model; the sessions that took
//! the most; how sessions ended and what was left open; and when you work.

use super::{boxed, compact_number, counted, figures, logo, Home, View, LIMIT_PAUSE};
use crate::heading;
use crate::theme::{text, Theme, mono};
use crate::ui::{self, OneLine, Reachable};
use chrono::Local;
use chrono::Datelike;
use gpui::{deferred, div, prelude::*, px, relative, svg, Context, Div, FontWeight, ListOffset, SharedString};
use scrollback_core::activity::{self, Activity};
use scrollback_core::usage::{self as activity_usage, Bar, Measure, Split, Usage};
use scrollback_core::{summarize, Digest, Outcome, Session, Store};
use std::time::Instant;

/// The periods the view offers, in days; 0 is everything.
pub(super) const RANGES: [u32; 4] = [7, 30, 90, 0];

const OPEN_ENDS_SHOWN: usize = 6;
/// So one session with a long list does not crowd out the rest.
const OPEN_ENDS_PER_SESSION: usize = 2;

impl Home {
    /// The sessions the sidebar filters let through.
    fn in_scope(&self) -> impl Iterator<Item = &Session> {
        self.sessions.iter().filter(|session| {
            self.origin.is_none_or(|o| session.origin == o)
                && self
                    .project
                    .as_deref()
                    .is_none_or(|p| session.project() == p)
        })
    }

    /// Names the period and filters a digest covers.
    fn digest_scope(&self) -> String {
        format!(
            "{}|{}|{}",
            self.range_days,
            self.origin.map_or("", |o| o.slug()),
            self.project.as_deref().unwrap_or("")
        )
    }

    fn no_sessions(&self) -> &'static str {
        if self.loading { "Reading your sessions…" } else { "No sessions in this period." }
    }

    /// Work the totals out again and look up the digest saved for them.
    pub(super) fn refresh_activity(&mut self) {
        let days = (self.range_days > 0).then_some(self.range_days);
        self.usage = Usage::over(self.in_scope(), days);
        self.hovered_bar = None;
        self.activity = Activity::over(self.in_scope(), self.usage.days);
        let scope = self.digest_scope();
        self.digest = self
            .store
            .as_ref()
            .and_then(|store| store.digest(&scope).ok().flatten());
    }

    pub(super) fn show_activity(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        self.view = View::Activity;
        self.refresh_activity();
        self.pump_digest(cx);
        cx.notify();
    }

    pub(super) fn show_sessions(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        self.view = View::Sessions;
        cx.notify();
    }

    pub(super) fn set_range(&mut self, days: u32, cx: &mut Context<Self>) {
        self.range_days = days;
        self.digest_error = None;
        self.refresh_activity();
        self.pump_digest(cx);
        cx.notify();
    }

    /// Move to the next shorter or longer period.
    pub(super) fn step_range(&mut self, delta: isize, cx: &mut Context<Self>) {
        let at = RANGES.iter().position(|d| *d == self.range_days).unwrap_or(0) as isize;
        let next = (at + delta).clamp(0, RANGES.len() as isize - 1) as usize;
        if RANGES[next] != self.range_days {
            self.set_range(RANGES[next], cx);
        }
    }

    /// Leave the activity view for the feed, with one session selected.
    pub(crate) fn show_session(&mut self, key: &str, cx: &mut Context<Self>) {
        self.view = View::Sessions;
        self.reading = None;
        // A filter would hide the session being asked for.
        if self.origin.is_some() || self.project.is_some() {
            self.origin = None;
            self.project = None;
            self.recompute();
        }
        if !self.query.is_empty() {
            self.query.clear();
            self.recompute();
        }
        let found = self
            .hits
            .iter()
            .position(|hit| self.sessions[hit.index].key() == key);
        if let Some(selection) = found {
            self.select(selection, cx);
            // The feed has not been laid out while this view was showing, so
            // put the session at the top rather than asking for it to be revealed.
            if let Some(row) = self.row_of(selection) {
                self.list.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                });
            }
        }
        cx.notify();
    }

    fn digest_is_current(&self) -> bool {
        self.digest
            .as_ref()
            .is_some_and(|digest| digest.fingerprint == self.activity.fingerprint)
    }

    /// Write the digest when the view is open and the one on hand is missing
    /// or out of date. Follows the auto-summarize setting, and waits for
    /// session summaries still being written so the digest is written once.
    pub(super) fn pump_digest(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.first_run || !self.summaries_ready {
            return;
        }
        if self.view != View::Activity || !self.config.auto_summarize {
            return;
        }
        if self.paused_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        if !self.busy.is_empty() || self.activity.summarized == 0 || self.digest_is_current() {
            return;
        }
        if self.digest_failed == Some(self.activity.fingerprint) {
            return;
        }
        self.start_digest(cx);
    }

    /// The button: write the digest now, whatever happened before.
    fn write_digest(&mut self, cx: &mut Context<Self>) {
        self.digest_failed = None;
        self.digest_error = None;
        self.paused_until = None;
        self.start_digest(cx);
    }

    fn start_digest(&mut self, cx: &mut Context<Self>) {
        if self.digest_busy {
            return;
        }
        self.digest_busy = true;
        let scope = self.digest_scope();
        let fingerprint = self.activity.fingerprint;
        let days = self.range_days;
        let sessions: Vec<Session> = activity::recent(self.in_scope(), days, Local::now())
            .into_iter()
            .filter(|session| session.summary.is_some())
            .cloned()
            .collect();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let saved_as = scope.clone();
            let work = cx.background_executor().spawn(async move {
                let entries: Vec<&Session> = sessions.iter().collect();
                let written = summarize::digest(&entries, days)?;
                let digest = Digest {
                    text: written.text,
                    fingerprint,
                };
                Store::open()?.set_digest(&saved_as, &digest)?;
                anyhow::Ok(digest)
            });
            let result = work.await;
            this.update(cx, |this, cx| this.digest_arrived(scope, fingerprint, result, cx))
                .ok();
        })
        .detach();
    }

    fn digest_arrived(
        &mut self,
        scope: String,
        fingerprint: u64,
        result: anyhow::Result<Digest>,
        cx: &mut Context<Self>,
    ) {
        self.digest_busy = false;
        match result {
            Ok(digest) => {
                eprintln!("digest written for {scope}: {}", digest.text);
                // The period or filters may have changed while it was written.
                if scope == self.digest_scope() {
                    self.digest = Some(digest);
                    self.digest_error = None;
                }
            }
            Err(err) => {
                let message = format!("{err:#}");
                eprintln!("digest failed for {scope}: {message}");
                if scrollback_core::provider::is_usage_limit(&message) {
                    self.paused_until = Some(Instant::now() + LIMIT_PAUSE);
                }
                self.digest_failed = Some(fingerprint);
                self.digest_error = Some(message);
            }
        }
        self.pump_digest(cx);
        cx.notify();
    }

    /// The whole view: a header above one scrolling column.
    pub(super) fn activity_view(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let u = &self.usage;
        let mut column = div()
            .flex()
            .flex_col()
            .px(px(20.))
            .pt(px(12.))
            .pb(px(48.))
            .child(self.activity_header(t, cx))
            // A flex column, so the digest's width is known when its lines
            // are counted.
            .child(div().flex().flex_col().flex_shrink_0().pt(px(16.)).pb(px(26.)).child(self.digest_text(t, cx)))
            .child(headline(u, self.narrow, t))
            .child(self.measure_row(t, cx));
        if u.figures.sessions == 0 {
            column = column.child(div().pt(px(30.)).text_color(t.ink3).child(self.no_sessions()));
        } else {
            let pair = div()
                .flex()
                .gap(px(16.))
                .when(self.narrow, |el| el.flex_col())
                .child(div().flex_1().min_w(px(0.)).child(outcomes(u, t)))
                .child(div().flex_1().min_w(px(0.)).child(self.open_ends_box(t, cx)));
            column = column
                .child(self.chart(t, cx))
                .child(self.where_it_went(t, cx))
                .child(self.heaviest(t, cx))
                .child(pair);
        }
        column = column.child(self.when_you_work(t));
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .id("activity")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.activity_scroll)
                    .child(centered(column.gap(px(16.)))),
            )
            .children(ui::scrollbar(&self.activity_scroll, t))
    }

    fn activity_header(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let mut ranges = div().flex().flex_shrink_0().gap(px(6.));
        for days in RANGES {
            let name = if days == 0 { "All".to_string() } else { format!("{days} days") };
            ranges = ranges.child(
                ui::choice(("range", days as usize), name, self.range_days == days, t)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_range(days, cx))),
            );
        }
        let title = match self.range_days {
            0 => "Everything so far".to_string(),
            days => format!("The last {days} days"),
        };
        // The further back it looks, the more of it is in pixels.
        let share = match self.range_days {
            1..=7 => 0.25,
            8..=30 => 0.5,
            _ => 0.85,
        };
        let pixels = heading::some_letters(&title, share);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(text::DISPLAY))
                    .line_height(px(32.))
                    .child(heading::mixed(title, &pixels, t.ink)),
            )
            .child(ranges)
    }

    /// What the measure means, and the choice of measure.
    fn measure_row(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let about = match self.measure {
            Measure::Time => "Time you were actually using a session. Long pauses are left out.",
            Measure::Cost => {
                "What this would cost at pay-as-you-go prices. It is not a bill. If you pay a subscription, that covers it."
            }
            Measure::Tokens => "New tokens in and out. Context re-read from the cache is left out.",
        };
        let mut choices = div().flex().flex_shrink_0().gap(px(6.));
        for (i, measure) in [Measure::Time, Measure::Cost, Measure::Tokens].into_iter().enumerate() {
            choices = choices.child(
                ui::choice(("measure", i), measure_name(measure), self.measure == measure, t)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.measure = measure;
                        this.hovered_bar = None;
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .pt(px(14.))
            .child(div().min_w(px(0.)).text_size(px(text::SMALL)).text_color(t.ink2).child(about))
            .child(choices)
    }

    /// The measure by day, week or month. Pointing at a bar names it.
    fn chart(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        const HEIGHT: f32 = 176.;
        let u = &self.usage;
        let measure = self.measure;
        let unit = match u.bars.first() {
            Some(bar) if bar.first_day == bar.last_day && u.days <= 31 => "day",
            _ if u.days <= 26 * 7 => "week",
            _ => "month",
        };
        let top = nice(u.bars.iter().map(|b| b.figures.get(measure)).fold(0.0, f64::max), measure);
        let count = u.bars.len();
        let every = if count > 14 { 5 } else if count > 8 { 2 } else { 1 };

        let mut columns = div().absolute().top_0().bottom_0().left_0().right_0().flex();
        for (i, bar) in u.bars.iter().enumerate() {
            let value = bar.figures.get(measure);
            let height = if value > 0.0 { (value / top * f64::from(HEIGHT)).max(3.) as f32 } else { 0. };
            let hovered = self.hovered_bar == Some(i);
            let dim = self.hovered_bar.is_some() && !hovered;
            let mut column = div().relative().flex_1().min_w(px(0.)).h_full().flex().flex_col().justify_end().items_center();
            if height > 0. {
                column = column.child(
                    // The part that answers the pointer is never shorter
                    // than 14 points, so a short bar is easy to point at.
                    div()
                        .id(("bar", i))
                        .w(relative(0.72))
                        .max_w(px(26.))
                        .h(px(height.max(14.)))
                        .flex()
                        .flex_col()
                        .justify_end()
                        .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                            if *over {
                                this.hovered_bar = Some(i);
                            } else if this.hovered_bar == Some(i) {
                                this.hovered_bar = None;
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w_full()
                                .h(px(height))
                                .rounded_t(px(4.))
                                .bg(t.ink)
                                .when(dim, |el| el.opacity(0.35)),
                        ),
                );
            }
            if (count - 1 - i).is_multiple_of(every) {
                column = column.child(
                    div()
                        .absolute()
                        .top(relative(1.))
                        .left_0()
                        .right_0()
                        .pt(px(9.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(mono())
                                .text_size(px(text::CAPTION))
                                .text_color(t.ink3)
                                .child(axis_label(bar, unit, u.days)),
                        ),
                );
            }
            if hovered {
                let tip = div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .px(px(13.))
                    .py(px(9.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.edge)
                    .bg(t.bg)
                    .text_size(px(text::SMALL))
                    .line_height(px(19.))
                    .text_color(t.ink2)
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(t.ink).child(value_label(value, measure)))
                    .child(bar_name(bar, unit))
                    .child(counted(bar.figures.sessions, "session"));
                let place = div().absolute().left_0().right_0().bottom(px(height + 8.)).flex();
                let place = if i < 3 {
                    place.justify_start()
                } else if i + 3 >= count {
                    place.justify_end()
                } else {
                    place.justify_center()
                };
                column = column.child(deferred(place.child(tip)).with_priority(1));
            }
            columns = columns.child(column);
        }

        let mut plot = div()
            .relative()
            .h(px(HEIGHT))
            .ml(px(48.))
            .mt(px(20.))
            .mb(px(34.))
            .border_b_1()
            .border_color(t.edge);
        for share in [1.0f32, 0.5] {
            plot = plot.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(relative(share))
                    .border_t_1()
                    .border_color(t.line)
                    .child(
                        div()
                            .absolute()
                            .left(px(-58.))
                            .top(px(-9.))
                            .w(px(48.))
                            .flex()
                            .justify_end()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .font_family(mono())
                                    .text_size(px(text::CAPTION))
                                    .text_color(t.ink3)
                                    .child(value_label(top * f64::from(share), measure)),
                            ),
                    ),
            );
        }
        let total = u.figures.get(measure);
        boxed(
            format!("{} by {unit}", measure_name(measure)),
            format!("{} in all", value_label(total, measure)),
            t,
        )
        .child(plot.child(columns))
    }

    /// The period split by project, tool or model.
    fn where_it_went(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        const SHOWN: usize = 8;
        let u = &self.usage;
        let measure = self.measure;
        let mut parts: Vec<&activity_usage::Part> = u.parts(self.split).iter().collect();
        parts.sort_by(|a, b| b.figures.get(measure).total_cmp(&a.figures.get(measure)));
        let top = parts.first().map_or(1.0, |p| p.figures.get(measure)).max(f64::MIN_POSITIVE);
        let total = u.figures.get(measure);

        let mut splits = div().flex().gap(px(6.));
        for (i, (split, name)) in [(Split::Project, "Project"), (Split::Tool, "Tool"), (Split::Model, "Model")]
            .into_iter()
            .enumerate()
        {
            splits = splits.child(
                ui::choice(("split", i), name, self.split == split, t)
                    .h(px(24.))
                    .px(px(9.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.split = split;
                        cx.notify();
                    })),
            );
        }
        // Name, time, cost and share columns; narrower in a narrow window.
        let (name_w, time_w, cost_w, share_w) =
            if self.narrow { (112., 84., 74., 40.) } else { (150., 92., 76., 56.) };
        let row = || div().flex().items_center().gap(px(if self.narrow { 12. } else { 16. })).h(px(36.));
        let number = |text: String, on: bool| {
            div()
                .flex_shrink_0()
                .flex()
                .justify_end()
                .font_family(mono())
                .text_size(px(text::CAPTION))
                .text_color(if on { t.ink } else { t.ink3 })
                .child(text)
        };
        let mut section = div()
            .flex()
            .flex_col()
            .px(px(18.))
            .border_1()
            .border_color(t.edge)
            .rounded(px(12.))
            .child(
                div()
                    .mx(px(-18.))
                    .px(px(18.))
                    .h(px(46.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(t.line)
                    .font_family(mono())
                    .text_size(px(text::CAPTION))
                    .child("Where it went")
                    .child(splits),
            )
            .child(
                row()
                    .h(px(30.))
                    .child(div().w(px(name_w)).flex_shrink_0())
                    .child(div().flex_1())
                    .child(number("Time".into(), false).w(px(time_w)))
                    .child(number("Est. cost".into(), false).w(px(cost_w)))
                    .child(number("Share".into(), false).w(px(share_w))),
            );
        for part in parts.iter().take(SHOWN) {
            let value = part.figures.get(measure);
            let share = if total > 0.0 { format!("{}%", (value / total * 100.).round()) } else { "–".into() };
            let cost = if part.unpriced { "no price".to_string() } else { value_label(part.figures.cost_usd, Measure::Cost) };
            let mut name = div().w(px(name_w)).flex_shrink_0().flex().items_center().gap(px(10.));
            if let Some(origin) = part.origin {
                name = name.child(logo(origin, t, 14.));
            }
            section = section.child(
                row()
                    .border_t_1()
                    .border_color(t.line)
                    .child(name.child(div().min_w(px(0.)).one_line().child(part.name.clone())))
                    .child(
                        div().flex_1().min_w(px(0.)).child(
                            div()
                                .h(px(8.))
                                .rounded_r(px(4.))
                                .bg(t.ink)
                                .w(relative((value / top) as f32)),
                        ),
                    )
                    .child(number(hours_label(part.figures.active_ms), measure == Measure::Time).w(px(time_w)))
                    .child(number(cost, measure == Measure::Cost).w(px(cost_w)))
                    .child(number(
                        if measure == Measure::Cost && part.unpriced { "–".into() } else { share },
                        false,
                    )
                    .w(px(share_w))),
            );
        }
        let mut notes = Vec::new();
        if parts.len() > SHOWN {
            notes.push(format!("and {} more", parts.len() - SHOWN));
        }
        if u.unpriced > 0 {
            notes.push(format!(
                "{} used a model with no known price, so {} not in the cost.",
                counted(u.unpriced, "session"),
                if u.unpriced == 1 { "it is" } else { "they are" }
            ));
        }
        for note in notes {
            section = section.child(
                div()
                    .py(px(11.))
                    .border_t_1()
                    .border_color(t.line)
                    .text_size(px(text::SMALL))
                    .text_color(t.ink3)
                    .child(note),
            );
        }
        section
    }

    /// The five sessions that took the most. Each opens its session.
    fn heaviest(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let u = &self.usage;
        let measure = self.measure;
        let mut items: Vec<&activity_usage::Item> = u.items.iter().collect();
        items.sort_by(|a, b| b.figures.get(measure).total_cmp(&a.figures.get(measure)));
        items.truncate(5);
        let taken: f64 = items.iter().map(|i| i.figures.get(measure)).sum();
        let total = u.figures.get(measure);
        let what = match measure {
            Measure::Time => "time",
            Measure::Cost => "cost",
            Measure::Tokens => "tokens",
        };
        let about = if total > 0.0 {
            format!(
                "{} of {}, {}% of the {what}",
                items.len(),
                counted(u.items.len(), "session"),
                (taken / total * 100.).round()
            )
        } else {
            format!("{} of {}", items.len(), counted(u.items.len(), "session"))
        };
        let mut section = boxed("What used the most", about, t);
        for (row, item) in items.into_iter().enumerate() {
            let key = item.key.clone();
            let fill = t.fill;
            let day = short_date(item.updated_ms);
            section = section.child(
                div()
                    .id(("heavy", row))
                    .reachable(t)
                    .group("heavy")
                    .mx(px(-18.))
                    .px(px(18.))
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .when(row > 0, |el| el.border_t_1().border_color(t.line))
                    .when(row == 4, |el| el.rounded_b(px(11.)))
                    .cursor_pointer()
                    .hover(move |style| style.bg(fill))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_session(&key, cx)))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(20.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .one_line()
                                    .font_weight(FontWeight::MEDIUM)
                                    .group_hover("heavy", |style| style.underline())
                                    .child(item.title.clone()),
                            )
                            .child(
                                ui::small_mono(text::BODY, t)
                                    .flex_shrink_0()
                                    .text_color(t.ink)
                                    .child(value_label(item.figures.get(measure), measure)),
                            ),
                    )
                    .child(
                        div()
                            .one_line()
                            .font_family(mono())
                            .text_size(px(text::CAPTION))
                            .text_color(t.ink3)
                            .child(format!("{} · {} · {day}", item.project, item.model)),
                    ),
            );
        }
        section
    }

    /// Half a year of days, darker the longer they were.
    fn when_you_work(&self, t: &Theme) -> Div {
        let calendar = &self.usage.calendar;
        // The width inside the box: the window less the sidebar, the
        // column's margins and the box's own padding and border.
        let inside = (self.width.min(228. + 924.) - 228. - 64. - 40. - 38.).max(0.);
        let label = if self.narrow { 22. } else { 28. };
        let weeks_shown = calendar.len().div_ceil(7).max(1) as f32;
        // Squares as large as fit, up to 14 points, never under 8.
        let fit = |gap: f32| ((inside - label - (weeks_shown - 1.) * gap) / weeks_shown).floor();
        let (cell, gap) = if fit(3.) >= 12. { (fit(3.).min(14.), 3.) } else { (fit(2.).clamp(8., 13.), 2.) };
        let calendar_width = label + weeks_shown * cell + (weeks_shown - 1.) * gap;
        // The facts go beside the calendar only when both fit.
        let beside = inside >= calendar_width + 36. + 180.;
        let today = Local::now().date_naive();
        let mut weeks = div().flex().gap(px(gap));
        let mut last_month = String::new();
        for (w, week) in calendar.chunks(7).enumerate() {
            let month = week[0].0.format("%b").to_string();
            // A month is named over its first full week.
            let named = month != last_month && (w > 0 || week[0].0.day() <= 7);
            if named || w == 0 {
                last_month = month.clone();
            }
            let mut column = div().w(px(cell)).flex_shrink_0().flex().flex_col().gap(px(gap)).child(
                div().h(px(18.)).relative().child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .whitespace_nowrap()
                        .font_family(mono())
                        .text_size(px(11.))
                        .text_color(t.ink3)
                        .when(named, |el| el.child(month)),
                ),
            );
            for (day, ms) in week {
                let minutes = ms / 60_000;
                let color = match minutes {
                    0 => t.fill,
                    1..=29 => t.ink.opacity(0.22),
                    30..=74 => t.ink.opacity(0.45),
                    75..=149 => t.ink.opacity(0.7),
                    _ => t.ink,
                };
                let name = if *day == today { "Today".to_string() } else { day.format("%A, %-d %b").to_string() };
                let spent = if *ms > 0 { hours_label(*ms) } else { "Nothing".to_string() };
                column = column.child(
                    div()
                        .id(SharedString::from(format!("day-{day}")))
                        .size(px(cell))
                        .rounded(px(3.))
                        .bg(color)
                        .when(*day == today, |el| el.border_2().border_color(t.accent))
                        .tooltip(ui::tip(format!("{spent} · {name}"))),
                );
            }
            weeks = weeks.child(column);
        }
        let mut days = div().w(px(label)).flex_shrink_0().flex().flex_col().gap(px(gap)).child(div().h(px(18.)));
        for name in ["Mo", "", "We", "", "Fr", "", ""] {
            days = days.child(
                div()
                    .h(px(cell))
                    .font_family(mono())
                    .text_size(px(11.))
                    .line_height(px(cell))
                    .text_color(t.ink3)
                    .child(name),
            );
        }
        let habits = activity_usage::habits(calendar);
        let fact = |name: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().font_family(mono()).text_size(px(text::CAPTION)).text_color(t.ink3).child(name))
                .child(div().text_size(px(text::BODY)).child(value))
        };
        const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        let facts = div()
            .flex_1()
            .min_w(px(180.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(13.))
            // Under the calendar, the facts sit side by side.
            .when(!beside, |el| el.flex_row().flex_wrap().justify_start().gap_x(px(28.)).gap_y(px(13.)))
            .child(fact(
                "Busiest day",
                habits.busiest_weekday.map_or("–".into(), |d| WEEKDAYS[d as usize].to_string()),
            ))
            .child(fact(
                "Longest single day",
                habits.longest_day.map_or("–".into(), |(day, ms)| {
                    format!("{}, {}", hours_label(ms), day.format("%b %-d"))
                }),
            ))
            .child(fact(
                "Longest run",
                match habits.longest_run {
                    0 => "–".to_string(),
                    1 => "1 day".to_string(),
                    n => format!("{n} days, weekends aside"),
                },
            ));
        boxed("When you work", "Last six months", t).child(
            div()
                .flex()
                .when(!beside, |el| el.flex_col())
                .gap(px(if beside { 36. } else { 20. }))
                .py(px(18.))
                .child(div().flex().flex_shrink_0().child(days).child(weeks))
                .child(facts),
        )
    }

    /// The written digest, and what can be done when it is missing or behind.
    fn digest_text(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let a = &self.activity;
        let current = self.digest_is_current();
        let quiet = |text: &str| {
            div()
                .text_size(px(text::DIGEST))
                .line_height(px(25.))
                .text_color(t.ink3)
                .child(text.to_string())
        };

        let mut written = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w_full()
            .max_w(px(740.));
        written = match &self.digest {
            Some(digest) => written.child(
                div()
                    .w_full()
                    .text_size(px(text::DIGEST))
                    .line_height(px(25.))
                    .child(digest.text.clone()),
            ),
            None if a.sessions == 0 => written.child(quiet(self.no_sessions())),
            None if a.summarized == 0 => {
                written.child(quiet("None of these sessions has a summary yet."))
            }
            None if self.digest_busy => written.child(quiet("Writing…")),
            None => written.child(quiet("Not written yet.")),
        };

        // What can be done about a missing or out-of-date digest.
        if a.summarized > 0 && !current {
            let mut state = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .text_size(px(text::CAPTION))
                .text_color(t.ink3);
            if self.digest_busy {
                if self.digest.is_some() {
                    state = state.child("Updating…");
                }
            } else {
                if self.digest.is_some() {
                    state = state.child("Written before the latest summaries.");
                }
                state = state.child(
                    ui::button("write-digest", false, t)
                        .on_click(cx.listener(|this, _, _, cx| this.write_digest(cx)))
                        .child(if self.digest.is_some() { "Update" } else { "Write it" }),
                );
            }
            written = written.child(state);
        }
        if let Some(error) = &self.digest_error {
            written = written.child(
                div()
                    .text_size(px(text::SMALL))
                    .text_color(t.ink2)
                    .child(format!("It could not be written: {error}")),
            );
        }

        written
    }

    /// The open ends worth picking up. Each row opens its session.
    fn open_ends_box(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let a = &self.activity;
        let mut open = boxed("Still open", a.open_ends.len().to_string(), t);
        // Two per session first, so one long list does not crowd out the
        // rest; any room left over goes to whatever was held back.
        let mut per_session: Vec<(&str, usize)> = Vec::new();
        let mut chosen: Vec<usize> = Vec::new();
        let mut held_back: Vec<usize> = Vec::new();
        for (i, end) in a.open_ends.iter().enumerate() {
            let taken = match per_session.iter_mut().find(|(key, _)| *key == end.key) {
                Some(entry) => {
                    entry.1 += 1;
                    entry.1
                }
                None => {
                    per_session.push((&end.key, 1));
                    1
                }
            };
            if taken <= OPEN_ENDS_PER_SESSION {
                chosen.push(i);
            } else {
                held_back.push(i);
            }
        }
        chosen.truncate(OPEN_ENDS_SHOWN);
        let room = OPEN_ENDS_SHOWN - chosen.len();
        chosen.extend(held_back.into_iter().take(room));
        chosen.sort_unstable();
        let shown = chosen.len();
        for (row, i) in chosen.into_iter().enumerate() {
            let end = &a.open_ends[i];
            let key = end.key.clone();
            let fill = t.fill;
            open = open.child(
                div()
                    .id(("open-end", i))
                    .reachable(t)
                    .flex()
                    .gap(px(14.))
                    .mx(px(-18.))
                    .px(px(18.))
                    .py(px(9.))
                    .when(row > 0, |el| el.border_t_1().border_color(t.line))
                    // The last one meets the box's rounded corners.
                    .when(row + 1 == shown && a.open_ends.len() == shown, |el| el.rounded_b(px(11.)))
                    .cursor_pointer()
                    .hover(move |style| style.bg(fill))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_session(&key, cx)))
                    .child(
                        div()
                            .w(px(88.))
                            .flex_shrink_0()
                            .child(ui::small_mono(text::BODY, t).one_line().child(end.project.clone())),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(end.text.clone()))
                    .child(div().flex_shrink_0().text_color(t.ink3).child("›")),
            );
        }
        if a.open_ends.is_empty() {
            open = open.child(div().py(px(9.)).text_color(t.ink3).child(if a.summarized == 0 {
                "Open ends come from summaries, and there are none yet."
            } else {
                "Nothing was left open."
            }));
        } else if a.open_ends.len() > shown {
            open = open.child(
                div()
                    .py(px(9.))
                    .border_t_1()
                    .border_color(t.line)
                    .text_size(px(text::CAPTION))
                    .text_color(t.ink3)
                    .child(format!("and {} more", a.open_ends.len() - shown)),
            );
        }

        open
    }

}

/// The four headline figures, each against the period before.
fn headline(u: &Usage, narrow: bool, t: &Theme) -> Div {
    let than = |now: f64, before: Option<f64>| -> Option<String> {
        let before = before.filter(|b| *b > 0.0)?;
        let change = ((now / before - 1.0) * 100.0).round();
        let times = now / before;
        Some(if change == 0.0 {
            "Same as before".to_string()
        } else if times >= 2.0 {
            format!("{} times as much as before", times.round())
        } else {
            format!("{}% {} than before", change.abs(), if change > 0.0 { "more" } else { "less" })
        })
    };
    let f = &u.figures;
    let b = u.before.as_ref();
    figures(
        vec![
            ("Active time", if narrow && f.active_ms >= 10 * 3_600_000 { format!("{}h", f.active_ms / 3_600_000) } else { hours_label(f.active_ms) }, than(f.active_ms as f64, b.map(|b| b.active_ms as f64))),
            ("Sessions", f.sessions.to_string(), than(f.sessions as f64, b.map(|b| b.sessions as f64))),
            ("Est. cost", value_label(f.cost_usd, Measure::Cost), than(f.cost_usd, b.map(|b| b.cost_usd))),
            (
                "Tokens",
                compact_number(f.tokens),
                (f.cached > 0).then(|| format!("plus {} re-read from cache", compact_number(f.cached))),
            ),
        ],
        if narrow { text::HEADLINE } else { text::FIGURE },
        t,
    )
    .border_t_1()
}

/// How the period's sessions ended, from their summaries.
fn outcomes(u: &Usage, t: &Theme) -> Div {
    let rows = [
        (Some(Outcome::Done), "Completed"),
        (Some(Outcome::Partial), "Partial"),
        (Some(Outcome::Stalled), "Stalled"),
        (None, "No summary"),
    ];
    let counts: Vec<usize> = rows
        .iter()
        .map(|(outcome, _)| u.items.iter().filter(|i| i.outcome == *outcome).count())
        .collect();
    let most = counts.iter().copied().max().unwrap_or(0).max(1);
    let mut section = boxed("How it ended", "Sessions", t);
    for (row, ((outcome, name), count)) in rows.into_iter().zip(counts).enumerate() {
        let icon = outcome.map(|o| match o {
            Outcome::Done => "outcome-done.svg",
            Outcome::Partial => "outcome-partial.svg",
            Outcome::Stalled => "outcome-stalled.svg",
        });
        section = section.child(
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .h(px(36.))
                .when(row > 0, |el| el.border_t_1().border_color(t.line))
                .child(
                    div()
                        .w(px(112.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .children(icon.map(|icon| svg().path(icon).size(px(11.)).flex_shrink_0().text_color(t.ink)))
                        .child(name),
                )
                .child(
                    div().flex_1().min_w(px(0.)).child(
                        div()
                            .h(px(8.))
                            .rounded_r(px(4.))
                            .bg(t.ink)
                            .w(relative(count as f32 / most as f32)),
                    ),
                )
                .child(
                    ui::small_mono(text::BODY, t)
                        .w(px(34.))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .child(count.to_string()),
                ),
        );
    }
    section
}

fn measure_name(measure: Measure) -> &'static str {
    match measure {
        Measure::Time => "Time",
        Measure::Cost => "Est. cost",
        Measure::Tokens => "Tokens",
    }
}

/// A value of a measure as people read it: "2 h 10 min", "$0.52", "$54",
/// "1.4M".
fn value_label(value: f64, measure: Measure) -> String {
    match measure {
        Measure::Time => {
            // Whole minutes, as the headline figure counts them.
            let minutes = (value / 60_000.0).floor() as i64;
            match minutes {
                0..=59 => format!("{minutes} min"),
                60..=5999 if minutes % 60 != 0 => format!("{}h {} min", minutes / 60, minutes % 60),
                _ => format!("{}h", (minutes as f64 / 60.0).round()),
            }
        }
        Measure::Cost if value > 0.0 && value < 10.0 => format!("${value:.2}"),
        Measure::Cost => {
            let whole = value.round() as u64;
            let digits = whole.to_string();
            let mut grouped = String::new();
            for (i, c) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i).is_multiple_of(3) {
                    grouped.push(',');
                }
                grouped.push(c);
            }
            format!("${grouped}")
        }
        Measure::Tokens => compact_number(value.round() as u64),
    }
}

/// A round number at or above `most` for the top of the chart.
fn nice(most: f64, measure: Measure) -> f64 {
    if measure == Measure::Time {
        let minutes = most / 60_000.0;
        let steps = [60., 120., 240., 360., 480., 600., 960., 1200., 1800., 2400., 3600.];
        let top = steps.into_iter().find(|s| minutes <= *s).unwrap_or((minutes / 600.).ceil() * 600.);
        return top * 60_000.0;
    }
    let most = most.max(f64::MIN_POSITIVE);
    let scale = 10f64.powf(most.log10().floor());
    [1., 2., 4., 5., 8., 10.]
        .into_iter()
        .map(|x| x * scale)
        .find(|x| *x >= most)
        .unwrap_or(10. * scale)
}

/// The label under a bar.
fn axis_label(bar: &Bar, unit: &str, days: u32) -> String {
    match unit {
        "day" if bar.current => "Today".to_string(),
        "day" if days <= 7 => bar.first_day.format("%a").to_string(),
        "month" => bar.first_day.format("%b").to_string(),
        _ => bar.first_day.format("%b %-d").to_string(),
    }
}

/// "today", or a date such as "Dec 11".
fn short_date(ms: i64) -> String {
    use chrono::TimeZone;
    let Some(then) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    if then.date_naive() == Local::now().date_naive() {
        "today".to_string()
    } else if then.year() == Local::now().year() {
        then.format("%b %-d").to_string()
    } else {
        then.format("%b %-d %Y").to_string()
    }
}

/// A bar's days, in words.
fn bar_name(bar: &Bar, unit: &str) -> String {
    match unit {
        "day" if bar.current => "Today".to_string(),
        "day" => bar.first_day.format("%A, %b %-d").to_string(),
        "month" => bar.first_day.format("%B %Y").to_string(),
        _ if bar.current => format!("{} to today", bar.first_day.format("%b %-d")),
        _ => format!("{} to {}", bar.first_day.format("%b %-d"), bar.last_day.format("%b %-d")),
    }
}

/// Active time as a headline figure: "9 h 40 min", "40 min".
pub(crate) fn hours_label(ms: i64) -> String {
    let minutes = ms / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m} min"),
    }
}

/// The same centred, width-limited column the feed uses.
fn centered(content: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(div().w_full().min_w(px(0.)).max_w(px(924.)).px(px(32.)).child(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_as_people_say_them() {
        assert_eq!(value_label(40.0 * 60_000.0, Measure::Time), "40 min");
        assert_eq!(value_label(130.0 * 60_000.0 + 59_000.0, Measure::Time), "2h 10 min");
        assert_eq!(value_label(120.0 * 60_000.0, Measure::Time), "2h");
        assert_eq!(value_label(0.524, Measure::Cost), "$0.52");
        assert_eq!(value_label(1694.4, Measure::Cost), "$1,694");
        assert_eq!(value_label(0.0, Measure::Cost), "$0");
        assert_eq!(value_label(1_400_000.0, Measure::Tokens), "1.4M");
    }

    #[test]
    fn the_chart_tops_out_at_a_round_number() {
        assert_eq!(nice(3.2 * 3_600_000.0, Measure::Time), 4.0 * 3_600_000.0);
        assert_eq!(nice(720.0, Measure::Cost), 800.0);
        assert_eq!(nice(54.0, Measure::Cost), 80.0);
        assert_eq!(nice(1_100_000.0, Measure::Tokens), 2_000_000.0);
    }
}
