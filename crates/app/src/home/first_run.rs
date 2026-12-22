//! The first-run screen: which harnesses were found, the choice of whether
//! summaries are written unasked, and the most recent sessions as a first
//! look. Nothing is summarized until this screen has been answered.

use super::{counted, facts, label, logo, Home};
use crate::heading;
use crate::theme::{text, Theme};
use crate::ui::{self, OneLine, Reachable};
use gpui::{div, prelude::*, px, Context, Div, FontWeight, KeyDownEvent, SharedString};
use scrollback_core::{sources, Harness, Origin};

const RECENT_SHOWN: usize = 4;

/// What was found for one harness or app.
struct Found {
    /// Which logo and name to show.
    origin: Origin,
    /// Where it was looked for, with the home folder written as `~`.
    place: String,
    present: bool,
    sessions: usize,
}

impl Home {
    fn found(&self) -> Vec<Found> {
        let home = scrollback_core::home();
        let shown = |path: &std::path::Path| match path.strip_prefix(&home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        let mut found: Vec<Found> = Harness::ALL
            .into_iter()
            .map(|harness| {
                let location = sources::location(harness);
                Found {
                    origin: harness.origin(),
                    present: location.exists(),
                    place: shown(&location),
                    sessions: self.sessions.iter().filter(|s| s.harness == harness).count(),
                }
            })
            .collect();
        // T3 Code keeps no conversations of its own; it says which of the
        // other harnesses' sessions were started from it.
        found.push(Found {
            origin: Origin::T3Code,
            present: sources::t3code::present(),
            place: shown(&sources::t3code::root().join("userdata")),
            sessions: self.sessions.iter().filter(|s| s.origin == Origin::T3Code).count(),
        });
        found.push(Found {
            origin: Origin::Paseo,
            present: sources::paseo::present(),
            place: shown(&sources::paseo::root()),
            sessions: self.sessions.iter().filter(|s| s.origin == Origin::Paseo).count(),
        });
        found
    }

    /// Pick whether summaries are written unasked. Without the `claude`
    /// command there is nothing to write them with, so that stays off.
    fn choose_auto(&mut self, auto: bool, cx: &mut Context<Self>) {
        self.config.auto_summarize = auto && self.summaries_ready;
        cx.notify();
    }

    /// Save the choice and move on to the app proper.
    fn finish_first_run(&mut self, cx: &mut Context<Self>) {
        self.first_run = false;
        self.config.onboarded = true;
        // A first run forced for development is a rehearsal: it must not
        // overwrite the settings the real one saved.
        if std::env::var_os("SCROLLBACK_FIRST_RUN").is_none() {
            crate::settings::store(self.config.clone(), cx);
        }
        self.pump_summaries(cx);
        self.pump_digest(cx);
        cx.notify();
    }

    pub(super) fn first_run_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" => self.finish_first_run(cx),
            "up" => self.choose_auto(true, cx),
            "down" => self.choose_auto(false, cx),
            _ => {}
        }
    }

    pub(super) fn first_run_view(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let found = self.found();
        let present = found.iter().filter(|f| f.present).count();
        let heading = match present {
            0 => "No sessions found on this computer".to_string(),
            1 => "Found sessions from 1 source".to_string(),
            n => format!("Found sessions from {n} sources"),
        };

        // A row for each one found; the rest are named in a single line, so
        // the list stays short however many are supported.
        let mut harnesses = div().flex().flex_col();
        let rows: Vec<&Found> = found.iter().filter(|f| f.present).collect();
        for f in rows {
            harnesses = harnesses.child(harness_row(f, self.loading, t));
        }
        let missing: Vec<&str> = found.iter().filter(|f| !f.present).map(|f| f.origin.name()).collect();
        if !missing.is_empty() {
            harnesses = harnesses.child(
                div()
                    .pt(px(14.))
                    .text_size(px(text::SMALL))
                    .text_color(t.ink3)
                    .child(format!("Also looked for, and did not find: {}.", missing.join(", "))),
            );
        }

        let mut choice = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().pb(px(4.)).child(label("How summaries are written", t)))
            .child(self.option(
                "summaries-auto",
                true,
                "Automatically",
                format!(
                    "{} writes one once a session has been quiet for {} minutes. It is sent your \
                     prompts and the agent's replies, never tool output. {}",
                    capitalised(&scrollback_core::provider::writer(&self.config)),
                    self.config.quiet_minutes,
                    scrollback_core::provider::destination(&self.config),
                ),
                t,
                cx,
            ))
            .child(self.option(
                "summaries-asked",
                false,
                "Only when I ask",
                "Nothing is sent until you press Write summary on a session.",
                t,
                cx,
            ));
        // Who writes them can be changed here, before anything is sent:
        // Ollama, say, when Claude Code is not installed.
        let fill = t.fill;
        let why_not = scrollback_core::provider::ready(&self.config).err();
        choice = choice.child(
            div()
                .pt(px(2.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(10.))
                .gap_y(px(4.))
                .text_size(px(text::SMALL))
                .line_height(px(19.))
                .children(why_not.map(|why| div().text_color(t.ink2).child(why)))
                .child(
                    div()
                        .id("choose-provider")
                        .reachable(t)
                        .px(px(8.))
                        .py(px(2.))
                        .mx(px(-8.))
                        .rounded(px(6.))
                        .underline()
                        .cursor_pointer()
                        .hover(move |style| style.bg(fill))
                        .on_click(cx.listener(|_, _, _, cx| {
                            crate::settings::open(cx, crate::settings::Tab::Summaries);
                        }))
                        .child("Choose who writes summaries…"),
                ),
        );

        let open = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(14.))
            .child(
                ui::button("open-scrollback", true, t)
                    .on_click(cx.listener(|this, _, _, cx| this.finish_first_run(cx)))
                    .child("Open Scrollback"),
            )
            .child(
                div()
                    .text_size(px(text::SMALL))
                    .text_color(t.ink3)
                    .child("You can change this later from the sidebar."),
            );

        let column = || div().flex_1().min_w(px(340.)).flex().flex_col();
        let left = column().child(harnesses).child(
            div()
                .pt(px(18.))
                .text_size(px(text::LEAD))
                .line_height(px(23.))
                .text_color(t.ink2)
                .child(
                    "Scrollback reads the session files where they already are and keeps its \
                     index on this computer. It never writes to them.",
                ),
        );
        // What was found is the part of the heading in pixels.
        let pixels = heading.find(char::is_numeric).map(|at| at..heading.len());

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                // Clear of the window's close, minimise and zoom buttons.
                ui::wordmark(t, 0.).h(px(46.)).flex_shrink_0().pl(px(88.)),
            )
            .child(
                div().relative().flex_1().min_h(px(0.)).child(
                    div()
                        .id("first-run")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.first_run_scroll)
                        .child(
                            div().w_full().flex().justify_center().child(
                                div()
                                    .w_full()
                                    .max_w(px(1180.))
                                    .px(px(60.))
                                    .pt(px(26.))
                                    .pb(px(40.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(36.))
                                    .child(
                                        div()
                                            .text_size(px(text::HERO))
                                            .line_height(px(42.))
                                            .child(heading::mixed(heading, pixels.as_slice(), t.ink)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_start()
                                            .gap_x(px(70.))
                                            .gap_y(px(36.))
                                            .child(left)
                                            .child(column().gap(px(22.)).child(choice).child(open)),
                                    )
                                    .child(self.recent(t)),
                            ),
                        ),
                )
                .children(ui::scrollbar(&self.first_run_scroll, t)),
            )
    }

    /// One of the two answers, drawn as a radio button with an explanation.
    fn option(
        &self,
        id: &'static str,
        auto: bool,
        title: &'static str,
        text: impl Into<SharedString>,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.config.auto_summarize == auto;
        let available = !auto || self.summaries_ready;
        div()
            .id(id)
            .reachable(t)
            .flex()
            .gap(px(12.))
            .px(px(16.))
            .py(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(if selected { t.ink } else { t.edge })
            .when(!available, |el| el.opacity(0.55))
            .when(available, |el| {
                el.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_auto(auto, cx)))
            })
            .child(
                div()
                    .mt(px(2.))
                    .size(px(16.))
                    .flex_shrink_0()
                    .rounded_full()
                    .map(|el| if selected { el.border_5() } else { el.border_1() })
                    .border_color(t.ink),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(title)
                    .child(
                        div()
                            .text_size(px(text::SMALL))
                            .line_height(px(19.))
                            .text_color(t.ink2)
                            .child(text.into()),
                    ),
            )
    }

    /// The newest few sessions, so the screen already shows something real.
    fn recent(&self, t: &Theme) -> Div {
        let mut card = div().flex().flex_col().child(
            label("Most recent", t).pb(px(10.)).border_b_1().border_color(t.line),
        );
        if self.loading && self.sessions.is_empty() {
            return card.child(ui::placeholders(RECENT_SHOWN, t));
        }
        if self.sessions.is_empty() {
            return card.child(
                div()
                    .py(px(16.))
                    .text_color(t.ink3)
                    .child("Nothing yet. A session appears here once one of the sources has recorded it."),
            );
        }
        for session in self.sessions.iter().take(RECENT_SHOWN) {
            let blurb = match &session.summary {
                Some(summary) => summary.summary.clone(),
                None if session.first_prompt != session.title => session.first_prompt.clone(),
                None => String::new(),
            };
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .py(px(13.))
                    .border_b_1()
                    .border_color(t.line)
                    .child(
                        div()
                            .text_size(px(text::LEAD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .one_line()
                            .child(session.display_title().to_string()),
                    )
                    .when(!blurb.is_empty(), |el| {
                        el.child(div().text_color(t.ink2).one_line().child(blurb))
                    })
                    .child(facts(session, t, true, true, false)),
            );
        }
        let total = self.sessions.len();
        let summarized = self.sessions.iter().filter(|s| s.summary.is_some()).count();
        let counts = match (total, summarized) {
            (1, 0) => "1 session indexed, without a summary yet.".to_string(),
            (1, _) => "1 session indexed, with a summary.".to_string(),
            (n, 0) => format!("{n} sessions indexed, none with a summary yet."),
            (n, s) if s == n => format!("{n} sessions indexed, all with a summary."),
            (n, s) => format!("{n} sessions indexed, {s} with a summary."),
        };
        card.child(
            div()
                .pt(px(16.))
                .text_size(px(text::SMALL))
                .line_height(px(19.))
                .text_color(t.ink3)
                .child(format!(
                    "{counts} Until one is written, a session shows your first prompt as its \
                     title. Search works either way."
                )),
        )
    }
}

fn harness_row(f: &Found, loading: bool, t: &Theme) -> impl IntoElement {
    let status = match f.sessions {
        0 if loading => "reading…".to_string(),
        0 => "no sessions yet".to_string(),
        n => counted(n, "session"),
    };
    div()
        .id(SharedString::from(format!("found-{}", f.origin.slug())))
        // Where it was found, for anyone wondering.
        .tooltip(ui::tip(f.place.clone()))
        .flex()
        .items_center()
        .gap(px(14.))
        .py(px(11.))
        .border_b_1()
        .border_color(t.line)
        .child(logo(f.origin, t, 16.))
        .child(div().flex_1().min_w(px(0.)).child(f.origin.name()))
        .child(ui::small_mono(text::BODY, t).flex_shrink_0().child(status))
}

/// A sentence's first letter in capitals: "qwen3:8b in Ollama" stays as it
/// is, "a model in Ollama" becomes "A model in Ollama".
fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) if text.starts_with("a ") => first.to_uppercase().chain(letters).collect(),
        _ => text.to_string(),
    }
}
