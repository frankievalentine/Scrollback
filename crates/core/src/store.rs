//! The local index: one SQLite file holding a row per session, plus the
//! modification time and size of every source file so unchanged files are
//! never parsed twice.

use crate::model::{Harness, Origin, Session, Summary};
use crate::sources::{
    claude_code, codex, copilot, cursor, fx, grok, hermes, opencode, paseo, pi, t3code, vscode,
};
use crate::transcript::{self, Block};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub struct Store {
    db: Connection,
}

/// The paragraph at the top of the activity page.
#[derive(Debug, Clone, PartialEq)]
pub struct Digest {
    pub text: String,
    /// `Activity::fingerprint` of the period it was written from.
    pub fingerprint: u64,
}

/// What a refresh did.
#[derive(Debug, Default)]
pub struct Report {
    /// Source files read this time.
    pub parsed: usize,
    /// Source files skipped because they had not changed.
    pub unchanged: usize,
    /// Source files that disappeared since the last refresh.
    pub removed: usize,
    /// Sessions whose message text was (re)indexed for search this time.
    pub messages_indexed: usize,
    /// Problems that did not stop the refresh, such as an unreadable store.
    pub warnings: Vec<String>,
    pub elapsed: Duration,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime_ms: i64,
    size: i64,
}

/// Bump this when a parser changes what it extracts, so existing indexes
/// re-read every source file on the next refresh.
const PARSER_VERSION: i64 = 8;

const SCHEMA: &str = "
create table if not exists sessions (
    key text primary key,
    harness text not null,
    id text not null,
    title text not null,
    first_prompt text not null,
    cwd text not null,
    branch text,
    model text,
    started_ms integer not null,
    updated_ms integer not null,
    user_turns integer not null,
    assistant_turns integer not null,
    tool_calls integer not null,
    tokens_in integer not null,
    tokens_out integer not null,
    cost_usd real,
    source text not null,
    parent text,
    summary text
);
create index if not exists sessions_updated on sessions (updated_ms desc);
create index if not exists sessions_source on sessions (source);
create table if not exists files (
    path text primary key,
    mtime_ms integer not null,
    size integer not null
);
create table if not exists digests (
    scope text primary key,
    fingerprint text not null,
    text text not null,
    written_ms integer not null
);
";

const UPSERT: &str = "
insert into sessions (key, harness, id, title, first_prompt, cwd, branch, model,
    started_ms, updated_ms, user_turns, assistant_turns, tool_calls,
    tokens_in, tokens_out, cost_usd, source, parent, active_ms, tokens_cached, origin, active_days, usage)
values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
on conflict (key) do update set
    title = excluded.title, first_prompt = excluded.first_prompt, cwd = excluded.cwd,
    branch = excluded.branch, model = excluded.model, started_ms = excluded.started_ms,
    updated_ms = excluded.updated_ms, user_turns = excluded.user_turns,
    assistant_turns = excluded.assistant_turns, tool_calls = excluded.tool_calls,
    tokens_in = excluded.tokens_in, tokens_out = excluded.tokens_out,
    cost_usd = excluded.cost_usd, source = excluded.source, parent = excluded.parent,
    active_ms = excluded.active_ms, tokens_cached = excluded.tokens_cached,
    origin = excluded.origin, active_days = excluded.active_days, usage = excluded.usage
";

impl Store {
    /// Open the index in Scrollback's data folder, creating it if needed.
    pub fn open() -> Result<Store> {
        let dir = crate::data_dir();
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Store::open_at(&dir.join("index.db"))
    }

    pub fn open_at(path: &Path) -> Result<Store> {
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "wal")?;
        db.pragma_update(None, "synchronous", "normal")?;
        db.execute_batch(SCHEMA)?;
        // Added after the first release of the schema.
        let has_summary_time = db
            .prepare("select 1 from pragma_table_info('sessions') where name = 'summary_for_ms'")?
            .exists([])?;
        if !has_summary_time {
            db.execute("alter table sessions add column summary_for_ms integer", [])?;
        }
        // Message text, searchable by substring. The trigram tokenizer matches
        // any run of three or more characters, in any case.
        db.execute_batch(
            "create virtual table if not exists messages using fts5(
                 text, key unindexed, block unindexed, role unindexed,
                 tokenize = 'trigram'
             )",
        )?;
        let has_messages_time = db
            .prepare("select 1 from pragma_table_info('sessions') where name = 'messages_for_ms'")?
            .exists([])?;
        if !has_messages_time {
            db.execute("alter table sessions add column messages_for_ms integer", [])?;
        }
        // Lines changed are counted when a session's messages are read, so
        // every session is read again once when the columns arrive.
        let has_lines = db
            .prepare("select 1 from pragma_table_info('sessions') where name = 'lines_added'")?
            .exists([])?;
        if !has_lines {
            db.execute_batch(
                "alter table sessions add column lines_added integer not null default 0;
                 alter table sessions add column lines_removed integer not null default 0;
                 update sessions set messages_for_ms = null;",
            )?;
        }
        let has_active = db
            .prepare("select 1 from pragma_table_info('sessions') where name = 'active_ms'")?
            .exists([])?;
        if !has_active {
            db.execute(
                "alter table sessions add column active_ms integer not null default 0",
                [],
            )?;
        }
        let has_days = db
            .prepare("select 1 from pragma_table_info('sessions') where name = 'active_days'")?
            .exists([])?;
        if !has_days {
            db.execute("alter table sessions add column active_days text", [])?;
        }
        let has_cached = db
            .prepare("select 1 from pragma_table_info('sessions') where name = 'tokens_cached'")?
            .exists([])?;
        if !has_cached {
            db.execute(
                "alter table sessions add column tokens_cached integer not null default 0",
                [],
            )?;
        }
        // `origin` is what the session's own files say about where it was
        // run; `via` and `via_title` are set when another app, such as
        // T3 Code, says it started the session.
        for (column, kind) in [("origin", "text"), ("via", "text"), ("via_title", "text"), ("usage", "text")] {
            let present = db
                .prepare("select 1 from pragma_table_info('sessions') where name = ?1")?
                .exists([column])?;
            if !present {
                db.execute(&format!("alter table sessions add column {column} {kind}"), [])?;
            }
        }
        // Sessions from a source Scrollback no longer reads would otherwise
        // be taken for another source's, so they are dropped.
        let known: Vec<String> = Harness::ALL.iter().map(|h| format!("'{}'", h.slug())).collect();
        // Only when there are some: a write would wait for any other under way,
        // and a window may be waiting for this.
        let strangers = format!("from sessions where harness not in ({})", known.join(", "));
        if db.prepare(&format!("select 1 {strangers}"))?.exists([])? {
            db.execute(&format!("delete {strangers}"), [])?;
        }
        let version: i64 = db.query_row("pragma user_version", [], |row| row.get(0))?;
        if version != PARSER_VERSION {
            db.execute("delete from files", [])?;
            db.pragma_update(None, "user_version", PARSER_VERSION)?;
        }
        Ok(Store { db })
    }

    /// Sessions, most recently active first. Sub-agent sessions are left out
    /// unless `include_children` is set.
    pub fn sessions(&self, include_children: bool) -> Result<Vec<Session>> {
        let filter = if include_children { "" } else { "where parent is null" };
        let mut stmt = self.db.prepare(&format!(
            "select harness, id, title, first_prompt, cwd, branch, model, started_ms,
                    updated_ms, user_turns, assistant_turns, tool_calls, tokens_in,
                    tokens_out, cost_usd, source, parent, summary, summary_for_ms, active_ms,
                    tokens_cached, origin, via, via_title, active_days, usage,
                    lines_added, lines_removed
             from sessions {filter} order by updated_ms desc"
        ))?;
        let rows = stmt.query_map([], |row| {
            let slug: String = row.get(0)?;
            let updated_ms: i64 = row.get(8)?;
            let summary: Option<Summary> = row
                .get::<_, Option<String>>(17)?
                .and_then(|json| serde_json::from_str(&json).ok());
            let summary_for_ms: Option<i64> = row.get(18)?;
            let harness = Harness::from_slug(&slug).unwrap_or(Harness::ClaudeCode);
            let slug_of = |column: usize| -> rusqlite::Result<Option<Origin>> {
                Ok(row
                    .get::<_, Option<String>>(column)?
                    .and_then(|slug| Origin::from_slug(&slug)))
            };
            // An app that says it started the session wins over the files.
            let origin = slug_of(22)?.or(slug_of(21)?).unwrap_or(harness.origin());
            let own_title: String = row.get(2)?;
            let given_title = row
                .get::<_, Option<String>>(23)?
                .filter(|title| !title.trim().is_empty());
            Ok(Session {
                harness,
                origin,
                id: row.get(1)?,
                title: given_title.unwrap_or(own_title),
                first_prompt: row.get(3)?,
                cwd: row.get(4)?,
                branch: row.get(5)?,
                model: row.get(6)?,
                started_ms: row.get(7)?,
                updated_ms: row.get(8)?,
                user_turns: row.get(9)?,
                assistant_turns: row.get(10)?,
                tool_calls: row.get(11)?,
                tokens_in: row.get::<_, i64>(12)? as u64,
                tokens_out: row.get::<_, i64>(13)? as u64,
                tokens_cached: row.get::<_, i64>(20)? as u64,
                cost_usd: row.get(14)?,
                lines_added: row.get(26)?,
                lines_removed: row.get(27)?,
                source: row.get(15)?,
                parent: row.get(16)?,
                active_ms: row.get(19)?,
                active_days: row
                    .get::<_, Option<String>>(24)?
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default(),
                usage: row
                    .get::<_, Option<String>>(25)?
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default(),
                summary_stale: summary.is_some() && summary_for_ms.unwrap_or(0) < updated_ms,
                summary_for_ms: summary.as_ref().and(summary_for_ms),
                summary,
            })
        })?;
        let mut sessions = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if !include_children {
            self.add_children_usage(&mut sessions)?;
        }
        Ok(sessions)
    }

    /// Count what hidden sub-agent sessions used towards the sessions that
    /// started them, so usage figures include it.
    fn add_children_usage(&self, sessions: &mut [Session]) -> Result<()> {
        let mut stmt = self.db.prepare(
            "select harness, parent, usage, tokens_in, tokens_out, tokens_cached, cost_usd,
                    updated_ms, model, lines_added, lines_removed
             from sessions where parent is not null",
        )?;
        let rows = stmt.query_map([], |row| {
            let harness = Harness::from_slug(&row.get::<_, String>(0)?).unwrap_or(Harness::ClaudeCode);
            let mut child = Session::new(harness, "", "");
            child.usage = row
                .get::<_, Option<String>>(2)?
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default();
            child.tokens_in = row.get::<_, i64>(3)? as u64;
            child.tokens_out = row.get::<_, i64>(4)? as u64;
            child.tokens_cached = row.get::<_, i64>(5)? as u64;
            child.cost_usd = row.get(6)?;
            child.updated_ms = row.get(7)?;
            child.model = row.get(8)?;
            child.lines_added = row.get(9)?;
            child.lines_removed = row.get(10)?;
            Ok((format!("{}:{}", harness.slug(), row.get::<_, String>(1)?), child))
        })?;
        let mut by_key: HashMap<String, Vec<Session>> = HashMap::new();
        for row in rows {
            let (key, child) = row?;
            by_key.entry(key).or_default().push(child);
        }
        for session in sessions.iter_mut() {
            let Some(children) = by_key.remove(&session.key()) else { continue };
            if session.usage.is_empty() {
                session.usage = session.token_use();
            }
            for child in children {
                session.lines_added += child.lines_added;
                session.lines_removed += child.lines_removed;
                session.usage.extend(child.token_use());
            }
        }
        Ok(())
    }

    /// Save a summary, recording which state of the session it describes.
    pub fn set_summary(&self, session: &Session, summary: &Summary) -> Result<()> {
        self.db.execute(
            "update sessions set summary = ?1, summary_for_ms = ?2 where key = ?3",
            params![serde_json::to_string(summary)?, session.updated_ms, session.key()],
        )?;
        Ok(())
    }

    /// The paragraph last written for an activity period. `scope` names the
    /// period and filters it covers.
    pub fn digest(&self, scope: &str) -> Result<Option<Digest>> {
        let found = self
            .db
            .query_row(
                "select text, fingerprint from digests where scope = ?1",
                params![scope],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(found.map(|(text, fingerprint)| Digest {
            text,
            fingerprint: fingerprint.parse().unwrap_or(0),
        }))
    }

    /// Save an activity digest, with the fingerprint of what it was written from.
    pub fn set_digest(&self, scope: &str, digest: &Digest) -> Result<()> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        self.db.execute(
            "insert into digests (scope, fingerprint, text, written_ms) values (?1, ?2, ?3, ?4)
             on conflict (scope) do update set fingerprint = excluded.fingerprint,
                 text = excluded.text, written_ms = excluded.written_ms",
            params![scope, digest.fingerprint.to_string(), digest.text, now_ms],
        )?;
        Ok(())
    }

    /// Bring the index up to date with every harness on this machine.
    pub fn refresh(&mut self) -> Result<Report> {
        let mut report = self.refresh_sessions()?;
        self.refresh_messages(&mut report)?;
        Ok(report)
    }

    /// The first half of a refresh: which sessions there are, and what is
    /// known about each. Enough to list them. Searching what was said in new
    /// ones, and the lines they changed, wait for `refresh_messages`.
    pub fn refresh_sessions(&mut self) -> Result<Report> {
        let _turn = refreshing();
        let started = Instant::now();
        let mut report = Report::default();

        let known = self.stamps()?;
        let names = codex::thread_names();

        // Decide which files need reading.
        let mut current: HashSet<String> = HashSet::new();
        let mut todo: Vec<(Harness, PathBuf, Stamp)> = Vec::new();
        let listed = claude_code::files()
            .into_iter()
            .map(|p| (Harness::ClaudeCode, p))
            .chain(codex::files().into_iter().map(|p| (Harness::Codex, p)))
            .chain(pi::files().into_iter().map(|p| (Harness::Pi, p)))
            .chain(fx::files().into_iter().map(|p| (Harness::Fx, p)))
            .chain(grok::files().into_iter().map(|p| (Harness::Grok, p)))
            .chain(copilot::files().into_iter().map(|p| (Harness::Copilot, p)))
            .chain(vscode::files().into_iter().map(|p| (Harness::CopilotChat, p)));
        for (harness, path) in listed {
            let Some(stamp) = stamp_of(&path) else {
                continue;
            };
            let key = path.to_string_lossy().into_owned();
            if known.get(&key) == Some(&stamp) {
                report.unchanged += 1;
            } else {
                todo.push((harness, path, stamp));
            }
            current.insert(key);
        }

        // Parse them across all cores.
        let parsed = parse_all(&todo, &names);
        report.parsed = parsed.len();

        let opencode_sessions = match opencode::scan() {
            Ok(sessions) => sessions,
            Err(err) => {
                report.warnings.push(format!("OpenCode: {err:#}"));
                Vec::new()
            }
        };
        // Cursor's store is one large file, so it is only read again when it
        // (or its write-ahead log) has changed. `None` means "leave as is".
        let cursor_key = cursor::db_path().to_string_lossy().into_owned();
        let cursor_stamp = stamp_of(&cursor::db_path()).map(|main| {
            let log = stamp_of(Path::new(&format!("{cursor_key}-wal")));
            Stamp {
                mtime_ms: main.mtime_ms.max(log.map_or(0, |l| l.mtime_ms)),
                size: main.size + log.map_or(0, |l| l.size),
            }
        });
        let cursor_sessions = match cursor_stamp {
            Some(stamp) if known.get(&cursor_key) == Some(&stamp) => {
                current.insert(cursor_key.clone());
                None
            }
            Some(_) => match cursor::scan() {
                Ok(sessions) => {
                    current.insert(cursor_key.clone());
                    Some(sessions)
                }
                Err(err) => {
                    report.warnings.push(format!("Cursor: {err:#}"));
                    current.insert(cursor_key.clone());
                    None
                }
            },
            None => None,
        };
        // Apps that run other harnesses and say which sessions they started.
        let started_elsewhere: Vec<(Origin, t3code::Binding)> = t3code::bindings()
            .into_iter()
            .map(|binding| (Origin::T3Code, binding))
            .chain(paseo::bindings().into_iter().map(|binding| (Origin::Paseo, binding)))
            .collect();
        // Sources small enough to read whole every time, each replacing what
        // the index held for it.
        let mut scanned: Vec<(Harness, Vec<Session>)> = Vec::new();
        let scanners: [(Harness, fn() -> Result<Vec<Session>>); 1] = [(Harness::Hermes, hermes::scan)];
        for (harness, scan) in scanners {
            match scan() {
                Ok(sessions) => scanned.push((harness, sessions)),
                Err(err) => report.warnings.push(format!("{}: {err:#}", harness.name())),
            }
        }

        // Write everything in one transaction.
        let tx = self.db.transaction()?;
        {
            let mut upsert = tx.prepare(UPSERT)?;
            let mut set_stamp = tx.prepare(
                "insert into files (path, mtime_ms, size) values (?1, ?2, ?3)
                 on conflict (path) do update set mtime_ms = excluded.mtime_ms, size = excluded.size",
            )?;
            let mut drop_other = tx.prepare("delete from sessions where source = ?1 and key != ?2")?;

            for (path, stamp, outcome) in parsed {
                let source = path.to_string_lossy();
                match outcome {
                    Ok(Some(session)) => {
                        drop_other.execute(params![source, session.key()])?;
                        upsert.execute(rusqlite::params_from_iter(row_params(&session)))?;
                    }
                    Ok(None) => {
                        drop_other.execute(params![source, ""])?;
                    }
                    Err(err) => {
                        report.warnings.push(format!("{}: {err:#}", path.display()));
                        continue;
                    }
                }
                set_stamp.execute(params![source, stamp.mtime_ms, stamp.size])?;
            }

            // Files that were indexed before and are gone now.
            for path in known.keys().filter(|p| !current.contains(*p)) {
                tx.execute("delete from sessions where source = ?1", [path])?;
                tx.execute("delete from files where path = ?1", [path])?;
                report.removed += 1;
            }

            // Codex thread names can change without the rollout file changing.
            let mut retitle =
                tx.prepare("update sessions set title = ?1 where key = ?2 and title != ?1")?;
            for (id, name) in &names {
                retitle.execute(params![name, format!("{}:{id}", Harness::Codex.slug())])?;
            }

            // OpenCode is one database, so it is re-read whole each time.
            let keep: HashSet<String> = opencode_sessions.iter().map(Session::key).collect();
            for session in &opencode_sessions {
                upsert.execute(rusqlite::params_from_iter(row_params(session)))?;
            }
            let mut existing = tx.prepare("select key from sessions where harness = ?1")?;
            let stale: Vec<String> = existing
                .query_map([Harness::OpenCode.slug()], |row| row.get::<_, String>(0))?
                .filter_map(Result::ok)
                .filter(|key| !keep.contains(key))
                .collect();
            for key in stale {
                tx.execute("delete from sessions where key = ?1", [key])?;
            }

            // Cursor, when its store changed: the same, for its conversations.
            if let (Some(sessions), Some(stamp)) = (&cursor_sessions, cursor_stamp) {
                let keep: HashSet<String> = sessions.iter().map(Session::key).collect();
                for session in sessions {
                    upsert.execute(rusqlite::params_from_iter(row_params(session)))?;
                }
                let stale: Vec<String> = existing
                    .query_map([Harness::Cursor.slug()], |row| row.get::<_, String>(0))?
                    .filter_map(Result::ok)
                    .filter(|key| !keep.contains(key))
                    .collect();
                for key in stale {
                    tx.execute("delete from sessions where key = ?1", [key])?;
                }
                set_stamp.execute(params![cursor_key, stamp.mtime_ms, stamp.size])?;
            }

            for (harness, sessions) in &scanned {
                let keep: HashSet<String> = sessions.iter().map(Session::key).collect();
                for session in sessions {
                    upsert.execute(rusqlite::params_from_iter(row_params(session)))?;
                }
                let stale: Vec<String> = existing
                    .query_map([harness.slug()], |row| row.get::<_, String>(0))?
                    .filter_map(Result::ok)
                    .filter(|key| !keep.contains(key))
                    .collect();
                for key in stale {
                    tx.execute("delete from sessions where key = ?1", [key])?;
                }
            }

            // Sessions another app says it started. Worked out afresh each
            // time, since a thread can be deleted in that app.
            tx.execute(
                "update sessions set via = null, via_title = null where via is not null",
                [],
            )?;
            let mut mark = tx.prepare(
                "update sessions set via = ?1, via_title = ?2 where id = ?3 and parent is null",
            )?;
            for (origin, binding) in &started_elsewhere {
                mark.execute(params![origin.slug(), binding.title, binding.native_id])?;
            }
        }
        tx.commit()?;

        report.elapsed = started.elapsed();
        Ok(report)
    }

    /// The second half of a refresh: re-read the text of every session that
    /// has changed since its messages were last indexed. Adds what it did to
    /// `report`.
    pub fn refresh_messages(&mut self, report: &mut Report) -> Result<()> {
        // Saved a batch at a time, so other writes are not kept waiting while
        // a long history is read, and stopping part-way loses little.
        const BATCH: usize = 100;
        let _turn = refreshing();
        let started = Instant::now();
        let stale_keys: HashSet<String> = {
            let mut stmt = self.db.prepare(
                "select key from sessions
                 where messages_for_ms is null or messages_for_ms != updated_ms",
            )?;
            let keys = stmt.query_map([], |row| row.get::<_, String>(0))?;
            keys.collect::<rusqlite::Result<_>>()?
        };
        let stale: Vec<Session> = if stale_keys.is_empty() {
            Vec::new()
        } else {
            self.sessions(true)?
                .into_iter()
                .filter(|s| stale_keys.contains(&s.key()))
                .collect()
        };

        // Where these sessions' old messages are. The table has no index on
        // the key, so finding them means reading all of it: once here, and
        // never once per session, which took 17 s for 2,000 new ones.
        let mut old: HashMap<String, Vec<i64>> = HashMap::new();
        if !stale.is_empty() {
            let mut stmt = self.db.prepare("select rowid, key from messages")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let key: String = row.get(1)?;
                if stale_keys.contains(&key) {
                    old.entry(key).or_default().push(row.get(0)?);
                }
            }
        }
        for batch in stale.chunks(BATCH) {
            self.index_messages(batch, &old, report)?;
        }
        // Messages of sessions that no longer exist.
        self.db.execute(
            "delete from messages where key not in (select key from sessions)",
            [],
        )?;
        report.elapsed += started.elapsed();
        Ok(())
    }

    /// Read these sessions' messages and save them, replacing what was there.
    fn index_messages(
        &mut self,
        sessions: &[Session],
        old: &HashMap<String, Vec<i64>>,
        report: &mut Report,
    ) -> Result<()> {
        let read = read_all_messages(sessions);
        let tx = self.db.transaction()?;
        {
            let mut clear = tx.prepare("delete from messages where rowid = ?1")?;
            let mut add =
                tx.prepare("insert into messages (text, key, block, role) values (?1, ?2, ?3, ?4)")?;
            let mut done = tx.prepare(
                "update sessions set messages_for_ms = updated_ms, lines_added = ?2, lines_removed = ?3
                 where key = ?1",
            )?;
            for (i, outcome) in read {
                let session = &sessions[i];
                let key = session.key();
                match outcome {
                    Ok((texts, lines)) => {
                        for rowid in old.get(&key).into_iter().flatten() {
                            clear.execute([rowid])?;
                        }
                        // A sub-agent's messages stay out of search; its
                        // lines count towards the session that started it.
                        if session.parent.is_none() {
                            for (block, role, text) in texts {
                                add.execute(params![text, key, block as i64, role])?;
                            }
                        }
                        done.execute(params![key, lines.added, lines.removed])?;
                        report.messages_indexed += 1;
                    }
                    Err(err) => report
                        .warnings
                        .push(format!("{}: {err:#}", session.display_title())),
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Messages containing every word of `query` (words of three or more
    /// characters; shorter ones are ignored), best matches first.
    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<MessageHit>> {
        let terms: Vec<String> = query
            .split_whitespace()
            .filter(|term| term.chars().count() >= 3)
            .map(str::to_lowercase)
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let expression = terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut stmt = self.db.prepare(
            "select key, block, role, text from messages
             where messages match ?1 order by rank limit ?2",
        )?;
        let rows = stmt.query_map(params![expression, limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (key, block, role, text) = row?;
            let (snippet, matches) = snippet(&text, &terms);
            hits.push(MessageHit {
                key,
                block: block as usize,
                from_user: role == "you",
                snippet,
                matches,
            });
        }
        Ok(hits)
    }

    fn stamps(&self) -> Result<HashMap<String, Stamp>> {
        let mut stmt = self.db.prepare("select path, mtime_ms, size from files")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                Stamp {
                    mtime_ms: row.get(1)?,
                    size: row.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
    }
}

/// One message that matched a search.
pub struct MessageHit {
    /// The key of the session it belongs to.
    pub key: String,
    /// Its position among the session's transcript blocks.
    pub block: usize,
    pub from_user: bool,
    /// A short stretch of the message around the first match.
    pub snippet: String,
    /// Byte ranges in `snippet` that matched the query.
    pub matches: Vec<Range<usize>>,
}

/// Cut a window of `text` around the first match of any term, and report
/// where the terms appear inside it.
fn snippet(text: &str, terms: &[String]) -> (String, Vec<Range<usize>>) {
    const BEFORE: usize = 60;
    const LENGTH: usize = 220;
    // Work in characters, with whitespace flattened one-for-one so positions
    // in the lowercased copy line up with the original.
    let chars: Vec<char> = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let terms: Vec<Vec<char>> = terms.iter().map(|t| t.chars().collect()).collect();
    let find_all = |from: usize, to: usize| -> Vec<Range<usize>> {
        let mut found = Vec::new();
        for term in &terms {
            if term.is_empty() || term.len() > to.saturating_sub(from) {
                continue;
            }
            let mut i = from;
            while i + term.len() <= to {
                if lower[i..i + term.len()] == term[..] {
                    found.push(i..i + term.len());
                    i += term.len();
                } else {
                    i += 1;
                }
            }
        }
        found.sort_by_key(|r| r.start);
        found
    };

    let first = find_all(0, chars.len()).first().map_or(0, |r| r.start);
    let mut start = first.saturating_sub(BEFORE);
    // Begin on a word boundary when there is one nearby.
    if start > 0 {
        if let Some(space) = chars[start..first].iter().position(|c| *c == ' ') {
            start += space + 1;
        }
    }
    let end = (start + LENGTH).min(chars.len());

    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let found = find_all(start, end);
    let mut next = found.iter().peekable();
    let mut open: Option<usize> = None;
    for (i, ch) in chars[start..end].iter().enumerate() {
        let at = start + i;
        while next.peek().is_some_and(|r| r.end <= at) {
            next.next();
        }
        let inside = next.peek().is_some_and(|r| r.start <= at && at < r.end);
        match (inside, open) {
            (true, None) => open = Some(out.len()),
            (false, Some(began)) => {
                ranges.push(began..out.len());
                open = None;
            }
            _ => {}
        }
        out.push(*ch);
    }
    if let Some(began) = open {
        ranges.push(began..out.len());
    }
    if end < chars.len() {
        out.push('…');
    }
    (out, ranges)
}

type MessageText = (usize, &'static str, String);

/// Read the prompts and replies of each session, across all cores. Returns
/// the session's position in `sessions` with its texts.
/// A session's messages and the lines its edits changed.
type Read = (Vec<MessageText>, transcript::Lines);

fn read_all_messages(sessions: &[Session]) -> Vec<(usize, Result<Read>)> {
    const LIMIT: usize = 20_000;
    if sessions.is_empty() {
        return Vec::new();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(sessions.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = std::sync::Mutex::new(Vec::with_capacity(sessions.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(session) = sessions.get(i) else { break };
                let texts = transcript::entries(session).map(|entries| {
                    let lines = entries
                        .iter()
                        .filter_map(|entry| entry.lines)
                        .fold(transcript::Lines::default(), transcript::Lines::and);
                    let texts = transcript::blocks(entries)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(block, content)| match content {
                            Block::Prompt(text) => Some((block, "you", text)),
                            Block::Reply(text) => Some((block, "agent", text)),
                            _ => None,
                        })
                        .map(|(block, role, text)| {
                            let capped: String = text.chars().take(LIMIT).collect();
                            (block, role, capped)
                        })
                        .collect();
                    (texts, lines)
                });
                out.lock().unwrap().push((i, texts));
            });
        }
    });
    out.into_inner().unwrap()
}

/// One refresh at a time: a second one waits, and then finds little to do.
fn refreshing() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Parsed = (PathBuf, Stamp, Result<Option<Session>>);

fn parse_all(todo: &[(Harness, PathBuf, Stamp)], names: &HashMap<String, String>) -> Vec<Parsed> {
    if todo.is_empty() {
        return Vec::new();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(todo.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = std::sync::Mutex::new(Vec::with_capacity(todo.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((harness, path, stamp)) = todo.get(i) else {
                    break;
                };
                let outcome = match harness {
                    Harness::ClaudeCode => claude_code::parse(path),
                    Harness::Codex => codex::parse(path, names),
                    Harness::Pi => pi::parse(path),
                    Harness::Fx => fx::parse(path),
                    Harness::Grok => grok::parse(path),
                    Harness::Copilot => copilot::parse(path),
                    Harness::CopilotChat => vscode::parse(path),
                    // Database-backed; read whole by their own `scan`.
                    _ => Ok(None),
                };
                out.lock().unwrap().push((path.clone(), *stamp, outcome));
            });
        }
    });
    out.into_inner().unwrap()
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(Stamp {
        mtime_ms: mtime.as_millis() as i64,
        size: meta.len() as i64,
    })
}

fn row_params(s: &Session) -> Vec<Box<dyn rusqlite::ToSql>> {
    vec![
        Box::new(s.key()),
        Box::new(s.harness.slug()),
        Box::new(s.id.clone()),
        Box::new(s.title.clone()),
        Box::new(s.first_prompt.clone()),
        Box::new(s.cwd.clone()),
        Box::new(s.branch.clone()),
        Box::new(s.model.clone()),
        Box::new(s.started_ms),
        Box::new(s.updated_ms),
        Box::new(s.user_turns),
        Box::new(s.assistant_turns),
        Box::new(s.tool_calls),
        Box::new(s.tokens_in as i64),
        Box::new(s.tokens_out as i64),
        Box::new(s.cost_usd),
        Box::new(s.source.clone()),
        Box::new(s.parent.clone()),
        Box::new(s.active_ms),
        Box::new(s.tokens_cached as i64),
        Box::new(s.origin.slug()),
        Box::new(serde_json::to_string(&s.active_days).unwrap_or_default()),
        Box::new(serde_json::to_string(&s.usage).unwrap_or_default()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, path: &Path) -> Session {
        let mut session = Session::new(Harness::ClaudeCode, id, path.to_string_lossy());
        session.touch(1_000);
        session
    }

    fn say(path: &Path, text: &str) {
        let line = format!(
            r#"{{"type":"user","timestamp":"2026-06-01T10:00:00Z","message":{{"role":"user","content":"{text}"}}}}"#
        );
        std::fs::write(path, line).unwrap();
    }

    /// Reading a session again replaces what was searchable in it, and
    /// leaves the other sessions' messages alone.
    #[test]
    fn a_changed_session_replaces_only_its_own_messages() {
        let dir = std::env::temp_dir().join(format!("scrollback-messages-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open_at(&dir.join("index.db")).unwrap();
        let (one, two) = (dir.join("one.jsonl"), dir.join("two.jsonl"));
        say(&one, "apricot");
        say(&two, "blueberry");
        for (id, path) in [("one", &one), ("two", &two)] {
            let row = row_params(&session(id, path));
            store.db.execute(UPSERT, rusqlite::params_from_iter(row)).unwrap();
        }
        let mut report = Report::default();
        store.refresh_messages(&mut report).unwrap();
        assert_eq!(report.messages_indexed, 2);

        say(&one, "cranberry");
        let mut changed = session("one", &one);
        changed.touch(2_000);
        store.db.execute(UPSERT, rusqlite::params_from_iter(row_params(&changed))).unwrap();
        let mut report = Report::default();
        store.refresh_messages(&mut report).unwrap();
        assert_eq!(report.messages_indexed, 1);

        let found = |word: &str| store.search_messages(word, 10).unwrap().len();
        assert_eq!((found("apricot"), found("cranberry"), found("blueberry")), (0, 1, 1));
        std::fs::remove_dir_all(&dir).ok();
    }
}
