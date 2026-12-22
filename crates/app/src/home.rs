//! The home view: a sidebar of filters and a feed of sessions, newest first,
//! with type-to-search over everything.

pub(crate) mod activity;
mod first_run;
mod reader;
mod turns;

use crate::app_menu::{
    CopyResume, ExportSession, FindInTranscript, ReadTranscript, Reindex, ShowActivity, ShowSessions,
    WriteSummary,
};
use crate::chrome;
use crate::settings::{self, Settings, Tab};
use crate::heading;
use crate::theme::{claude_orange, line_up, mono, text, Face, Theme, UI_FONT};
use crate::ui::{self, OneLine, Reachable};
use reader::Reading;
use chrono::{DateTime, Local, TimeZone};
use gpui::{AnimationExt as _,
    div, img, list, prelude::*, px, svg, AnyElement, App, ClipboardItem, Context, Div, FocusHandle,
    FontWeight, HighlightStyle, Hsla, ImageSource, KeyDownEvent, ListAlignment, ListState, Resource, SharedString,
    StyledText, UnderlineStyle, Window,
};
use scrollback_core::search::{Hit, Searcher};
use scrollback_core::{
    summarize, Activity, Config, Digest, Harness, MessageHit, Origin, Outcome, Report, Session,
    Store, Summary,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often the window looks for new or changed sessions.
const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// From this window width the list has room for each session's model,
/// tokens and lines changed.
const WIDE: f32 = 1100.;
/// From the edge of the main column to its text: the column's own margin,
/// and the room the selected session's outline takes around the text.
const GUTTER: f32 = 52.;
/// How many summaries are written at once.
const SUMMARIES_AT_ONCE: usize = 2;
/// How long to hold off after the provider reports a usage limit.
const LIMIT_PAUSE: Duration = Duration::from_secs(30 * 60);

/// The sessions as the index last had them, without looking for new ones.
/// Quick however much history there is, so a window can open with them.
pub fn saved() -> Vec<Session> {
    Store::open().and_then(|store| listed(&store)).unwrap_or_default()
}

/// Every session in the index, but for the sources switched off in the
/// settings, which are left out entirely.
fn listed(store: &Store) -> anyhow::Result<Vec<Session>> {
    let mut sessions = store.sessions(false)?;
    let hidden = Config::load().hidden_sources;
    sessions.retain(|s| !hidden.iter().any(|slug| slug == s.origin.slug()));
    Ok(sessions)
}

/// What one half of a refresh found.
struct Loaded {
    sessions: Vec<Session>,
    report: Report,
}

/// Look for new and changed sessions: enough to list them.
fn load_sessions() -> anyhow::Result<Loaded> {
    let mut store = Store::open()?;
    let report = store.refresh_sessions()?;
    Ok(Loaded { sessions: listed(&store)?, report })
}

/// Then read what was said in them, for search and for the lines changed.
fn load_messages(mut report: Report) -> anyhow::Result<Loaded> {
    let mut store = Store::open()?;
    store.refresh_messages(&mut report)?;
    Ok(Loaded { sessions: listed(&store)?, report })
}

/// The lines at the foot of the sidebar.
fn status(sessions: usize, report: &Report) -> SharedString {
    format!("{} sessions\nindexed in {:.0?}", sessions, report.elapsed).into()
}

/// What the main column is showing.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Sessions,
    Activity,
}

enum Row {
    /// A day, a search, or the messages found: its words, which of its
    /// letters are in pixels, and what is under it.
    Header { text: SharedString, pixels: Vec<Range<usize>>, count: Vec<String> },
    /// An index into `Home::hits`.
    Session(usize),
    /// An index into `Home::message_hits`.
    Message(usize),
}

pub struct Home {
    sessions: Vec<Session>,
    hits: Vec<Hit>,
    /// Messages matching the query. A selection index past the end of `hits`
    /// refers into this list.
    message_hits: Vec<MessageHit>,
    /// Session key to index in `sessions`.
    by_key: HashMap<String, usize>,
    /// The index database, for message search.
    store: Option<Store>,
    rows: Vec<Row>,
    query: String,
    /// The source the sidebar is filtering to.
    origin: Option<Origin>,
    project: Option<String>,
    selected: Option<usize>,
    /// While searching, results stay compact so more of them fit; this is
    /// set when the selected one has been opened into its full card.
    expanded: bool,
    copied: Option<usize>,
    /// Scroll positions, kept so each area can draw a scrollbar.
    sidebar_scroll: gpui::ScrollHandle,
    activity_scroll: gpui::ScrollHandle,
    first_run_scroll: gpui::ScrollHandle,
    measured: ui::Measured,
    /// Which menu is open, where the menus are drawn in the window.
    menu_open: Option<usize>,
    /// A short message about something just done, such as an export.
    notice: Option<String>,
    /// Whether the window is too narrow for the search box's key hints.
    narrow: bool,
    /// The window's width, for laying out what has to fit it exactly.
    width: f32,
    /// Whether the search caret is in the lit half of its blink.
    caret_lit: bool,
    /// When a key last changed the search, so the caret stays lit while typing.
    typed_at: Instant,
    /// Whether this is the window the keyboard is going to.
    window_active: bool,
    /// Showing the first-run screen, which holds everything else back.
    first_run: bool,
    /// Whether the `claude` command, which writes summaries, is installed.
    summaries_ready: bool,
    view: View,
    /// The period the activity view covers, in days.
    range_days: u32,
    /// Totals for that period, worked out when the activity view is showing.
    activity: Activity,
    /// Time, cost and tokens for the same period.
    usage: scrollback_core::usage::Usage,
    /// What its chart and lists measure, and how it is split.
    measure: scrollback_core::usage::Measure,
    split: scrollback_core::usage::Split,
    /// The bar of the chart the pointer is over.
    hovered_bar: Option<usize>,
    /// The paragraph saved for that period, which may be out of date.
    digest: Option<Digest>,
    digest_busy: bool,
    /// The activity fingerprint the last failed digest was for, so the same
    /// request is not sent again unasked.
    digest_failed: Option<u64>,
    digest_error: Option<String>,
    /// The transcript being read, when the reader is open.
    reading: Option<Reading>,
    /// Keys of sessions whose summary is being written right now.
    busy: HashSet<String>,
    /// The last summary error per session key.
    failed: HashMap<String, String>,
    config: Config,
    /// Set when the provider reported a usage limit; no summaries start before it.
    paused_until: Option<Instant>,
    searcher: Searcher,
    search_time: Duration,
    list: ListState,
    status: SharedString,
    /// Until the first look for sessions is done. What is listed is then what
    /// the index last had, which on a first run is nothing.
    loading: bool,
    pub focus: FocusHandle,
}

impl Home {
    pub fn new(
        sessions: Vec<Session>,
        query: String,
        cx: &mut Context<Self>,
    ) -> Home {
        let config = cx.global::<Settings>().0.clone();
        cx.observe_global::<Settings>(|this, cx| this.settings_changed(cx)).detach();
        cx.observe_global::<crate::updates::Updates>(|_, cx| cx.notify()).detach();
        // Development aids: `SCROLLBACK_FIRST_RUN=1` shows the first-run
        // screen again and `=0` skips it without saving anything, and
        // `SCROLLBACK_NO_CLAUDE=1` behaves as if the `claude` command were
        // missing, so nothing is sent anywhere.
        let first_run = match std::env::var("SCROLLBACK_FIRST_RUN").as_deref() {
            Ok("0") => false,
            Ok(_) => true,
            Err(_) => !config.onboarded,
        };
        let summaries_ready = scrollback_core::provider::ready(&config).is_ok();
        let mut home = Home {
            sessions,
            hits: Vec::new(),
            message_hits: Vec::new(),
            by_key: HashMap::new(),
            store: Store::open().ok(),
            rows: Vec::new(),
            query,
            origin: None,
            project: None,
            selected: None,
            expanded: false,
            copied: None,
            sidebar_scroll: gpui::ScrollHandle::new(),
            activity_scroll: gpui::ScrollHandle::new(),
            first_run_scroll: gpui::ScrollHandle::new(),
            measured: Default::default(),
            menu_open: chrome::open_at_launch(),
            notice: None,
            narrow: false,
            width: 1180.,
            caret_lit: true,
            typed_at: Instant::now(),
            window_active: true,
            first_run,
            summaries_ready,
            view: View::Sessions,
            range_days: activity::RANGES[0],
            activity: Activity::default(),
            usage: Default::default(),
            measure: Default::default(),
            split: Default::default(),
            hovered_bar: None,
            digest: None,
            digest_busy: false,
            digest_failed: None,
            digest_error: None,
            reading: None,
            busy: HashSet::new(),
            failed: HashMap::new(),
            config,
            paused_until: None,
            searcher: Searcher::new(),
            search_time: Duration::ZERO,
            list: ListState::new(0, ListAlignment::Top, px(800.)),
            status: "Reading your\nsessions…".into(),
            loading: true,
            focus: cx.focus_handle(),
        };
        if first_run && !summaries_ready {
            home.config.auto_summarize = false;
        }
        // The day heading pinned over the list follows the scrolling.
        let this = cx.entity().downgrade();
        home.list.set_scroll_handler(move |_, _, cx| {
            this.update(cx, |_, cx| cx.notify()).ok();
        });
        home.recompute();

        // Blink the search caret, but only while it is on screen in the
        // window being typed into, so an idle window draws nothing.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(ui::CARET_BLINK).await;
            let alive = this.update(cx, |this, cx| {
                let showing = this.window_active
                    && !this.first_run
                    && this.reading.is_none()
                    && this.view == View::Sessions;
                if showing {
                    this.caret_lit = !this.caret_lit;
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();

        // Look for new and changed sessions, now that the window need not
        // wait for them, and for as long as it lives.
        cx.spawn(async move |this, cx| loop {
            if !Self::refresh(&this, cx).await {
                break;
            }
            cx.background_executor().timer(REFRESH_EVERY).await;
        })
        .detach();

        // Development aid: `SCROLLBACK_VIEW=activity` opens on the activity
        // view, and `SCROLLBACK_RANGE=30` picks its period.
        if std::env::var("SCROLLBACK_VIEW").as_deref() == Ok("activity") {
            let days = std::env::var("SCROLLBACK_RANGE").ok().and_then(|d| d.parse().ok());
            home.range_days = days
                .filter(|d| activity::RANGES.contains(d))
                .unwrap_or(home.range_days);
            home.show_activity(cx);
        }
        home
    }

    /// Development aids that act on a session, once there are some.
    fn dev_open(&mut self, cx: &mut Context<Self>) {
        // Development aid: write the selected session's summary on launch,
        // to exercise the background path without a click.
        if std::env::var_os("SCROLLBACK_DEV_SUMMARIZE").is_some() {
            self.summarize_selected(cx);
        }
        // Development aid: open straight into the selected session's transcript.
        // `SCROLLBACK_DEV_READ=message` opens the first message result instead.
        if let Ok(what) = std::env::var("SCROLLBACK_DEV_READ") {
            if what == "message" && !self.message_hits.is_empty() {
                self.selected = Some(self.hits.len());
            }
            self.open_transcript_now(cx);
        }
    }

    /// Look for new and changed sessions in the background: first which there
    /// are, shown as soon as they are known, then what was said in them.
    /// Returns whether the window is still there.
    async fn refresh(this: &gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp) -> bool {
        let found = cx.background_executor().spawn(async { load_sessions() }).await;
        let report = match found {
            Ok(Loaded { sessions, report }) => {
                let status = status(sessions.len(), &report);
                let shown = this.update(cx, |this, cx| this.apply_sessions(sessions, status, false, cx));
                if shown.is_err() {
                    return false;
                }
                report
            }
            Err(err) => return this.update(cx, |this, cx| this.refresh_failed(err, cx)).is_ok(),
        };
        let read = cx.background_executor().spawn(async { load_messages(report) }).await;
        this.update(cx, |this, cx| match read {
            Ok(Loaded { sessions, report }) => {
                let status = status(sessions.len(), &report);
                this.apply_sessions(sessions, status, report.messages_indexed > 0, cx);
            }
            Err(err) => this.refresh_failed(err, cx),
        })
        .is_ok()
    }

    /// Say why, and leave the sessions already listed where they are.
    fn refresh_failed(&mut self, err: anyhow::Error, cx: &mut Context<Self>) {
        self.loading = false;
        self.status =
            format!("Could not read the index: {err:#}. Press {} to try again.", ui::shortcut("R")).into();
        cx.notify();
    }

    /// Follow whether the window has the keyboard, so the caret only blinks
    /// in the window that typing goes to.
    pub fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_active = window.is_window_active();
        cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.caret_lit = true;
            cx.notify();
        })
        .detach();
    }

    /// What the view is showing, for the development key-press log.
    pub fn dev_state(&self) -> String {
        format!(
            "first_run={} view={} reading={} {}query={:?} sessions={} messages={} selected={:?}",
            self.first_run,
            if self.view == View::Activity { "activity" } else { "sessions" },
            self.reading.is_some(),
            self.reading.as_ref().map(|r| r.dev_state()).unwrap_or_default(),
            self.query,
            self.hits.len(),
            self.message_hits.len(),
            self.selected,
        )
    }

    /// Re-run the search and filters, and rebuild the rows.
    fn recompute(&mut self) {
        let started = Instant::now();
        let mut hits = self.searcher.search(&self.query, &self.sessions);
        hits.retain(|hit| {
            let session = &self.sessions[hit.index];
            self.origin.is_none_or(|o| session.origin == o)
                && self
                    .project
                    .as_deref()
                    .is_none_or(|p| session.project() == p)
        });
        self.hits = hits;

        self.by_key = self
            .sessions
            .iter()
            .enumerate()
            .map(|(i, session)| (session.key(), i))
            .collect();
        let grouped_by_day = self.query.trim().is_empty();
        let mut message_hits = match &self.store {
            Some(store) if !grouped_by_day => {
                store.search_messages(&self.query, 40).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        message_hits.retain(|hit| {
            self.by_key.get(&hit.key).is_some_and(|&i| {
                let session = &self.sessions[i];
                self.origin.is_none_or(|o| session.origin == o)
                    && self
                        .project
                        .as_deref()
                        .is_none_or(|p| session.project() == p)
            })
        });
        self.message_hits = message_hits;
        self.search_time = started.elapsed();

        self.rows.clear();
        let mut last_day = String::new();
        if !grouped_by_day && !self.hits.is_empty() {
            let query = self.query.trim().to_string();
            self.rows.push(Row::Header {
                pixels: std::iter::once(0..query.len()).collect(),
                text: query.into(),
                count: vec![counted(self.hits.len(), "session")],
            });
        }
        for (i, hit) in self.hits.iter().enumerate() {
            if grouped_by_day {
                let day = day_label(self.sessions[hit.index].updated_ms);
                if day != last_day {
                    let sessions: Vec<&Session> = self.hits[i..]
                        .iter()
                        .map(|hit| &self.sessions[hit.index])
                        .take_while(|session| day_label(session.updated_ms) == day)
                        .collect();
                    self.rows.push(Row::Header {
                        pixels: heading::some_letters(&day, heading::share_for_day(&day)),
                        text: day.clone().into(),
                        count: day_totals(&sessions),
                    });
                    last_day = day;
                }
            }
            self.rows.push(Row::Session(i));
        }
        if !self.message_hits.is_empty() {
            self.rows.push(Row::Header {
                pixels: heading::some_letters("In messages", 0.3),
                text: "In messages".into(),
                count: vec![counted(self.message_hits.len(), "message")],
            });
            self.rows
                .extend((0..self.message_hits.len()).map(Row::Message));
        }
        self.selected = (self.selectable() > 0).then_some(0);
        self.expanded = false;
        self.copied = None;
        self.list.reset(self.rows.len());
        if self.view == View::Activity {
            self.refresh_activity();
        }
    }

    /// How many rows can be selected: session results, then message results.
    fn selectable(&self) -> usize {
        self.hits.len() + self.message_hits.len()
    }

    /// The row showing selection index `selection`.
    fn row_of(&self, selection: usize) -> Option<usize> {
        let sessions = self.hits.len();
        self.rows.iter().position(|row| match row {
            Row::Session(hit) => *hit == selection,
            Row::Message(hit) => *hit + sessions == selection,
            Row::Header { .. } => false,
        })
    }

    /// The message result that is selected, if the selection is on one.
    fn selected_message(&self) -> Option<&MessageHit> {
        self.selected
            .and_then(|selection| selection.checked_sub(self.hits.len()))
            .and_then(|i| self.message_hits.get(i))
    }

    /// The session the selection belongs to, as an index into `sessions`.
    fn selected_session(&self) -> Option<usize> {
        let selection = self.selected?;
        match self.hits.get(selection) {
            Some(hit) => Some(hit.index),
            None => self
                .selected_message()
                .and_then(|hit| self.by_key.get(&hit.key).copied()),
        }
    }

    fn select(&mut self, hit: usize, cx: &mut Context<Self>) {
        if self.selected == Some(hit) {
            // A second click on a search result opens or closes its card.
            if !self.query.trim().is_empty() {
                self.toggle_expanded(cx);
            }
            return;
        }
        self.expanded = false;
        // Both rows change height, so the list has to measure them again.
        for changed in [self.selected, Some(hit)].into_iter().flatten() {
            if let Some(row) = self.row_of(changed) {
                self.list.splice(row..row + 1, 1);
            }
        }
        self.selected = Some(hit);
        self.copied = None;
        if let Some(row) = self.row_of(hit) {
            self.list.scroll_to_reveal_item(row);
        }
        cx.notify();
    }

    fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.selected else { return };
        self.expanded = !self.expanded;
        if let Some(row) = self.row_of(selection) {
            self.list.splice(row..row + 1, 1);
            self.list.scroll_to_reveal_item(row);
        }
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.selectable() == 0 {
            return;
        }
        let current = self.selected.unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, self.selectable() as isize - 1) as usize;
        self.select(next, cx);
    }

    fn copy_resume(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_session() else {
            return;
        };
        let session = &self.sessions[index];
        cx.write_to_clipboard(ClipboardItem::new_string(resume_command(session)));
        self.copied = self.selected;
        cx.notify();
    }

    fn reindex(&mut self, cx: &mut Context<Self>) {
        // A manual reindex is also a request to try again.
        self.failed.clear();
        self.digest_failed = None;
        self.digest_error = None;
        self.paused_until = None;
        self.status = "Looking for new\nsessions…".into();
        cx.spawn(async move |this, cx| {
            Self::refresh(&this, cx).await;
        })
        .detach();
        cx.notify();
    }

    /// Take in a fresh read of the index. When nothing has changed the view
    /// is left exactly as it is; otherwise the selection and scroll position
    /// are carried over. `messages` says that more of what was said can now be
    /// searched, which can change what a search finds.
    fn apply_sessions(
        &mut self,
        sessions: Vec<Session>,
        status: SharedString,
        messages: bool,
        cx: &mut Context<Self>,
    ) {
        let fingerprint = |list: &[Session]| -> Vec<_> {
            list.iter()
                .map(|s| {
                    let lines = (s.lines_added, s.lines_removed);
                    (s.key(), s.updated_ms, s.summary.is_some(), s.summary_for_ms, lines)
                })
                .collect()
        };
        self.status = status;
        let first = std::mem::replace(&mut self.loading, false);
        let search_again = messages && !self.query.trim().is_empty();
        if search_again || fingerprint(&sessions) != fingerprint(&self.sessions) {
            // A window that has just opened, and not been touched, starts on
            // the newest session, not the one that was newest last time.
            let untouched = first && self.selected == Some(0) && self.reading.is_none();
            let selected_key = self
                .selected
                .filter(|_| !untouched)
                .and_then(|selection| self.hits.get(selection))
                .map(|hit| self.sessions[hit.index].key());
            let reading_key = self
                .reading
                .as_ref()
                .map(|reading| self.sessions[reading.index].key());
            let scroll = self.list.logical_scroll_top();
            let expanded = self.expanded;

            self.sessions = sessions;
            self.recompute();

            let restored = selected_key.and_then(|key| {
                self.hits
                    .iter()
                    .position(|hit| self.sessions[hit.index].key() == key)
            });
            if let Some(selection) = restored {
                self.selected = Some(selection);
                self.expanded = expanded;
            }
            self.list.scroll_to(scroll);
            if let Some(key) = reading_key {
                match self.by_key.get(&key).copied() {
                    Some(index) => {
                        if let Some(reading) = self.reading.as_mut() {
                            reading.index = index;
                        }
                    }
                    None => self.reading = None,
                }
            }
        } else if self.view == View::Activity {
            // The day may have turned over even though no session changed.
            self.refresh_activity();
        }
        if first {
            self.dev_open(cx);
        }
        self.pump_summaries(cx);
        self.pump_digest(cx);
        cx.notify();
    }

    /// Start summaries for sessions that are due one, newest first, a couple
    /// at a time: those gone quiet, and those in use that have moved on.
    /// Does nothing when the setting is off or the plan limit was reported
    /// recently.
    fn pump_summaries(&mut self, cx: &mut Context<Self>) {
        // Until the first look is done, which are due one is not known.
        if self.loading || self.first_run || !self.summaries_ready || !self.config.auto_summarize {
            return;
        }
        if self.paused_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        self.paused_until = None;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        while self.busy.len() < SUMMARIES_AT_ONCE {
            let next = self.sessions.iter().position(|s| {
                summarize::due(s, &self.config, now_ms)
                    && !self.busy.contains(&s.key())
                    && !self.failed.contains_key(&s.key())
            });
            match next {
                Some(index) => self.start_summary(index, cx),
                None => break,
            }
        }
    }

    fn toggle_auto_summarize(&mut self, cx: &mut Context<Self>) {
        self.config.auto_summarize = !self.config.auto_summarize;
        settings::store(self.config.clone(), cx);
        self.pump_summaries(cx);
        self.pump_digest(cx);
        cx.notify();
    }

    /// Take in settings changed elsewhere, such as in the settings window.
    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let new = cx.global::<Settings>().0.clone();
        if new == self.config {
            return;
        }
        // Which sources show, and where they are read from, decide what the
        // index holds, so those need the sessions read again.
        let reread =
            new.hidden_sources != self.config.hidden_sources || new.folders != self.config.folders;
        self.config = new;
        // A change of provider can make summaries possible, or not.
        self.summaries_ready = scrollback_core::provider::ready(&self.config).is_ok();
        if reread {
            cx.spawn(async move |this, cx| {
                Self::refresh(&this, cx).await;
            })
            .detach();
        }
        self.pump_summaries(cx);
        self.pump_digest(cx);
        cx.notify();
    }

    /// The menu bar's commands that act on this window. During the first
    /// run they do nothing, as there is nothing behind it to act on yet.
    fn commands(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &Reindex, _, cx| {
            if !this.first_run {
                this.reindex(cx);
            }
        }))
        .on_action(cx.listener(|this, _: &ShowSessions, _, cx| {
            if !this.first_run {
                this.show_sessions(cx);
            }
        }))
        .on_action(cx.listener(|this, _: &ShowActivity, _, cx| {
            if !this.first_run {
                this.show_activity(cx);
            }
        }))
        .on_action(cx.listener(|this, _: &WriteSummary, _, cx| {
            if !this.first_run && this.view == View::Sessions {
                this.summarize_selected(cx);
            }
        }))
        .on_action(cx.listener(|this, _: &ReadTranscript, _, cx| {
            if !this.first_run && this.view == View::Sessions && this.reading.is_none() {
                this.open_transcript(cx);
            }
        }))
        .on_action(cx.listener(|this, _: &CopyResume, _, cx| {
            if !this.first_run && this.view == View::Sessions {
                this.copy_resume(cx);
            }
        }))
        .on_action(cx.listener(|this, _: &FindInTranscript, _, cx| {
            if this.first_run || this.view != View::Sessions {
                return;
            }
            // From the list, find opens the selected session to search it.
            if this.reading.is_none() {
                this.open_transcript(cx);
            }
            this.open_find(cx);
        }))
        .on_action(cx.listener(|this, _: &ExportSession, _, cx| {
            if !this.first_run && this.view == View::Sessions {
                this.export_selected(cx);
            }
        }))
    }

    /// Write the selected session out as Markdown, to a file the person
    /// picks, then show it.
    fn export_selected(&mut self, cx: &mut Context<Self>) {
        let index = match &self.reading {
            Some(reading) => reading.index,
            None => match self.selected_session() {
                Some(index) => index,
                None => return,
            },
        };
        let session = self.sessions[index].clone();
        let folder = dirs_downloads();
        let chosen = cx.prompt_for_new_path(&folder, Some(&scrollback_core::export::file_name(&session)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else { return };
            let written = cx
                .background_executor()
                .spawn(async move {
                    let text = scrollback_core::export::markdown(&session)?;
                    std::fs::write(&path, text)?;
                    anyhow::Ok(path)
                })
                .await;
            this.update(cx, |this, cx| {
                match written {
                    Ok(path) => {
                        this.notice = Some(format!("Exported to {}", path.display()));
                        cx.reveal_path(&path);
                    }
                    Err(err) => this.notice = Some(format!("Could not export: {err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && chrome::close(self, cx) {
            cx.stop_propagation();
            return;
        }
        if ui::control_key(event, &self.focus, window, cx) {
            return;
        }
        // Keys this window acts on stop here, so they are not also offered to
        // the system's text input. Command shortcuts (control ones off the
        // Mac) belong to the menus and arrive as their commands; only the one
        // with backspace is handled here.
        let ours = !event.keystroke.modifiers.secondary(cx) || event.keystroke.key == "backspace";
        // Typing passes on, so the system hands over the text itself; see
        // `take_text`.
        let typing = ui::types_text(&event.keystroke) && self.takes_typing();
        if ours && !typing {
            cx.stop_propagation();
        }
        if ours {
            self.typed_at = Instant::now();
        }
        if self.first_run {
            self.first_run_key(event, cx);
            return;
        }
        let keystroke = &event.keystroke;
        let mods = keystroke.modifiers;
        if self.reading.is_some() {
            // While finding, keys type into the find field.
            if self.find_key(keystroke, cx) {
                return;
            }
            // The reader has its own small set of keys; typing does nothing.
            match keystroke.key.as_str() {
                "escape" | "left" => self.close_transcript(cx),
                "enter" => self.copy_resume(cx),
                "]" => self.move_prompt(1, cx),
                "[" => self.move_prompt(-1, cx),
                "o" if !mods.secondary(cx) => self.toggle_current_turn(cx),
                _ => {}
            }
            return;
        }
        if self.view == View::Activity {
            match keystroke.key.as_str() {
                "escape" => self.show_sessions(cx),
                "left" => self.step_range(-1, cx),
                "right" => self.step_range(1, cx),
                // Typing starts a search, in `take_text`.
                _ => {}
            }
            return;
        }
        match keystroke.key.as_str() {
            "right" => self.open_transcript(cx),
            // Tab moves between controls, so opening a search result into
            // its full card is on the space bar when nothing is being typed
            // mid-word: shift-space, to keep plain space for the search.
            "space" if mods.shift => {
                cx.stop_propagation();
                self.toggle_expanded(cx);
            }
            "down" => self.move_selection(1, cx),
            "up" => self.move_selection(-1, cx),
            // On a message result, enter goes to that message.
            "enter" if self.selected_message().is_some() => self.open_transcript(cx),
            "enter" => self.copy_resume(cx),
            "escape" => {
                if self.query.is_empty() {
                    self.origin = None;
                    self.project = None;
                } else {
                    self.query.clear();
                }
                self.recompute();
                cx.notify();
            }
            "backspace" => {
                if mods.secondary(cx) || mods.alt {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                self.recompute();
                cx.notify();
            }
            // Anything typed goes into the search, through `take_text`.
            _ => {}
        }
    }

    /// Whether typed text has somewhere to go: the search, or the find
    /// field of an open conversation.
    fn takes_typing(&self) -> bool {
        !self.first_run && (self.reading.is_none() || self.finding())
    }

    fn sidebar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let on_sessions = self.view == View::Sessions;
        let views = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                nav_row(t, on_sessions)
                    .id("view-sessions")
                    .on_click(cx.listener(|this, _, _, cx| this.show_sessions(cx)))
                    .child("Sessions"),
            )
            .child(
                nav_row(t, !on_sessions)
                    .id("view-activity")
                    .on_click(cx.listener(|this, _, _, cx| this.show_activity(cx)))
                    .child("Activity"),
            );

        // One row for each program sessions were run from, listed once it
        // has sessions, so the list holds only the tools actually in use.
        let mut harnesses = div().flex().flex_col().gap(px(2.)).child(div().px(px(10.)).child(label("Source", t)));
        let mut listed = 0;
        for origin in Origin::ALL {
            let count = self.sessions.iter().filter(|s| s.origin == origin).count();
            let active = self.origin == Some(origin);
            if count == 0 && !active {
                continue;
            }
            listed += 1;
            harnesses = harnesses.child(
                nav_row(t, active)
                    .id(origin.slug())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.origin = (this.origin != Some(origin)).then_some(origin);
                        this.recompute();
                        this.pump_digest(cx);
                        cx.notify();
                    }))
                    .child(match active {
                        true => logo_on_accent(origin, t, 16.),
                        false => logo(origin, t, 16.),
                    })
                    .child(div().flex_1().min_w(px(0.)).one_line().child(origin.name()))
                    .child(count_badge(count, active, t)),
            );
        }

        // Projects, most recently used first: sessions arrive newest first,
        // so a project's place is that of its latest session.
        let mut counts: Vec<(String, usize)> = Vec::new();
        for session in &self.sessions {
            let name = session.project();
            if name.is_empty() {
                continue;
            }
            match counts.iter_mut().find(|(n, _)| n == name) {
                Some(entry) => entry.1 += 1,
                None => counts.push((name.to_string(), 1)),
            }
        }
        let mut projects = div().flex().flex_col().gap(px(2.)).child(div().px(px(10.)).child(label("Project", t)));
        for (i, (name, count)) in counts.into_iter().take(60).enumerate() {
            let active = self.project.as_deref() == Some(name.as_str());
            let clicked = name.clone();
            projects = projects.child(
                nav_row(t, active)
                    .id(("project", i))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let same = this.project.as_deref() == Some(clicked.as_str());
                        this.project = (!same).then(|| clicked.clone());
                        this.recompute();
                        this.pump_digest(cx);
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w(px(0.)).one_line().child(name))
                    .child(count_badge(count, active, t)),
            );
        }

        div()
            // Wide enough for "Summarize automatically" and its "off" to sit
            // on one line without cutting the name short.
            .w(px(228.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(22.))
            .pt(px(ui::TOP_INSET))
            .pb(px(14.))
            .px(px(10.))
            .bg(t.rail)
            .border_r_1()
            .border_color(t.line)
            .child(ui::wordmark(t, 1.).gap(px(6.)).px(px(10.)))
            .child(views)
            // The lists scroll on their own, so the settings and status
            // below stay in view however many sources and projects there are.
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .id("sidebar-lists")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.sidebar_scroll)
                            .flex()
                            .flex_col()
                            .gap(px(22.))
                            // With no sessions yet, there is nothing to list.
                            .when(listed > 0, |el| el.child(harnesses).child(projects)),
                    )
                    // In the sidebar's own margin, clear of the counts.
                    .children(ui::scrollbar(&self.sidebar_scroll, t).map(|bar| bar.right(px(-7.)))),
            )
            .child(div().flex().flex_col().gap(px(2.)).child(
                nav_row(t, false)
                    .id("open-settings")
                    .on_click(cx.listener(|_, _, _, cx| settings::open(cx, Tab::General)))
                    .child(div().flex_1().child("Settings"))
                    // A comma's ink sits at the left of its cell, so the
                    // shortcut is nudged right to end where the counts do.
                    .child(trailing(ui::shortcut(","), t).mr(px(-2.))),
            )
            .child(
                nav_row(t, false)
                    .id("auto-summarize")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_auto_summarize(cx)))
                    .child(div().flex_1().child("Summarize automatically"))
                    .child(trailing(if self.config.auto_summarize { "on" } else { "off" }, t)),
            )
            // Once a newer version can be installed, or has to be fetched by
            // hand, a way to do it. The download before that needs nothing.
            .children(self.update_row(t, cx)))
            .child(
                div()
                    .px(px(10.))
                    .font_family(mono())
                    .text_size(px(text::CAPTION))
                    .line_height(px(17.))
                    .text_color(t.ink3)
                    .child(self.status.clone())
                    .children(self.notice.clone())
                    .children(self.summary_status()),
            )
    }

    fn update_row(&self, t: &Theme, cx: &App) -> Option<impl IntoElement> {
        use crate::updates::{self, Update};
        let update = &cx.global::<updates::Updates>().0;
        let name = match update {
            Update::Ready(..) => "Restart to update",
            Update::Installing(_) => "Updating…",
            Update::ByHand(..) => "Update available",
            _ => return None,
        };
        Some(
            nav_row(t, false)
                .id("update")
                .on_click(|_, _, cx| updates::act(cx))
                .child(div().flex_1().text_color(t.accent).child(name))
                .child(trailing(&update.release()?.version, t)),
        )
    }

    /// A line about summary work in progress, when there is something to say.
    fn summary_status(&self) -> Option<String> {
        if let Some(until) = self.paused_until.filter(|until| Instant::now() < *until) {
            // Say when it resumes by itself and how to try sooner.
            let resumes = Local::now() + chrono::Duration::from_std(until - Instant::now()).unwrap_or_default();
            return Some(format!(
                "summaries paused until {}: {} reported a usage limit. {} tries again now.",
                resumes.format("%H:%M"),
                self.config.summary_provider.name(),
                ui::shortcut("R")
            ));
        }
        match self.busy.len() {
            0 if self.digest_busy => Some("writing the digest…".to_string()),
            0 => None,
            1 => Some("writing 1 summary…".to_string()),
            n => Some(format!("writing {n} summaries…")),
        }
    }

    /// Drop the harness and project filters, keeping what was typed.
    fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.origin = None;
        self.project = None;
        self.recompute();
        self.pump_digest(cx);
        cx.notify();
    }

    /// The filters in force, as words: "Codex, runyard".
    fn filter_words(&self) -> Option<String> {
        let parts: Vec<&str> = self
            .origin
            .map(|o| o.name())
            .into_iter()
            .chain(self.project.as_deref())
            .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    fn search_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let searching = !self.query.is_empty();
        // The caret shows that typing anywhere in the window lands here.
        // It blinks, holds steady while keys are arriving, and is hidden in
        // a window that does not have the keyboard.
        let lit = self.window_active && (self.caret_lit || self.typed_at.elapsed() < ui::CARET_BLINK);
        let field = ui::search_field(
            &self.query,
            "Search sessions, projects and messages",
            lit,
            t,
        );
        // A filter narrows every search, so it is shown where the search is.
        let filter = self.filter_words().map(|words| {
            let fill = t.fill;
            div()
                .id("clear-filters")
                .reachable(t)
                .flex_shrink_0()
                .h(px(26.))
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.edge)
                .text_size(px(text::CAPTION))
                .text_color(t.ink2)
                .cursor_pointer()
                .hover(move |style| style.bg(fill))
                .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
                .child(format!("in {words}"))
                .child(div().text_color(t.ink3).child("×"))
        });
        // In a narrow window the hints give way to what is being typed.
        let hint = if searching && self.narrow {
            format!(
                "{} · {}",
                counted(self.hits.len(), "session"),
                counted(self.message_hits.len(), "message")
            )
        } else if self.narrow {
            String::new()
        } else if searching {
            format!(
                "{} · {} · {:.1?}   {} expand",
                counted(self.hits.len(), "session"),
                counted(self.message_hits.len(), "message"),
                self.search_time,
                ui::shifted("space")
            )
        } else {
            "↑↓ move   → read   ↵ copy resume".to_string()
        };
        div().w_full().flex().justify_center().child(
            div()
                .w_full()
                .max_w(px(924.))
                .px(px(GUTTER))
                .pt(px(6.))
                .child(
                    div()
                        .h(px(44.))
                        .border_b_1()
                        .border_color(t.ink)
                        .text_size(px(text::LEAD))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .children(filter)
                        // The caret stands in the margin, so the words start
                        // where the headings under them do.
                        .child(div().flex_1().min_w(px(0.)).ml(px(-3.)).child(field))
                        .child(ui::small_mono(text::LEAD, t).flex_shrink_0().child(hint)),
                ),
        )
    }

    /// The heading of the day at the top of the list, held there once its
    /// own heading has scrolled away, so it is always clear which day the
    /// sessions in view are from.
    fn pinned_day(&self, t: &Theme) -> Option<impl IntoElement> {
        if !self.query.trim().is_empty() {
            return None;
        }
        let top = self.list.logical_scroll_top();
        let at = self.rows.get(..=top.item_ix)?.iter().rposition(|row| matches!(row, Row::Header { .. }))?;
        let Row::Header { text, pixels, count } = &self.rows[at] else { return None };
        // Until the heading's own words go under the top edge, it shows itself.
        let margin = if at == 0 { 30. } else { 40. };
        if at == top.item_ix && top.offset_in_item <= px(margin) {
            return None;
        }
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .occlude()
                .child(
                    // Placed like the rows under it.
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .max_w(px(924.))
                        .px(px(32.))
                        .child(div().mx(px(20.)).pt(px(14.)).pb(px(8.)).bg(t.bg).child(day_heading(text, pixels, count, t))),
                ),
        )
    }

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = Theme::for_appearance(window.appearance());
        let content = match self.rows.get(ix) {
            None => div().into_any_element(),
            Some(Row::Header { text, pixels, count }) => day_heading(text, pixels, count, &t)
                .mx(px(20.))
                .mt(px(if ix == 0 { 30. } else { 40. }))
                .mb(px(if self.query.trim().is_empty() { 4. } else { 12. }))
                .into_any_element(),
            Some(Row::Message(hit)) => self.message_row(*hit, ix, &t, cx).into_any_element(),
            Some(Row::Session(hit)) => {
                let hit = *hit;
                let as_card = self.selected == Some(hit)
                    && (self.query.trim().is_empty() || self.expanded);
                if as_card {
                    self.card(hit, &t, cx).into_any_element()
                } else {
                    self.compact(hit, ix, &t, cx).into_any_element()
                }
            }
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(div().w_full().min_w(px(0.)).max_w(px(924.)).px(px(32.)).child(content))
            .into_any_element()
    }

    /// Write (or rewrite) the selected session's summary in the background.
    fn summarize_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_session() else {
            return;
        };
        // Asking by hand overrides an earlier failure or pause.
        self.failed.remove(&self.sessions[index].key());
        self.paused_until = None;
        self.start_summary(index, cx);
    }

    /// Write a summary for one session in the background, unless one is
    /// already being written for it.
    fn start_summary(&mut self, index: usize, cx: &mut Context<Self>) {
        let session = self.sessions[index].clone();
        let key = session.key();
        if !self.busy.insert(key.clone()) {
            return;
        }
        // What the summary will cover; the session may move on meanwhile.
        let covered_ms = session.updated_ms;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let written = summarize::summarize(&session)?;
                Store::open()?.set_summary(&session, &written.summary)?;
                anyhow::Ok(written.summary)
            });
            let result = work.await;
            this.update(cx, |this, cx| this.summary_arrived(key, covered_ms, result, cx))
                .ok();
        })
        .detach();
    }

    fn summary_arrived(
        &mut self,
        key: String,
        covered_ms: i64,
        result: anyhow::Result<Summary>,
        cx: &mut Context<Self>,
    ) {
        self.busy.remove(&key);
        let index = self.sessions.iter().position(|s| s.key() == key);
        match result {
            Ok(summary) => {
                eprintln!("summary written for {key}: {}", summary.title);
                if let Some(index) = index {
                    let session = &mut self.sessions[index];
                    session.summary = Some(summary);
                    session.summary_for_ms = Some(covered_ms);
                    session.summary_stale = covered_ms < session.updated_ms;
                }
            }
            Err(err) => {
                let message = format!("{err:#}");
                eprintln!("summary failed for {key}: {message}");
                // A usage limit affects every request, so stop asking for a
                // while instead of failing each session in turn.
                if scrollback_core::provider::is_usage_limit(&message) {
                    self.paused_until = Some(Instant::now() + LIMIT_PAUSE);
                }
                self.failed.insert(key, message);
            }
        }
        // The row's height has changed, so have the list measure it again.
        let row = index
            .and_then(|index| self.hits.iter().position(|hit| hit.index == index))
            .and_then(|hit| self.row_of(hit));
        if let Some(row) = row {
            self.list.splice(row..row + 1, 1);
        }
        if self.view == View::Activity {
            self.refresh_activity();
        }
        // A transcript open on this session takes up the new steps.
        if let Some(index) = index {
            self.regroup_transcript(index);
        }
        self.pump_summaries(cx);
        self.pump_digest(cx);
        cx.notify();
    }

    /// One message that matched the search: who said it, the text around the
    /// match, and which session it is in. Opens the transcript at that message.
    fn message_row(&self, i: usize, ix: usize, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let hit = &self.message_hits[i];
        let selection = self.hits.len() + i;
        let selected = self.selected == Some(selection);
        let highlight = match_style(t);
        let text = StyledText::new(SharedString::from(hit.snippet.clone()))
            .with_highlights(hit.matches.iter().cloned().map(|range| (range, highlight)));

        let mut origin = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(text::CAPTION))
            .text_color(t.ink3);
        if let Some(session) = self.by_key.get(&hit.key).map(|&i| &self.sessions[i]) {
            origin = origin
                .child(logo(session.origin, t, 12.))
                .child(
                    div()
                        .min_w(px(0.))
                        .one_line()
                        .child(format!("in {}", session.display_title())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .child(day_label(session.updated_ms).to_lowercase()),
                );
        }

        div()
            .id(("message", ix))
            .px(px(19.))
            .border_1()
            .rounded(px(12.))
            .border_color(if selected { t.accent } else { t.accent.opacity(0.) })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select(selection, cx);
                this.open_transcript(cx);
            }))
            .child(div()
            .flex()
            .gap(px(20.))
            .py(px(12.))
            .border_b_1()
            .border_color(if selected { t.line.opacity(0.) } else { t.line })
            .child(
                div()
                    .w(px(44.))
                    .flex_shrink_0()
                    .child(ui::small_mono(text::BODY, t).child(if hit.from_user { "you" } else { "agent" })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_color(t.ink2).line_clamp(3).text_ellipsis().child(text))
                    .child(origin),
            ))
    }

    /// One unselected session: time, title, a line or two about it, and facts.
    fn compact(&self, hit: usize, ix: usize, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let found = &self.hits[hit];
        let session = &self.sessions[found.index];
        // One line about it: the summary's, when there is one. Without one the
        // title is already the first prompt, so nothing more is said.
        let blurb = session
            .summary
            .as_ref()
            .map(|summary| summary.summary.clone())
            .unwrap_or_default();
        let selected = self.selected == Some(hit);
        div()
            .id(("session", ix))
            .group("session")
            .px(px(19.))
            .border_1()
            .rounded(px(12.))
            .border_color(if selected { t.accent } else { t.accent.opacity(0.) })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.select(hit, cx)))
            .child(div()
            .flex()
            .gap(px(20.))
            .py(px(13.))
            .border_b_1()
            .border_color(if selected { t.line.opacity(0.) } else { t.line })
            .child(
                div()
                    .w(px(44.))
                    .flex_shrink_0()
                    .child(ui::small_mono(text::LEAD, t).child(clock(session.updated_ms))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(text::LEAD))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .one_line()
                                    .group_hover("session", |style| style.underline())
                                    .child(title_text(
                                        session.display_title(),
                                        &found.title_matches,
                                        t,
                                    )),
                            )
                            .children(session_mark(session, ("running", hit), t).map(|mark| {
                                mark.relative()
                                    .top(line_up(Face::Ui, text::SMALL, Face::Ui, text::LEAD))
                            })),
                    )
                    .when(!blurb.is_empty(), |el| {
                        el.child(div().text_color(t.ink2).line_clamp(1).text_ellipsis().child(blurb))
                    })
                    .child(facts(session, t, false, true, self.width >= WIDE)),
            ))
    }

    /// The selected session, lifted into a card with everything known about it.
    fn card(&self, hit: usize, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let found = &self.hits[hit];
        let session = &self.sessions[found.index];
        let key = session.key();
        let busy = self.busy.contains(&key);
        let copied = self.copied == Some(hit);
        let searching = !self.query.trim().is_empty();
        // While searching, the pixel letters are the ones that matched.
        let title = session.display_title().to_string();
        let pixels = match searching {
            true => heading::matched(&title, &found.title_matches),
            false => {
                let share = heading::share_for_title(&day_label(session.updated_ms));
                heading::some_letters(&title, share)
            }
        };

        let mut card = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    // The heading above says the day; a search has none.
                    .child(facts(session, t, searching, true, self.width >= WIDE).flex_1().min_w(px(0.)))
                    .children(session_mark(session, ("running-card", hit), t).map(|mark| {
                        mark.relative()
                            .top(-line_up(Face::Mono, text::CAPTION, Face::Ui, text::SMALL))
                    })),
            )
            .child(
                div()
                    .text_size(px(text::HEADLINE))
                    .line_height(px(26.))
                    .child(heading::mixed(title.clone(), &pixels, t.ink)),
            );

        // A glance: what the session was, how it ended, and anything left to
        // pick up. The rest of the summary is in the transcript view.
        match &session.summary {
            Some(summary) => {
                card = card.child(
                    div()
                        .text_size(px(text::LEAD))
                        .line_height(px(23.))
                        .text_color(t.ink2)
                        .child(summary.summary.clone()),
                );
                if !summary.open_ends.is_empty() {
                    card = card.child(open_ends(&summary.open_ends, 2, t));
                }
            }
            None => {
                card = card.child(
                    div()
                        .text_size(px(text::LEAD))
                        .line_height(px(23.))
                        .text_color(t.ink2)
                        .line_clamp(3)
                        .text_ellipsis()
                        .child(if session.first_prompt.is_empty() {
                            "No typed prompt was recorded for this session.".to_string()
                        } else {
                            session.first_prompt.clone()
                        }),
                );
            }
        }

        let summary_action = if busy {
            "Writing summary…"
        } else if session.summary.is_none() {
            "Write summary"
        } else {
            "Update summary"
        };
        // The summary button is offered only when there is something to do:
        // none written yet, or the session has moved on. Rewriting a current
        // one is in the Session menu.
        let offer_summary = busy || session.summary.is_none() || session.summary_stale;
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .pt(px(6.))
            .child(
                ui::button("copy-resume", true, t)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_resume(cx)))
                    .tooltip(ui::tip(resume_command(session)))
                    .child(if copied {
                        "Copied"
                    } else {
                        match session.harness {
                            // Cursor has no way to reopen one conversation.
                            Harness::Cursor | Harness::CopilotChat => {
                                "Copy open command"
                            }
                            _ => "Copy resume command",
                        }
                    }),
            )
            .child(
                ui::button("read-transcript", false, t)
                    .on_click(cx.listener(|this, _, _, cx| this.open_transcript(cx)))
                    .child("Read transcript"),
            )
            .when(offer_summary, |el| el.child(
                ui::button("write-summary", false, t)
                    // While a summary is being written the button is plainly
                    // not available: dimmed, and it does nothing.
                    .when(busy, |el| el.text_color(t.ink3).opacity(0.6).cursor_default())
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.summarize_selected(cx)))
                    })
                    .child(summary_action),
            ));
        if let Some(covers) = covers(session).filter(|_| !busy) {
            actions = actions.child(
                div()
                    .text_size(px(text::CAPTION))
                    .text_color(t.ink3)
                    .child(covers),
            );
        }

        card = card.child(actions);
        if let Some(error) = self.failed.get(&key) {
            card = card.child(
                div()
                    .text_size(px(text::SMALL))
                    .text_color(t.ink2)
                    .child(format!("The summary could not be written: {error}")),
            );
        }
        // The same gutter the rows around it have, with the time in it, so
        // the title keeps its place as the selection moves.
        div().py(px(14.)).child(
            div()
                .flex()
                .gap(px(20.))
                .pl(px(19.))
                .pr(px(19.))
                .pt(px(20.))
                .pb(px(22.))
                .rounded(px(12.))
                .border_1()
                .border_color(t.accent)
                .child(
                    div()
                        .w(px(44.))
                        .flex_shrink_0()
                        .font_family(mono())
                        .text_size(px(text::CAPTION))
                        .text_color(t.ink3)
                        .child(clock(session.updated_ms)),
                )
                .child(card),
        )
    }
}

impl ui::TakesText for Home {
    fn take_text(&mut self, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        if !self.takes_typing() {
            return;
        }
        self.typed_at = Instant::now();
        if self.reading.is_some() {
            self.type_into_find(text, cx);
            return;
        }
        // Typing on the Activity page starts a search, which belongs to the feed.
        self.view = View::Sessions;
        self.query.push_str(text);
        self.recompute();
        cx.notify();
    }
}

crate::takes_typing!(Home);

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::for_appearance(window.appearance());
        crate::theme::set_scale(window.scale_factor());
        self.narrow = window.viewport_size().width < px(1040.);
        self.width = f32::from(window.viewport_size().width);
        ui::settle(
            &[&self.sidebar_scroll, &self.activity_scroll, &self.first_run_scroll],
            &self.measured,
            window,
            cx,
        );
        if self.first_run {
            // The menus act on sessions, and there are none to act on yet.
            let bar = chrome::bar("Scrollback", false, None, window, cx, &t);
            let root = Self::commands(div(), cx)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::on_key))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| ui::pointer_used(&this.focus, window, cx)),
                )
                .size_full()
                .flex()
                .flex_col()
                .bg(t.bg)
                .text_color(t.ink)
                .font_family(UI_FONT)
                .text_size(px(text::BODY))
                .line_height(px(20.))
                .children(bar)
                .child(div().flex_1().min_h(px(0.)).child(self.first_run_view(&t, cx)));
            return chrome::frame(root, window, &t);
        }
        let feed: AnyElement = if self.loading && self.sessions.is_empty() {
            div()
                .size_full()
                .overflow_hidden()
                .flex()
                .justify_center()
                // The search box's column, which the sessions will be in too.
                .child(
                    div()
                        .w_full()
                        .max_w(px(924.))
                        .px(px(GUTTER))
                        .pt(px(8.))
                        .child(ui::placeholders(9, &t)),
                )
                .into_any_element()
        } else if self.rows.is_empty() {
            let filtered = self.filter_words();
            let message = if self.sessions.is_empty() {
                "No sessions found on this computer yet.".to_string()
            } else {
                match (&filtered, self.query.trim().is_empty()) {
                    (Some(words), true) => format!("No sessions in {words}."),
                    (Some(words), false) => format!("Nothing matches in {words}."),
                    (None, _) => "Nothing matches. Press esc to clear.".to_string(),
                }
            };
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .text_color(t.ink3)
                .child(message)
                .children(filtered.is_some().then(|| {
                    ui::button("search-everywhere", false, &t)
                        .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
                        .child("Search everywhere")
                }))
                .into_any_element()
        } else {
            list(
                self.list.clone(),
                cx.processor(|this, ix: usize, window, cx| this.render_row(ix, window, cx)),
            )
            .size_full()
            .into_any_element()
        };

        self.settle_reader(window, cx);
        let bar = chrome::bar("Scrollback", true, self.menu_open, window, cx, &t);
        let body = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .child(self.sidebar(&t, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .flex_col()
                    // The conversation has a bar of its own across the top.
                    .when(self.reading.is_none(), |el| el.pt(px(28.)))
                    .when(self.reading.is_some(), |el| el.child(self.reader(&t, cx)))
                    .when(self.reading.is_none() && self.view == View::Activity, |el| {
                        el.child(self.activity_view(&t, cx))
                    })
                    .when(self.reading.is_none() && self.view == View::Sessions, |el| {
                        el.child(self.search_bar(&t, cx)).child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h(px(0.))
                                .child(feed)
                                .children(self.pinned_day(&t)),
                        )
                    }),
            );
        let root = Self::commands(div(), cx)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(ui::text_input(&self.focus, cx.entity()))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| ui::pointer_used(&this.focus, window, cx)),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .text_color(t.ink)
            .font_family(UI_FONT)
            .text_size(px(text::BODY))
            .line_height(px(20.))
            .children(bar)
            .child(body);
        chrome::frame(root, window, &t)
    }
}

impl chrome::Menus for Home {
    fn open_menu(&mut self) -> &mut Option<usize> {
        &mut self.menu_open
    }
}

/// What a list or a figure is, small and quiet above it.
pub(crate) fn label(text: impl Into<SharedString>, t: &Theme) -> Div {
    div()
        .pb(px(6.))
        .font_family(mono())
        .text_size(px(text::CAPTION))
        .text_color(t.ink3)
        .child(text.into())
}

/// "1 session", "3 sessions".
pub(crate) fn counted(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

/// A day's heading, with how many sessions it has at the right and a rule
/// under both.
fn day_heading(text: &SharedString, pixels: &[Range<usize>], count: &[String], t: &Theme) -> Div {
    div()
        .flex()
        .justify_between()
        .gap(px(20.))
        .pb(px(10.))
        .border_b_1()
        .border_color(t.line)
        .line_height(px(32.))
        .child(
            // It takes the room the count leaves: a heading in two fonts
            // is measured narrower than it draws.
            div()
                .flex_1()
                .min_w(px(0.))
                .one_line()
                .text_size(px(text::DISPLAY))
                .child(heading::mixed(text.clone(), pixels, t.ink)),
        )
        .child(
            div()
                .relative()
                .top(line_up(Face::Mono, text::CAPTION, Face::Show, text::DISPLAY))
                .flex_shrink_0()
                .flex()
                .gap(px(18.))
                .font_family(mono())
                .text_size(px(text::CAPTION))
                .text_color(t.ink3)
                .children(count.iter().map(|figure| div().child(figure.clone()))),
        )
}

/// What a day came to: its sessions, the time spent in them and the tokens
/// they used.
fn day_totals(sessions: &[&Session]) -> Vec<String> {
    let mut figures = vec![counted(sessions.len(), "session")];
    let time: i64 = sessions.iter().map(|s| s.duration_ms()).sum();
    if time >= 60_000 {
        figures.push(duration_label(time));
    }
    let tokens: u64 = sessions.iter().map(|s| tokens_of(s)).sum();
    if tokens > 0 {
        figures.push(format!("{} tokens", compact_number(tokens)));
    }
    figures
}

/// New tokens a session used, sub-agents included: what the work took,
/// leaving out context re-read from the cache.
pub(crate) fn tokens_of(session: &Session) -> u64 {
    session.token_use().iter().map(|used| used.tokens.new_tokens()).sum()
}

/// Whether the session is still going: it was written to in the last few
/// minutes. The list is looked at again every minute, so the mark goes
/// once it has been quiet that long.
pub(crate) fn running(session: &Session) -> bool {
    const QUIET: i64 = 3 * 60_000;
    chrono::Utc::now().timestamp_millis() - session.updated_ms < QUIET
}

/// What to say about where a session stands: running now, or how it ended
/// when a summary says so.
pub(crate) fn session_mark(session: &Session, id: impl Into<gpui::ElementId>, t: &Theme) -> Option<Div> {
    if running(session) {
        let accent = t.accent;
        return Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(7.))
                .font_family(UI_FONT)
                .text_size(px(text::SMALL))
                .text_color(t.ink2)
                .child(
                    div().size(px(9.)).flex_shrink_0().rounded_full().bg(accent).with_animation(
                        id,
                        gpui::Animation::new(Duration::from_millis(1600))
                            .repeat()
                            .with_easing(gpui::pulsating_between(0.35, 1.)),
                        |dot, delta| dot.opacity(delta),
                    ),
                )
                .child("Running now"),
        );
    }
    session.summary.as_ref().map(|summary| outcome_mark(summary, false, t))
}

/// An outlined box of rows: what it lists, and what its figures are.
pub(crate) fn boxed(title: impl Into<SharedString>, about: impl Into<SharedString>, t: &Theme) -> Div {
    div()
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
                .py(px(10.))
                .flex()
                .justify_between()
                .border_b_1()
                .border_color(t.line)
                .font_family(mono())
                .text_size(px(text::CAPTION))
                .child(title.into())
                .child(div().text_color(t.ink3).child(about.into())),
        )
}

/// Headline figures in a row, ruled off from each other. The units in a
/// figure are in pixels.
pub(crate) fn figures(
    of: Vec<(&'static str, String, Option<String>)>,
    size: f32,
    t: &Theme,
) -> Div {
    let mut row = div().flex().border_b_1().border_color(t.line);
    for (i, (name, value, note)) in of.into_iter().enumerate() {
        let pixels = heading::units(&value);
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.))
                .py(px(size * 0.6))
                .when(i > 0, |el| el.pl(px(16.)).border_l_1().border_color(t.line))
                .pr(px(8.))
                .child(div().font_family(mono()).text_size(px(text::CAPTION)).text_color(t.ink3).child(name))
                .child(
                    div()
                        .pt(px(4.))
                        .text_size(px(size))
                        .line_height(px(size * 1.25))
                        .child(heading::mixed(value, &pixels, t.ink)),
                )
                .children(note.map(|note| {
                    div()
                        .pt(px(3.))
                        .text_size(px(text::CAPTION))
                        .line_height(px(17.))
                        .text_color(t.ink3)
                        .child(note)
                })),
        );
    }
    row
}

/// A heading and a numbered list under it.
pub(super) fn numbered(title: &'static str, lines: &[String], t: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(label(title, t))
        .children(lines.iter().enumerate().map(|(i, line)| {
            div()
                .flex()
                .gap(px(8.))
                .child(div().w(px(16.)).flex_shrink_0().text_color(t.ink3).child(format!("{}.", i + 1)))
                .child(div().flex_1().min_w(px(0.)).child(line.clone()))
        }))
}

/// What is left to pick up, at most `shown` of them, one line each.
fn open_ends(lines: &[String], shown: usize, t: &Theme) -> Div {
    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .text_size(px(text::SMALL))
        .text_color(t.ink2);
    for line in lines.iter().take(shown) {
        list = list.child(
            div()
                .flex()
                .gap(px(8.))
                .child(div().flex_shrink_0().text_color(t.ink3).child("–"))
                .child(div().flex_1().min_w(px(0.)).line_clamp(1).text_ellipsis().child(line.clone())),
        );
    }
    if lines.len() > shown {
        list = list.child(
            div()
                .pl(px(16.))
                .text_color(t.ink3)
                .child(format!("and {} more in the transcript view", lines.len() - shown)),
        );
    }
    list
}

/// How the session ended: a filled, half or empty mark, plus words.
pub(crate) fn outcome_mark(summary: &Summary, with_open_ends: bool, t: &Theme) -> Div {
    let icon = match summary.outcome {
        Outcome::Done => "outcome-done.svg",
        Outcome::Partial => "outcome-partial.svg",
        Outcome::Stalled => "outcome-stalled.svg",
    };
    let mut words = summary.outcome.label().to_string();
    if with_open_ends {
        match summary.open_ends.len() {
            0 => {}
            1 => words.push_str(", 1 open end"),
            n => words.push_str(&format!(", {n} open ends")),
        }
    }
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(7.))
        .font_family(UI_FONT)
        .text_size(px(text::SMALL))
        .text_color(t.ink2)
        .child(svg().path(icon).size(px(11.)).flex_shrink_0().text_color(t.ink))
        .child(words)
}

pub(crate) fn nav_row(t: &Theme, active: bool) -> Div {
    let fill = t.fill;
    ui::tab_stop(div(), t)
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(32.))
        .px(px(10.))
        .rounded(px(8.))
        .text_size(px(text::SMALL))
        .cursor_pointer()
        .when(active, |el| el.bg(t.accent).text_color(t.on_accent))
        .when(!active, |el| el.text_color(t.ink).hover(move |style| style.bg(fill)))
}

fn count_badge(count: usize, active: bool, t: &Theme) -> Div {
    trailing(count.to_string(), t).when(active, |el| el.text_color(t.on_accent))
}

/// What sits at the right end of a sidebar row: a count, a shortcut, or a
/// setting's state. Every row ends its text at the same edge, so these
/// read as one column, and on the same baseline as the row's name.
fn trailing(text: impl Into<SharedString>, t: &Theme) -> Div {
    ui::small_mono(text::SMALL, t)
        .flex_shrink_0()
        .flex()
        .justify_end()
        .child(text.into())
}

/// How a source's mark is drawn.
enum Logo {
    /// In one colour: the text's, or its own.
    Plain(&'static str, Option<Hsla>),
    /// Cut out of a rounded tile of the text's colour.
    Tile(&'static str),
    /// White on a tile of its own colour.
    App(&'static str, Hsla),
    /// As a picture.
    Picture(&'static str),
}

fn logo_of(origin: Origin) -> Logo {
    match origin {
        Origin::ClaudeCode => Logo::Plain("claude-code.svg", Some(claude_orange())),
        Origin::ClaudeDesktop => Logo::App("claude.svg", claude_orange()),
        Origin::Codex => Logo::Plain("codex.svg", None),
        Origin::CodexDesktop => Logo::Plain("openai.svg", None),
        Origin::OpenCode => Logo::Plain("opencode.svg", None),
        Origin::Pi => Logo::Plain("pi.svg", None),
        Origin::Cursor => Logo::Plain("cursor.svg", None),
        Origin::Fx => Logo::Tile("fx.svg"),
        Origin::Grok => Logo::Plain("grok.svg", None),
        Origin::Hermes => Logo::Picture("hermes.png"),
        Origin::Copilot | Origin::CopilotChat => Logo::Plain("copilot.svg", None),
        Origin::T3Code => Logo::Plain("t3.svg", None),
        Origin::Paseo => Logo::Tile("paseo.svg"),
    }
}

/// A logo on the accent colour, where the current row of a list is. It takes
/// the colour of the row's text, as its own might not show there.
fn logo_on_accent(origin: Origin, t: &Theme, size: f32) -> AnyElement {
    let on = Theme { ink: t.on_accent, bg: t.accent, ..t.clone() };
    match logo_of(origin) {
        Logo::Plain(path, _) => mark(path, size, on.ink).into_any_element(),
        _ => logo(origin, &on, size),
    }
}

pub(crate) fn logo(origin: Origin, t: &Theme, size: f32) -> AnyElement {
    let tile = |color: Hsla| {
        div()
            .size(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size * 0.22))
            .bg(color)
    };
    match logo_of(origin) {
        Logo::Plain(path, own) => mark(path, size, own.unwrap_or(t.ink)).into_any_element(),
        Logo::Tile(path) => tile(t.ink).child(mark(path, size, t.bg)).into_any_element(),
        Logo::App(path, color) => tile(color).child(mark(path, size * 0.7, gpui::white())).into_any_element(),
        Logo::Picture(path) => {
            // Said to be built in: a bare name is taken for a web address.
            let picture = ImageSource::Resource(Resource::Embedded(path.into()));
            img(picture).size(px(size)).flex_shrink_0().into_any_element()
        }
    }
}

fn mark(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg().path(path).size(px(size)).flex_shrink_0().text_color(color)
}

/// The line of small facts under a session: source, project, how long, when
/// if asked, and branch. In `columns` each has a fixed width, so that a list
/// of sessions lines up.
pub(crate) fn facts(session: &Session, t: &Theme, with_time: bool, columns: bool, more: bool) -> Div {
    let cell = |wide: f32, text: String| {
        let cell = div().flex_shrink_0().max_w(px(wide)).one_line().child(text);
        if columns { cell.w(px(wide)) } else { cell }
    };
    let length = match session.duration_ms() {
        ..60_000 => "<1 min".to_string(),
        ms => duration_label(ms),
    };
    // A detached checkout reports its branch as HEAD, which says nothing.
    let branch = session.branch.as_deref().filter(|b| !b.is_empty() && *b != "HEAD");
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .font_family(mono())
        .text_size(px(text::CAPTION))
        .text_color(t.ink3)
        .child(logo(session.origin, t, 14.))
        .child(cell(82., session.origin.name().to_string()))
        .child(cell(92., session.project().to_string()))
        .when(more, |el| {
            el.child(cell(78., session.model.as_deref().map(scrollback_core::prices::display).unwrap_or_default()))
        })
        .child(cell(76., length))
        .when(more, |el| {
            let tokens = tokens_of(session);
            el.child(cell(40., if tokens > 0 { compact_number(tokens) } else { String::new() }))
                .child(changed_lines(session, t))
        })
        .when(with_time, |el| {
            let day = day_label(session.updated_ms).to_lowercase();
            el.child(div().flex_shrink_0().child(format!("{day} {}", clock(session.updated_ms))))
        })
        .child(div().flex_1().min_w(px(0.)).one_line().child(branch.unwrap_or_default().to_string()))
}

/// Lines the session added and took away, in green and red; blank when
/// it changed no files.
fn changed_lines(session: &Session, t: &Theme) -> Div {
    let cell = div().w(px(76.)).flex_shrink_0().flex().gap(px(8.)).one_line();
    if session.lines_added + session.lines_removed == 0 {
        return cell;
    }
    cell.when(session.lines_added > 0, |el| {
        el.child(div().text_color(t.added).child(format!("+{}", session.lines_added)))
    })
    .when(session.lines_removed > 0, |el| {
        el.child(div().text_color(t.removed).child(format!("−{}", session.lines_removed)))
    })
}

/// How text that matched a search is marked: underlined in the accent colour.
fn match_style(t: &Theme) -> HighlightStyle {
    HighlightStyle {
        underline: Some(UnderlineStyle { thickness: px(2.), color: Some(t.accent), wavy: false }),
        ..Default::default()
    }
}

/// The title with the characters that matched the search marked.
fn title_text(title: &str, matches: &[u32], t: &Theme) -> StyledText {
    let style = match_style(t);
    StyledText::new(SharedString::from(title.to_string()))
        .with_highlights(heading::matched(title, matches).into_iter().map(|range| (range, style)))
}

fn local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

pub(crate) fn clock(ms: i64) -> String {
    local(ms)
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// How far a summary reaches, when the session has gone on past it: up to
/// what time today, or just that it is behind.
pub(crate) fn covers(session: &Session) -> Option<String> {
    if !session.summary_stale {
        return None;
    }
    let today = session
        .summary_for_ms
        .filter(|&covered_ms| day_label(covered_ms) == "Today");
    Some(match today {
        Some(covered_ms) => format!("Covers the session up to {}.", clock(covered_ms)),
        None => "The session has moved on since this was written.".to_string(),
    })
}

pub(crate) fn day_label(ms: i64) -> String {
    let Some(then) = local(ms) else {
        return String::new();
    };
    let days = (Local::now().date_naive() - then.date_naive()).num_days();
    match days {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        2..=6 => then.format("%A").to_string(),
        _ => then.format("%-d %b %Y").to_string(),
    }
}

pub(crate) fn duration_label(ms: i64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0 => "under a minute".to_string(),
        1..=59 => format!("{minutes} min"),
        _ if minutes % 60 == 0 => format!("{}h", minutes / 60),
        _ => format!("{}h {} min", minutes / 60, minutes % 60),
    }
}

pub(crate) fn compact_number(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.0}k", n as f64 / 1e3),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.1}B", n as f64 / 1e9),
    }
}

/// A shell command that reopens the session in its own harness, written
/// for the shell most people have: PowerShell on Windows, a Unix shell
/// elsewhere.
pub(crate) fn resume_command(session: &Session) -> String {
    resume_for(session, cfg!(windows))
}

fn resume_for(session: &Session, powershell: bool) -> String {
    // Both shells take a single-quoted string literally; they differ in how
    // a quote inside it is written, and in how two commands are joined.
    let quoted = |text: &str| match powershell {
        true => format!("'{}'", text.replace('\'', "''")),
        false => format!("'{}'", text.replace('\'', "'\\''")),
    };
    let dir = quoted(&session.cwd);
    let resume = match session.harness {
        Harness::ClaudeCode => format!("claude --resume {}", session.id),
        Harness::Codex => format!("codex resume {}", session.id),
        Harness::OpenCode => format!("opencode --session {}", session.id),
        // pi takes the session file itself, which every version accepts.
        Harness::Pi => format!("pi --session {}", quoted(&session.source)),
        // Cursor conversations cannot be reopened by id; open the project.
        Harness::Cursor => return format!("cursor {dir}"),
        // fx resumes from a picker of this folder's sessions.
        Harness::Fx => "fx -r".to_string(),
        Harness::Grok => format!("grok --resume {}", session.id),
        Harness::Hermes => format!("hermes --resume {}", session.id),
        // The Copilot CLI resumes from a picker.
        Harness::Copilot => "copilot --resume".to_string(),
        // A Copilot chat reopens from VS Code's chat history.
        Harness::CopilotChat => return format!("code {dir}"),
    };
    // Windows PowerShell, the one that ships with Windows, has no `&&`.
    let then = if powershell { ";" } else { " &&" };
    format!("cd {dir}{then} {resume}")
}

// `App` is only named in signatures GPUI infers; keep the import honest.
#[allow(dead_code)]
fn _uses(_: &App) {}

/// Where exports are offered to go: Downloads, if there is one.
fn dirs_downloads() -> std::path::PathBuf {
    let home = scrollback_core::home();
    let downloads = home.join("Downloads");
    if downloads.is_dir() {
        downloads
    } else {
        home
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_are_written_without_a_space() {
        assert_eq!(duration_label(60 * 60_000), "1h");
        assert_eq!(duration_label(129 * 60_000), "2h 9 min");
        assert_eq!(duration_label(45 * 60_000), "45 min");
    }

    #[test]
    fn the_resume_command_suits_the_shell() {
        let mut session = Session::new(Harness::ClaudeCode, "abc", "a.jsonl");
        session.cwd = "/Users/me/it's here".into();
        assert_eq!(resume_for(&session, false), r"cd '/Users/me/it'\''s here' && claude --resume abc");
        session.cwd = r"C:\Users\me\it's here".into();
        assert_eq!(resume_for(&session, true), r"cd 'C:\Users\me\it''s here'; claude --resume abc");
    }
}
