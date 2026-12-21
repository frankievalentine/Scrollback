//! What a stretch of days came to: time in use, what the tokens would have
//! cost at pay-as-you-go prices, and the tokens themselves, by day, project,
//! tool and model.
//!
//! Time counts on the days it was spent and tokens on the days they were
//! used, so a session that ran over several days adds to each of them. A
//! session belongs to a period when any of its time or tokens fall in it.

use crate::model::{Origin, Outcome, Session, TokenUse};
use crate::prices;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate};
use std::collections::HashMap;

/// What the charts and lists are measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Measure {
    #[default]
    Time,
    Cost,
    Tokens,
}

/// Totals for any slice of the period.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Figures {
    pub active_ms: i64,
    /// Estimated, counting only tokens with a known price.
    pub cost_usd: f64,
    /// New input and output.
    pub tokens: u64,
    /// Context re-read from the cache, kept apart from `tokens`.
    pub cached: u64,
    pub sessions: usize,
}

impl Figures {
    pub fn get(&self, measure: Measure) -> f64 {
        match measure {
            Measure::Time => self.active_ms as f64,
            Measure::Cost => self.cost_usd,
            Measure::Tokens => self.tokens as f64,
        }
    }

    fn add(&mut self, other: &Figures) {
        self.active_ms += other.active_ms;
        self.cost_usd += other.cost_usd;
        self.tokens += other.tokens;
        self.cached += other.cached;
    }

    fn is_empty(&self) -> bool {
        self.active_ms == 0 && self.tokens == 0 && self.cached == 0 && self.cost_usd == 0.0
    }
}

/// One bar of the chart: a day, a week or a month.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub figures: Figures,
    /// Whether today falls in it.
    pub current: bool,
}

/// One project's, tool's or model's share.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub name: String,
    /// Set when the part is a tool.
    pub origin: Option<Origin>,
    pub figures: Figures,
    /// True when none of its tokens has a known price.
    pub unpriced: bool,
}

/// One session's share of the period.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: String,
    pub title: String,
    pub project: String,
    /// The model that wrote most of its output, as people know it.
    pub model: String,
    pub updated_ms: i64,
    pub figures: Figures,
    pub outcome: Option<Outcome>,
    pub summarized: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub first_day: Option<NaiveDate>,
    pub days: u32,
    /// Whether the period reaches back to the first session.
    pub everything: bool,
    pub figures: Figures,
    /// The same length of time just before, for comparison.
    pub before: Option<Figures>,
    /// Oldest first, covering the period with no gaps.
    pub bars: Vec<Bar>,
    pub by_project: Vec<Part>,
    pub by_tool: Vec<Part>,
    pub by_model: Vec<Part>,
    /// Every session in the period, newest first.
    pub items: Vec<Item>,
    /// Sessions that used a model with no known price.
    pub unpriced: usize,
    /// Time in use on each of the last 26 weeks' days, oldest first, starting
    /// on a Monday and ending today.
    pub calendar: Vec<(NaiveDate, i64)>,
}

/// What a use of a model would cost, or `None` when its price is unknown.
/// Models run on this computer and free tiers cost nothing.
pub fn cost_of(used: &TokenUse) -> Option<f64> {
    if prices::is_free(&used.model) {
        return Some(0.0);
    }
    let Some(price) = prices::of(&used.model) else {
        // The harness's own figure, when it gives one.
        return used.cost_usd;
    };
    let rates = match (used.long, price.long) {
        (true, Some((_, long))) => long,
        _ => price.rates,
    };
    let t = &used.tokens;
    let dollars = t.input as f64 * rates.input
        + t.write_5m as f64 * rates.write_5m
        + t.write_1h as f64 * rates.write_1h
        + t.read as f64 * rates.read
        + t.output as f64 * rates.output;
    Some(dollars / 1_000_000.0)
}

/// One session's time and tokens, by day.
struct Spent {
    days: HashMap<NaiveDate, Figures>,
    /// Tokens and cost by model, with whether the model has a price.
    models: Vec<(TokenUse, Option<f64>, NaiveDate)>,
}

fn spent(session: &Session) -> Spent {
    let mut days: HashMap<NaiveDate, Figures> = HashMap::new();
    for (day, ms) in session.active_by_day() {
        days.entry(day).or_default().active_ms += ms;
    }
    let mut models = Vec::new();
    for used in session.token_use() {
        let Ok(day) = NaiveDate::parse_from_str(&used.day, "%Y-%m-%d") else { continue };
        let cost = cost_of(&used);
        let figures = days.entry(day).or_default();
        figures.tokens += used.tokens.new_tokens();
        figures.cached += used.tokens.read;
        figures.cost_usd += cost.unwrap_or(0.0);
        models.push((used, cost, day));
    }
    Spent { days, models }
}

fn within(spent: &Spent, first: NaiveDate, last: NaiveDate) -> Figures {
    let mut figures = Figures::default();
    for (day, f) in &spent.days {
        if *day >= first && *day <= last {
            figures.add(f);
        }
    }
    figures
}

/// The bars for a period: days up to a month, weeks up to half a year, and
/// months beyond. Weeks end today; months are calendar months.
fn bars(first: NaiveDate, today: NaiveDate) -> Vec<Bar> {
    let days = (today - first).num_days() + 1;
    let bar = |first_day: NaiveDate, last_day: NaiveDate| Bar {
        first_day,
        last_day,
        figures: Figures::default(),
        current: last_day >= today,
    };
    if days <= 31 {
        return (0..days).map(|i| first + Duration::days(i)).map(|d| bar(d, d)).collect();
    }
    if days <= 26 * 7 {
        let mut out = Vec::new();
        let mut last = today;
        while last >= first {
            let start = (last - Duration::days(6)).max(first);
            out.push(bar(start, last));
            last = start - Duration::days(1);
        }
        out.reverse();
        return out;
    }
    let mut out = Vec::new();
    let mut start = first.with_day(1).unwrap_or(first);
    while start <= today {
        let next = if start.month() == 12 {
            NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
        }
        .unwrap_or(today + Duration::days(1));
        out.push(bar(start.max(first), (next - Duration::days(1)).min(today)));
        start = next;
    }
    out
}

impl Usage {
    /// The last `days` days, today included, or everything when `days` is
    /// `None`.
    pub fn over<'a>(sessions: impl IntoIterator<Item = &'a Session>, days: Option<u32>) -> Usage {
        Usage::as_of(sessions, days, Local::now())
    }

    pub fn as_of<'a>(
        sessions: impl IntoIterator<Item = &'a Session>,
        days: Option<u32>,
        now: DateTime<Local>,
    ) -> Usage {
        let today = now.date_naive();
        let sessions: Vec<&Session> = sessions.into_iter().collect();
        let spends: Vec<Spent> = sessions.iter().map(|s| spent(s)).collect();

        let earliest = spends
            .iter()
            .flat_map(|s| s.days.iter().filter(|(_, f)| !f.is_empty()).map(|(d, _)| *d))
            .min()
            .unwrap_or(today)
            .min(today);
        let first = match days {
            Some(days) => today - Duration::days(i64::from(days.max(1)) - 1),
            None => earliest,
        };
        let length = (today - first).num_days() + 1;
        let mut usage = Usage {
            first_day: Some(first),
            days: length as u32,
            everything: days.is_none(),
            bars: bars(first, today),
            ..Default::default()
        };

        if days.is_some() {
            let before_last = first - Duration::days(1);
            let before_first = first - Duration::days(length);
            let mut before = Figures::default();
            for spent in &spends {
                let f = within(spent, before_first, before_last);
                if !f.is_empty() {
                    before.add(&f);
                    before.sessions += 1;
                }
            }
            usage.before = Some(before);
        }

        let mut projects: Vec<Part> = Vec::new();
        let mut tools: Vec<Part> = Vec::new();
        let mut models: Vec<Part> = Vec::new();
        let add_to = |parts: &mut Vec<Part>, name: &str, origin: Option<Origin>, f: &Figures, counts: bool| {
            let index = match parts.iter().position(|p| p.name == name) {
                Some(i) => i,
                None => {
                    parts.push(Part { name: name.to_string(), origin, figures: Figures::default(), unpriced: true });
                    parts.len() - 1
                }
            };
            let part = &mut parts[index];
            part.figures.add(f);
            if counts {
                part.figures.sessions += 1;
            }
        };

        for (session, spent) in sessions.iter().zip(&spends) {
            let figures = within(spent, first, today);
            if figures.is_empty() {
                continue;
            }
            usage.figures.add(&figures);
            usage.figures.sessions += 1;
            for bar in &mut usage.bars {
                let f = within(spent, bar.first_day, bar.last_day);
                if !f.is_empty() {
                    bar.figures.add(&f);
                    bar.figures.sessions += 1;
                }
            }
            let project = session.project();
            add_to(&mut projects, project, None, &figures, true);
            add_to(&mut tools, session.origin.name(), Some(session.origin), &figures, true);

            // Tokens and cost go to the model that used them; time goes to
            // the one that wrote most of the output.
            let mut by_model: Vec<(String, Figures, bool)> = Vec::new();
            let mut unpriced = false;
            for (used, cost, day) in &spent.models {
                if *day < first || *day > today {
                    continue;
                }
                let name = if used.model.is_empty() { "Unknown".to_string() } else { prices::display(&used.model) };
                let has_tokens = used.tokens.new_tokens() + used.tokens.read > 0;
                unpriced |= cost.is_none() && has_tokens;
                let f = Figures {
                    cost_usd: cost.unwrap_or(0.0),
                    tokens: used.tokens.new_tokens(),
                    cached: used.tokens.read,
                    // Output decides which model the time goes to.
                    active_ms: used.tokens.output as i64,
                    sessions: 0,
                };
                match by_model.iter_mut().find(|(n, ..)| *n == name) {
                    Some(entry) => {
                        entry.1.add(&f);
                        entry.2 |= cost.is_some();
                    }
                    None => by_model.push((name, f, cost.is_some())),
                }
            }
            if unpriced {
                usage.unpriced += 1;
            }
            let main = by_model
                .iter()
                .max_by_key(|(_, f, _)| f.active_ms)
                .map(|(name, ..)| name.clone())
                .or_else(|| session.model.as_deref().map(prices::display))
                .unwrap_or_else(|| "Unknown".to_string());
            if by_model.is_empty() {
                by_model.push((main.clone(), Figures::default(), false));
            }
            for (name, mut f, priced) in by_model {
                f.active_ms = if name == main { figures.active_ms } else { 0 };
                add_to(&mut models, &name, None, &f, true);
                if priced {
                    if let Some(part) = models.iter_mut().find(|p| p.name == name) {
                        part.unpriced = false;
                    }
                }
            }
            for parts in [&mut projects, &mut tools] {
                for name in [project, session.origin.name()] {
                    if !unpriced || figures.cost_usd > 0.0 {
                        if let Some(part) = parts.iter_mut().find(|p| p.name == name) {
                            part.unpriced = false;
                        }
                    }
                }
            }

            usage.items.push(Item {
                key: session.key(),
                title: session.display_title().to_string(),
                project: project.to_string(),
                model: main,
                updated_ms: session.updated_ms,
                figures,
                outcome: session.summary.as_ref().map(|s| s.outcome),
                summarized: session.summary.is_some(),
            });
        }
        usage.items.sort_by_key(|item| std::cmp::Reverse(item.updated_ms));
        for parts in [&mut projects, &mut tools, &mut models] {
            parts.sort_by_key(|p| std::cmp::Reverse(p.figures.active_ms));
        }
        usage.by_project = projects;
        usage.by_tool = tools;
        usage.by_model = models;

        // Half a year of days for the calendar, from a Monday.
        let back = today - Duration::weeks(25);
        let monday = back - Duration::days(i64::from(back.weekday().num_days_from_monday()));
        let mut time: HashMap<NaiveDate, i64> = HashMap::new();
        for spent in &spends {
            for (day, f) in &spent.days {
                if *day >= monday {
                    *time.entry(*day).or_default() += f.active_ms;
                }
            }
        }
        usage.calendar = (0..=(today - monday).num_days())
            .map(|i| monday + Duration::days(i))
            .map(|day| (day, time.get(&day).copied().unwrap_or(0)))
            .collect();
        usage
    }

    /// The parts for one way of splitting the period.
    pub fn parts(&self, split: Split) -> &[Part] {
        match split {
            Split::Project => &self.by_project,
            Split::Tool => &self.by_tool,
            Split::Model => &self.by_model,
        }
    }
}

/// How "where it went" is split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Split {
    #[default]
    Project,
    Tool,
    Model,
}

/// Facts about when work happens, from `Usage::calendar`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Habits {
    /// Monday is 0.
    pub busiest_weekday: Option<u32>,
    pub longest_day: Option<(NaiveDate, i64)>,
    /// The most days in a row with time in use, weekends not breaking it.
    pub longest_run: u32,
}

pub fn habits(calendar: &[(NaiveDate, i64)]) -> Habits {
    let mut weekdays = [0i64; 7];
    let mut longest_day: Option<(NaiveDate, i64)> = None;
    let mut run = 0;
    let mut longest_run = 0;
    for (day, ms) in calendar {
        let weekday = day.weekday().num_days_from_monday();
        weekdays[weekday as usize] += ms;
        if *ms > longest_day.map_or(0, |(_, most)| most) {
            longest_day = Some((*day, *ms));
        }
        if *ms > 0 {
            run += 1;
            longest_run = longest_run.max(run);
        } else if weekday < 5 {
            run = 0;
        }
    }
    let most = weekdays.iter().copied().max().unwrap_or(0);
    Habits {
        busiest_weekday: (most > 0).then(|| weekdays.iter().position(|w| *w == most).unwrap_or(0) as u32),
        longest_day,
        longest_run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Harness, Tokens};
    use chrono::TimeZone;

    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, 19, 15, 0, 0).single().unwrap()
    }

    fn at(now: DateTime<Local>, days_ago: i64) -> i64 {
        (now - Duration::days(days_ago)).timestamp_millis()
    }

    fn session(id: &str, model: &str, days_ago: &[i64]) -> Session {
        let now = now();
        let mut s = Session::new(Harness::ClaudeCode, id, "test");
        s.cwd = format!("/work/{id}");
        for &ago in days_ago {
            let ts = at(now, ago);
            s.touch(ts - 60_000);
            s.touch(ts);
            let tokens = Tokens { input: 1_000, write_1h: 1_000_000, read: 10_000_000, output: 100_000, ..Default::default() };
            s.add_tokens(ts, model, tokens.prompt(), tokens, None);
            s.updated_ms = s.updated_ms.max(ts);
        }
        s
    }

    #[test]
    fn prices_each_kind_of_token() {
        let s = session("a", "claude-opus-5-5", &[0]);
        let used = &s.token_use()[0];
        // 1k input at $4, 1M hour-long writes at $8, 10M reads at $0.20,
        // 100k output at $20.
        let expected = (1_000.0 * 4.0 + 1_000_000.0 * 8.0 + 10_000_000.0 * 0.2 + 100_000.0 * 20.0) / 1e6;
        assert!((cost_of(used).unwrap() - expected).abs() < 1e-9);
    }

    #[test]
    fn counts_each_day_in_its_period() {
        let a = session("a", "claude-opus-5-5", &[3, 0]);
        let b = session("b", "gpt-5.4", &[8]);
        let week = Usage::as_of([&a, &b], Some(7), now());
        assert_eq!(week.figures.sessions, 1);
        assert_eq!(week.bars.len(), 7);
        assert_eq!(week.figures.active_ms, 120_000);
        assert_eq!(week.figures.tokens, 2 * 1_101_000);
        assert_eq!(week.figures.cached, 20_000_000);
        // The week before holds b alone.
        let before = week.before.unwrap();
        assert_eq!(before.sessions, 1);
        assert_eq!(before.tokens, 1_101_000);
        assert_eq!(week.bars.iter().filter(|b| b.figures.sessions > 0).count(), 2);
        assert!(week.bars.last().unwrap().current);
    }

    #[test]
    fn splits_by_model_and_notes_unknown_prices() {
        let a = session("a", "claude-opus-5-5", &[0]);
        let b = session("b", "someones-own-model", &[1]);
        let c = session("c", "ollama/qwen3:30b", &[1]);
        let week = Usage::as_of([&a, &b, &c], Some(7), now());
        assert_eq!(week.unpriced, 1);
        let names: Vec<&str> = week.by_model.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Opus 5.5"));
        assert!(week.by_model.iter().find(|p| p.name == "someones-own-model").unwrap().unpriced);
        assert!(!week.by_model.iter().find(|p| p.name == "qwen3:30b").unwrap().unpriced);
        assert_eq!(week.by_project.len(), 3);
    }

    #[test]
    fn long_periods_are_charted_by_week_then_month() {
        let a = session("a", "claude-opus-5-5", &[300, 100, 0]);
        assert_eq!(Usage::as_of([&a], Some(90), now()).bars.len(), 13);
        let all = Usage::as_of([&a], None, now());
        assert!(all.everything);
        assert!(all.before.is_none());
        assert_eq!(all.figures.sessions, 1);
        // Months from a year ago to this one.
        assert!(all.bars.len() >= 10 && all.bars.len() <= 12);
        assert_eq!(all.bars.iter().map(|b| b.figures.tokens).sum::<u64>(), 3 * 1_101_000);
    }

    #[test]
    fn habits_skip_weekends_in_a_run() {
        // Thursday 2026-11-12 to Tuesday 2026-11-17, with the weekend empty.
        let start = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
        let cal: Vec<(NaiveDate, i64)> = (0..6)
            .map(|i| start + Duration::days(i))
            .map(|d| (d, if d.weekday().num_days_from_monday() >= 5 { 0 } else { 3_600_000 }))
            .collect();
        let h = habits(&cal);
        assert_eq!(h.longest_run, 4);
        assert_eq!(h.longest_day.unwrap().1, 3_600_000);
    }
}
