use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::NodeError;
use crate::model::{NodeInput, NodeOutput, NodeType};
use crate::node::{Node, NodePorts, PortArity, PortDefinition, PortPosition};

mod pool;
mod sqlite;
mod postgres;
mod mysql;
mod redis;
mod types;

pub use pool::start_pool_eviction_task;

// ── Node ──────────────────────────────────────────────────────────────────────

pub struct DatabaseNode;

#[async_trait]
impl Node for DatabaseNode {
    fn type_id(&self)      -> &'static str { "database" }
    fn display_name(&self) -> &'static str { "Database" }
    fn node_type(&self)    -> NodeType     { NodeType::Action }
    fn version(&self)      -> &'static str { "2.0.0" }
    fn description(&self)  -> &'static str { "Run SQL queries against a SQLite, PostgreSQL, or MySQL database, or key-value operations against Redis, and return the results." }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "db_type": {
                    "type": "string",
                    "enum": ["sqlite", "postgres", "mysql", "redis"],
                    "description": "Database backend. Default: sqlite."
                },
                "db_path": {
                    "type": "string",
                    "description": "SQLite only. Absolute path ending in .db, .sqlite, or .sqlite3."
                },
                "connection_url": {
                    "type": "string",
                    "description": "Postgres / MySQL / Redis. Connection URL. Examples: postgres://user@host/db  mysql://user@host/db  redis://host:6379. Leave the password out and use Password below to keep it out of the workflow file; a password written in the URL still works."
                },
                "password": {
                    "type": "string",
                    "description": "Postgres / MySQL / Redis. Password for connection_url. Select a saved credential; it replaces any password written in the URL."
                },
                "query": {
                    "type": "string",
                    "description": "SQL query. Use ? for parameters. Not used for Redis — use operation + key/value/field."
                },
                "params": {
                    "type": "string",
                    "description": "JSON array of positional parameters for ? placeholders. Example: [42, \"Alice\"]"
                },
                "operation": {
                    "type": "string",
                    "description": "SQL: query (SELECT) or execute (INSERT/UPDATE/DELETE). Redis: get, set, del, lpush, rpush, lpop, rpop, hget, hset."
                },
                "key": {
                    "type": "string",
                    "description": "Redis: key to operate on."
                },
                "value": {
                    "type": "string",
                    "description": "Redis: value for set, lpush, rpush, hset."
                },
                "field": {
                    "type": "string",
                    "description": "Redis: hash field name for hget and hset."
                },
                "expire": {
                    "type": "number",
                    "description": "Redis set: optional TTL in seconds. Omit for no expiry."
                },
                "allow_raw_sql": {
                    "type": "boolean",
                    "description": "SQL only. Default: false. When false, a query containing single-quoted string literals (or double-quoted ones on MySQL) is refused so values go through `?` and `params`. Only an admin caller (a server run with admin rights) can turn this on; the desktop app ignores it."
                },
                "allow_local": {
                    "type": "boolean",
                    "description": "Postgres / MySQL / Redis only. Default: false — connections to localhost, 127.0.0.1, and private-network addresses (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, etc.) are blocked (SSRF protection). Set true only when connection_url intentionally targets a database you run yourself on this machine or LAN."
                }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "rows":           { "type": "array",            "description": "SQL rows: a SELECT's, or an Execute statement's RETURNING rows." },
                "rows_affected":  { "type": "number",           "description": "SQL execute: rows changed." },
                "last_insert_id": { "type": "number",           "description": "Last inserted row ID. SQLite and MySQL populate this. Postgres returns 0 — use RETURNING instead." },
                "columns":        { "type": "array",            "description": "SQL: column names in result order." },
                "truncated":      { "type": "boolean",          "description": "SQL execute: true when RETURNING rows beyond the result limit were dropped. The statement itself completed." },
                "value":          { "type": ["string", "null"], "description": "Redis get/hget/lpop/rpop: retrieved value or null." },
                "ok":             { "type": "boolean",          "description": "Redis set/hset: true on success." },
                "deleted":        { "type": "number",           "description": "Redis del: number of keys deleted." },
                "list_length":    { "type": "number",           "description": "Redis lpush/rpush: list length after push." }
            }
        })
    }

    fn ports(&self) -> NodePorts {
        NodePorts {
            inputs:  vec![PortDefinition { id: "input".to_string(),    label: "In".to_string(),    position: PortPosition::Left , port_type: None, arity: PortArity::Single }],
            outputs: vec![
                PortDefinition { id: "output".to_string(),   label: "Out".to_string(),   position: PortPosition::Right , port_type: None, arity: PortArity::Single },
                PortDefinition { id: "on_error".to_string(), label: "Error".to_string(), position: PortPosition::Right, port_type: None, arity: PortArity::Single },
            ],
        }
    }

    async fn execute(&self, input: NodeInput) -> NodeOutput {
        if input.context.metadata.get("__database_disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return NodeOutput::failure(NodeError::unrecoverable(
                "DATABASE_DISABLED",
                "Database node is disabled in this deployment. \
                 Pass --allow-database to the server to enable it.",
            ));
        }
        let db_type = input.input["db_type"].as_str().unwrap_or("sqlite");
        match db_type {
            "postgres" | "mysql" => postgres::execute_sqlx(input).await,
            "redis"              => redis::execute_redis(input).await,
            "sqlite"             => sqlite::execute_sqlite(input).await,
            other => NodeOutput::failure(NodeError::unrecoverable(
                "INVALID_CONFIG",
                format!("db_type must be sqlite, postgres, mysql or redis, got \"{other}\""),
            )),
        }
    }
}

// ── SQLite execution ──────────────────────────────────────────────────────────

/// Checks whether a resolved SQL query string contains single-quoted literals that
/// may indicate direct expression interpolation instead of parameterized binding.
/// Returns a warning string when suspicious patterns are found.
///
/// Users must always use `?` placeholders and the `params` array for any value
/// that comes from workflow data or external input. Inline expression substitution
/// bypasses parameterized query protection.
pub(super) fn check_query_for_inline_values(query: &str) -> Option<String> {
    // Note: Aerini expression syntax ({{...}}) is resolved by the executor BEFORE
    // this function is called — checking for "{{" here would be dead code. The
    // correct enforcement point is at the workflow/executor level (pre-resolution).
    //
    // What we CAN check here (post-resolution) is literal SQL injection patterns:
    //   - PostgreSQL dollar-quoting ($$...$$): produces string literals with no
    //     single quotes, bypassing the single-quote heuristic entirely.
    //   - Single-quoted literals: may indicate inline value substitution.
    if query.trim().contains("$$") {
        return Some(
            "SQL INJECTION WARNING: This query contains PostgreSQL dollar-quoting ($$). \
             Dollar-quoted strings bypass the single-quote injection heuristic. \
             Use `?` placeholders and the `params` array for all dynamic values."
            .to_string()
        );
    }
    if query.trim().contains('\'') {
        return Some(
            "SQL INJECTION WARNING: This query contains single-quoted string literals. \
             If any quoted value originates from a workflow expression or external input, \
             use `?` placeholders and the `params` array instead of inline expressions. \
             Inline expression substitution bypasses parameterized query protection."
            .to_string()
        );
    }
    None
}

// ── Read-only query enforcement ────────────────────────────
//
// Shared by all three SQL backends (sqlite, postgres, mysql) so the "query"
// operation's read-only guarantee can't drift out of sync between them: a
// first-keyword-only check is bypassable via `WITH x AS (SELECT 1) DELETE
// FROM users` (legal SQL: a WITH clause may prefix SELECT, INSERT, UPDATE, or
// DELETE, per SQLite/ANSI SQL's own CTE grammar).
//
// Design: an allowlist, not a denylist. Only a bare SELECT, or a WITH clause
// whose every CTE body AND final statement are (recursively) SELECT, passes.
// Everything else is rejected — an allowlist of exactly one accepted shape
// can't leave a gap the way enumerating every dangerous keyword
// (INSERT/UPDATE/DELETE/DROP/TRUNCATE/PRAGMA/ATTACH/...) could.
//
// The recursion into each CTE body (not just the trailing keyword) exists
// because PostgreSQL supports data-modifying CTEs — `WITH x AS (DELETE FROM t
// RETURNING *) SELECT * FROM x` is valid, real Postgres syntax that performs a
// DELETE even though the clause's own trailing keyword is SELECT (verified
// against PostgreSQL's own docs: "You can use data-modifying statements
// (INSERT, UPDATE, DELETE, or MERGE) in WITH"). Checking only the keyword
// after the WITH clause is not sufficient once postgres is in scope.
// SQLite/MySQL don't support data-modifying CTE bodies, so this recursion is
// a no-op for those two backends — any such body would fail their own SQL
// parser as invalid syntax regardless of this check.
//
// Recursion depth is capped (`MAX_CTE_NESTING_DEPTH`): a `query` string is
// workflow data, which can originate from an untrusted imported file, so an
// unbounded parser here would be a stack-overflow DoS. Real CTE nesting is at
// most a handful of levels; 32 is generous headroom.
//
// Any parse failure while walking a WITH clause (malformed CTE list, unclosed
// string/paren, depth exceeded) is also rejected — fail closed, since this
// function's entire purpose is to gate write access and an ambiguous input must
// never be assumed safe.

const MAX_CTE_NESTING_DEPTH: u32 = 32;

/// Skips ASCII/Unicode whitespace, `-- line comments`, and `/* block comments */`
/// from the front of `s`. An unterminated block comment consumes to end of
/// string rather than erroring — safe for a read-only classifier, since that can
/// only make the function see *less* trailing statement, never invent tokens
/// that were not there.
fn skip_ws_and_comments(s: &str) -> &str {
    let mut s = s;
    loop {
        let trimmed = s.trim_start();
        if let Some(after) = trimmed.strip_prefix("--") {
            let end = after.find(['\n', '\r']).map(|i| i + 1).unwrap_or(after.len());
            s = &after[end..];
            continue;
        }
        if let Some(after) = trimmed.strip_prefix("/*") {
            match after.find("*/") {
                Some(i) => { s = &after[i + 2..]; continue; }
                None    => return "",
            }
        }
        return trimmed;
    }
}

/// Returns the next bare alphanumeric/underscore token at the front of `s`
/// (after skipping whitespace/comments), in its original case, plus the
/// remainder starting immediately after it. Returns ("", <ws-skipped s>) if
/// the next character isn't identifier-shaped.
///
/// Callers compare the returned word with `eq_ignore_ascii_case` rather than
/// uppercasing it here — every call site only compares or checks emptiness,
/// so an owned uppercased copy would be an allocation with no reader. ASCII
/// case-insensitive comparison (not `to_uppercase`/`to_lowercase`) is also
/// required for correctness: Unicode case-folding can change a string's byte
/// length (e.g. 'İ' -> "i̇"), which would desync a byte-offset built from a
/// folded copy against the original; ASCII-only comparison never does that.
fn take_word(s: &str) -> (&str, &str) {
    let s = skip_ws_and_comments(s);
    let end = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(s.len());
    (&s[..end], &s[end..])
}

/// Skips one `quote`-delimited literal (string literal `'...'`, or a quoted
/// identifier `"..."` / `` `...` ``) at the front of `s`, honoring the standard
/// doubled-quote escape for an embedded quote character. `s` must start
/// immediately after the opening quote. Returns the remainder after the closing
/// quote, or Err if the literal is never closed.
fn skip_quoted(s: &str, quote: char) -> Result<&str, ()> {
    let mut s = s;
    loop {
        match s.find(quote) {
            None => return Err(()),
            Some(i) => {
                let after = &s[i + quote.len_utf8()..];
                if after.starts_with(quote) {
                    s = &after[quote.len_utf8()..]; // doubled quote — escaped, keep going
                } else {
                    return Ok(after);
                }
            }
        }
    }
}

/// Skips one SQL identifier at the front of `s`: quoted (`"..."` or `` `...` ``)
/// or a bare alphanumeric/underscore run. Returns the remainder after it, or Err
/// if `s` doesn't start with anything identifier-shaped.
fn skip_identifier(s: &str) -> Result<&str, ()> {
    let s = skip_ws_and_comments(s);
    if let Some(rest) = s.strip_prefix('"') {
        return skip_quoted(rest, '"');
    }
    if let Some(rest) = s.strip_prefix('`') {
        return skip_quoted(rest, '`');
    }
    let (word, rest) = take_word(s);
    if word.is_empty() { Err(()) } else { Ok(rest) }
}

/// Skips one parenthesized group `( ... )` at the front of `s`, tracking nested
/// parens and skipping over string/quoted-identifier literals so that a paren
/// or quote character inside one doesn't miscount depth. Returns the remainder
/// after the matching close-paren, or Err if `s` doesn't start with `(` or the
/// group is never closed.
fn skip_paren_group(s: &str) -> Result<&str, ()> {
    let s = skip_ws_and_comments(s);
    let mut rest = s.strip_prefix('(').ok_or(())?;
    let mut depth: u32 = 1;
    loop {
        rest = skip_ws_and_comments(rest);
        let mut chars = rest.chars();
        match chars.next() {
            None => return Err(()),
            Some('(') => { depth += 1; rest = chars.as_str(); }
            Some(')') => {
                depth -= 1;
                rest = chars.as_str();
                if depth == 0 { return Ok(rest); }
            }
            Some(q @ ('\'' | '"' | '`')) => {
                rest = skip_quoted(chars.as_str(), q)?;
            }
            Some(_) => { rest = chars.as_str(); }
        }
    }
}

/// Returns `Ok(())` iff the statement starting at `s` is provably read-only: a
/// bare SELECT, or a WITH clause (optionally RECURSIVE) whose CTE bodies and
/// final statement are all, recursively, read-only per this same rule.
fn is_read_only_statement(s: &str, depth: u32) -> Result<(), ()> {
    if depth > MAX_CTE_NESTING_DEPTH {
        return Err(());
    }
    let (kw, after) = take_word(s);
    if kw.eq_ignore_ascii_case("SELECT") {
        return Ok(());
    }
    if !kw.eq_ignore_ascii_case("WITH") {
        return Err(());
    }
    let mut rest = skip_ws_and_comments(after);
    let (maybe_recursive, after_recursive) = take_word(rest);
    if maybe_recursive.eq_ignore_ascii_case("RECURSIVE") {
        rest = skip_ws_and_comments(after_recursive);
    }
    loop {
        rest = skip_identifier(rest)?;
        rest = skip_ws_and_comments(rest);
        if rest.starts_with('(') {
            rest = skip_paren_group(rest)?; // optional column-name list
            rest = skip_ws_and_comments(rest);
        }
        let (as_kw, after_as) = take_word(rest);
        if !as_kw.eq_ignore_ascii_case("AS") {
            return Err(());
        }
        rest = skip_ws_and_comments(after_as);
        if !rest.starts_with('(') {
            return Err(());
        }
        // Validate the CTE body itself before opaquely skipping past it — a
        // data-modifying CTE body (Postgres) must be rejected even though the
        // clause's own trailing keyword, checked below, is SELECT.
        is_read_only_statement(skip_ws_and_comments(&rest[1..]), depth + 1)?;
        rest = skip_paren_group(rest)?;
        rest = skip_ws_and_comments(rest);
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma;
            continue;
        }
        break;
    }
    let (final_kw, _) = take_word(rest);
    if final_kw.eq_ignore_ascii_case("SELECT") { Ok(()) } else { Err(()) }
}

/// Entry point: rejects any query that is not provably read-only. Used by the
/// "query" operation on all three SQL backends — "execute" has no such
/// restriction and remains the correct, unrestricted path for writes.
pub(super) fn enforce_read_only_query(query: &str) -> Result<(), String> {
    const REJECT_MSG: &str = "The Query operation only accepts SELECT statements \
        (a bare SELECT, or a WITH clause whose CTE definitions and final statement \
        are all SELECT). Use the Execute operation for INSERT, UPDATE, DELETE, or \
        other write operations.";
    scan_for_ambiguous_syntax(query).map_err(|_| REJECT_MSG.to_string())?;
    is_read_only_statement(query, 0).map_err(|_| REJECT_MSG.to_string())
}

/// Lexical pre-pass over the whole statement. The classifier above walks one
/// dialect-neutral reading of the text, but PostgreSQL, MySQL and SQLite lex
/// some constructs differently, and a construct that one reads as a comment
/// or string and another as code can hide a write from the classifier. This
/// pass rejects every such construct outright (fail closed) and also rejects
/// `INTO` (PostgreSQL `SELECT INTO` creates a table; MySQL `INTO OUTFILE`
/// writes a file) and a second statement after a `;`.
///
/// Rejected: `$tag$` dollar quotes, `#` comments, `--` not followed by
/// whitespace, MySQL `/*! */` executable comments, nested `/* /* */ */`
/// comments, a backslash inside a `'` or `"` literal (an escape in
/// PostgreSQL `E''` strings and MySQL, a plain character elsewhere), the word
/// `INTO`, and any text after a `;`.
fn scan_for_ambiguous_syntax(query: &str) -> Result<(), ()> {
    let b = query.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\'' | b'"' | b'`' => {
                let rest = &query[i + 1..];
                let after = skip_quoted(rest, c as char)?;
                let consumed = &rest[..rest.len() - after.len()];
                if c != b'`' && consumed.contains('\\') {
                    return Err(());
                }
                i = query.len() - after.len();
            }
            b'#' => return Err(()),
            b';' => {
                if !skip_ws_and_comments(&query[i + 1..]).is_empty() {
                    return Err(());
                }
                i += 1;
            }
            b'$' => {
                let after_identifier = i > 0
                    && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'$');
                let numbered_parameter = b.get(i + 1).is_some_and(|n| n.is_ascii_digit());
                if !after_identifier && !numbered_parameter {
                    return Err(());
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => match b.get(i + 2) {
                None => return Ok(()),
                Some(n) if n.is_ascii_whitespace() => {
                    match query[i + 2..].find(['\n', '\r']) {
                        Some(nl) => i += 2 + nl + 1,
                        None => return Ok(()),
                    }
                }
                Some(_) => return Err(()),
            },
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let body = &query[i + 2..];
                if body.starts_with('!') || body.starts_with("M!") {
                    return Err(());
                }
                match body.find("*/") {
                    None => return Ok(()),
                    Some(end) => {
                        if body[..end].contains("/*") {
                            return Err(());
                        }
                        i += 2 + end + 2;
                    }
                }
            }
            _ if c.is_ascii_alphabetic() || c == b'_' => {
                let mut j = i;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                    j += 1;
                }
                if query[i..j].eq_ignore_ascii_case("INTO") {
                    return Err(());
                }
                i = j;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Statements that would let a SQLite `execute` reach a file the node's path
/// checks never saw: `ATTACH` and `DETACH`, and `VACUUM ... INTO`, which
/// writes a copy of the database to any path (the filename may be a bound
/// parameter, so the inline-value check cannot see it).
pub(super) fn reject_path_escaping_statement(query: &str) -> Result<(), String> {
    let mut statement = skip_ws_and_comments(query);
    while let Some(after) = statement.strip_prefix(';') {
        statement = skip_ws_and_comments(after);
    }
    let (kw, rest) = take_word(statement);
    let blocked = kw.eq_ignore_ascii_case("ATTACH")
        || kw.eq_ignore_ascii_case("DETACH")
        || (kw.eq_ignore_ascii_case("VACUUM") && scan_for_ambiguous_syntax(rest).is_err());
    if blocked {
        return Err(
            "ATTACH, DETACH and VACUUM INTO are not allowed: they open or write database \
             files outside the db_path this node validated."
                .to_string(),
        );
    }
    Ok(())
}

/// Upper bound on rows one Query operation returns.
pub(super) const MAX_QUERY_ROWS: usize = 100_000;

/// Upper bound on the approximate size of one Query operation's result.
pub(super) const MAX_QUERY_BYTES: usize = 32 * 1024 * 1024;

pub(super) fn byte_limit_message() -> String {
    format!(
        "Query result is larger than {} MiB. Add a LIMIT, read it in pages (LIMIT with OFFSET, or a key range) across runs, aggregate in SQL, or select fewer columns.",
        MAX_QUERY_BYTES / (1024 * 1024)
    )
}

/// Approximate in-memory size of one result row, for `MAX_QUERY_BYTES`.
pub(super) fn row_bytes(row: &serde_json::Map<String, Value>) -> usize {
    row.iter().map(|(k, v)| k.len() + value_bytes(v)).sum()
}

fn value_bytes(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(value_bytes).sum::<usize>() + a.len(),
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + value_bytes(v)).sum(),
        _ => 8,
    }
}

pub(super) fn row_limit_message() -> String {
    format!(
        "Query returned more than {} rows. Add a LIMIT, read the rows in pages (LIMIT with OFFSET, or a key range) across runs, or aggregate in SQL.",
        MAX_QUERY_ROWS
    )
}

pub(super) fn undecodable_placeholder(type_name: &str) -> String {
    format!("<{} not supported: cast it to text in the query>", type_name)
}

pub(super) fn unsupported_type_log(column: &str, type_name: &str) -> String {
    format!(
        "[UNSUPPORTED_TYPE] column '{}' is {}, which is not decoded; its values are returned \
         as a placeholder. Cast it to text in the query.",
        column, type_name
    )
}

/// JSON has no NaN or infinity, so those come back as the strings `"NaN"`,
/// `"Infinity"` and `"-Infinity"` rather than as null.
pub(super) fn f64_json(f: f64) -> Value {
    match serde_json::Number::from_f64(f) {
        Some(n) => Value::Number(n),
        None if f.is_nan() => Value::String("NaN".to_string()),
        None if f.is_sign_positive() => Value::String("Infinity".to_string()),
        None => Value::String("-Infinity".to_string()),
    }
}

pub(super) fn f32_json(f: f32) -> Value {
    if !f.is_finite() {
        return f64_json(f64::from(f));
    }
    format!("{}", f)
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

/// First integer magnitude a JavaScript number cannot hold exactly.
const FIRST_INEXACT_JS_INTEGER: u64 = 1 << 53;

fn is_inexact_in_js(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_i64().map_or_else(
            || n.as_u64().is_some_and(|u| u >= FIRST_INEXACT_JS_INTEGER),
            |i| i.unsigned_abs() >= FIRST_INEXACT_JS_INTEGER,
        ),
        _ => false,
    }
}

/// Log lines for result shapes that lose data without failing: columns that
/// share a name (each row keeps only the last one's value) and integers past
/// 2^53.
pub(super) fn result_warnings(column_names: &[String], rows: &[Value]) -> Vec<String> {
    use std::collections::{BTreeSet, HashSet};
    let mut seen: HashSet<&str> = HashSet::new();
    let mut duplicates: BTreeSet<&str> = BTreeSet::new();
    for name in column_names {
        if !seen.insert(name.as_str()) {
            duplicates.insert(name.as_str());
        }
    }
    let mut inexact: BTreeSet<&str> = BTreeSet::new();
    for row in rows {
        if let Value::Object(obj) = row {
            for (column, value) in obj {
                if is_inexact_in_js(value) {
                    inexact.insert(column.as_str());
                }
            }
        }
    }
    let mut logs: Vec<String> = duplicates
        .into_iter()
        .map(|name| {
            format!(
                "[DUPLICATE_COLUMN] column '{}' appears more than once in the result; each row \
                 keeps only the last one's value. Give each column its own name with AS.",
                name
            )
        })
        .collect();
    logs.extend(inexact.into_iter().map(|name| {
        format!(
            "[PRECISION] column '{}' has integers beyond 2^53; JavaScript and other readers that \
             use doubles round them. Cast the column to text in the query.",
            name
        )
    }));
    logs
}

/// MySQL reads `"text"` as a string literal by default, so an inlined value in
/// double quotes escapes the single-quote check above.
pub(super) fn check_double_quoted_literal(query: &str) -> Option<String> {
    if query.contains('"') {
        return Some(
            "SQL INJECTION WARNING: This MySQL query contains double-quoted string literals. \
             MySQL treats double quotes as strings, so inlined values can break out of them. \
             Use `?` placeholders and the `params` array instead; quote identifiers with \
             backticks."
                .to_string(),
        );
    }
    None
}

// ── Shared helpers ────────────────────────────────────────────────────────────

/// Spawns `fut` on the current Tokio runtime if there is one; otherwise drops it.
/// Used from `Drop` paths, which may run outside a runtime during shutdown.
pub(super) fn spawn_detached<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    }
}

/// A pooled connection that is closed, not returned to the pool, if it is
/// dropped before [`release`](Self::release): the node future was cancelled or
/// timed out while a statement was running on it. `kill` then asks the server
/// to stop that statement.
///
/// Closing the connection is what makes the kill safe. The kill is a second
/// request, so it can land after the statement has already finished; on a
/// recycled connection it would interrupt the next, unrelated statement. A
/// closed connection has no next statement. Without a kill the close still
/// frees the pooled connection at once instead of holding it until the server
/// finishes the abandoned statement.
pub(super) struct CancelOnDrop<DB: sqlx::Database> {
    conn: sqlx::pool::PoolConnection<DB>,
    kill: Option<Box<dyn FnOnce() + Send>>,
    armed: bool,
}

impl<DB: sqlx::Database> CancelOnDrop<DB> {
    pub(super) fn new(conn: sqlx::pool::PoolConnection<DB>, kill: Option<Box<dyn FnOnce() + Send>>) -> Self {
        Self { conn, kill, armed: true }
    }

    pub(super) fn conn(&mut self) -> &mut sqlx::pool::PoolConnection<DB> {
        &mut self.conn
    }

    /// `false` when the session id needed to target the statement could not be read.
    pub(super) fn can_kill(&self) -> bool {
        self.kill.is_some()
    }

    /// The statement is over: return the connection to the pool and cancel nothing.
    pub(super) fn release(mut self) {
        self.armed = false;
    }
}

impl<DB: sqlx::Database> Drop for CancelOnDrop<DB> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.conn.close_on_drop();
        if let Some(kill) = self.kill.take() {
            kill();
        }
    }
}

/// What reading a Query's rows produced, and whether the server is done with the statement.
pub(super) struct RowCollection {
    pub(super) output: NodeOutput,
    /// `false` when reading stopped while the server was still sending rows
    /// (the row limit), so the statement may still be running.
    pub(super) statement_finished: bool,
}

/// The connection URL with the `password` field, when it is set, applied as the
/// URL's password. The field is filled from a saved credential, which keeps the
/// secret out of the workflow file.
pub(super) fn url_with_password(url: &str, password: &Value) -> Result<String, NodeOutput> {
    let Some(password) = password.as_str().filter(|p| !p.is_empty()) else {
        return Ok(url.to_string());
    };
    let invalid = |reason: &str| {
        NodeOutput::failure(NodeError::unrecoverable(
            "INVALID_URL",
            format!("connection_url cannot take a password: {}", reason),
        ))
    };
    let mut parsed = url::Url::parse(url).map_err(|_| invalid("it is not a valid URL."))?;
    parsed.set_password(Some(password)).map_err(|_| invalid("it has no host."))?;
    Ok(parsed.to_string())
}

/// Which operation is reading a statement's results.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    /// Read-only: a result over a limit fails the node, and reading stops early.
    Query,
    /// May write: the statement must finish, so rows over a limit are read and
    /// dropped instead of failing after the write has happened. Rows the
    /// statement returns (`RETURNING`) are kept up to the limits.
    Execute,
}

impl Operation {
    pub(super) fn label(self) -> &'static str {
        match self {
            Operation::Query => "Query",
            Operation::Execute => "Execute",
        }
    }
}

/// Reads every step a Postgres or MySQL statement produces: its rows, and for
/// `Operation::Execute` its row count and last insert id. `summarize` turns a
/// driver query result into `(rows_affected, last_insert_id)`; `decode` turns
/// one column of a row into JSON, or names the type it cannot decode.
pub(super) async fn collect_steps<S, Q, R>(
    mut stream: S,
    operation: Operation,
    summarize: fn(&Q) -> (u64, u64),
    decode: fn(&R, usize) -> Result<Value, String>,
) -> RowCollection
where
    S: futures_util::Stream<Item = Result<sqlx::Either<Q, R>, sqlx::Error>> + Unpin,
    R: sqlx::Row,
{
    use futures_util::StreamExt;
    use sqlx::Column;
    let mut column_names: Vec<String> = Vec::new();
    let mut json_rows: Vec<Value> = Vec::new();
    let mut total_bytes: usize = 0;
    let mut unsupported: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut rows_affected: u64 = 0;
    let mut last_insert_id: u64 = 0;
    let mut dropped: usize = 0;
    let mut over_bytes = false;
    while let Some(item) = stream.next().await {
        let step = match item {
            Ok(step) => step,
            Err(e) => return RowCollection {
                output: NodeOutput::failure(NodeError::unrecoverable("DB_ERROR",
                    format!("{} failed: {}", operation.label(), e))),
                statement_finished: true,
            },
        };
        let row = match step {
            sqlx::Either::Left(done) => {
                if operation == Operation::Execute {
                    let (affected, insert_id) = summarize(&done);
                    rows_affected = rows_affected.saturating_add(affected);
                    last_insert_id = insert_id;
                }
                continue;
            }
            sqlx::Either::Right(row) => row,
        };
        if over_bytes || json_rows.len() >= MAX_QUERY_ROWS {
            if operation == Operation::Query {
                return RowCollection {
                    output: NodeOutput::failure(NodeError::unrecoverable("ROW_LIMIT_EXCEEDED",
                        if over_bytes { byte_limit_message() } else { row_limit_message() })),
                    statement_finished: false,
                };
            }
            dropped += 1;
            continue;
        }
        if column_names.is_empty() {
            column_names = row.columns().iter().map(|c| c.name().to_string()).collect();
        }
        let mut obj = serde_json::Map::new();
        for (i, col) in row.columns().iter().enumerate() {
            let value = match decode(&row, i) {
                Ok(v) => v,
                Err(type_name) => {
                    let placeholder = Value::String(undecodable_placeholder(&type_name));
                    unsupported.entry(col.name().to_string()).or_insert(type_name);
                    placeholder
                }
            };
            obj.insert(col.name().to_string(), value);
        }
        total_bytes = total_bytes.saturating_add(row_bytes(&obj));
        if total_bytes > MAX_QUERY_BYTES {
            over_bytes = true;
            if operation == Operation::Query {
                return RowCollection {
                    output: NodeOutput::failure(NodeError::unrecoverable("ROW_LIMIT_EXCEEDED",
                        byte_limit_message())),
                    statement_finished: false,
                };
            }
            dropped += 1;
            continue;
        }
        json_rows.push(Value::Object(obj));
    }
    let mut logs = match operation {
        Operation::Query => vec![format!("Query returned {} row(s)", json_rows.len())],
        Operation::Execute if json_rows.is_empty() && dropped == 0 => {
            vec![format!("{} row(s) affected", rows_affected)]
        }
        Operation::Execute => vec![format!(
            "{} row(s) affected, {} row(s) returned",
            rows_affected,
            json_rows.len() + dropped
        )],
    };
    if dropped > 0 {
        logs.push(format!(
            "[RESULT_TRUNCATED] The statement completed, but its {} returned row(s) beyond the \
             result limit ({} rows or {} MiB) were not kept.",
            dropped, MAX_QUERY_ROWS, MAX_QUERY_BYTES / (1024 * 1024)
        ));
    }
    for (column, type_name) in &unsupported {
        logs.push(unsupported_type_log(column, type_name));
    }
    logs.extend(result_warnings(&column_names, &json_rows));
    let mut data = json!({
        "rows": json_rows,
        "rows_affected": rows_affected,
        "last_insert_id": last_insert_id,
        "columns": column_names
    });
    if dropped > 0 {
        data["truncated"] = Value::Bool(true);
    }
    RowCollection {
        output: NodeOutput::success_with_logs(data, logs),
        statement_finished: true,
    }
}

/// Reads the `params` input: absent, null or blank means no parameters; otherwise
/// a JSON array, given directly or as a string.
pub(super) fn parse_params(v: &Value) -> Result<Vec<Value>, NodeOutput> {
    let invalid = || {
        NodeOutput::failure(NodeError::unrecoverable(
            "INVALID_PARAMS",
            "params must be a JSON array of values, for example [42, \"Alice\"].",
        ))
    };
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Array(a) => Ok(a.clone()),
        Value::String(s) if s.trim().is_empty() => Ok(Vec::new()),
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(a)) => Ok(a),
            _ => Err(invalid()),
        },
        _ => Err(invalid()),
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::pool::validate_db_path;

    #[test]
    fn relative_path_rejected() {
        let e = validate_db_path("data/myapp.db").unwrap_err();
        assert!(e.contains("absolute"), "expected absolute path error, got: {}", e);
    }

    #[test]
    fn path_traversal_rejected() {
        let e = validate_db_path("/home/user/../secret.db").unwrap_err();
        assert!(e.contains(".."), "expected traversal error, got: {}", e);
    }

    #[test]
    fn bad_extension_rejected() {
        let e = validate_db_path("/home/user/authorized_keys").unwrap_err();
        assert!(e.contains(".db") || e.contains("sqlite"), "expected extension error, got: {}", e);
    }

    #[test]
    fn txt_extension_rejected() {
        let e = validate_db_path("/home/user/data.txt").unwrap_err();
        assert!(e.contains(".db") || e.contains("sqlite"), "expected extension error, got: {}", e);
    }

    #[test]
    fn valid_db_path_accepted() {
        assert!(validate_db_path("/home/user/myapp.db").is_ok());
    }

    #[test]
    fn valid_sqlite_path_accepted() {
        assert!(validate_db_path("/var/lib/app/store.sqlite").is_ok());
    }

    #[test]
    fn valid_sqlite3_path_accepted() {
        assert!(validate_db_path("/tmp/test.sqlite3").is_ok());
    }

    #[tokio::test]
    async fn private_ip_connection_url_rejected_under_strict_default() {
        use crate::nodes::util::SsrfPolicy;
        let urls = [
            "postgres://x:x@127.0.0.1:5432/db",
            "postgres://x:x@10.0.0.1:5432/db",
            "redis://169.254.169.254:6379",
            "mysql://x:x@::1:3306/db",
        ];
        for url in &urls {
            assert!(
                crate::nodes::util::check_db_url_ssrf(url, SsrfPolicy::Strict).await.is_err(),
                "Expected SSRF block for: {url}"
            );
        }
    }

    // Proves the allow_local escape hatch actually permits a private-IP
    // connection when the policy is AllowLocal.
    #[tokio::test]
    async fn private_ip_connection_url_allowed_when_policy_is_allow_local() {
        use crate::nodes::util::SsrfPolicy;
        let urls = [
            "postgres://x:x@127.0.0.1:5432/db",
            "postgres://x:x@10.0.0.1:5432/db",
            "redis://192.168.1.50:6379",
        ];
        for url in &urls {
            assert!(
                crate::nodes::util::check_db_url_ssrf(url, SsrfPolicy::AllowLocal).await.is_ok(),
                "Expected {url} to be permitted under SsrfPolicy::AllowLocal"
            );
        }
    }

    // Cloud-metadata / link-local targets must stay blocked even with the
    // opt-in set — allow_local widens "my own machine/LAN", not "anything".
    #[tokio::test]
    async fn cloud_metadata_ip_still_rejected_even_with_allow_local() {
        use crate::nodes::util::SsrfPolicy;
        assert!(
            crate::nodes::util::check_db_url_ssrf(
                "redis://169.254.169.254:6379",
                SsrfPolicy::AllowLocal,
            )
            .await
            .is_err(),
            "Cloud metadata IP must remain blocked under AllowLocal"
        );
    }
}

#[cfg(test)]
mod read_only_query_tests {
    use super::enforce_read_only_query;

    #[test]
    fn bare_select_accepted() {
        assert!(enforce_read_only_query("SELECT * FROM users").is_ok());
    }

    #[test]
    fn lowercase_select_accepted() {
        assert!(enforce_read_only_query("select * from users").is_ok());
    }

    #[test]
    fn leading_whitespace_and_comment_accepted() {
        assert!(enforce_read_only_query("  -- get all users\n  SELECT * FROM users").is_ok());
    }

    #[test]
    fn insert_rejected() {
        assert!(enforce_read_only_query("INSERT INTO users (name) VALUES ('x')").is_err());
    }

    #[test]
    fn update_rejected() {
        assert!(enforce_read_only_query("UPDATE users SET name = 'x'").is_err());
    }

    #[test]
    fn delete_rejected() {
        assert!(enforce_read_only_query("DELETE FROM users").is_err());
    }

    #[test]
    fn drop_rejected() {
        assert!(enforce_read_only_query("DROP TABLE users").is_err());
    }

    #[test]
    fn pragma_rejected() {
        assert!(enforce_read_only_query("PRAGMA journal_mode=WAL").is_err());
    }

    #[test]
    fn plain_with_select_accepted() {
        assert!(enforce_read_only_query(
            "WITH recent AS (SELECT * FROM orders WHERE total > 100) \
             SELECT * FROM recent WHERE total > 100"
        ).is_ok());
    }

    #[test]
    fn with_recursive_select_accepted() {
        assert!(enforce_read_only_query(
            "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x<10) \
             SELECT x FROM cnt"
        ).is_ok());
    }

    #[test]
    fn multiple_ctes_accepted() {
        assert!(enforce_read_only_query(
            "WITH a AS (SELECT 1), b AS (SELECT 2) SELECT * FROM a, b"
        ).is_ok());
    }

    #[test]
    fn cte_with_column_list_accepted() {
        assert!(enforce_read_only_query(
            "WITH x (a, b) AS (SELECT 1, 2) SELECT * FROM x"
        ).is_ok());
    }

    #[test]
    fn nested_with_all_select_accepted() {
        assert!(enforce_read_only_query(
            "WITH a AS (WITH b AS (SELECT 1) SELECT * FROM b) SELECT * FROM a"
        ).is_ok());
    }

    // A WITH clause whose CTE body is a harmless SELECT but whose trailing
    // statement is a DELETE: checking only the first keyword would accept it.
    #[test]
    fn with_select_then_delete_rejected() {
        assert!(enforce_read_only_query(
            "WITH x AS (SELECT 1) DELETE FROM users"
        ).is_err());
    }

    #[test]
    fn with_select_then_update_rejected() {
        assert!(enforce_read_only_query(
            "WITH x AS (SELECT 1) UPDATE users SET name = 'x'"
        ).is_err());
    }

    #[test]
    fn with_select_then_insert_rejected() {
        assert!(enforce_read_only_query(
            "WITH x AS (SELECT 1) INSERT INTO users (name) VALUES ('x')"
        ).is_err());
    }

    // PostgreSQL-specific bypass: a data-modifying CTE body (legal Postgres
    // syntax -- INSERT/UPDATE/DELETE with RETURNING inside a WITH) whose
    // trailing statement is an innocent-looking SELECT. Checking only the
    // trailing keyword would miss it, so the body must be rejected too.
    #[test]
    fn postgres_writable_cte_delete_rejected() {
        assert!(enforce_read_only_query(
            "WITH deleted AS (DELETE FROM users RETURNING *) SELECT * FROM deleted"
        ).is_err());
    }

    #[test]
    fn postgres_writable_cte_update_rejected() {
        assert!(enforce_read_only_query(
            "WITH t AS (UPDATE products SET price = price * 1.05 RETURNING *) SELECT * FROM t"
        ).is_err());
    }

    #[test]
    fn postgres_writable_cte_insert_rejected() {
        assert!(enforce_read_only_query(
            "WITH moved AS (INSERT INTO archive SELECT * FROM staging RETURNING *) \
             SELECT * FROM moved"
        ).is_err());
    }

    // Nested variant: the data-modifying statement is two CTE levels deep.
    #[test]
    fn nested_writable_cte_rejected() {
        assert!(enforce_read_only_query(
            "WITH a AS (WITH b AS (DELETE FROM users RETURNING *) SELECT * FROM b) \
             SELECT * FROM a"
        ).is_err());
    }

    #[test]
    fn quoted_identifier_cte_name_accepted() {
        assert!(enforce_read_only_query(
            "WITH \"my cte\" AS (SELECT 1) SELECT * FROM \"my cte\""
        ).is_ok());
    }

    #[test]
    fn semicolon_stacked_statement_after_with_rejected() {
        // Trailing content after the CTE list must itself start with SELECT --
        // a bare ';' (or anything else) is not, so this is rejected too, not
        // just tolerated as "no second statement to worry about".
        assert!(enforce_read_only_query(
            "WITH x AS (SELECT 1); DROP TABLE users;"
        ).is_err());
    }

    #[test]
    fn malformed_with_clause_rejected() {
        assert!(enforce_read_only_query("WITH x AS SELECT 1 SELECT * FROM x").is_err());
    }

    #[test]
    fn unterminated_paren_rejected() {
        assert!(enforce_read_only_query("WITH x AS (SELECT 1 SELECT * FROM x").is_err());
    }

    #[test]
    fn empty_query_rejected() {
        assert!(enforce_read_only_query("").is_err());
    }

    #[test]
    fn deeply_nested_ctes_beyond_cap_rejected_not_stack_overflowing() {
        // 40 levels of nesting exceeds MAX_CTE_NESTING_DEPTH (32) -- must
        // reject cleanly rather than recurse without bound.
        let mut q = String::new();
        for i in 0..40 {
            q.push_str(&format!("WITH c{} AS (", i));
        }
        q.push_str("SELECT 1");
        for _ in 0..40 {
            q.push(')');
        }
        q.push_str(" SELECT 1");
        assert!(enforce_read_only_query(&q).is_err());
    }
}

#[cfg(test)]
mod result_value_tests {
    use super::{f32_json, f64_json, result_warnings};
    use serde_json::json;

    #[test]
    fn non_finite_floats_are_strings_and_finite_floats_stay_numbers() {
        assert_eq!(f64_json(1.5), json!(1.5));
        assert_eq!(f64_json(f64::NAN), json!("NaN"));
        assert_eq!(f64_json(f64::INFINITY), json!("Infinity"));
        assert_eq!(f64_json(f64::NEG_INFINITY), json!("-Infinity"));
        assert_eq!(f32_json(f32::NAN), json!("NaN"));
    }

    #[test]
    fn duplicate_columns_and_integers_past_2_pow_53_are_reported() {
        let columns = ["id", "name", "id", "big", "edge", "negative"].map(String::from);
        let rows = [json!({
            "id": 1,
            "name": "a",
            "big": 9007199254740993_i64,
            "edge": 9007199254740991_i64,
            "negative": -9007199254740991_i64
        })];
        let logs = result_warnings(&columns, &rows);
        assert_eq!(logs.len(), 2, "got: {logs:?}");
        assert!(logs.iter().any(|l| l.contains("[DUPLICATE_COLUMN]") && l.contains("'id'")));
        assert!(logs.iter().any(|l| l.contains("[PRECISION]") && l.contains("'big'")));
    }
}

#[cfg(test)]
mod scan_tests {
    use super::{
        check_double_quoted_literal, enforce_read_only_query, f32_json, reject_path_escaping_statement,
        undecodable_placeholder,
    };

    #[test]
    fn read_only_check_rejects_syntax_the_dialects_read_differently() {
        let rejected = [
            "WITH x AS (SELECT $a$ \" $a$), y AS (DELETE FROM t RETURNING 1) SELECT 1 FROM y -- \") SELECT 1",
            "SELECT 1 FROM t WHERE a = E'\\'' AND b = 1 -- '",
            "SELECT * INTO copy FROM t",
            "SELECT 1 INTO OUTFILE \"/tmp/x\"",
            "SELECT 1--1 INTO OUTFILE \"/tmp/x\"",
            "SELECT 1 /*! INTO OUTFILE \"/tmp/x\" */",
            "SELECT 1 /* a /* b */ \" */ INTO x FROM t -- \"",
            "SELECT 1 # note",
            "SELECT 1; DELETE FROM t",
            "SELECT \"a\\\"b\" FROM t",
            "SELECT 1 -- x\r INTO t",
            "WITH a AS (SELECT 1) -- x\r, d AS (DELETE FROM users RETURNING 1)\n SELECT * FROM d",
        ];
        for q in rejected {
            assert!(enforce_read_only_query(q).is_err(), "should reject: {q}");
        }
    }

    #[test]
    fn read_only_check_accepts_plain_selects_with_comments_and_parameters() {
        let accepted = [
            "SELECT a, \"b c\" FROM t WHERE x = ? AND y = $1 -- trailing note\n",
            "SELECT 1 /* inline */ FROM t;",
            "SELECT 1 -- note\r\nFROM t",
            "WITH c AS (SELECT price$ FROM t) SELECT * FROM c;  -- done",
        ];
        for q in accepted {
            assert!(enforce_read_only_query(q).is_ok(), "should accept: {q}");
        }
    }

    #[test]
    fn execute_rejects_statements_that_open_or_write_other_files() {
        let rejected = [
            "ATTACH DATABASE ? AS o",
            "  /* x */ detach database o",
            "VACUUM INTO ?",
            "VACUUM main INTO '/tmp/copy.db'",
            "; ATTACH DATABASE ? AS y",
            ";; /* x */ VACUUM INTO ?",
        ];
        for q in rejected {
            assert!(reject_path_escaping_statement(q).is_err(), "should reject: {q}");
        }
        for q in ["VACUUM", "VACUUM main;", ";", "; INSERT INTO t VALUES (1)", "INSERT INTO t VALUES (1)", "CREATE INDEX i ON t(a)"] {
            assert!(reject_path_escaping_statement(q).is_ok(), "should accept: {q}");
        }
    }

    #[test]
    fn sqlite_execute_refuses_attach_with_a_bound_path() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let err = super::sqlite::sqlite_run_execute(
            &conn,
            "ATTACH DATABASE ? AS o",
            &[serde_json::json!("/tmp/outside.db")],
        )
        .unwrap_err();
        assert!(err.contains("not allowed"), "got: {err}");
    }

    #[tokio::test]
    async fn unknown_db_type_is_refused_instead_of_running_the_sqlite_path() {
        use crate::model::{ExecutionContext, NodeInput};
        use crate::node::Node;
        let out = super::DatabaseNode
            .execute(NodeInput {
                resolved_credentials: std::collections::HashMap::new(),
                cancel_token: None,
                node_id: "n1".into(),
                workflow_id: "w1".into(),
                execution_id: "e1".into(),
                input: serde_json::json!({ "db_type": "postgresql", "query": "SELECT 1" }),
                context: ExecutionContext::default(),
            })
            .await;
        assert_eq!(out.error.expect("must carry NodeError").code, "INVALID_CONFIG");
    }

    #[test]
    fn mysql_double_quoted_literal_is_flagged_but_backticks_are_not() {
        assert!(check_double_quoted_literal("SELECT * FROM t WHERE a = \"x\"").is_some());
        assert!(check_double_quoted_literal("SELECT `a` FROM t WHERE b = ?").is_none());
    }

    #[test]
    fn unsupported_column_types_are_named_and_f32_keeps_its_short_form() {
        assert!(undecodable_placeholder("NUMERIC").contains("NUMERIC"));
        assert_eq!(f32_json(0.1), serde_json::json!(0.1));
    }

    #[test]
    fn unc_db_path_is_rejected() {
        let e = super::pool::validate_db_path("//host/share/x.db").unwrap_err();
        assert!(e.contains("network"), "got: {e}");
    }
}

#[cfg(test)]
mod input_tests {
    use super::{parse_params, url_with_password};
    use serde_json::json;

    #[test]
    fn params_accept_an_array_or_its_json_text_and_treat_blank_as_none() {
        assert_eq!(parse_params(&json!([1, "a"])).ok(), Some(vec![json!(1), json!("a")]));
        assert_eq!(parse_params(&json!("[42, \"Alice\"]")).ok(), Some(vec![json!(42), json!("Alice")]));
        for blank in [json!(null), json!(""), json!("  ")] {
            assert_eq!(parse_params(&blank).ok(), Some(Vec::new()));
        }
    }

    #[test]
    fn malformed_params_fail_instead_of_being_dropped() {
        for bad in [json!("[1,"), json!("{\"a\":1}"), json!(5), json!({"a": 1}), json!("42")] {
            let out = parse_params(&bad).unwrap_err();
            assert_eq!(out.error.expect("error").code, "INVALID_PARAMS");
        }
    }

    #[test]
    fn password_field_replaces_the_url_password_and_is_percent_encoded() {
        let url = url_with_password("postgres://app:old@db.example.com/x?sslmode=require", &json!("p@ss/w:rd")).ok();
        let url = url.expect("password applied");
        assert!(url.starts_with("postgres://app:p%40ss%2Fw%3Ard@db.example.com/x"), "got: {url}");
        assert!(url.ends_with("sslmode=require"));
        assert_eq!(
            url_with_password("redis://cache:6379", &json!("")).ok().as_deref(),
            Some("redis://cache:6379")
        );
        assert!(url_with_password("not a url", &json!("x")).is_err());
    }
}

#[cfg(test)]
mod connection_target_tests {
    use super::pool::{check_sqlx_target, pg_attempts, pinned_addresses};
    use crate::nodes::util::SsrfPolicy;
    use std::net::IpAddr;

    #[tokio::test]
    async fn query_parameters_cannot_redirect_the_connection_past_the_check() {
        let blocked = [
            ("postgres://u@8.8.8.8/db?host=169.254.169.254", false),
            ("postgres://u@8.8.8.8/db?hostaddr=169.254.169.254", false),
            ("postgres://u@8.8.8.8/db?hostaddr=8.8.8.8&hostaddr=169.254.169.254", false),
            ("postgres://u@8.8.8.8/db?host=2130706433", false),
            ("postgres://u@8.8.8.8/db?host=::1", false),
            ("postgres://u@8.8.8.8/db?host=/var/run/postgresql", false),
            ("postgres://u@%2Fvar%2Frun%2Fpostgresql/db", false),
            ("mysql://u@8.8.8.8/db?socket=/var/run/mysqld/mysqld.sock", true),
        ];
        for (url, mysql) in blocked {
            assert!(
                check_sqlx_target(url, mysql, SsrfPolicy::Strict).await.is_err(),
                "should block: {url}"
            );
        }
    }

    #[tokio::test]
    async fn the_host_the_driver_dials_is_judged_by_the_policy() {
        assert!(check_sqlx_target("postgres://u@8.8.8.8/db", false, SsrfPolicy::Strict).await.is_ok());
        assert!(check_sqlx_target("mysql://u@[2001:4860:4860::8888]/db", true, SsrfPolicy::Strict).await.is_ok());
        assert!(check_sqlx_target("postgres://u@8.8.8.8/db?host=10.0.0.5", false, SsrfPolicy::Strict).await.is_err());
        assert!(check_sqlx_target("postgres://u@10.0.0.5/db?hostaddr=8.8.8.8", false, SsrfPolicy::Strict).await.is_ok());
        assert!(check_sqlx_target("postgres://u@8.8.8.8/db?host=10.0.0.5", false, SsrfPolicy::AllowLocal).await.is_ok());
        assert!(
            check_sqlx_target("postgres://u@8.8.8.8/db?host=169.254.169.254", false, SsrfPolicy::AllowLocal)
                .await
                .is_err()
        );
    }

    #[test]
    fn a_host_name_is_pinned_unless_the_tls_mode_verifies_it() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let answers = [ip("93.184.216.35"), ip("93.184.216.34"), ip("93.184.216.34")];
        assert_eq!(pinned_addresses(&answers, true, false), vec![ip("93.184.216.34"), ip("93.184.216.35")]);
        assert!(pinned_addresses(&answers, true, true).is_empty());
        assert_eq!(pinned_addresses(&[ip("93.184.216.34")], false, true), vec![ip("93.184.216.34")]);
        let many: Vec<IpAddr> = (1..=6).map(|n| ip(&format!("93.184.216.{n}"))).collect();
        assert_eq!(pinned_addresses(&many, true, false).len(), 3);
    }

    #[tokio::test]
    async fn only_mysql_identity_verification_leaves_a_host_name_unpinned() {
        let cases = [
            ("postgres://u@localhost/db?sslmode=verify-full", false, true),
            ("postgres://u@localhost/db?sslmode=require", false, true),
            ("postgres://u@localhost/db?sslmode=disable", false, true),
            ("postgres://u@localhost/db", false, true),
            ("mysql://u@localhost/db?ssl-mode=VERIFY_IDENTITY", true, false),
            ("mysql://u@localhost/db?ssl-mode=REQUIRED", true, true),
        ];
        for (url, mysql, pinned) in cases {
            let target = check_sqlx_target(url, mysql, SsrfPolicy::AllowLocal).await.unwrap();
            assert_eq!(!target.pinned.is_empty(), pinned, "{url}");
            assert_eq!(target.from_name, pinned, "{url}");
            assert!(target.pinned.iter().all(|ip| ip.is_loopback()), "{url}");
        }
        let literal = check_sqlx_target("postgres://u@8.8.8.8/db?sslmode=verify-full", false, SsrfPolicy::Strict)
            .await
            .unwrap();
        assert_eq!(literal.pinned, [IpAddr::from([8, 8, 8, 8])]);
        assert!(!literal.from_name);
    }

    #[tokio::test]
    async fn postgres_dials_the_checked_address_and_sends_the_host_name_to_tls() {
        use sqlx::ConnectOptions;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("postgres://u@db.invalid:{port}/db?sslmode=verify-full");
        std::env::set_var("PGHOSTADDR", "192.0.2.1");
        let options = pg_attempts(&url, &[IpAddr::from([127, 0, 0, 1])]);
        std::env::remove_var("PGHOSTADDR");
        let options = options.unwrap().remove(0);

        let server = async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.read_exact(&mut [0u8; 8]).await.unwrap();
            socket.write_all(b"S").await.unwrap();
            let mut header = [0u8; 5];
            socket.read_exact(&mut header).await.unwrap();
            let mut hello = vec![0u8; usize::from(u16::from_be_bytes([header[3], header[4]]))];
            socket.read_exact(&mut hello).await.unwrap();
            hello
        };
        let (hello, client) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(server, options.connect())
        })
        .await
        .expect("the driver must dial the pinned address");

        assert!(client.is_err());
        assert!(hello.windows(10).any(|w| w == b"db.invalid"));
    }

    #[tokio::test]
    async fn a_url_hostaddr_is_the_address_dialled_and_the_host_stays_for_tls() {
        let url = "postgres://u@db.invalid/db?hostaddr=8.8.8.8&sslmode=verify-full";
        let target = check_sqlx_target(url, false, SsrfPolicy::Strict).await.unwrap();
        assert_eq!(target.pinned, [IpAddr::from([8, 8, 8, 8])]);
        let options = pg_attempts(url, &target.pinned).unwrap().remove(0);
        assert_eq!(options.get_host(), "db.invalid");
        assert!(format!("{options:?}").contains("hostaddr: Some(8.8.8.8)"));

        for (url, tls_name) in [
            ("postgres://u@134744072/db", "8.8.8.8"),
            ("postgres://u@b%C3%BCcher.example/db", "xn--bcher-kva.example"),
        ] {
            assert_eq!(pg_attempts(url, &target.pinned).unwrap()[0].get_host(), tls_name);
        }
    }
}
