//! Reads one session back from its harness as a flat list of events, and
//! condenses that list into the text a summary is written from.
//!
//! Only what the user typed, what the agent said, and the names and targets of
//! tool calls are kept. Tool output and file contents are never read into an
//! event, so they cannot end up in a summary request. The one thing taken from
//! a tool's result is how it went: whether it failed, and how many lines a
//! change to a file added and removed.

use crate::model::{Harness, Session, IDLE_GAP_MS};
use crate::sources::typed_prompt;
use crate::{parse_ts, squash};
use anyhow::Result;
use chrono::{Local, TimeZone};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::ops::Range;

#[derive(Debug, Clone)]
pub enum Event {
    /// Something the user typed.
    Prompt(String),
    /// Text the agent wrote to the user.
    Reply(String),
    /// A tool call: its name and, when there is an obvious one, the file or
    /// command it was aimed at.
    Tool { name: String, target: Option<String> },
    /// Something the harness recorded about the turn itself: it failed, was
    /// aborted, or the user interrupted it.
    Note(String),
}

/// Lines a change to a file added and took away.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lines {
    pub added: u32,
    pub removed: u32,
}

impl Lines {
    pub fn and(self, other: Lines) -> Lines {
        Lines { added: self.added + other.added, removed: self.removed + other.removed }
    }
}

/// An event with what else its harness recorded about it. Anything a harness
/// does not record is left out rather than worked out.
#[derive(Debug, Clone)]
pub struct Entry {
    pub event: Event,
    /// When it happened, in Unix milliseconds; 0 when that is not recorded.
    pub at_ms: i64,
    /// When a tool call came back; the same as `at_ms` for everything else.
    pub until_ms: i64,
    /// Whether a tool call is known to have failed.
    pub failed: bool,
    /// What a tool call that edits a file changed.
    pub lines: Option<Lines>,
}

/// Collects a session's entries. Harnesses write down that a tool was called
/// and, later, how that went; the two are joined by the call's id.
#[derive(Debug, Default)]
pub struct Log {
    entries: Vec<Entry>,
    calls: HashMap<String, Range<usize>>,
}

impl Log {
    pub fn push(&mut self, at_ms: i64, event: Event) {
        self.entries.push(Entry { event, at_ms, until_ms: at_ms, failed: false, lines: None });
    }

    /// A tool call. One call can be several events, one for each file.
    pub fn call(&mut self, at_ms: i64, id: Option<&str>, name: &str, target: Option<String>, lines: Option<Lines>) {
        self.push(at_ms, Event::Tool { name: name.to_string(), target });
        let at = self.entries.len() - 1;
        self.entries[at].lines = lines;
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            self.calls.entry(id.to_string()).or_insert(at..at).end = at + 1;
        }
    }

    fn called(&mut self, id: &str) -> &mut [Entry] {
        match self.calls.get(id) {
            Some(range) => &mut self.entries[range.clone()],
            None => &mut [],
        }
    }

    /// How a call went. What is not known is `None` and changes nothing.
    pub fn ended(&mut self, id: &str, at_ms: i64, failed: Option<bool>, lines: Option<Lines>) {
        for entry in self.called(id) {
            entry.until_ms = entry.until_ms.max(at_ms);
            entry.failed = failed.unwrap_or(entry.failed);
            entry.lines = lines.or(entry.lines);
        }
    }

    /// A command came back with this exit code.
    pub fn exited(&mut self, id: &str, at_ms: i64, code: i64) {
        for entry in self.called(id) {
            entry.until_ms = entry.until_ms.max(at_ms);
            let command = match &entry.event {
                Event::Tool { target, .. } => target.as_deref().unwrap_or(""),
                _ => "",
            };
            entry.failed = exit_is_failure(command, code);
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn into_entries(self) -> Vec<Entry> {
        self.entries
    }
}

/// Whether an exit code means the command failed. Searches and comparisons
/// use 1 to say they found nothing, or a difference.
fn exit_is_failure(command: &str, code: i64) -> bool {
    // The word each command in a line begins with.
    let asks = command
        .split(['|', ';', '&', '(', '\'', '"', '\n'])
        .filter_map(|part| part.split_whitespace().next())
        .any(|word| matches!(word, "rg" | "grep" | "egrep" | "diff" | "cmp" | "test" | "["))
        || command.contains("git diff");
    code != 0 && !(code == 1 && asks)
}

/// The marker Claude Code writes into the user role when a turn is stopped.
const INTERRUPTED: &str = "[Request interrupted";

/// Every event of a session, in order.
pub fn events(session: &Session) -> Result<Vec<Event>> {
    Ok(entries(session)?.into_iter().map(|entry| entry.event).collect())
}

/// Every event of a session, in order, with what is known about each.
pub fn entries(session: &Session) -> Result<Vec<Entry>> {
    match session.harness {
        Harness::ClaudeCode => claude_code(session),
        Harness::Codex => codex(session),
        Harness::OpenCode => opencode(session),
        Harness::Pi => crate::sources::pi::entries(session),
        Harness::Cursor => crate::sources::cursor::entries(session),
        Harness::Fx => crate::sources::fx::entries(session),
        Harness::Grok => crate::sources::grok::entries(session),
        Harness::Hermes => crate::sources::hermes::entries(session),
        Harness::Copilot => crate::sources::copilot::entries(session),
        Harness::CopilotChat => crate::sources::vscode::entries(session),
    }
}

fn claude_code(session: &Session) -> Result<Vec<Entry>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Line {
        #[serde(rename = "type")]
        kind: Option<String>,
        is_meta: Option<Value>,
        timestamp: Option<String>,
        message: Option<Message>,
    }
    #[derive(Deserialize)]
    struct Message {
        content: Option<Value>,
    }

    let mut out = Log::default();
    let reader = BufReader::new(std::fs::File::open(&session.source)?);
    for line in reader.lines().map_while(Result::ok) {
        let is_user = line.contains("\"type\":\"user\"");
        if !is_user && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Line>(&line) else {
            continue;
        };
        let at = parsed.timestamp.as_deref().and_then(parse_ts).unwrap_or(0);
        let Some(content) = parsed.message.and_then(|m| m.content) else {
            continue;
        };
        match parsed.kind.as_deref() {
            Some("user") => {
                if parsed.is_meta.as_ref().and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                match &content {
                    Value::String(text) => {
                        if text.trim_start().starts_with(INTERRUPTED) {
                            out.push(at, Event::Note("you interrupted the agent".to_string()));
                        } else if let Some(typed) = typed_prompt(text) {
                            out.push(at, Event::Prompt(typed.to_string()));
                        }
                    }
                    Value::Array(blocks) => {
                        // Tool results travel in the user role. Only how each
                        // went is kept.
                        let results: Vec<&Value> =
                            blocks.iter().filter(|b| b["type"] == "tool_result").collect();
                        if !results.is_empty() {
                            // What changed is recorded once for the whole line.
                            let changed = match results.len() {
                                1 => claude_change(&line),
                                _ => None,
                            };
                            for result in results {
                                let id = result["tool_use_id"].as_str().unwrap_or("");
                                let failed = result["is_error"].as_bool().unwrap_or(false);
                                out.ended(id, at, Some(failed), changed);
                            }
                            continue;
                        }
                        let texts: Vec<&str> = blocks
                            .iter()
                            .filter(|b| b["type"] == "text")
                            .filter_map(|b| b["text"].as_str())
                            .collect();
                        if texts.iter().any(|t| t.trim_start().starts_with(INTERRUPTED)) {
                            out.push(at, Event::Note("you interrupted the agent".to_string()));
                        }
                        let typed: Vec<&str> =
                            texts.into_iter().filter_map(typed_prompt).collect();
                        if !typed.is_empty() {
                            out.push(at, Event::Prompt(typed.join("\n")));
                        }
                    }
                    _ => {}
                }
            }
            Some("assistant") => {
                let Value::Array(blocks) = &content else {
                    continue;
                };
                for block in blocks {
                    match block["type"].as_str() {
                        Some("text") => {
                            if let Some(text) = block["text"].as_str().filter(|t| !t.trim().is_empty()) {
                                out.push(at, Event::Reply(text.to_string()));
                            }
                        }
                        Some("tool_use") => {
                            let input = &block["input"];
                            let target = ["file_path", "path", "notebook_path", "command", "pattern"]
                                .iter()
                                .find_map(|key| input[*key].as_str())
                                .map(|t| squash(t, 120));
                            let name = block["name"].as_str().unwrap_or("tool");
                            out.call(at, block["id"].as_str(), name, target, lines_changed(input));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out.into_entries())
}

fn codex(session: &Session) -> Result<Vec<Entry>> {
    #[derive(Deserialize)]
    struct Line {
        timestamp: Option<String>,
        #[serde(rename = "type")]
        kind: Option<String>,
        payload: Option<Payload>,
    }
    #[derive(Deserialize)]
    struct Payload {
        #[serde(rename = "type")]
        kind: Option<String>,
        message: Option<Value>,
        name: Option<Value>,
        arguments: Option<Value>,
        input: Option<Value>,
        reason: Option<Value>,
        call_id: Option<Value>,
        output: Option<Value>,
        exit_code: Option<Value>,
        success: Option<Value>,
    }

    let mut out = Log::default();
    let reader = BufReader::new(std::fs::File::open(&session.source)?);
    for line in reader.lines().map_while(Result::ok) {
        let Ok(parsed) = serde_json::from_str::<Line>(&line) else {
            continue;
        };
        let at = parsed.timestamp.as_deref().and_then(parse_ts).unwrap_or(0);
        let Some(payload) = parsed.payload else {
            continue;
        };
        let message = payload.message.as_ref().and_then(Value::as_str);
        let id = payload.call_id.as_ref().and_then(Value::as_str);
        let name = payload.name.as_ref().and_then(Value::as_str).unwrap_or("tool");
        match (parsed.kind.as_deref(), payload.kind.as_deref()) {
            (Some("event_msg"), Some("user_message")) => {
                if let Some(typed) = message.and_then(typed_prompt) {
                    out.push(at, Event::Prompt(typed.to_string()));
                }
            }
            (Some("event_msg"), Some("agent_message")) => {
                if let Some(text) = message.filter(|t| !t.trim().is_empty()) {
                    out.push(at, Event::Reply(text.to_string()));
                }
            }
            (Some("event_msg"), Some("turn_aborted")) => {
                let reason = payload.reason.as_ref().and_then(Value::as_str);
                out.push(at, Event::Note(match reason {
                    Some(reason) => format!("the turn was aborted ({reason})"),
                    None => "the turn was aborted".to_string(),
                }));
            }
            (Some("response_item"), Some("function_call" | "local_shell_call")) => {
                // Arguments arrive as a JSON string, e.g. {"command": ["bash", "-lc", "..."]}.
                let args: Value = payload
                    .arguments
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or(Value::Null);
                let target = match &args["command"] {
                    Value::String(command) => Some(squash(command, 120)),
                    Value::Array(parts) => parts
                        .last()
                        .and_then(Value::as_str)
                        .map(|command| squash(command, 120)),
                    _ => args["cmd"].as_str().map(|command| squash(command, 120)),
                };
                out.call(at, id, name, target, None);
            }
            (Some("response_item"), Some("custom_tool_call")) => {
                // apply_patch names its files in "*** Update File: path" lines.
                let patch = payload.input.as_ref().and_then(Value::as_str).unwrap_or("");
                let files = patched_files(patch);
                if files.is_empty() {
                    out.call(at, id, name, None, None);
                }
                for (file, lines) in files {
                    out.call(at, id, name, Some(file.to_string()), lines);
                }
            }
            (Some("event_msg"), Some("exec_command_end")) => {
                if let (Some(id), Some(code)) = (id, payload.exit_code.as_ref().and_then(Value::as_i64)) {
                    out.exited(id, at, code);
                }
            }
            (Some("event_msg"), Some("patch_apply_end")) => {
                if let Some(id) = id {
                    let worked = payload.success.as_ref().and_then(Value::as_bool);
                    out.ended(id, at, worked.map(|worked| !worked), None);
                }
            }
            (Some("response_item"), Some("function_call_output" | "custom_tool_call_output")) => {
                if let Some(id) = id {
                    match payload.output.as_ref().and_then(Value::as_str).and_then(stated_exit_code) {
                        Some(code) => out.exited(id, at, code),
                        None => out.ended(id, at, None, None),
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out.into_entries())
}

fn opencode(session: &Session) -> Result<Vec<Entry>> {
    let db = Connection::open_with_flags(&session.source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    // Left join: a turn that failed outright has a message row with an error
    // and no parts at all.
    let mut stmt = db.prepare(
        "select m.id,
                json_extract(m.data, '$.role'),
                json_extract(m.data, '$.error.name'),
                json_extract(m.data, '$.error.data.message'),
                json_extract(p.data, '$.type'),
                json_extract(p.data, '$.text'),
                json_extract(p.data, '$.synthetic'),
                json_extract(p.data, '$.tool'),
                coalesce(json_extract(p.data, '$.state.input.filePath'),
                         json_extract(p.data, '$.state.input.path'),
                         json_extract(p.data, '$.state.input.command'),
                         json_extract(p.data, '$.state.input.pattern')),
                coalesce(p.time_created, m.time_created),
                json_extract(p.data, '$.state.time.end'),
                json_extract(p.data, '$.state.status'),
                json_extract(p.data, '$.state.metadata.exit'),
                json_extract(p.data, '$.state.metadata.filediff.additions'),
                json_extract(p.data, '$.state.metadata.filediff.deletions'),
                case when json_extract(p.data, '$.tool') = 'write'
                      and json_extract(p.data, '$.state.metadata.exists') = 0
                     then json_extract(p.data, '$.state.input.content') end,
                json_extract(p.data, '$.state.input.patchText')
         from message m left join part p on p.message_id = m.id
         where m.session_id = ?1
         order by m.time_created, m.id, p.time_created, p.id",
    )?;
    let rows = stmt.query_map([&session.id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<i64>>(6)?.unwrap_or(0) != 0,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, Option<String>>(8)?,
            Ran {
                at: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
                // Read loosely: a tool can put anything in its metadata.
                until: row.get(10).ok(),
                failed: row.get::<_, Option<String>>(11)?.as_deref() == Some("error"),
                exit: row.get(12).ok(),
                added: row.get(13).ok(),
                removed: row.get(14).ok(),
                created: row.get(15).ok(),
                patch: row.get(16).ok(),
            },
        ))
    })?;

    let mut out = Log::default();
    let mut current = String::new();
    let mut failure: Option<String> = None;
    let mut last = 0;
    for row in rows {
        let (message, role, error, detail, kind, text, synthetic, tool, target, ran) = row?;
        if message != current {
            // The previous message is complete; report how it ended.
            if let Some(note) = failure.take() {
                out.push(last, Event::Note(note));
            }
            current = message;
            failure = error.map(|name| match (name.as_str(), detail) {
                ("MessageAbortedError", _) => "the turn was aborted before it finished".to_string(),
                (_, Some(detail)) => format!("the turn failed: {}", squash(&detail, 160)),
                (name, None) => format!("the turn failed: {name}"),
            });
        }
        let at = ran.at;
        last = ran.until.unwrap_or(at).max(at);
        match (role.as_str(), kind.as_str()) {
            ("user", "text") if !synthetic => {
                if let Some(typed) = text.as_deref().and_then(typed_prompt) {
                    out.push(at, Event::Prompt(typed.to_string()));
                }
            }
            ("assistant", "text") => {
                if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                    out.push(at, Event::Reply(text));
                }
            }
            (_, "tool") => {
                let lines = match (ran.added, ran.removed, &ran.created, &ran.patch) {
                    (Some(added), Some(removed), ..) => Some(Lines { added, removed }),
                    (.., Some(text), _) => Some(Lines { added: line_count(text), removed: 0 }),
                    (.., Some(patch)) => patch_lines(patch),
                    _ => None,
                };
                // Each call is one row, so its place in the list is its id.
                let id = out.entries.len().to_string();
                let name = tool.unwrap_or_else(|| "tool".to_string());
                out.call(at, Some(&id), &name, target.map(|t| squash(&t, 120)), lines);
                out.ended(&id, last, None, None);
                if let Some(code) = ran.exit {
                    out.exited(&id, last, code);
                }
                if ran.failed {
                    out.ended(&id, last, Some(true), None);
                }
            }
            _ => {}
        }
    }
    if let Some(note) = failure {
        out.push(last, Event::Note(note));
    }
    Ok(out.into_entries())
}

/// What OpenCode records about a part beyond its words.
struct Ran {
    at: i64,
    until: Option<i64>,
    failed: bool,
    exit: Option<i64>,
    added: Option<u32>,
    removed: Option<u32>,
    /// The text of a file that did not exist before.
    created: Option<String>,
    patch: Option<String>,
}

/// What Claude Code says an edit changed, from the line its result is on.
fn claude_change(line: &str) -> Option<Lines> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Line {
        tool_use_result: Change,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Change {
        #[serde(rename = "type")]
        kind: Option<String>,
        content: Option<String>,
        structured_patch: Vec<Hunk>,
    }
    #[derive(Deserialize)]
    struct Hunk {
        lines: Vec<String>,
    }
    if !line.contains("\"structuredPatch\"") {
        return None;
    }
    let change = serde_json::from_str::<Line>(line).ok()?.tool_use_result;
    if change.kind.as_deref() == Some("create") {
        return change.content.as_deref().map(|text| Lines { added: line_count(text), removed: 0 });
    }
    let of = |sign: char| {
        change.structured_patch.iter().flat_map(|h| &h.lines).filter(|l| l.starts_with(sign)).count() as u32
    };
    Some(Lines { added: of('+'), removed: of('-') })
}

/// The exit code Codex writes at the head of a command's output.
fn stated_exit_code(output: &str) -> Option<i64> {
    let head: String = output.chars().take(600).collect();
    // What the command printed comes after this line and could say anything.
    let head = head.split("\nOutput:").next().unwrap_or("");
    ["exited with code ", "Exit code: ", "\"exit_code\":"].iter().find_map(|label| {
        let rest = head.split(label).nth(1)?.trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
        digits.parse().ok()
    })
}

fn line_count(text: &str) -> u32 {
    text.lines().count() as u32
}

/// The files an `apply_patch` names, and what it does to each. How much a
/// deleted file held is not in the patch.
fn patched_files(patch: &str) -> Vec<(&str, Option<Lines>)> {
    let mut files: Vec<(&str, Option<Lines>)> = Vec::new();
    for line in patch.lines() {
        let changed = line.strip_prefix("*** Update File: ").or_else(|| line.strip_prefix("*** Add File: "));
        if let Some(file) = changed {
            files.push((file.trim(), Some(Lines::default())));
        } else if let Some(file) = line.strip_prefix("*** Delete File: ") {
            files.push((file.trim(), None));
        } else if let Some((_, Some(lines))) = files.last_mut() {
            lines.added += line.starts_with('+') as u32;
            lines.removed += line.starts_with('-') as u32;
        }
    }
    files
}

/// Everything an `apply_patch` changes, when it says.
fn patch_lines(patch: &str) -> Option<Lines> {
    let files = patched_files(patch);
    if files.is_empty() {
        return None;
    }
    files.into_iter().try_fold(Lines::default(), |sum, (_, lines)| Some(sum.and(lines?)))
}

/// How many lines an editing tool changes, from its arguments, whatever the
/// harness calls them. `None` when they do not say: a tool that writes a
/// whole file does not say what was there before.
pub(crate) fn lines_changed(args: &Value) -> Option<Lines> {
    if let Some(raw) = args.as_str() {
        if raw.starts_with("*** Begin Patch") {
            return patch_lines(raw);
        }
        return lines_changed(&serde_json::from_str::<Value>(raw).ok().filter(|v| !v.is_string())?);
    }
    let text = |keys: &[&str]| keys.iter().find_map(|key| args[*key].as_str());
    if let Some(patch) = text(&["patch", "patchText", "input"]).filter(|p| p.contains("*** Begin Patch")) {
        return patch_lines(patch);
    }
    if let Some(edits) = args["edits"].as_array().filter(|edits| !edits.is_empty()) {
        return edits.iter().try_fold(Lines::default(), |sum, edit| Some(sum.and(lines_changed(edit)?)));
    }
    // Replacing every occurrence changes an unknown number of places.
    if ["replace_all", "replaceAll"].iter().any(|key| args[*key].as_bool() == Some(true)) {
        return None;
    }
    let old = text(&["old_string", "oldString", "old_str", "oldText", "old_text"])?;
    let new = text(&["new_string", "newString", "new_str", "newText", "new_text"])?;
    compare(old, new)
}

/// The lines two versions of a passage do not share.
pub(crate) fn compare(old: &str, new: &str) -> Option<Lines> {
    let (mut old, mut new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    old.drain(..same);
    new.drain(..same);
    while !old.is_empty() && old.last() == new.last() {
        old.pop();
        new.pop();
    }
    // Two whole files could take a while to compare.
    if old.len().saturating_mul(new.len()) > 1_000_000 {
        return None;
    }
    // The longest run of lines found in both, in order.
    let mut best = vec![0u32; new.len() + 1];
    for a in &old {
        let mut corner = 0;
        for (j, b) in new.iter().enumerate() {
            let above = best[j + 1];
            best[j + 1] = if a == b { corner + 1 } else { above.max(best[j]) };
            corner = above;
        }
    }
    let kept = best[new.len()];
    Some(Lines { added: new.len() as u32 - kept, removed: old.len() as u32 - kept })
}

/// One tool call: its name, what it was aimed at, and how it went.
#[derive(Debug, Clone, Default)]
pub struct Call {
    pub name: String,
    pub target: Option<String>,
    pub failed: bool,
    pub lines: Option<Lines>,
}

/// Events grouped for reading: a run of tool calls becomes one block.
#[derive(Debug, Clone)]
pub enum Block {
    Prompt(String),
    Reply(String),
    Tools(Vec<Call>),
    Note(String),
}

/// Group a session's events into the blocks a reader sees.
pub fn blocks(entries: Vec<Entry>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for Entry { event, failed, lines, .. } in entries {
        match event {
            Event::Prompt(text) => out.push(Block::Prompt(text)),
            Event::Reply(text) => out.push(Block::Reply(text)),
            Event::Note(note) => out.push(Block::Note(note)),
            Event::Tool { name, target } => match out.last_mut() {
                Some(Block::Tools(calls)) => calls.push(Call { name, target, failed, lines }),
                _ => out.push(Block::Tools(vec![Call { name, target, failed, lines }])),
            },
        }
    }
    out
}

/// When a block happened, in Unix milliseconds; 0 where that is not recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Span {
    pub from_ms: i64,
    pub until_ms: i64,
    /// Time worked within it, leaving out long pauses as a session's own
    /// active time does.
    pub active_ms: i64,
}

/// A pause between two moments, or nothing if it was too long to be work.
pub fn worked(from_ms: i64, to_ms: i64) -> i64 {
    match to_ms - from_ms {
        gap if from_ms > 0 && gap > 0 && gap <= IDLE_GAP_MS => gap,
        _ => 0,
    }
}

/// When each block `blocks` makes of these entries happened.
pub fn spans(entries: &[Entry]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut in_tools = false;
    for entry in entries {
        let is_tool = matches!(entry.event, Event::Tool { .. });
        if !(is_tool && in_tools) {
            out.push(Span { from_ms: entry.at_ms, until_ms: entry.at_ms, active_ms: 0 });
        }
        in_tools = is_tool;
        if let Some(span) = out.last_mut() {
            for moment in [entry.at_ms, entry.until_ms] {
                span.active_ms += worked(span.until_ms, moment);
                span.until_ms = span.until_ms.max(moment);
            }
        }
    }
    out
}

/// How many blocks `blocks` would make of these events.
pub fn block_count(events: &[Event]) -> usize {
    let mut count = 0;
    let mut in_tools = false;
    for event in events {
        let is_tool = matches!(event, Event::Tool { .. });
        if !(is_tool && in_tools) {
            count += 1;
        }
        in_tools = is_tool;
    }
    count
}

/// "6 calls · Read ×4, Grep ×2"
pub fn tools_line(calls: &[Call]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for Call { name, .. } in calls {
        match counts.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 += 1,
            None => counts.push((name, 1)),
        }
    }
    let names: Vec<String> = counts
        .iter()
        .map(|(name, count)| match count {
            1 => name.to_string(),
            _ => format!("{name} ×{count}"),
        })
        .collect();
    let noun = if calls.len() == 1 { "call" } else { "calls" };
    format!("{} {noun} · {}", calls.len(), names.join(", "))
}

/// True for tools that change files, whatever the harness calls them.
fn edits_files(tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    matches!(tool.as_str(), "create" | "create_file")
        || ["edit", "write", "patch", "replace"].iter().any(|word| tool.contains(word))
}

/// What a tool did, as a word to put before what it was aimed at. `None`
/// for tools that are none of the usual kinds.
pub fn verb(tool: &str) -> Option<&'static str> {
    let tool = tool.to_ascii_lowercase();
    // Tools a server adds could mean anything by these words, and neither a
    // to-do list nor typing into a running command is a file.
    if tool.starts_with("mcp") || tool.contains("todo") || tool.contains("stdin") {
        return None;
    }
    let has = |words: &[&str]| words.iter().any(|word| tool.contains(word));
    Some(match tool.as_str() {
        "create" | "create_file" | "write" | "write_file" | "write_to_file" => "Wrote",
        _ if edits_files(&tool) => "Edited",
        "ls" | "list" | "list_dir" | "list_directory" => "Listed",
        "view" => "Read",
        _ if has(&["fetch"]) => "Fetched",
        _ if has(&["grep", "glob", "search"]) || tool == "find" => "Searched for",
        _ if has(&["bash", "shell", "exec", "terminal", "command"]) => "Ran",
        _ if tool.starts_with("read") => "Read",
        _ => return None,
    })
}

/// The files these calls changed, in first-touched order, and by how much
/// where that is known for every change to the file. Paths inside `cwd` are
/// written relative to it.
pub fn files_changed<'a>(cwd: &str, calls: impl IntoIterator<Item = &'a Call>) -> Vec<(String, Option<Lines>)> {
    let prefix = format!("{}/", cwd.trim_end_matches('/'));
    let mut files: Vec<(String, Option<Lines>)> = Vec::new();
    for call in calls {
        let Some(target) = call.target.as_deref().filter(|_| !call.failed) else { continue };
        if !matches!(verb(&call.name), Some("Edited" | "Wrote")) {
            continue;
        }
        let path = target.strip_prefix(&prefix).unwrap_or(target);
        match files.iter_mut().find(|(file, _)| file == path) {
            Some((_, lines)) => *lines = lines.zip(call.lines).map(|(a, b)| a.and(b)),
            None => files.push((path.to_string(), call.lines)),
        }
    }
    files
}

/// What several changes come to, when every one of them is known.
pub fn total(files: &[(String, Option<Lines>)]) -> Option<Lines> {
    files.iter().try_fold(Lines::default(), |sum, (_, lines)| Some(sum.and((*lines)?)))
}

/// Project files the session's edit tools were aimed at, relative to the
/// session's working directory, in first-touched order. Files outside the
/// project (scratch files, the agent's own notes) are left out.
pub fn files_edited(session: &Session, events: &[Event]) -> Vec<String> {
    let prefix = format!("{}/", session.cwd.trim_end_matches('/'));
    let mut files: Vec<String> = Vec::new();
    for event in events {
        let Event::Tool { name, target: Some(target) } = event else {
            continue;
        };
        if !edits_files(name) {
            continue;
        }
        let path = match target.strip_prefix(&prefix) {
            Some(relative) => relative,
            None if !target.starts_with('/') && !target.starts_with('~') => target,
            None => continue,
        };
        if !files.iter().any(|f| f == path) {
            files.push(path.to_string());
        }
    }
    files
}

const PROMPT_LIMIT: usize = 1600;
const REPLY_LIMIT: usize = 900;
/// The last reply usually says where things were left, so it gets more room.
const FINAL_REPLY_LIMIT: usize = 2400;

/// Collapse whitespace and, if `text` is longer than `limit` characters, keep
/// its start and its end with a note in between saying how much was removed.
/// The note matters: a bare ellipsis reads as the speaker trailing off.
fn shorten(text: &str, limit: usize) -> String {
    let flat = squash(text, usize::MAX);
    let total = flat.chars().count();
    if total <= limit {
        return flat;
    }
    let head: String = flat.chars().take(limit * 6 / 10).collect();
    let tail_len = limit * 3 / 10;
    let tail: String = flat.chars().skip(total - tail_len).collect();
    let removed = total - head.chars().count() - tail_len;
    format!("{head} [trimmed: {removed} characters removed here] {tail}")
}

/// The text a summary is written from: a short header, then the conversation
/// with runs of tool calls collapsed to one bracketed line. When that is
/// longer than `budget` characters the middle is dropped and marked.
///
/// Each block is numbered from 1, and block `#n` here is block `n - 1` of
/// `blocks`, so a summary can say where in the transcript a step begins.
pub fn condense(session: &Session, events: &[Event], budget: usize) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut tools: Vec<(String, usize)> = Vec::new();
    let mut touched: Vec<String> = Vec::new();

    fn flush(blocks: &mut Vec<String>, tools: &mut Vec<(String, usize)>, touched: &mut Vec<String>) {
        if tools.is_empty() {
            return;
        }
        let names: Vec<String> = tools
            .iter()
            .map(|(name, count)| match count {
                1 => name.clone(),
                _ => format!("{name} ×{count}"),
            })
            .collect();
        let mut line = format!("[tools: {}", names.join(", "));
        if !touched.is_empty() {
            line.push_str(&format!("; edited {}", touched.join(", ")));
        }
        line.push(']');
        blocks.push(line);
        tools.clear();
        touched.clear();
    }

    let prefix = format!("{}/", session.cwd.trim_end_matches('/'));
    let final_reply = events.iter().rposition(|e| matches!(e, Event::Reply(_)));
    for (i, event) in events.iter().enumerate() {
        match event {
            Event::Prompt(text) => {
                flush(&mut blocks, &mut tools, &mut touched);
                blocks.push(format!("USER: {}", shorten(text, PROMPT_LIMIT)));
            }
            Event::Reply(text) => {
                flush(&mut blocks, &mut tools, &mut touched);
                let limit = if Some(i) == final_reply {
                    FINAL_REPLY_LIMIT
                } else {
                    REPLY_LIMIT
                };
                blocks.push(format!("AGENT: {}", shorten(text, limit)));
            }
            Event::Note(note) => {
                flush(&mut blocks, &mut tools, &mut touched);
                blocks.push(format!("[{note}]"));
            }
            Event::Tool { name, target } => {
                match tools.iter_mut().find(|(n, _)| n == name) {
                    Some(entry) => entry.1 += 1,
                    None => tools.push((name.clone(), 1)),
                }
                if let Some(target) = target.as_deref().filter(|_| edits_files(name)) {
                    let path = target.strip_prefix(&prefix).unwrap_or(target).to_string();
                    if !touched.contains(&path) && touched.len() < 8 {
                        touched.push(path);
                    }
                }
            }
        }
    }
    flush(&mut blocks, &mut tools, &mut touched);
    for (i, block) in blocks.iter_mut().enumerate() {
        block.insert_str(0, &format!("#{} ", i + 1));
    }

    let started = Local
        .timestamp_millis_opt(session.started_ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    // A session written to in the last few minutes is still being worked in.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let state = if now_ms - session.updated_ms < crate::model::IDLE_GAP_MS {
        "in progress"
    } else {
        "finished"
    };
    let mut text = format!(
        "Harness: {}\nProject: {}\nBranch: {}\nStarted: {}, active for {} minutes\nState: {}\n\n",
        session.harness.name(),
        session.project(),
        session.branch.as_deref().unwrap_or("unknown"),
        started,
        session.duration_ms() / 60_000,
        state,
    );

    let total: usize = blocks.iter().map(|b| b.len() + 2).sum();
    if total <= budget {
        text.push_str(&blocks.join("\n\n"));
        return text;
    }

    // Too long: keep the opening and the ending, which say what was asked
    // and where it was left, and drop the middle.
    let head_budget = budget * 3 / 10;
    let tail_budget = budget * 6 / 10;
    let mut head_end = 0;
    let mut used = 0;
    while head_end < blocks.len() && used + blocks[head_end].len() <= head_budget {
        used += blocks[head_end].len() + 2;
        head_end += 1;
    }
    let head_end = head_end.max(1);
    let mut tail_start = blocks.len();
    let mut used = 0;
    while tail_start > head_end && used + blocks[tail_start - 1].len() <= tail_budget {
        used += blocks[tail_start - 1].len() + 2;
        tail_start -= 1;
    }
    text.push_str(&blocks[..head_end].join("\n\n"));
    text.push_str(&format!(
        "\n\n[trimmed: {} blocks from the middle of the session removed here]\n\n",
        tail_start - head_end
    ));
    text.push_str(&blocks[tail_start..].join("\n\n"));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> Event {
        Event::Tool { name: name.to_string(), target: None }
    }

    #[test]
    fn condensed_numbers_line_up_with_blocks() {
        let events = vec![
            Event::Prompt("fix the bug".into()),
            Event::Reply("Looking.".into()),
            tool("read"),
            tool("read"),
            tool("edit"),
            Event::Note("the turn failed: timeout".into()),
            tool("bash"),
            Event::Reply("Fixed.".into()),
        ];
        assert_eq!(block_count(&events), 6);
        let mut log = Log::default();
        events.iter().for_each(|event| log.push(0, event.clone()));
        assert_eq!(spans(log.entries()).len(), 6);
        assert_eq!(blocks(log.into_entries()).len(), 6);

        let session = Session::new(Harness::ClaudeCode, "s", "test");
        let text = condense(&session, &events, 10_000);
        let numbered: Vec<&str> = text.split("\n\n").filter(|b| b.starts_with('#')).collect();
        assert_eq!(numbered.len(), 6);
        assert!(numbered[0].starts_with("#1 USER: fix the bug"));
        assert!(numbered[2].starts_with("#3 [tools: read ×2, edit"));
        assert!(numbered[3].starts_with("#4 [the turn failed"));
        assert!(numbered[5].starts_with("#6 AGENT: Fixed."));
    }

    #[test]
    fn numbers_survive_the_middle_being_trimmed() {
        let mut events = Vec::new();
        for i in 0..40 {
            events.push(Event::Prompt(format!("request {i} {}", "x".repeat(200))));
            events.push(Event::Reply(format!("reply {i} {}", "y".repeat(200))));
        }
        let session = Session::new(Harness::ClaudeCode, "s", "test");
        let text = condense(&session, &events, 4_000);
        assert!(text.contains("#1 USER: request 0"));
        assert!(text.contains("blocks from the middle of the session removed here"));
        // The last block keeps its true number, not its position in the text.
        assert!(text.contains("#80 AGENT: reply 39"));
    }

    /// Write a session file and read it back.
    fn read_back(harness: Harness, test: &str, lines: &[&str]) -> Vec<Entry> {
        let path = std::env::temp_dir().join(format!("scrollback-transcript-{}-{test}.jsonl", std::process::id()));
        std::fs::write(&path, lines.join("\n")).unwrap();
        let found = entries(&Session::new(harness, "s", path.to_string_lossy())).unwrap();
        std::fs::remove_file(&path).ok();
        found
    }

    #[test]
    fn claude_code_says_how_each_tool_went() {
        let found = read_back(
            Harness::ClaudeCode,
            "claude",
            &[
                r#"{"type":"user","timestamp":"2026-01-10T10:00:00Z","message":{"content":"fix it"}}"#,
                r#"{"type":"assistant","timestamp":"2026-01-10T10:00:05Z","message":{"content":[{"type":"tool_use","id":"a","name":"Edit","input":{"file_path":"/p/x.rs","old_string":"a","new_string":"b"}},{"type":"tool_use","id":"b","name":"Bash","input":{"command":"cargo test"}}]}}"#,
                r#"{"type":"user","timestamp":"2026-01-10T10:00:06Z","toolUseResult":{"filePath":"/p/x.rs","structuredPatch":[{"oldStart":1,"lines":[" one","-two","+2","+3"]}]},"message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"SECRET OUTPUT"}]}}"#,
                r#"{"type":"user","timestamp":"2026-01-10T10:01:00Z","toolUseResult":"Error","message":{"content":[{"type":"tool_result","tool_use_id":"b","is_error":true,"content":"SECRET OUTPUT"}]}}"#,
            ],
        );
        assert_eq!(found.len(), 3);
        assert_eq!(found[1].lines, Some(Lines { added: 2, removed: 1 }));
        assert!(!found[1].failed && found[2].failed);
        // What a tool returned is never kept.
        assert!(!format!("{found:?}").contains("SECRET"));
        let span = spans(&found)[1];
        assert_eq!((span.active_ms, span.until_ms - span.from_ms), (55_000, 55_000));
    }

    #[test]
    fn codex_says_how_each_tool_went() {
        let found = read_back(
            Harness::Codex,
            "codex",
            &[
                r#"{"timestamp":"2026-01-10T10:00:00Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"p","name":"apply_patch","input":"*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n+more\n*** Add File: b.rs\n+one\n*** Delete File: c.rs\n*** End Patch"}}"#,
                r#"{"timestamp":"2026-01-10T10:00:01Z","type":"event_msg","payload":{"type":"patch_apply_end","call_id":"p","success":true}}"#,
                r#"{"timestamp":"2026-01-10T10:00:02Z","type":"response_item","payload":{"type":"function_call","call_id":"r","name":"exec_command","arguments":"{\"cmd\":\"cargo test\"}"}}"#,
                r#"{"timestamp":"2026-01-10T10:00:09Z","type":"response_item","payload":{"type":"function_call_output","call_id":"r","output":"Wall time: 7s\nProcess exited with code 101\nOutput:\nexited with code 0"}}"#,
            ],
        );
        let lines: Vec<_> = found.iter().map(|entry| entry.lines).collect();
        assert_eq!(
            lines,
            [Some(Lines { added: 2, removed: 1 }), Some(Lines { added: 1, removed: 0 }), None, None]
        );
        let failed: Vec<bool> = found.iter().map(|entry| entry.failed).collect();
        assert_eq!(failed, [false, false, false, true]);
    }

    #[test]
    fn a_search_that_finds_nothing_has_not_failed() {
        assert!(!exit_is_failure("rg needle src", 1));
        assert!(!exit_is_failure("cat a | grep b", 1));
        assert!(exit_is_failure("rg needle src", 2));
        assert!(exit_is_failure("cargo test", 1));
        assert!(!exit_is_failure("cargo test", 0));
    }

    #[test]
    fn only_changed_lines_are_counted() {
        assert_eq!(compare("a\nb\nc\nd", "a\nx\nc\ny\nd"), Some(Lines { added: 2, removed: 1 }));
        assert_eq!(compare("", "a\nb"), Some(Lines { added: 2, removed: 0 }));
        assert_eq!(compare("same", "same"), Some(Lines::default()));
        let args = |text: &str| lines_changed(&serde_json::from_str(text).unwrap());
        assert_eq!(
            args(r#"{"edits":[{"oldText":"a","newText":"b"},{"oldText":"","newText":"c\nd"}]}"#),
            Some(Lines { added: 3, removed: 1 })
        );
        // Neither of these says what was there before.
        assert_eq!(args(r#"{"path":"a","content":"x\ny"}"#), None);
        assert_eq!(args(r#"{"old_string":"a","new_string":"b","replace_all":true}"#), None);
    }

    #[test]
    fn a_turn_lists_the_files_it_changed() {
        let call = |name: &str, target: &str, failed: bool, lines: Option<(u32, u32)>| Call {
            name: name.into(),
            target: Some(target.into()),
            failed,
            lines: lines.map(|(added, removed)| Lines { added, removed }),
        };
        let calls = [
            call("Edit", "/p/a.rs", false, Some((3, 1))),
            call("Read", "/p/b.rs", false, None),
            call("Edit", "/p/a.rs", false, Some((1, 0))),
            call("Edit", "/p/c.rs", true, Some((9, 9))),
            call("Write", "/elsewhere/d.rs", false, None),
        ];
        let files = files_changed("/p", &calls);
        assert_eq!(files[0], ("a.rs".to_string(), Some(Lines { added: 4, removed: 1 })));
        assert_eq!(files[1], ("/elsewhere/d.rs".to_string(), None));
        assert_eq!(files.len(), 2);
        assert_eq!(total(&files), None, "one unknown change leaves the total unknown");
        assert_eq!(total(&files[..1]), Some(Lines { added: 4, removed: 1 }));
    }

    #[test]
    fn tools_are_named_by_what_they_do() {
        for (tool, did) in [
            ("Read", Some("Read")),
            ("read_file", Some("Read")),
            ("Grep", Some("Searched for")),
            ("search_replace", Some("Edited")),
            ("apply_patch", Some("Edited")),
            ("Write", Some("Wrote")),
            ("exec_command", Some("Ran")),
            ("write_stdin", None),
            ("TodoWrite", None),
            ("mcp__docs__read_page", None),
        ] {
            assert_eq!(verb(tool), did, "{tool}");
        }
    }
}
