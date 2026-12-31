# Nodes Reference

Every built-in **[node](../glossary.md#node)** Aerini ships with: 41 in total, one entry each. Each entry lists what the node does, its config fields (with the exact label you'll see in the app), its ports, and anything worth knowing before you rely on it.

This page assumes you already know what a node and a connection are. If "workflow," "node," or "trigger" aren't familiar yet, read [Concepts](../getting-started/concepts.md) first.

Nodes are grouped here the same way they're grouped in the app's node picker: Triggers, Core Actions, Files & Storage, Integrations, AI, Logic, and Utility.

The [Node Catalog](../reference/node-catalog.md) lists the same nodes with their config fields, types, ports, and output fields, generated from the code each time the tests run. If it and this page ever disagree on a field name or type, the catalog is the one that matches the build. A running `aerini-server api` lists its own node types, plugins included, at [`GET /api/nodes`](../operations/server-api-reference.md#node-catalog-and-validation).

A few things that apply across every node on this page, so they're not repeated 41 times:

- **Fields marked "resolved from Connections"** don't show a plain text box. They open the saved-credential picker instead, so the actual secret lives in Aerini's encrypted credential store, not typed into the node. See [Credentials](credentials.md).
- **Any text field can take a `{{...}}` expression** to pull in a value from an earlier node, a workflow variable, or the current run. Number and dropdown (enum) fields can't, since there's nowhere in a number box to type `{{`. See [Expressions](expressions.md) for the full syntax.
- **A number or true/false field that holds text it cannot read** (for example Delay Duration set to `abc`) fails the node with `INVALID_CONFIG` and names the field. A blank field uses its default, and a valid number outside the allowed range is clamped to it.
- **Retries** are off unless you turn them on in a node's retry settings. A rate limit (`429`) is retried for every node. A `502`, `503` or `504` (and an overloaded `529`) is retried only where repeating the call creates nothing: AI Prompt, AI Agent, Stripe (the same idempotency key goes with every attempt) and Google Sheets Get Values. A `500` is never retried, and neither is any failure from a node that sends, creates or starts a paid job (Slack, Telegram, Discord, SendGrid, GitHub, Notion, Sheets Append Row, image generation): a gateway often returns those after the service already did the work, so a retry could send a second email or message, or pay for a second generation. Retry by hand when you know the first attempt did nothing. The same rule covers a request that times out: a connection that could not be made, including one that takes longer than 10 seconds to be made, is retried for every node, but a timeout is retried only where repeating the call creates nothing (Stripe and Google Sheets Get Values), because the provider may already have acted on the request. AI Prompt and AI Agent do not retry a timeout: waiting out the same limit again rarely helps, so they fail with `TIMEOUT` and name the `timeout_secs` setting to raise. HTTP Request retries a timeout for `GET`, `HEAD`, `OPTIONS`, `PUT` and `DELETE`, never for `POST` or `PATCH`.
- **"Ports"** lists what a node connects to on each side. Unless noted otherwise, a node has one input ("In") and one output (labelled "Result" on the canvas for most built-in nodes), the same shape you'll see for most boxes on the canvas.

## Triggers

Every workflow needs exactly one of these to start it. A trigger has no input port; it's always the first node in the chain.

A plugin that supplies its own trigger (see [Trigger plugins](../development/plugin-authoring.md#trigger-plugins)) is listed here too, with its **Plugin** badge, and counts as a trigger on the canvas and in the editor's checks. It starts its own events only when the workflow runs in the background; **Run** executes it once as an ordinary step.

### Manual Trigger

Run a workflow yourself, by pressing Run in the app or calling the server API. No config required to use it.

| Field | Label | Notes |
|---|---|---|
| `mock_payload` | Mock Payload | Optional. JSON text this node outputs on every run of the workflow, however the run was started; useful for testing a workflow that expects webhook-shaped data. An object's keys become the output's fields; an array, number or string is the whole output. Text that is not valid JSON comes out as `payload` and the run log says so. A value that is not text fails with `INVALID_MOCK_PAYLOAD`. Blank outputs `triggered` and `timestamp`. |

**Ports:** no input. Output: Start.

### Webhook

Starts a workflow when an HTTP request hits a local address. Outputs the request body, headers, method, and path. If the JSON body has an `attachments` array (as Chat sends when you attach files), it's also exposed as `files`, so `{{Webhook.output.files}}` can be wired to a Files input such as AI Prompt's; the same array stays in `body.attachments`. `files` is absent when the body has no `attachments` array.

| Field | Label | Notes |
|---|---|---|
| `port` | Port | Port to listen on, 1024-65535. Default 3456. A value that isn't a whole number in that range fails with `INVALID_PORT` instead of falling back to the default. In server/API mode, outside traffic can't reach `127.0.0.1` directly, so you'll need a reverse proxy in front of it; the Docker package from Export for Server includes one, see [Server Deployment §Webhook workflows](../operations/server-deploy.md#webhook-workflows). |
| `path` | Path | URL path to listen on. Default `/webhook`. A leading `/` is added if you leave it out. |
| `method` | Method | `GET`, `POST`, `PUT`, or `ANY`. Not case-sensitive; blank means `ANY`. |
| `secret` | Secret | Optional shared secret, checked against an `x-webhook-secret` header. This confirms the caller knows the secret, but it does not sign the body, so a captured request can be replayed as-is. For providers that send their own body signature (Stripe, GitHub), verify their native signature header in a Code node right after this one instead of relying on this field alone. |
| `timeout_secs` | Timeout (seconds) | How long to wait for the workflow to finish before responding. Default 60. |
| `dedup_window_secs` | Dedup Window Secs | Above 0, a request with a body already seen in this many seconds won't re-run the workflow (the caller still gets a 200 OK). Catches providers like Stripe or GitHub that resend the same event on a timeout or non-2xx response. Only applies to requests with a body: GET requests and empty POSTs are never deduped. Only takes effect for a workflow set to run in the background; an ad-hoc Run press always runs once. Default 0 (off). |
| `validate_timestamp` | Validate Timestamp | When on, requires an `x-webhook-timestamp` header and rejects anything older than 5 minutes. This narrows the replay window but doesn't close it, since the timestamp isn't cryptographically tied to the body. Not compatible with GitHub, Stripe, or any provider that doesn't send that header. Default off. |

**Ports:** no input. Outputs: Triggered, Error.

### Schedule

Runs a workflow automatically: on a fixed interval, a cron expression, or once at a specific time.

| Field | Label | Notes |
|---|---|---|
| `mode` | Mode | `interval`, `cron`, or `once`. |
| `interval_secs` | Interval (seconds) | Interval mode. The app enforces a 10-second minimum; anything lower is reset to 10. |
| `cron_expr` | Cron Expression | Cron mode. Five-part format: `minute hour day month weekday`, e.g. `0 9 * * 1-5` for weekdays at 9 AM. Supports `*`, ranges, lists and steps, month names (`JAN`) and weekday names (`MON`) in their own fields, `0` or `7` for Sunday, and macros such as `@daily`. The month must always match. If both day and weekday are restricted (neither starts with `*`), a day matches when either does, so `0 9 1 * MON` runs on the 1st and on every Monday; if either starts with `*` (including `*/2`), both must match. A value outside its field's range is rejected with an error naming the field. The app offers a few common presets as quick-fill buttons. |
| `run_at` | Run At (ISO timestamp) | Once mode. Picked in your local time in the app, stored and sent to the engine as UTC. |

**Ports:** no input. Output: Triggered.

## Core Actions

### HTTP Request

Make an HTTP request to any URL. Supports GET, HEAD, OPTIONS, POST, PUT, PATCH, DELETE, custom headers, and a body.

| Field | Label | Notes |
|---|---|---|
| `url` | URL | Required. |
| `method` | Method | Required. `GET`, `HEAD`, `OPTIONS`, `POST`, `PUT`, `PATCH`, or `DELETE`. Not case-sensitive. Any other method fails with `INVALID_METHOD`. |
| `headers` | Headers | Request headers, as an object; text, number, and boolean values are sent. Edited as JSON in **Advanced: full config**. |
| `body` | Body | Request body, for POST/PUT/PATCH. Plain text or an expression edits normally; a JSON object/array value is edited in **Advanced: full config** instead. |
| `api_key` | API Key | Resolved from Connections. |

**Ports:** In → Success, Error.

**Output:** `status`, `body`, `headers`. A response header sent more than once (such as `Set-Cookie`) appears once, with its values joined by `, `. A `HEAD` response has no body, so `body` is an empty string and the information is in `headers` (for example `content-length` or `etag`); `OPTIONS` is typically used to read the `allow` header.

### Shell Command

Run a shell command on the machine Aerini is on, and capture its stdout, stderr, and exit code.

| Field | Label | Notes |
|---|---|---|
| `command` | Command | Required. |
| `cwd` | Cwd | Working directory. |
| `env` | Env | Environment variables, as an object. Edited as JSON in **Advanced: full config**. The command inherits Aerini's own environment except variables whose names start with `AERINI_` (the server's API token and credentials); `aerini-server api` passes through any of those listed in `--allow-env-vars`. Variables set here are always passed. |
| `timeout_secs` | Timeout (seconds) | Default 30; values are kept between 1 and 86400. On timeout, or when the run is stopped, the command and every process it started are killed. On Windows, a command containing double quotes is passed to `cmd` as typed. A timeout is never retried by a retry policy, because the command may already have done part of its work. |

**Ports:** default (In → Out).

**Output:** `stdout`, `stderr`, `exit_code`, `success`, `truncated`. `stdout` and `stderr` each keep the first 10 MB; anything more is discarded and `truncated` is `true`. A command that writes more than 256 MB to one stream is stopped and fails with `OUTPUT_FLOOD`; redirect big output to a file. When the command fails, the error message shows the end of its stderr (or the end of stdout when stderr is empty) with URL passwords, `--password`/`--token`/`--passphrase` flags (with `=` or a space), curl `-u user:pass` credentials, and similar secrets masked. Masking is pattern-based: a secret passed in a flag it does not know can still appear in the failure message, in `stderr`, or in the run log.

**Gotcha:** this runs a real command on the host machine. Aerini treats Shell Command, Code (JS), and Database as "dangerous" nodes: any workflow containing one shows a confirmation dialog before its first run in a session ("This workflow contains nodes that execute code on your computer... Only run workflows from sources you trust"), and the node gets a small warning badge on the canvas. Run, Run this node, a node's Test button, and Replay in run history all ask. Your answer holds for the session only while those nodes stay as they were: changing one's settings, saved credential, type, or enabled state, or loading, importing, or restoring a version of the workflow where they differ, asks again. Moving or renaming a node does not.

### Code (JS)

Run a JavaScript snippet with a full Node.js runtime and return its result.

| Field | Label | Notes |
|---|---|---|
| `code` | Code | Required. Call `output(value)` to return a result. Has access to `input` and `context`. |
| `timeout_secs` | Timeout (seconds) | Max execution time. Default 10; values are kept between 1 and 60. On timeout, or when the run is stopped, the Node.js process and any process it started are killed. |

**Ports:** In → Out, Error.

**Output:** `result` (whatever you passed to `output()`), `stdout` (the text the code printed, such as `console.log` output), `duration_ms`, `truncated`, and `_sandbox_partial` (present and `true` on macOS and Windows when the code sandbox is active: import and permission restrictions are enforced there, but the CPU/memory limits are Linux-only and don't apply).

**Gotcha:** counted among the "dangerous" nodes (see Shell Command above); triggers the same confirmation dialog and canvas badge. `process.env` never includes variables whose names start with `AERINI_` unless `aerini-server api` lists them in `--allow-env-vars`.

Printing is safe before or after `output()`. Let the script finish on its own: if it calls `process.exit()`, `output()` is not delivered and the node fails with `NO_RESULT`. Once the script's main code finishes, the node returns its result and stops Node.js, so a timer or listener the script left running does not hold the node up or turn it into a timeout. If the operating system stops Node.js (the CPU time limit or the out-of-memory killer), the error names the signal. A failed run's error message shows only the last few KB of stderr, with URL passwords and `--password`-style secrets masked. Code that prints more than 256 MB to one stream is stopped with `OUTPUT_FLOOD`. Printed text and the result share a 10 MB limit: when the printed text is longer, only its last 10 MB is kept and `truncated` is `true`; a result too large to fit fails with `RESULT_TOO_LARGE`.

### Send Email

Send an email over SMTP, plain text or HTML, to one or more recipients.

| Field | Label | Notes |
|---|---|---|
| `smtp_host` | SMTP Host | Required, e.g. `smtp.gmail.com`. |
| `smtp_port` | SMTP Port | 587 (STARTTLS, recommended) or 465 (SSL). Default 587. A value outside 1-65535 fails with `INVALID_PORT`. |
| `from` | From | Required. Sender address. |
| `to` | To | Required. Comma-separated, or an array of addresses from an upstream node; 50 recipients max. A comma inside quotes or `<angle brackets>` does not split, so `"Doe, John" <a@b.c>` is one recipient. Anything that is neither a string nor an array of strings fails with `INVALID_TO`. |
| `subject` | Subject | Required. A missing or null value fails with `MISSING_SUBJECT`, and a value that is not text with `INVALID_SUBJECT`. An empty string is sent as an empty subject. |
| `body` | Body | Required. A missing or null value fails with `MISSING_BODY`, and a value that is not text (a number, an object) with `INVALID_BODY`; convert it to text first. An empty string is sent as an empty body. At most 10 MiB; a longer body fails with `BODY_TOO_LARGE`. |
| `html` | HTML | Send as HTML instead of plain text. Default off. |
| `username` | Username | SMTP username, usually your email address. Set together with Password, or leave both empty for an unauthenticated relay. A value that is not text fails with `INVALID_CREDENTIALS` instead of being sent without a login. |
| `password` | Password | Resolved from Connections. |

**Ports:** default (In → Out).

**Output:** `sent`.

**Gotcha:** Send Email is retried (when a retry policy is on) only when the server cannot have received the message: a connection that could not be made or dropped, a timeout, a login that failed temporarily, or a temporary `4xx` reply to the sender, a recipient or `DATA` (a greylisting `451`, for example). The send is tracked step by step, so it knows whether the message body was sent. A permanent refusal (`550`, `535`) fails with `SMTP_ERROR` and is not retried. After the body is sent, a temporary `4xx` reply also fails without a retry, and a connection that drops or times out then fails with `SMTP_DELIVERY_UNCERTAIN`: the email may or may not have been delivered, so check before sending it again. Each step before the body must be answered within 30 seconds, and connecting, logging in and setting up the message together within 60 seconds (a silent or slow server is a recoverable `SMTP_ERROR`); the body and the server's final reply get 120 seconds, after which the send is stopped with `SMTP_DELIVERY_UNCERTAIN`. If the host has several addresses, the next is tried when one cannot be connected.

### Desktop Notification

Show a desktop notification on the machine running the workflow, while it runs.

| Field | Label | Notes |
|---|---|---|
| `title` | Title | Required text; a title that is not text fails with `INVALID_TITLE`. On Linux `<`, `>` and `&` are escaped, as in the body. |
| `body` | Body | Optional notification text; a body that is not text fails with `INVALID_BODY`. On Linux Aerini asks the notification daemon whether it reads markup in the body; if it does, or if it cannot be asked, `<`, `>` and `&` are escaped so they show as typed, and if it does not, the text is sent as it is. |
| `urgency` | Urgency | `low`, `normal`, or `critical`. Applied on Linux only (the desktop app hides this field on other systems), but any other value fails with `INVALID_URGENCY` on every platform. Default `normal`. |

**Ports:** default (In → Out).

**Output:** `sent`, plus the `title` and `body` that were shown, so the text stays readable in Results and History after the notification disappears.

**Gotcha:** the notifier (`notify-send`, `osascript`, or PowerShell on Windows) is stopped if it has not finished after 15 seconds, and the failure (`NOTIFY_ERROR`) includes whatever it printed to stderr, such as a missing notification daemon. On Windows, Aerini first adds a per-user registry key, `HKCU\Software\Classes\AppUserModelId\Aerini`, with the display name `Aerini`, because Windows shows a notification only for an application it knows. A notification that fails is never retried.

### Database

Run SQL against SQLite, PostgreSQL, or MySQL, or key-value operations against Redis.

| Field | Label | Notes |
|---|---|---|
| `db_type` | Db Type | `sqlite`, `postgres`, `mysql`, or `redis`. Default `sqlite`. Any other value fails with `INVALID_CONFIG`. |
| `db_path` | Database Path | SQLite only. Absolute path ending in `.db`, `.sqlite`, or `.sqlite3`. A missing file is created, and any file the app can write is switched to WAL mode when opened, so this node can open any SQLite file your user account can reach (a browser profile's database, for example). The only limit is the file sandbox folder a host sets, if any. |
| `connection_url` | Connection URL | Postgres/MySQL/Redis, e.g. `postgres://user@host/db`. A password written in the URL still works, but Password keeps it out of the workflow file. A Postgres URL with no password sends none: the `PGPASSWORD` environment variable and `~/.pgpass` are not read, so a server that asks for a password rejects the connection until you set Password. MySQL needs TLS for `caching_sha2_password` full authentication: with `ssl-mode=DISABLED` or a server that has no TLS the connection fails with "RSA auth backend disabled". The default `ssl-mode=PREFERRED` uses TLS when the server offers it. |
| `password` | Password | Postgres/MySQL/Redis. Select a saved credential; it replaces any password in Connection URL. |
| `query` | Query | SQL query, using `?` for parameters. Not used for Redis. On Postgres every `?` outside a string, quoted name, comment or `$$` block is a parameter, so write the JSON key operators `?`, `?\|` and `?&` as `jsonb_exists()`, `jsonb_exists_any()` and `jsonb_exists_all()`. |
| `params` | Params | JSON array of values for the query's `?` placeholders, e.g. `[42, "Alice"]`. Text that is not a JSON array fails with `INVALID_PARAMS`; blank means none. |
| `operation` | Operation | SQL: `query` (SELECT) or `execute` (INSERT/UPDATE/DELETE, with `RETURNING` if you want the rows back). Redis: `get`, `set`, `del`, `lpush`, `rpush`, `lpop`, `rpop`, `hget`, `hset`. |
| `key` | Key | Redis: key to operate on. |
| `value` | Value | Redis: value for `set`, `lpush`, `rpush`, `hset`. |
| `field` | Field | Redis: hash field name for `hget`/`hset`. |
| `expire` | Expire | Redis `set`: optional TTL in seconds. |
| `allow_raw_sql` | Allow Raw SQL | SQL only. Default off: a query with single-quoted string literals (double-quoted on MySQL) is refused, so values go through `?` and Params. Only an admin caller on a server can turn it on; the desktop app ignores it. |
| `allow_local` | Allow Local | Postgres/MySQL/Redis only. Default off: connections to localhost, `127.0.0.1`, and private network ranges are blocked. Only turn this on for a database you're intentionally running yourself on this machine or LAN. The check covers the host the driver will actually dial, so `?host=`, `?hostaddr=` and `?port=` in a Postgres URL are judged too, and Unix sockets (`?socket=` on MySQL, a `/` host on Postgres) are refused. |

**Ports:** In → Out, Error.

**Output (SQL):** `rows`, `rows_affected`, `last_insert_id` (SQLite and MySQL populate this; Postgres returns 0, use `RETURNING` instead), `columns`. Execute returns the rows of a `RETURNING` clause in `rows` (Postgres, SQLite 3.35+, MariaDB 10.5+). A Query returns at most 100,000 rows or about 32 MiB of data and fails past either with `ROW_LIMIT_EXCEEDED`. The message says what to do: add a `LIMIT`, read the rows in pages across runs (`LIMIT` with `OFFSET`, or a key range), aggregate in SQL, or select fewer columns. The 32 MiB cap is fixed and has no setting. An Execute over either limit has already written, so it keeps what fits, drops the rest, sets `truncated` to `true` and logs `RESULT_TRUNCATED`. Postgres and MySQL decode integers, floats, booleans and text, plus these: NUMERIC/DECIMAL as an exact string (`"12345.6700"`, so no digits are lost), dates and times as ISO 8601 strings (`"2024-02-29"`, `"2024-02-29T13:14:15.5"`; Postgres `TIMESTAMPTZ` in UTC with a trailing `Z`; `"infinity"` and `"-infinity"` kept; a MySQL `TIME` can be negative or past 24 hours), UUID as a string, JSON and JSONB as the parsed value, and Postgres enums as their label. Any other column type (binary, arrays, intervals, `TIMETZ`, ranges) comes back as a placeholder string naming the type, with a log line, so cast it to text in the query (`price::text`, `CAST(price AS CHAR)`). `NaN` and infinite floats come back as the strings `"NaN"`, `"Infinity"` and `"-Infinity"`, since JSON has no such numbers. Two result shapes lose data without failing, so each writes a log line: columns that share a name (`DUPLICATE_COLUMN`; each row keeps only the last one, so name them with `AS`) and integers beyond 2^53 (`PRECISION`; JavaScript rounds them, so cast the column to text).

**Output (Redis):** `value`, `ok`, `deleted`, `list_length`. `get` and `hget` fail with `VALUE_TOO_LARGE` for a value over 32 MiB (they check its length first, so `hget` needs Redis 3.2 or later); `lpop` and `rpop` return the whole element. Key, Field and Value take a string, number or true/false; an array or object fails with `INVALID_VALUE` (or `INVALID_KEY`, `INVALID_FIELD`), so convert it to a JSON string first.

**Gotcha:** the `query` field flatly rejects `{{...}}` expressions and fails the node instead of running. Values are inserted directly into the SQL string, so a numeric injection (`1 OR 1=1`) produces no quotes and can't be sanitized by pattern-matching. Use `?` placeholders in `query` and put the dynamic values in `params` instead, e.g. `query: "SELECT * FROM t WHERE id = ?"` with `params: ["{{HTTP Request.output.id}}"]`.

**Gotcha:** the Query operation refuses anything it cannot prove is read-only, and also `INTO` (`SELECT ... INTO` creates a table or writes a file), a second statement after `;`, `$tag$` dollar quotes, `#` comments, `--` without a following space, MySQL `/*! */` comments, nested `/* */` comments, and a backslash inside a quoted literal, because the databases read these differently. It is a guard against mistakes, not a sandbox: a `SELECT` can still call functions with side effects, so connect with a read-only database role when the query text comes from untrusted data. On SQLite, Execute refuses `ATTACH`, `DETACH` and `VACUUM INTO`, which would reach files outside Database Path. Redis `set`, `hset`, `lpush` and `rpush` need a Value (an empty string stores an empty value); push and pop operations are not retried after a dropped connection, since the first attempt may already have run.

**Gotcha:** counted among the "dangerous" nodes (see Shell Command above); triggers the same confirmation dialog and canvas badge.

## Files & Storage

### File

Read, write, or delete a file at a path on the host machine.

| Field | Label | Notes |
|---|---|---|
| `operation` | Operation | Required. `read`, `write`, `append`, `delete`, or `exists`. |
| `path` | Path | Required. Absolute or relative. |
| `content` | Content | Required for `write`/`append`. Use an empty string for an empty file; a missing value is an error, so a forgotten field cannot empty a file. Numbers and true/false are written as text. |
| `encoding` | Encoding | `utf8` or `base64`. Default `utf8`. With `utf8`, reading a file that is not valid UTF-8 fails with `NOT_UTF8` instead of returning damaged text; use `base64` for binary files. |

**Ports:** default (In → Out).

**Output:** `content`, `exists`, `bytes`, `path`.

`read` takes regular files up to 50 MiB as text, and up to 7.5 MiB with `base64` so that the encoded result stays within the 10 MiB that Collect Files and the other file nodes accept (`FILE_TOO_LARGE` above the limit, `NOT_A_FILE` for a directory or device). `exists` answers `false` only when the file is missing; if the check itself fails (for example, permission denied on a parent folder) the node fails with `READ_ERR` instead. `write` replaces the file in place, so a crash or a full disk part-way through can leave a short file.

On a server with `--file-sandbox-dir`, every path must stay inside that directory: a symlink is followed only when its target is inside too, a link that points nowhere is refused, and `delete` on a symlink removes the link, not its target. The check runs before the file is opened, so it does not stop another process that can create files inside the directory from swapping a folder for a symlink in between. Save to Folder and the SQLite option of Database use the same check and have the same limit.

**Gotcha:** File is not a "dangerous" node, so it runs without a confirmation dialog. Without a sandbox directory it can reach every path your user account can, including shell start-up files and autostart entries. Check the File nodes of a workflow you did not write before running it.

### Save to Folder

Save one or more files to a folder on disk, optionally split across subfolders.

| Field | Label | Notes |
|---|---|---|
| `folder_path` | Destination Folder | Set via a folder-picker button in the config panel, not a plain text field. |
| `overwrite` | Overwrite existing files | Checkbox. When off, a file with the same name is kept and the incoming one is skipped. Default on. A value that is set but is not `true` or `false` fails with `INVALID_CONFIG`. |
| `filename_prefix` | Filename Prefix | Optional, prepended to every saved filename. Capped at 50 characters; a longer literal value is truncated in the field itself, and a longer `{{...}}`-resolved value is truncated at save time since the cap can't be enforced until the expression resolves. |
| Subfolders | Subfolders | Not a config field so much as a port builder: each subfolder you add in the config panel becomes its own input port, labeled with that subfolder's name. Connect a node that outputs a files array (Image Generation, Collect Files, S3 Storage) to route its files into that specific subfolder. |

**Ports:** dynamic. One input port per configured subfolder (each accepting files), or a single generic "In" port if no subfolders are configured. Output: Out.

**Output:** `saved`, `count`, `folder`, `skipped` (files not written because `overwrite` was off and a same-named file existed), `errors`.

Files whose names collide within one run are kept apart as `name.ext`, `name_2.ext`, `name_3.ext` (names compare without regard to case), so a later file never silently replaces an earlier one; a file with no name is saved as `file.bin`. `data` may be a `data:` URI and may contain line breaks. If no file is written and none is skipped, the node fails with `SAVE_FAILED`; a run where some files fail still succeeds and lists them in `errors`. With `--file-sandbox-dir`, the folder and every subfolder must resolve inside the sandbox. Without it the node writes wherever your user account can, with no confirmation dialog, so check the destination in a workflow you did not write.

### S3 Storage

Upload, download, list, or delete objects in an S3-compatible object store: AWS S3, Cloudflare R2, or MinIO.

| Field | Label | Notes |
|---|---|---|
| `operation` | Operation | `upload`, `download`, `list`, `delete`, or `presign_url`. |
| `provider` | Provider | `aws`, `r2`, or `minio`, in any letter case. Default `aws` when blank. Any other value fails with `UNKNOWN_PROVIDER`, which lists the valid ones. |
| `access_key_id` | Access Key ID | |
| `secret_access_key` | Secret Access Key | Pick a saved credential or type it directly. |
| `region` | Region | AWS region, e.g. `us-east-1` (default). For R2, use `auto`. Ignored for MinIO, use Endpoint instead. |
| `endpoint` | Endpoint | Custom endpoint URL. Required for R2 (`https://ACCOUNT_ID.r2.cloudflarestorage.com`) and MinIO (`http://host:9000`). Must be empty for AWS: a value there fails with `ENDPOINT_NOT_SUPPORTED`. |
| `bucket` | Bucket | Required for most operations. |
| `key` | Key | Object key/path. Required for `upload`, `download`, `delete`, `presign_url`. |
| `content` | Content | Content to upload, as text or base64 depending on Content Encoding. |
| `content_encoding` | Content Encoding | `text` or `base64`, in any letter case. Default `text` when blank. Base64 content may be a `data:` URI and may contain line breaks. Any other value fails with `UNKNOWN_CONTENT_ENCODING`. |
| `content_type` | Content Type | MIME type for upload. Default `application/octet-stream`. With `presign_url` and `PUT` it is signed into the URL, so the uploader must send the same `Content-Type`; `presign_url` with `GET` and a Content Type fails with `PRESIGN_PUT_ONLY`. |
| `prefix` | Prefix | Key prefix filter for `list`. Empty string lists everything. |
| `delimiter` | Delimiter | `list` only. Usually `/`. Keys that share the text between the Prefix and the next delimiter are returned once, in `common_prefixes`, like folders; only the keys directly under the Prefix are in `objects`. Empty lists every key. |
| `max_objects` | Max Objects | `list` only. Most entries to return, a whole number from 1 to 10000. Default 10000. Anything else fails with `INVALID_CONFIG`. |
| `content_length` | Content Length | `presign_url` with `PUT` only. The exact upload size in bytes, up to 5 GiB; it is signed into the URL, so an upload of another size is refused by S3. With `GET` it fails with `PRESIGN_PUT_ONLY`. |
| `method` | Method | `GET` or `PUT` (any letter case), for `presign_url`. `GET` (default when blank) gives a download link, `PUT` an upload link. Any other value fails with `UNKNOWN_METHOD`. |
| `expiry_secs` | Expiry Secs | Presigned URL lifetime. Default 3600, maximum 604800 (7 days). |

**Ports:** In → Out, Error.

**Output:** `key`, `size`, `content_type` (upload only), `content` (download only, base64-encoded), `content_encoding` (always `base64` for a download), `objects` (list only, array of `{key, size, last_modified}`), `prefix`, `count` (list only), `truncated` and `max_objects` (list only), `deleted`, `common_prefixes` (list only, array of strings, empty without a Delimiter), `url` (presign_url only), `method` (presign_url only), `headers` (presign_url only), `expires_in`.

`list` follows S3's continuation tokens and returns at most Max Objects entries (10,000 by default); `max_objects` in the output is the limit that applied, and `count` is the number of objects returned. Objects and common prefixes count together toward the limit. When more match, `truncated` is `true`; narrow the Prefix or raise Max Objects to see the rest.

`headers` on a presigned URL is an object of header names and values the request must send exactly as given (for a `PUT` with Content Type or Content Length set, these headers); it is empty otherwise. Send them with the request or S3 rejects the signature. A failure shows S3's own error code and message, for example `NoSuchBucket: The specified bucket does not exist`; with no reply from the server it shows the connection error instead, and a download that breaks off partway shows what interrupted it. Error text is cut at 500 characters.

### Social Upload

Upload video or image content to YouTube, Instagram, or TikTok.

| Field | Label | Notes |
|---|---|---|
| `files` | Files | Required. Media files array, typically wired from an upstream node. Each entry needs `data`. For Instagram, `data` is a public `http(s)` URL instead of base64 (see below). |
| `platform` | Platform | Required. `youtube`, `instagram`, or `tiktok`. |
| `title` | Title | Required. YouTube: up to 100 characters, no `<` or `>`. TikTok and Instagram: the start of the caption. |
| `description` | Description | Optional. YouTube: up to 5,000 bytes, no `<` or `>`. TikTok and Instagram: added after the title, with a blank line between. |
| `tags` | Tags | Comma-separated. YouTube only; empty entries are dropped. |
| `privacy` | Privacy | Default `private`. YouTube: `public`, `private`, or `unlisted`. TikTok: `public_to_everyone`, `mutual_follow_friends`, `follower_of_creator`, or `self_only`. Any other value fails the node (it is never silently made private). Instagram ignores it. |
| `client_id` | Client ID | OAuth client ID. Typed directly into the node. |
| `client_secret` | Client Secret | OAuth client secret. Pick a saved credential or type it directly. |

**Ports:** default (In → Out).

**Checked before sign-in:** platform, title, privacy, client ID and secret, caption and title lengths, and every file entry (a missing `data`, a non-URL for Instagram, a file type TikTok cannot take). A problem there fails the node at once, without opening a browser.

**Sign-in:** when no usable sign-in is stored, the node opens the default browser and waits 60 seconds for the redirect to `http://127.0.0.1:42069/callback`. Tokens are kept in the OS keychain; if the keychain cannot be read the node fails with `OAUTH_KEYCHAIN_ERROR`. If port 42069 cannot be used, another port is chosen, except for Instagram, which fails because it accepts only the registered address. YouTube and TikTok sign-ins use PKCE. A stored sign-in is dropped when the provider says the grant is no longer valid, not for a wrong client secret or a network failure.

**Instagram:** Instagram fetches the media itself, so each file's `data` must be a publicly reachable `http(s)` URL. Aerini creates a media container (an image, or a Reel for a video), waits for Instagram to process it (up to 2 minutes for an image, 10 for a video), then publishes it. The type comes from `mime_type`, or from the URL's extension when the type is generic. Only professional (Business or Creator) accounts can publish.

**TikTok:** accepts `video/mp4`, `video/quicktime` and `video/webm` (or a `.mp4`, `.mov` or `.webm` name when `mime_type` is generic), up to 4 GB. After the upload Aerini checks TikTok's status for up to 90 seconds so a processing failure is reported; a post still processing then returns `status: "processing"`. An app that has not passed TikTok's audit can only post `self_only`; TikTok's refusal is reported as `TIKTOK_APP_UNAUDITED`.

**YouTube:** uploads with the resumable protocol in one request, so large files are supported; the time allowed grows with the file size (at least 128 KiB/s is assumed, 2 minutes to 12 hours).

**Errors:** a provider's own reason is included in every error message (for example `invalid_param: ...`). A `401` discards the stored sign-in, so the next run signs in again. If no file was uploaded the node fails (code shared by all files, or `UPLOAD_FAILED`; only an all-`RATE_LIMITED` failure is retryable). If some files uploaded and others failed, the node succeeds and lists the failures in `errors`, because the uploaded posts cannot be undone and a retry would duplicate them.

**Output:** `uploaded` (each with `filename`, `platform_id`, `url` (`null` for TikTok, or when Instagram gives no link) and `status`), `count`, `failed`, `platform`, `errors`.

## Integrations

A `429 Too Many Requests` from a provider fails the node with the retryable code `RATE_LIMITED` instead of the node's own error code, so a retry policy can try again. GitHub reports its rate limits as a `403` as well; a `403` that GitHub marks as a rate limit (an `x-ratelimit-remaining` of 0, a `retry-after` header, or a message that names the limit) is treated the same way. Any other `403` is a plain `GITHUB_ERROR`. For the nodes listed under **Retries** above, a `502`, `503` or `504` fails with the retryable code `UPSTREAM_UNAVAILABLE` the same way. Provider response bodies are read up to 10 MB, and a Discord or SendGrid error shows at most the first 1 KiB of the provider's reply.

### Slack

Post a message to a Slack channel via `chat.postMessage`, using a bot token.

| Field | Label | Notes |
|---|---|---|
| `channel` | Channel | Required. Channel ID or name, e.g. `C1234567890` or `#general`. |
| `text` | Text | Required. |
| `api_key` | API Key | Slack Bot Token (`xoxb-...`). Resolved from Connections. |

**Ports:** default (In → Out).

**Output:** `ok`, `ts` (message timestamp), `channel`.

**Gotcha:** Text over 40,000 characters fails with `TEXT_TOO_LONG`, because Slack would cut it short. A `missing_scope` failure names the scopes Slack reports, for example `missing_scope (needed: chat:write; provided: channels:read)`.

### Discord

Send a text message to a Discord channel via a webhook URL.

| Field | Label | Notes |
|---|---|---|
| `webhook_url` | Webhook URL | Required. `https://discord.com/api/webhooks/...`. |
| `content` | Content | Required. Maximum 2000 characters. |
| `username` | Username | Optional, overrides the webhook's display name for this message only. |
| `allow_everyone_mentions` | Allow @everyone mentions | Optional, default off. When on, `@everyone` and `@here` in Content ping the channel, if the webhook's channel permissions allow it. |

**Ports:** default (In → Out).

**Output:** `sent`.

**Gotcha:** the Webhook URL must be exactly `https://discord.com/api/webhooks/<id>/<token>` (or `discordapp.com`, optionally with an API version such as `/api/v10/`); surrounding spaces are ignored, and a URL with another host, a port, a login, extra path segments or `..` fails with `INVALID_WEBHOOK_URL`. `@everyone` and `@here` in Content do not ping anyone unless **Allow @everyone mentions** is on; `<@user>` and `<@&role>` mentions still do.

### GitHub

Create an issue or add a comment via the GitHub API.

| Field | Label | Notes |
|---|---|---|
| `action` | Action | Required. `create_issue` or `add_comment`. |
| `owner` | Owner | Required. Repository owner, user or org: up to 39 letters, digits, hyphens or underscores. Anything else fails with `INVALID_OWNER`. |
| `repo` | Repo | Required. Up to 100 letters, digits, `-`, `_` or `.`, and not `.` or `..`. Anything else fails with `INVALID_REPO`. |
| `title` | Title | Required for `create_issue`. |
| `body` | Body | Issue body or comment text. |
| `issue_number` | Issue Number | Required for `add_comment`. A positive integer. |
| `api_key` | API Key | GitHub personal access token. Resolved from Connections. |

**Ports:** default (In → Out).

**Output:** `number`, `html_url`, `id`, `state`.

**Gotcha:** only `create_issue` and `add_comment` are implemented. Pull requests and repository file edits aren't available through this node yet.

### Google Sheets

Read from or write to a spreadsheet via the Sheets API.

| Field | Label | Notes |
|---|---|---|
| `action` | Action | Required. `append_row` or `get_values`. |
| `spreadsheet_id` | Spreadsheet ID | Required. From the sheet's URL (the part after `/spreadsheets/d/`). The full `https://docs.google.com/spreadsheets/d/...` address also works. Anything else fails with `INVALID_SPREADSHEET_ID`. |
| `range` | Range | Required. A1 notation, e.g. `Sheet1!A1:D1`. |
| `value_input` | Value Input | Optional, `append_row` only. `RAW` (default) or `USER_ENTERED`; see below. |
| `values` | Values | Required for `append_row`. Rows of cells as JSON text, e.g. `[["a","b"],["c","d"]]`; an expression that resolves to JSON text works too. A cell is text, a number, `true`/`false` or `null`. |
| `client_id` | Client ID | Google OAuth client ID. Enables automatic token refresh; recommended. Entered directly on this node; not offered as a saved-credential picker field. |
| `client_secret` | Client Secret | Google OAuth client secret. Pick a saved credential or type it directly. |
| `api_key` | API Key | A pasted OAuth 2.0 access token instead of client ID/secret. Does not auto-refresh and expires after about an hour. Only used when Client ID/Secret aren't set. |

**Ports:** default (In → Out).

**Sign-in:** with a Client ID and Client Secret, the first run opens the browser and works as described under Social Upload, including the keychain and PKCE.

**Output:** `values` (from `get_values`; an empty list when the range holds no data), `updatedRange`, `updatedRows`, `updatedColumns`, `updatedCells`. If Google returns no update summary for an append, the output is Google's whole reply instead.

**Gotchas:**
- Everything is checked before the Google sign-in opens: an unknown action, a missing or malformed Spreadsheet ID or Range, and Values that are not rows fail straight away. Values that are not valid JSON fail with `INVALID_VALUES_JSON`; a flat list such as `["a","b"]`, an empty list, an empty row or a cell that is a list or object fails with `INVALID_VALUES_SHAPE`; unset Values fails with `MISSING_VALUES`. None of these are retried.
- By default values are written as typed (`valueInputOption=RAW`): text such as `2026-01-05` or `1,5` stays text and is not turned into a date or number, and a formula (`=SUM(A1:A2)`) is stored as text. Set **Value Input** (`value_input`) to `USER_ENTERED` to have Sheets parse values as if typed in the sheet: formulas run and dates and numbers are converted. Do not use `USER_ENTERED` with data you do not control: a value that starts with `=` becomes a formula. `get_values` ignores the setting; any other value fails with `INVALID_CONFIG`.
- `append_row` asks Google to insert new rows (`insertDataOption=INSERT_ROWS`) after the last row of the table found in the range, so existing rows below it are pushed down, never written over.
- A `401` from Google deletes the stored sign-in for the Client ID, so the next run signs in again. A pasted API Key has nothing stored and is not affected.

### Notion

Create or update pages and database entries.

| Field | Label | Notes |
|---|---|---|
| `action` | Action | Required. `create_page` or `update_page`. |
| `database_id` | Database ID | For `create_page`: this or Data Source ID. A 32-character Notion ID, with or without dashes, or a link to the database. The link can be on any host, including a custom domain; the node only reads the ID from it and never opens it. The last path part must be the ID or end in `-` plus the ID, and `?v=...` and `#...` are ignored. A link with a user name (`https://user@host/...`) or any other shape fails with `INVALID_DATABASE_ID`. |
| `data_source_id` | Data Source ID | `create_page` only, for a database with several data sources: the ID of the data source to add the page to. Use it instead of Database ID; setting both fails with `PARENT_CONFLICT`. A value that is not a 32-character Notion ID fails with `INVALID_DATA_SOURCE_ID`. This call is sent with Notion API version `2025-09-03`, as Notion's upgrade guide directs for this parent; every other call stays on `2022-06-28`. |
| `page_id` | Page ID | Required for `update_page`. A 32-character Notion ID, with or without dashes. Anything else fails with `INVALID_PAGE_ID`. |
| `title` | Title | Page title, written to the title property named in Title Property. |
| `title_property` | Title Property | Name of the database's title property. Default `Name`. Set it when the database calls its title column something else (`Task`, `Title`); with the wrong name Notion refuses the request. |
| `properties` | Properties | Additional Notion page properties, as a JSON object in JSON text, e.g. `{"Status": {"select": {"name": "Done"}}}`; an expression that resolves to JSON text works too. |
| `api_key` | API Key | Notion integration token (`secret_...`). Resolved from Connections. |

**Ports:** default (In → Out).

**Output:** `id`, `url`, `object`, `archived`.

**Gotchas:**
- Properties that are not valid JSON fail with `INVALID_PROPERTIES_JSON`, and JSON that is not an object (a list, a number, `null`) fails with `INVALID_PROPERTIES_SHAPE`. Neither is retried, and a Properties value is never dropped silently. A blank Properties means none.
- Set the title in one place. If Title is set and Properties also holds a title property (or any value under the Title Property name), the node fails with `TITLE_CONFLICT` instead of sending two.
- `update_page` with no Title and no properties to change fails with `NOTHING_TO_UPDATE`.
- The node cannot tell a database ID from a page ID, or a database link from a page link, because they look the same. A page ID in Database ID passes the check and Notion refuses the request; the failure is `NOTION_ERROR` with Notion's own message. Open the database as a full page and copy its link or ID from there.

### Telegram

Send a text message to a Telegram chat or channel via a bot.

| Field | Label | Notes |
|---|---|---|
| `chat_id` | Chat ID | Required. Numeric chat ID or `@channelname`. |
| `text` | Text | Required. |
| `parse_mode` | Parse Mode | Optional formatting: none, `Markdown`, or `HTML`. |
| `api_key` | API Key | Bot token from @BotFather. Resolved from Connections. |

**Ports:** default (In → Out).

**Output:** `message_id`, `chat`, `text`, `date`.

### SendGrid

Send a plain-text transactional email via the SendGrid API.

| Field | Label | Notes |
|---|---|---|
| `to_email` | To Email | Required. One address, or several separated by commas or semicolons (up to 1000, duplicates sent once). Each recipient gets a separate copy and cannot see the others. |
| `from_email` | From Email | Required. Must be a verified sender in SendGrid. |
| `from_name` | From Name | Optional display name shown to recipients, up to 200 characters, no line breaks. Fails with `INVALID_FROM_NAME` otherwise. |
| `subject` | Subject | Required. |
| `body` | Body | Required. Plain text; an empty body fails with `MISSING_BODY`. |
| `api_key` | API Key | SendGrid API key (`SG....`). Resolved from Connections. |

**Ports:** default (In → Out).

**Output:** `sent`, `message_id`.

**Gotcha:** every address is checked before anything is sent. A bad address fails with `INVALID_TO_EMAIL` or `INVALID_FROM_EMAIL` (write bare addresses, not `Name <address>`; put a sender name in **From Name**), and more than 1000 recipients fails with `TOO_MANY_RECIPIENTS`.

### Stripe

Create a Stripe PaymentIntent.

| Field | Label | Notes |
|---|---|---|
| `action` | Action | Required. Only `create_payment_intent` is supported right now. |
| `amount` | Amount | In the smallest currency unit, e.g. `1000` for $10.00 USD. |
| `currency` | Currency | Three-letter lowercase ISO code, e.g. `usd`. |
| `description` | Description | Optional. |
| `api_key` | API Key | Stripe secret key (`sk_live_...` or `sk_test_...`). Resolved from Connections. |
| `idempotency_key` | Idempotency Key | Optional. Identifies this specific charge (e.g. an order ID) so a retry or re-run doesn't create a duplicate PaymentIntent. If left blank, one is derived automatically from this run and the resolved amount, currency, and description. |

**Ports:** default (In → Out).

**Output:** `id` (`pi_...`), `client_secret`, `status`, `amount`, `currency`.

## AI

### AI Prompt

Send a prompt to an AI model, Claude, GPT, Gemini, or a local Ollama model, and get a reply back.

| Field | Label | Notes |
|---|---|---|
| `prompt` | Prompt | Required, unless the node has at least one readable attachment (for example a file-only Chat message), in which case a default instruction stands in for the missing text. |
| `system` | System | System/persona instructions. |
| `model` | Model | Model name, e.g. `gpt-5.6`, `claude-sonnet-5-5`, `gemini-3.8-flash`, `llama3`. Blank uses the provider's default (`gpt-5.6` for OpenAI, `claude-sonnet-5` for Anthropic, `gemini-3.6-flash` for Gemini; `local` has none and needs a name). A **Fetch Models** button queries the provider's `/models` endpoint and offers a dropdown; typing a name directly always still works if the fetch fails or the provider doesn't support it. On the desktop app, with Provider `local` pointed at an Ollama server, **Pull model** and **Delete model** buttons appear under it too ([Local Models](local-models.md#pulling-and-deleting-models)). |
| `provider` | Provider | `auto`, `openai`, `anthropic`, `gemini`, or `local`. `auto` detects from Base URL, including local servers such as Ollama. Any other value fails with `INVALID_PROVIDER`. |
| `base_url` | Base URL | API base URL. Leave blank for OpenAI. Loopback and private-network addresses are allowed here specifically, for local models like Ollama. See [Local Models](local-models.md) for how to point this at one. Public hosts work too, and the API key goes to whichever host you enter, so only enter a Base URL you trust. |
| `api_key` | API Key | Resolved from Connections. |
| `temperature` | Temperature | 0.0 (precise) to 2.0 (creative). Default 0.7. A value outside that range fails with `INVALID_CONFIG`. Claude accepts 0.0 to 1.0, so higher values are sent as 1.0. Models that take no temperature (OpenAI's GPT-5 and reasoning models, newer Claude models) refuse it, and the node then repeats the call once without it and says so in the log. |
| `max_tokens` | Max Tokens | Default 2048; 0 fails with `INVALID_CONFIG`. The real ceiling is whatever the provider/model you picked allows, not this field. Reasoning models count their thinking against it, so a reply can come back empty: the node then fails with `OUTPUT_TRUNCATED`; raise Max Tokens. |
| `rate_limit_rpm` | Rate Limit (RPM) | Waits 60 ÷ RPM seconds before each call (`1` adds a minute). It is a pause per node run, not a shared limit: loop iterations and parallel branches are not paced against each other. 0 = no pause. Cancelling the run ends the pause and the call. |
| `timeout_secs` | Timeout (seconds) | How long to wait for the model's reply. Default 3600 (1 hour), range 10 to 86400. A reply that takes longer fails the node with `TIMEOUT`, which is not retried, even with a retry policy. Raise it for slow local models. The reply is not streamed, so on a network that drops idle connections a very long call can fail with `NETWORK_ERROR` before the provider answers; keep Max Tokens modest for such calls. |

**Ports:** In → Success, Error. A second, "Files" input port accepts a files array wired from an upstream node (Image Generation, Collect Files, Text to File, or AI Memory's remembered files), merged with any static attachments configured on the node itself.

**Output:** `content`, `model`, `provider`, `input_tokens`, `output_tokens` (for Gemini, thinking tokens are included). A reply the provider refuses to write fails with `REFUSED`; a Gemini prompt that is blocked, or a reply with no text, fails with `GEMINI_NO_CONTENT`.

### AI Agent

Give an AI model a goal and a set of tool definitions. The node makes one model call and returns its answer, or the tools it asks for. It does not run tools itself: the nodes you wire after it do the work (for example a Switch on `tool_calls.0.tool`), so you stay in control of what actually runs and nothing is made up for the model to continue on.

| Field | Label | Notes |
|---|---|---|
| `goal` | Goal | Required, unless the node has at least one readable attachment (for example a file-only Chat message), in which case a default instruction stands in for the missing text. What the agent should accomplish. Be specific and state constraints. |
| `system` | System | System instructions for the agent's persona and behavior. |
| `tools` | Tools | JSON array of tool definitions, each `{name, description, parameters}` (the OpenAI `{type, function}` form is accepted too). In the desktop app the field is a form: one card per tool with a name, a description and typed parameters (string, number, integer or boolean, each with a description, a Required box and, for a string, a list of allowed values), and it shows the Switch settings that route each tool by name. The form saves the same JSON, with each tool's `parameters` as a closed object (`additionalProperties` set to `false`), which Strict Tools needs. **Edit as JSON** switches to the raw text at any time. A list the form cannot show as written (text that is not a JSON array, nested parameters, `input_schema`, the OpenAI form) opens as raw JSON and is never rewritten for you. Sent to every provider. Anthropic's `input_schema` is accepted as another spelling of `parameters`. Two tools with the same name, text that is not a JSON array of named tools, or, for Anthropic, a name that is not 1 to 64 letters, digits, underscores or hyphens (or `parameters` that is not an object schema), fails the node with `INVALID_TOOLS` before any request is sent. An OpenAI-compatible or local server that refuses the request because the model has no tool support (Ollama answers HTTP 400 "does not support tools") fails the node with `TOOLS_NOT_SUPPORTED`; the node does not retry without the tools. |
| `context` | Context | Extra context to hand the agent, e.g. from earlier nodes or variables. |
| `messages` | Messages | Off by default. An earlier conversation to continue, as JSON: either a list of `{role, content}` turns where `role` is `user` or `assistant` (AI Memory's `messages` output fits as it is), or the `messages` output of an earlier AI Agent run, passed in unchanged. Goal is then sent as the next user turn. A turn with no text is dropped and noted in `reasoning`. Any other role, `system` and `developer` included, fails the node with `INVALID_MESSAGES` naming the entry, so a webhook body wired here cannot add instructions; they come only from System. An AI Memory session that holds `system` messages therefore fails; keep those out of what you wire in. A transcript must come from the same provider (`MESSAGES_PROVIDER_MISMATCH`), and more than 4 MiB fails with `MESSAGES_TOO_LARGE`. Keep Provider, Model, System and Tools the same from turn to turn: Anthropic ties its thinking blocks to the model and the conversation before them, and refuses or drops them otherwise. |
| `tool_results` | Tool Results | Needs Messages from an AI Agent run that asked for tools. A JSON array of `{id, tool, content, is_error}`, one per tool request, matched by `id` (Gemini can send no ids; the result is then matched by `tool` name, in order). `content` may be text or any JSON, which is sent as compact text; a result over 64 KiB is cut and ends with `…[truncated N bytes]`, noted in `reasoning`. Every request must be answered exactly once, or the node fails with `TOOL_RESULTS_MISMATCH` listing the missing, unknown and repeated ids, as it does when the conversation does not end with a tool request. `tool_results` without Messages fails with `INVALID_MESSAGES`. Goal and Context are not sent again, and neither are files. `is_error` is sent as an error flag to Anthropic and Gemini, and as an `Error:` prefix to OpenAI-compatible servers, which have none. An empty array counts as absent. |
| `return_messages` | Return Messages | Off by default. On, the output's `messages` holds the conversation so far, so a later AI Agent node can continue it. Off by default because the transcript can hold the model's reasoning and every file sent, and grows each turn. |
| `tool_choice` | Tool Choice | `auto` (default): the model decides whether to ask for a tool. `required`: it must ask for at least one. `none`: it answers in text only, even with tools declared. Anthropic's current models accept only `auto` and `none`, so `required` with Anthropic fails the node with `INVALID_TOOL_CONTROLS`, as does `required` with no tools. A server that ignores `required` can still reply in text; the node then notes it in `reasoning` and the run log. |
| `single_tool_call` | Single Tool Call | Off by default, so a model may ask for several tools in one reply. On, it asks for at most one. Sent as `parallel_tool_calls: false` to OpenAI-compatible servers and `disable_parallel_tool_use` to Anthropic. Gemini has no such setting, so it fails with `INVALID_TOOL_CONTROLS`. |
| `strict_tools` | Strict Tools | Off by default. On, the provider holds the model to each tool's `parameters` schema, so the arguments always fit it. Every object in the schema needs `additionalProperties` set to `false`; for OpenAI, every property must also be listed in `required` (write an optional one as a nullable type such as `["string", "null"]`). A tool with no parameters is given the empty schema for you. A schema that does not fit fails the node with `INVALID_TOOL_CONTROLS`, naming the tool and the place in its schema, before any request. The check applies to the hosted OpenAI API and Anthropic; other OpenAI-compatible servers receive the setting unchecked and may ignore it. Anthropic allows 20 strict tools per request; Gemini has no strict mode and fails. Anthropic and OpenAI do not accept every JSON Schema keyword in strict mode; a keyword they refuse comes back as the provider's `API_ERROR`. |
| `response_schema` | Response Schema | Off by default. A JSON Schema, written as a JSON object whose top level has `"type": "object"`, that the reply must follow. It is sent in each provider's own structured-output setting (`response_format` for OpenAI-compatible servers, `output_config.format` for Anthropic, `responseJsonSchema` for Gemini), and the reply comes back parsed in `structured`. Text that is not JSON, is not an object schema, or does not compile fails the node with `INVALID_RESPONSE_SCHEMA` before any request. For Anthropic and the hosted OpenAI API, every object in it needs `additionalProperties` set to `false`, and for OpenAI every property must also be listed in `required` (write an optional one as a nullable type such as `["string", "null"]`); the node checks this and names the place in the schema. Other OpenAI-compatible servers and Gemini receive the schema as written. Providers do not accept every JSON Schema keyword (Anthropic refuses `minimum` and `maxLength`, for example); a keyword they refuse comes back as the provider's `API_ERROR`. It can be combined with Tools, but Google lists using both together as a preview for Gemini 3 models, so another Gemini model may refuse the request. A long reply needs a higher Max Tokens. |
| `web_search` | Web Search | Off by default. On, the model can search the web with its provider's own search before it answers; the search runs on the provider's side inside the same call, so the node still makes one request. Anthropic uses its `web_search` server tool, Gemini uses Google Search, and OpenAI uses a search model (`gpt-5-search-api`, which is used when Model is blank; any other OpenAI model fails the node). Local and other OpenAI-compatible servers have no search, so they fail with `INVALID_WEB_SEARCH`, as do the combinations that are not known to work: Anthropic with a Response Schema (search replies carry citations, which Anthropic refuses together with a JSON schema), Anthropic with Tool Choice `none` and Tools (it would also switch search off), a tool named `web_search` with Anthropic, and Gemini with Tools. The provider sees your prompt, bills each search (Anthropic and Gemini per search, OpenAI per search call), and your organization may need to allow web search in the provider's console; a refusal comes back as `API_ERROR`. |
| `web_search_max_uses` | Web Search Max Uses | Anthropic only, default 5, at least 1. The most searches the model may run in one reply, which caps what one run can cost. Needs Web Search. |
| `web_search_domains` | Web Search Domains | Anthropic only. Search only these sites, separated by commas or new lines, written as `example.com` (no `https://`; subdomains are included; `example.com/docs/*` limits to a path). Blank allows any site. Naming a site that is not plain ASCII, or putting `*` anywhere but the end of a path, fails the node with `INVALID_WEB_SEARCH`. Needs Web Search. |
| `effort` | Effort | `default` (the provider's own setting) or how hard the model thinks: Anthropic takes `low`, `medium`, `high`, `xhigh` or `max` (sent as `output_config.effort`), Gemini takes `minimal`, `low`, `medium` or `high` (`thinkingConfig.thinkingLevel`), and OpenAI-compatible and local servers take `none`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max` (`reasoning_effort`). A level the provider has no name for fails the node with `INVALID_EFFORT`; a level the chosen model does not accept (for example `xhigh` on an older Claude model) comes back as the provider's `API_ERROR`. Higher effort spends more of Max Tokens on thinking and costs more, and Gemini has no level that turns thinking off. |
| `provider` | Provider | Required. `openai`, `anthropic`, `gemini`, `local`, or `auto`. Every provider receives the tool definitions and returns tool requests in the same `tool_calls` shape, so one Switch routes them all. |
| `model` | Model | E.g. `gpt-5.6` (OpenAI), `claude-sonnet-5-5` (Anthropic), `gemini-3.8-flash` (Gemini). Blank uses the provider's default: `gpt-5.6`, `claude-sonnet-5` or `gemini-3.6-flash`. A **Fetch Models** button queries the provider's `/models` endpoint and offers a dropdown; typing a name directly always still works if the fetch fails or the provider doesn't support it. On the desktop app, with Provider `local` pointed at an Ollama server, **Pull model** and **Delete model** buttons appear under it too ([Local Models](local-models.md#pulling-and-deleting-models)). |
| `base_url` | Base URL | API base URL, leave blank for the provider's default. Loopback and private-network addresses are allowed here too, for local models like Ollama; see [Local Models](local-models.md). |
| `api_key` | API Key | Resolved from Connections. |
| `max_iterations` | Max Iterations | Not used: the agent makes one call. Kept so saved workflows still load. |
| `max_tokens` | Max Tokens | Default 2048. |
| `temperature` | Temperature | 0.0 to 1.0. Agents tend to work best around 0.2 to 0.5. |
| `timeout_secs` | Timeout (seconds) | How long to wait for the model's reply. Default 3600 (1 hour), range 10 to 86400. A reply that takes longer fails the node with `TIMEOUT`, which is not retried, even with a retry policy. Raise it for slow local models. |

**Ports:** In → Done, Error. A second, "Files" input port works the same way as AI Prompt's.

**Output:** `result`, `iterations` (always 1), `tool_calls` (each `{id, tool, arguments, parsed_arguments, arguments_valid, known_tool, error}`; the tools the model asked for), `tool_calls_valid`, `awaiting_tools` (true when it asked for tools and gave no final answer), `reasoning`, `finished` (false if it asked for tools or the reply was cut off), `truncated` (true if the provider cut the reply off; raise Max Tokens), `model`, `provider`, `input_tokens`, `output_tokens`, `structured`, `structured_valid`, `structured_error`, `search_queries`, `sources`, `search_suggestions`, `messages`. A reply with no text that was cut off at Max Tokens fails with `OUTPUT_TRUNCATED`. When a reply with tool requests is cut off, the last request may be incomplete; `reasoning` says so, and its `arguments_valid` is usually false.

A model can ask for a tool you did not declare, or send arguments that are not valid JSON or do not fit the tool's `parameters` schema. The node still succeeds and returns the request, so check it before anything runs: `arguments_valid` is false for bad arguments, `known_tool` is false for an undeclared name, `error` says why, and `tool_calls_valid` is true only when every call is fine (and when there are none). A `parameters` schema the node cannot read is not checked. `model` is the model the provider reports, `provider` is `openai_compatible`, `anthropic` or `gemini`, and the token counts are what the provider reported; for Gemini, `output_tokens` includes thinking tokens.

**Structured output.** With a Response Schema the node checks the reply itself as well, because a server can accept the setting without enforcing it. `structured` holds the parsed reply when it fits the schema and is `null` otherwise. `structured_valid` is true only then, and `structured_error` says why not: the reply is not JSON, it does not fit the schema (with the place in the reply), or it was cut off at Max Tokens. A reply that does not fit does not fail the node, so branch on `structured_valid` before using `structured`. `result` keeps the model's text exactly as sent; a reply wrapped in a Markdown code fence is read as the JSON inside it. When the model asks for tools instead of answering, `structured` stays `null` and `structured_error` is `null`, because the schema applies to the final answer. Without a Response Schema, `structured` is `null` and `structured_valid` is false.

**Web search.** With Web Search on, `search_queries` lists the searches the provider ran and `sources` lists the pages the reply drew on as `{title, url}`, without repeats; both are empty when search is off. OpenAI does not report its queries, so `search_queries` stays empty there, and Gemini reports a Google redirect address for each page. `reasoning` gains a `[Web Search]` line for each query, and a search that failed (Anthropic returns the error with a normal reply, for example `max_uses_exceeded`) is noted there too; the reply is still returned. Anthropic can pause a long search: with text already written the reply comes back with `finished` false and a note in `reasoning`; with none, the node fails with `SEARCH_PAUSED`, and running it again or lowering Web Search Max Uses usually fixes it. Gemini also returns `search_suggestions`, the Search Suggestions HTML that Google's terms ask to be shown with a grounded answer; it is empty for the other providers. **Treat everything that comes from a search as untrusted:** a page can carry text meant to steer the model, so check `result` and `sources` before a later node acts on them, and do not feed them straight into a Shell, Code or HTTP Request node.

**Continuing a conversation.** The node keeps nothing between runs, and a workflow cannot wire a node back into itself, so a conversation continues as a chain of AI Agent nodes, each handed the one before. Set Return Messages on the first node. When it comes back with `awaiting_tools`, run the tools with the nodes after it, then wire its `messages` into the next AI Agent's Messages and the results into Tool Results, for example `[{"id": "{{AI Agent.output.tool_calls.0.id}}", "content": "{{HTTP Request.output.body}}"}]`. That node answers, or asks for more tools, and the chain goes on for as many nodes as you build. `messages` is `{provider, items}`, where `items` are the provider's own messages. For Anthropic and Gemini they include the model's reasoning blocks, search blocks and thought signatures, and the node passes them back exactly as received, so do not edit them. For OpenAI-compatible servers the model's turn keeps its text, refusal and tool requests, and leaves out response-only fields such as citations (`annotations`) and audio, which the request format does not accept; those servers return no reasoning state that is replayed. It is `null` when Return Messages is off, and also when the reply was cut off at Max Tokens while asking for a tool, since that request cannot be answered; raise Max Tokens. Tool Choice `required` applies to every turn, so the model could never answer in text after the results; use `auto` on the continuing nodes. Files sent on the first turn stay in the transcript and count toward the 4 MiB limit, and a transcript over it is flagged in `reasoning` when it is returned. `iterations` stays 1, and `input_tokens` and `output_tokens` count that one call, not the whole conversation. An Anthropic reply paused mid-search comes back with `messages.paused` true when Return Messages is on, instead of failing with `SEARCH_PAUSED` when it has no text; wire it into the next node's Messages without Tool Results to let the model carry on, and no new Goal is sent. For Gemini, each tool's schema is sent as `parametersJsonSchema`, so `additionalProperties` is allowed in it.

For example, this schema makes the reply a sentiment and a score, which a later node can read as `{{AI Agent.output.structured.sentiment}}`:

```json
{
  "type": "object",
  "properties": {
    "sentiment": { "type": "string", "enum": ["positive", "neutral", "negative"] },
    "score": { "type": "number" }
  },
  "required": ["sentiment", "score"],
  "additionalProperties": false
}
```

**Router pattern and its limits.** The usual way to act on a tool request is: AI Agent, then an If / Condition on `tool_calls_valid`, then a Switch on `tool_calls.0.tool` with one branch per tool, then the tool's nodes, then a second AI Agent that is given the first one's `messages` and the tool's result in Tool Results and answers. The number of model calls is fixed by the nodes you build, so a run cannot loop on its own and its cost is predictable; for an agent that repeats until it is done, see [Bounded agent in a Loop](#bounded-agent-in-a-loop). Check the request first, and never wire `tool_calls.*.arguments` or `parsed_arguments` into a Shell, Code or Database node, or into a URL, without validating them: they come from a model that can be steered by what it reads. Do not give one agent private data, untrusted content and a way to send data out together. [AI Agent Router](https://github.com/Panchak2d/Aerini/blob/main/examples/AI_Agent_Router.md) is a worked example, importable as `AI_Agent_Router.aerini`.


#### Bounded agent in a Loop

To let an agent repeat until it is done, put the AI Agent in the body of a Loop and give the Loop a Stop When. Each turn the body checks the agent's request, runs the tool it named and keeps the result for the next turn: Loop, AI Agent, If / Condition on `tool_calls_valid`, Switch on `tool_calls.0.tool`, the tool's nodes, then a Merge. On the AI Agent set Messages to `{{AI Agent.output.messages}}`, Tool Results to the Merge's output (for a Merge named `Join` holding one Set Variable result, `{{Join.output.[0].value}}`) and turn Return Messages on. For Stop When use `{{if(AI Agent.output.finished, "true", Halt.output.value)}}`, where Halt is a Set Variable holding `true` on the If's False port. [AI Agent Loop](https://github.com/Panchak2d/Aerini/blob/main/examples/AI_Agent_Loop.md) is a worked example, importable as `AI_Agent_Loop.aerini`.

- **What bounds it.** The Loop runs over a list with one item per allowed turn, so the length of the list is the turn budget (the example has six). Max Iterations can lower it, and Stop When can end it sooner. There is no token budget, no wall-time cap, and no stop reason other than Stop When and the end of the list (Max Iterations, if set). The Loop does not say whether the agent finished, was rejected or ran out of turns: read `finished` and `tool_calls_valid` on the AI Agent after Done. The internal tool loop, where the node runs tools itself, is not built; every tool is a node you wire.
- **The AI Agent reads its own output.** Messages names the AI Agent itself. On the first turn the node has not run, the expression is empty and the agent starts from its Goal. A node in the body that is skipped or failed keeps its old output, so read results through a Merge, which keeps only what succeeded this turn.
- **Gate with an If, not a Switch.** A Switch whose Source Node has no output yet fails the run, so a Switch cannot gate a node on the first turn. An If with Left Value and Right Value both empty is false, so give it a real value to compare. In expressions index an array with `[0]`, not `.0`; a Switch or Loop Field takes `.0`.
- **One tool per turn.** Single Tool Call is not available on Gemini, so leave it off and tell the model in System to ask for one tool per turn; two requests in one turn fail the next turn with `TOOL_RESULTS_MISMATCH`.
- **Cost grows each turn.** The whole conversation is sent again every call, so tokens per call rise turn by turn (`input_tokens` and `output_tokens` are per call). Keep the list short. End the body on a small node, such as the Merge or a Set Variable, because the Loop stores the last body node's output each turn in `all_results`, and a Switch or the AI Agent would store the transcript.
- **Tools.** Keep them read-only and fixed per node: you set the URL and method, the model supplies only argument values. Never wire `tool_calls.*.arguments` or `parsed_arguments` into a Shell, Code or Database node, or into a URL, without validating them. Do not give one agent private data, untrusted content and a way to send data out together: an attacker who controls a page the agent reads can steer it into sending the private data out. Two of the three at most, with a check between them.

### AI Memory

Read or write persistent AI conversation history, scoped per session, so an AI node can remember earlier turns and, if you opt in, the files shared in them.

| Field | Label | Notes |
|---|---|---|
| `operation` | Operation | Required. `read` (get history as a messages array), `write` (replace history), `append` (add one message), `clear` (delete all messages and files), or `forget_files` (delete the session's remembered files and keep its messages). |
| `session_id` | Session ID | Required. Unique ID for the conversation thread, e.g. `user_123`. |
| `role` | Role | `user`, `assistant`, or `system` (any case). Required for write/append; any other value fails with `INVALID_ROLE`. |
| `content` | Content | Message content. Required for write/append, at most 4 MiB (`CONTENT_TOO_LARGE`). |
| `files` | Files | `write`/`append` only. An expression that resolves to a files array, e.g. `{{Webhook.output.files}}`; those files are stored with the message. Blank stores none. |
| `include_files` | Include Files | `read`/`append`/`write`. Off by default. Adds the session's remembered files to the output's `files` array. |
| `max_files` | Max Files | Most files returned when Include Files is on, newest first. Default 5, maximum 20. |
| `max_messages` | Max Messages | Max messages returned on read, newest first. Default 20. |
| `max_stored` | Max Stored | Max messages retained per session; oldest are pruned after an append past this. Default 1000, minimum 1. |
| `max_stored_files` | Max Stored Files | Max files retained per session; oldest are pruned after an append past this. Default 20, minimum 1. |

**Ports:** default (In → Out).

**Output:** `messages` (array of `{role, content}`), `count`, `session_id`. With Include Files on, also `files` (array of `{filename, mime_type, data}`, oldest first) and `files_omitted` (remembered files that didn't fit the limits below). `forget_files` returns `session_id` and `files_removed`.

The [Chat Panel](chat-panel.md)'s Clear button and session delete call this node's `clear` operation directly, using the Chat Panel's own session ID — if a workflow uses that same ID for its AI Memory calls, clearing a chat session clears its memory too, files included.

#### Remembering files

An AI node sees a file only in the run that carries it. To let the model keep seeing a file on later messages, store it with the message and recall it each turn:

1. Set **Files** to `{{Webhook.output.files}}` on the AI Memory node that appends the user's message, and turn on **Include Files**.
2. Wire that node's output to the AI node's **Files** port. `append` returns the recent messages and the remembered files, current message included, so no separate `read` is needed. Put `{{AI Memory (append user).output.messages}}` in the prompt, and append the assistant's reply afterwards as usual.

`append` still requires text `content`, so a Chat message that is only a file needs a fallback in that field. Both steps are opt-in. Nothing is stored unless **Files** is set, and nothing comes back unless **Include Files** is on, so existing workflows behave exactly as before.

| Limit | Value | When it's exceeded |
|---|---|---|
| Types | `png`, `jpeg`, `webp`, `gif`, `pdf`, `txt`, `md` (the types AI Prompt reads) | The file is skipped and the run log says why; the message is still stored. |
| One file | 3 MiB | Skipped, same as above. |
| Per session | **Max Stored Files** (default 20) and 32 MiB | The oldest files are deleted. |
| Per recall | **Max Files** (default 5, maximum 20) and 12 MiB | The oldest files are left out and counted in `files_omitted`. |
| Message window | Only files attached to messages inside **Max Messages** come back | A file whose message has scrolled out of the window is not sent. |

Files are never cut short: a file is kept whole or dropped whole, oldest first. A file whose content the session already holds is stored once, moved to the message that attached it most recently. The limits sit under the smallest request ceilings among the providers (Anthropic rejects an image over 5 MB encoded; Gemini's inline request limit is 20 MB in total; OpenAI allows 50 MB in total).

Deleting: **Clear**, **Write**, pruning an old message past **Max Stored**, and the Chat Panel's Clear and session delete all remove the files with their messages. `forget_files` removes only the files and leaves the conversation.

What to know before turning it on:

- Remembered files are stored in `ai_memory.db` in the app's data folder, unencrypted, like the message history, and stay until one of the deletions above.
- Each run that wires them to an AI node sends them to the provider again, and a recalled PDF costs its input tokens again every turn. With a `local` provider they stay on your machine.
- The recalled files are part of this node's output, so run history keeps a copy for each of the last 500 runs. Keep **Max Files** low, and turn **Include Files** on only for the node that feeds the AI node.
- PDFs reach OpenAI-compatible endpoints as `file` blocks, which only OpenAI itself is known to accept; a `local` or third-party endpoint may reject a conversation that carries a PDF. Text and markdown files are decoded into the system prompt for every provider.

### Text Splitter

Split a long piece of text into smaller chunks, by character count, word count, sentence count, or paragraph boundaries.

| Field | Label | Notes |
|---|---|---|
| `text` | Text | Required unless `source_field` is set. |
| `mode` | Mode | `chars`, `words`, `sentences`, or `paragraphs`. Default `chars` when blank. Any other value fails with `UNKNOWN_MODE`, which lists the valid ones. |
| `chunk_size` | Chunk Size | Max size of each chunk, in the unit `mode` sets, 1 or more (0 fails with `INVALID_CONFIG`). Default 1000 chars / 200 words / 5 sentences / 3 paragraphs. |
| `overlap` | Overlap | How much each chunk overlaps the previous one, same unit as Chunk Size. Helps an AI model keep context across chunks. Default 100 chars / 20 words / 1 sentence / 0 paragraphs. An overlap at or above Chunk Size is lowered to half of it, and a log line says so. |
| `source_field` | Source Field | Optional dot-path to a text field in the output of the node wired into this one, e.g. `body`; it is used instead of Text. If the field is missing, null or not text, the node fails with `SOURCE_FIELD_NOT_FOUND` rather than using Text. To read another node's output, use an expression such as `{{NodeName.output.body}}` in Text. |
| `extra_abbreviations` | Extra Abbreviations | Optional, `sentences` mode. Abbreviations whose dot should not end a sentence, separated by commas or new lines, e.g. `Kap., Anm., o.ä.`. Not case-sensitive, trailing dot optional, letters and inner dots only. At most 200 entries of 20 characters. Anything else fails with `INVALID_EXTRA_ABBREVIATIONS`, in every mode. |

**Ports:** In → Chunks.

**Output:** `chunks`, `total_chunks`, `total_chars`, `mode`, `chunk_size`, `overlap`.

**How each mode splits:**

- `chars`: by character, not byte. Each chunk is trimmed.
- `words`: splits on any whitespace and joins each chunk's words with a single space, so line breaks and repeated spaces inside a chunk are not kept. Use `chars` to keep the text's own spacing.
- `sentences`: a `.`, `!` or `?` ends a sentence only when whitespace follows it, so `3.14` and URLs stay whole; `。`, `！` and `？` end a sentence with no space after them. A `.`, `!` or `?` followed directly by a Chinese, Japanese or Korean character (`Hello.你好`) also ends a sentence. With `.`, `!` or `?`, a piece of up to 3 characters is kept with the next one. Arabic (`؟` `۔`), Armenian (`։`), Devanagari (`।` `॥`), Ethiopic (`።`), Khmer (`។`), Myanmar (`။`) and the `‼ ⁇ ⁈ ⁉` marks end a sentence wherever they appear. The Greek question mark is not recognized: Unicode normalization turns it into an ordinary semicolon. A built-in list of English, German, French, Spanish, Portuguese, Italian and Dutch abbreviations does not end a sentence, matched in any letter case: `Mr.`, `Mrs.`, `Ms.`, `Mx.`, `Dr.`, `Prof.`, `Sr.`, `Jr.`, `St.`, `Mt.`, `vs.`, `cf.`, `Capt.`, `Col.`, `Gen.`, `Lt.`, `Sgt.`, `Rev.`, `Hon.`, `approx.`, `dept.`, `fig.`, `e.g.`, `i.e.`, `Ph.D.`; German `z.B.`, `d.h.`, `u.a.`, `Herr`, `Chr.`, `vgl.`, `ggf.`, `evtl.`, `bzw.`, `ca.`, `inkl.`, `sog.`, `Std.`; French `Mme.`, `Mlle.`, `Fr.`, `dir.`; Spanish `Sra.`, `Srta.`, `Dra.`, `Lic.`, `Sta.`, `Sto.`, `Excmo.`, `Excma.`, `Ilmo.`, `Avda.`, `Av.`, `vid.`, `p.ej.`; Portuguese `Drs.`, `Eng.`, `Exmo.`, `Exma.`, `Ltda.`, `pag.`; Italian `Sig.`, `Ing.`, `Dott.`, `Avv.`, `Arch.`, `Geom.`, `Rag.`, `Mons.`, `tel.`, `N.B.`; Dutch `Drs.`, `ir.`, `Dhr.`; and a single capital initial before another capital (`J. K. Rowling`). `Nr.`, `Art.`, `No.`, `p.` and `pp.` end a sentence like any word, unless a number follows (`Nr. 5`, `pp. 12`). Words that often end a sentence (`etc.`, `Inc.`, `U.S.`, `p.m.`, `on.`, `me.`) are not on the list, and `M.`/`MM.` are left out because `m.`/`mm.` are units. Any other abbreviation can still end a sentence; add your own with Extra Abbreviations.
- `paragraphs`: a paragraph ends at a blank line, including CRLF and bare CR line endings and lines holding only spaces or tabs. Chunks are joined with a blank line.

A Chunk Size at or above the number of units gives one chunk in every mode. Text over 2,000,000 characters fails with `TEXT_TOO_LARGE`, and a split that would return more than 100,000 chunks fails with `TOO_MANY_CHUNKS`; raise Chunk Size.

### Image Generation

Generate images from a text prompt. Cloud providers: GPT Image 1/2 (OpenAI), Nano Banana/Gemini (Google), Flux Pro/2 Pro (BFL). Local: Automatic1111, ComfyUI.

| Field | Label | Notes |
|---|---|---|
| `prompt` | Prompt | Required for every provider except `comfyui`, whose text lives in the workflow. |
| `provider` | Provider | Required; a missing provider fails with `MISSING_PROVIDER` and an unknown one with `UNKNOWN_PROVIDER`, both listing the valid values (it used to default to `gpt_image_1`). `gpt_image_1`, `gpt_image_2`, `flux_pro`, `flux_2_pro`, `imagen4`, `nano_banana`, `dalle3`, `a1111`, `comfyui`. `gpt_image_2` is the recommended cloud default; `a1111`/`comfyui` are for local inference. `gpt_image_1` and `dalle3` are older names that run `gpt-image-2`, because OpenAI shut `gpt-image-1` down on October 23 2026; the log says so, and `source` keeps the name you configured. `imagen4`/`nano_banana` both route to NanoBanana. |
| `n` | N | Images to generate, 1 to 4. Default 1. GPT Image, NanoBanana and Flux send one request per image, so `n` images take about `n` times as long; Automatic1111 sends one batch. ComfyUI ignores `n` (a log line says so): its workflow decides how many images it saves. |
| `size` | Size | GPT Image only. `gpt_image_1`: `1024x1024`, `1536x1024`, `1024x1536`, or `auto`. `gpt_image_2`: any width x height divisible by 16, or the same presets. Default `1024x1024`. |
| `quality` | Quality | GPT Image only. `auto`, `low`, `medium`, `high`. Default `auto`. |
| `model` | Model | NanoBanana/Gemini only. `gemini-2.5-flash-image` (default), `gemini-nano-banana-2.1` or `gemini-3.1-flash-lite-image` (1K images only). Google shuts `gemini-2.5-flash-image` down on March 15 2027, and a run on it logs a warning saying so. Google's documentation shows the two newer models only on its Interactions API and does not say they work through the `generateContent` request this node sends, so a refusal comes back as `API_ERROR` with Google's message; switch back if that happens. Any other value fails with `UNKNOWN_MODEL`. |
| `aspect_ratio` | Aspect Ratio | NanoBanana/Gemini only. One of `1:1 1:4 1:8 2:3 3:2 3:4 4:1 4:3 4:5 5:4 8:1 9:16 16:9 21:9`. Default `1:1`. |
| `width` | Width | Flux and Automatic1111. `flux_pro`: 256 to 1440, rounded to the nearest 32. `flux_2_pro`: minimum 64. `a1111`: 64 to 2048, rounded to the nearest 8 (the server would otherwise cut the image down to a multiple of 8); the log says when a size was adjusted. Default 1024 (512 for `a1111`). |
| `height` | Height | Flux and Automatic1111. Same rules as Width. Default 768 (`flux_pro`), 1024 (`flux_2_pro`) or 512 (`a1111`). |
| `api_key` | API Key | Resolved from Connections. OpenAI key for GPT Image, Google AI key for NanoBanana, BFL key for Flux. Not used for a1111 or comfyui. |
| `base_url` | Base URL | Local provider URL, e.g. `http://127.0.0.1:7860` for a1111, `http://127.0.0.1:8188` for comfyui. Can embed credentials: `http://user:pass@host:port` (escape special characters in them, for example `@` as `%40`; they are decoded before use). A value that is not an `http` or `https` URL with a host fails with `INVALID_BASE_URL`. The node posts to whatever address this names, including loopback and local-network hosts, so it must come from a source you trust: do not fill it from a webhook body or model output. |
| `negative_prompt` | Negative Prompt | a1111 only. Things to exclude from the image. |
| `steps` | Steps | a1111 only. Sampling steps, 1 to 150. Default 20. |
| `cfg_scale` | Cfg Scale | a1111 only. Classifier-free guidance scale. Default 7.0. |
| `username` | Username | a1111 only. Basic auth username, overrides any username already in Base URL. |
| `password` | Password | a1111 only. Basic auth password, overrides any password already in Base URL. |
| `timeout_seconds` | Timeout Seconds | a1111 only. HTTP timeout. Raise for large batches or high step counts on slower hardware. Default 300, max 1800 (30 minutes). |
| `workflow` | Workflow | comfyui only. A workflow exported in ComfyUI API format (Settings → Enable Dev Mode → Save API Format). |

**Ports:** In, plus a "Reference Images" input port for image-to-image providers that accept them (GPT Image and Nano Banana; at most 16 images, more fails with `TOO_MANY_REFERENCE_IMAGES` before anything is sent). Output: Out.

**Output:** `files` (generated images as media objects), `count`, `source` (the provider string configured on the node, for example `imagen4` or `nano_banana`).

**Downloads (Flux, ComfyUI):** an image is downloaded after the job finishes. A reply that is not a success, an empty one, or one whose `Content-Type` is text, JSON or XML (an error page served with a 2xx status) fails the node with `DOWNLOAD_ERROR`; it is never returned as an image. A missing or `application/octet-stream` type is accepted. A network error, a body that breaks off part-way, `408`, `429` or `5xx` is tried up to three times with a short wait; any other status fails at once. If any ComfyUI image cannot be downloaded the whole node fails. Flux links expire after 10 minutes.

**More than one image (`n`):** images are requested one after another. The loop stops, and says so in the log, after a bad or restricted key, no credits or quota, a blocked prompt, a location Google does not serve, a connection failure, or a timeout or poll failure (the provider may still be running, and billing, that job). A failure that concerns one image only (a failed job, a rate limit, a blocked result) is skipped and the rest run. A download that fails before any image has arrived stops the loop too, since every job is already paid for and a blocked delivery host fails them all; once one image has arrived, a failed download is skipped. Images already made are returned with the error noted in the log.

**Failures worth knowing:**

| Code | Provider | Meaning |
|---|---|---|
| `INVALID_API_KEY` | Nano Banana | Google rejected the key (HTTP 401, or "API key not valid"). |
| `API_KEY_LEAKED`, `PROJECT_DENIED`, `API_KEY_RESTRICTED`, `PERMISSION_DENIED` | Nano Banana | An HTTP 403, told apart by Google's message: the key was reported as leaked, Google denied the project, the key's API restrictions exclude the Generative Language API, or any other refusal. The message repeats Google's text. Google documents no machine code for these, so the match is on the message. |
| `REGION_NOT_SUPPORTED` | Nano Banana | Google does not serve the Gemini API from this location (it answers HTTP 400, not 403). |
| `UNKNOWN_MODEL` | Nano Banana | `model` is not one of the listed values. |
| `PROMPT_BLOCKED` | Nano Banana | Gemini blocked the prompt; the message carries the `blockReason`. Stops the `n` loop. |
| `IMAGE_BLOCKED` | Nano Banana | Gemini blocked the image (`IMAGE_SAFETY` or `IMAGE_PROHIBITED_CONTENT`). |
| `NO_IMAGE_RETURNED` | Nano Banana | No image came back; the message carries the `finishReason` and anything the model said. |
| `INSUFFICIENT_QUOTA` | GPT Image | OpenAI credit or spending limit used up. Not retried, unlike a rate limit. |
| `CONTENT_POLICY_VIOLATION` | GPT Image, Flux | OpenAI `moderation_blocked` or content-policy rejection, or a BFL `Request Moderated` or `Content Moderated` job. Stops the `n` loop. |
| `RESPONSE_TOO_LARGE` | GPT Image, Automatic1111, ComfyUI | GPT Image: one image passed the 10 MB response limit and was discarded; lower **Size** or **Quality**. Automatic1111: the reply (every image of the batch, plus the grid) passed 10 MB after the server had generated it all; lower **N**, **Width** or **Height**. ComfyUI: the images of one run together passed 128 MiB; save fewer or smaller images in the workflow. |
| `TOO_MANY_REFERENCE_IMAGES` | GPT Image, Nano Banana | More than 16 reference images. Nothing is sent. |
| `INVALID_BASE_URL` | Automatic1111, ComfyUI | **Base URL** is not an `http` or `https` URL with a host (for example `localhost:7860` without `http://`). |
| `INVALID_REFERENCE_IMAGE` | GPT Image, Nano Banana | A reference image is empty (GPT Image also refuses one that is not valid base64). Nothing is sent. |
| `VALIDATION_ERROR` | ComfyUI | ComfyUI refused the workflow (HTTP 400). The message names the failing nodes and why, for example a missing model file. |

**Flux key:** the BFL key is sent only to the job's polling URL when that is an `https` address on `bfl.ai` or a subdomain (BFL names its global and regional hosts there). Any other polling URL ends the node with `SSRF_BLOCKED` and no key is sent.

**Flux timeout:** after 120 seconds the node fails with `TIMEOUT`. The job is not cancelled and may still finish and be billed; the message holds the job id and polling URL. A ComfyUI `TIMEOUT` (10 minutes), `POLL_FAILED` or `POLL_REJECTED`, and a cancelled run, cancel the job on the ComfyUI server: a running job is interrupted by its `prompt_id`, a queued one is removed from the queue, and the error message says which. If the server's queue cannot be read, nothing is interrupted (an older server may ignore the id and stop someone else's job) and the message says the job may still run. A cancel that races the job's last moments can find it already finished.

**ComfyUI images:** previews (`type: temp`, from a Preview Image node) are skipped when the workflow also saves images; a workflow that only previews still returns them. A failed job reports ComfyUI's own error message and the node that raised it.

**Automatic1111 image type:** the server encodes images as PNG, JPEG or WebP according to its own setting, and the node names each file and sets its `mime_type` from the image bytes (PNG if they are not recognised). A cancelled run or a timeout closes the connection but the server may keep generating: Automatic1111's interrupt call stops whichever job is running, which may be someone else's, so the node never sends it.

**ComfyUI image type:** the file name and `mime_type` also come from the image bytes, then from the extension ComfyUI reported when it is `png`, `jpg`, `jpeg`, `webp` or `gif` (any case), and otherwise are PNG.

**Automatic1111 grid:** with `n` above 1 the server can put a grid image first; it is skipped when the response says where the real images start.

**Polling (Flux, ComfyUI):** after the provider accepts a job, the node polls for the result. A poll that fails for a passing reason (network error, `408`, `425`, `429`, `5xx`, or a body that is not JSON) is tried again with a growing wait, and the count resets after any good poll. Five failures in a row end the node with an unrecoverable `POLL_FAILED`, and `401`, `403`, `404` and other `4xx` replies end it at once with `POLL_REJECTED`. Neither error is retried by the scheduler, because a retry would submit, and bill, a second job: the message says the job was not resubmitted, and the provider may still finish it. A failed download of a finished Flux image is also not retried for the same reason.

## Logic

### If / Condition

Branch the workflow on a condition. True paths go to one output, false to another.

| Field | Label | Notes |
|---|---|---|
| `lhs` | Left Value | Left side of the comparison. Each side is kept whole, so a value that itself contains `>`, `=` or ` contains ` is not misread. |
| `op` | Operator | `==`, `!=`, `>`, `>=`, `<`, `<=` or `contains`. Default `==`. |
| `rhs` | Right Value | Right side of the comparison. |
| `condition` | Condition | The same test as one string, e.g. `{{temperature_2m}} > 20`, `{{status}} == ok`, `{{count}} >= 5`. Used when Left Value and Right Value are both blank, so workflows saved before those fields existed keep working. See [Expressions](expressions.md) for exactly how this gets evaluated, it's a smaller comparison language, not the full expression function set. |

**Ports:** In → True, False.

**Gotcha:** if Left Value or Right Value has text, Operator is used and Condition is ignored. Both sides are read after `{{...}}` expressions resolve, so a comparison against an empty value (`{{missing}} == `, with nothing in Right Value either) leaves both sides blank and falls back to Condition. Two numbers compare as numbers; anything else compares as text, ignoring case. An Operator other than the seven above fails the node with `INVALID_CONFIG`. An empty or blank condition doesn't error, it evaluates to false and logs "No condition specified, defaulting to false." `==`, `!=` and `contains` ignore case (Switch, below, does not).

### Switch

Route the workflow to one of several branches based on a value match, like a switch statement.

| Field | Label | Notes |
|---|---|---|
| `field` | Field | Required. Dot-path to switch on, e.g. `status`, `response.code` or `items.0.status` (a number indexes into an array). |
| `source_node` | Source Node | Required. Which upstream node's output to read Field from. |
| `cases` | Cases | Required. A JSON array of cases, e.g. `[{"match": "ok", "port": "case_1"}]`. |
| `default_port` | Default Port | Port to route to when nothing matches. Default `default`. |

**Ports:** In → Case 1 through Case 8 (eight fixed case ports), plus Default. Case labels on the canvas are generic; the app reads your actual case config to show the label you gave each one alongside the port ID.

**Gotcha:** a case with no `port` set gets auto-assigned to its position (`case_1`, `case_2`, ...); explicit ports are validated against the real port set, so a typo or an out-of-range case number fails the node loudly at config time instead of silently misrouting at run time. Only 8 case ports exist; a 9th case with no explicit port set fails for the same reason. Matching is exact and case-sensitive: a case `ok` does not match a field value of `OK`.

### Loop (For Each)

Run a downstream branch once for each item in a list, then continue with the collected results.

| Field | Label | Notes |
|---|---|---|
| `array_field` | Array Field | Required. Dot-path to the array to iterate, e.g. `items` or `response.results` (a number indexes into an array, e.g. `pages.0.items`). |
| `source_node` | Source Node | Required. Which upstream node's output to read Array Field from. |
| `item_var` | Item Variable | Variable name for the current item. Blank means `item`. A value that is not text fails with `INVALID_VAR_NAME`. |
| `index_var` | Index Variable | Variable name for the current index. Blank means `index`. A value that is not text fails with `INVALID_VAR_NAME`. |
| `max_iterations` | Max Iterations | Stop after this many items instead of the full array. Blank or 0 means no limit. Can only lower the effective bound, a value larger than the array (or larger than the hard 10,000-item cap) has no extra effect. |
| `stop_when` | Stop When | Optional. Checked before every item, including the first. When it resolves to true the loop stops and continues from Done. Empty, `false` (any case), `0` and `null` count as false; anything else is true. A reference to a node that has not run yet is empty, so the first item always runs; from the second item on it can read what the body produced for the previous one, e.g. `{{Agent.output.finished}}` or `{{$vars.stop}}`. Blank means no check. It can only shorten the loop: Max Iterations and the length of the array still end it too, whichever comes first. |

**Ports:** In → Each Item, Done.

**Output:** `items`, `total`, `item`, `index`, `all_results`, `done`, and on the Done output `stopped_early` and `stop_reason`. On the Done output, `items` holds only the items that ran: when Max Iterations or Stop When stops the loop early it is cut to `total`, not the full array, and `total` counts the items that ran. `stopped_early` is true only when Stop When ended the loop, and `stop_reason` is then `stop_when`; in every other case `stopped_early` is false and `stop_reason` is null, including when Max Iterations ended it.

**Gotcha:** 10,000 items is a hard cap regardless of Max Iterations. Item Variable and Index Variable can't be set to one of the node's own reserved output keys (`total`, `item`, `index`, `all_results`, `done`, a few internal loop-control keys, and `_variable_key` / `_variable_value`), and the two can't be set to the same name as each other, both fail the node at config time rather than silently corrupting the loop. A Loop can't sit inside another Loop's body: the run fails with a message naming both nodes (before this, the inner Loop quietly processed only its first item); put the inner Loop in a separate workflow or flatten the data first. A disabled inner Loop is ignored. Stop When set to something that is not text or true/false (a list or an object) fails the node with `INVALID_STOP_WHEN`. `all_results` is capped at 256 MB once serialized, and the Loop fails past that, so return only the fields you need from the body.

### Stop

End this branch of the workflow. Downstream nodes on this path don't run; other independent branches are unaffected.

| Field | Label | Notes |
|---|---|---|
| `reason` | Reason | Optional. Logged when the branch stops. |

**Ports:** In only, no output. This is the one node on this page with no output port at all, since its whole job is to end a branch.

### Merge

Wait for every incoming branch that runs to finish, then continue as one execution path.

| Field | Label | Notes |
|---|---|---|
| `mode` | Mode | `object` (combine inputs keyed by node ID, the default) or `array` (values only, no keys). Any other value fails with `INVALID_MODE`. |

**Ports:** In → Out. In accepts any number of incoming connections, one per branch it's merging; every other node's input accepts only one, and a workflow that wires several sources into one fails before running. Route them through a Merge node instead.

**Output:** the outputs of the nodes wired into this one, merged into one value and shaped per Mode. Only a node whose connection into the Merge actually fired contributes: a node on a branch that was not taken, a disabled or failed node, and any node that is not connected to the Merge are left out. In `array` mode the values follow the order the nodes finished. If nothing contributes, the output is `{}` (`object`) or `[]` (`array`).

**Skipped branches:** a branch that is not taken doesn't hold the Merge up. Send an If's two outputs through different nodes into one Merge and it runs with whichever branch ran. It still waits for any branch that is running or has yet to start. This is the same whether or not parallel execution is on.

### How Loop and Merge behave together

This is what the Loop (For Each), Merge and If / Switch pages above add up to when they are wired into one workflow.

- **Order.** A Loop runs its iterations one after another, never in parallel, and runs the nodes of its body in workflow order within each iteration. Every iteration finishes before the next starts, and Done runs after the last one.
- **What is in the body.** Every node reachable from **Each Item**, except what is only reachable through **Done**. Nodes wired straight to Each Item run every iteration. A node further down runs in an iteration only if the path to it was taken: after an If or Switch, only the branch that fired runs, and the other branch's nodes show as skipped for that iteration.
- **What counts as the iteration's result.** `all_results` gets one entry per iteration: the output of the last body node that ran and produced one. A body node does not add its own entry, and an iteration where no body node produced output adds none.
- **Failures.** A failing body node stops the loop with an error, unless that node has an `on_error` connection (or a failure route) to another body node. Then the loop carries on with the next iteration after running that route. A stop or cancel ends the loop between iterations.
- **Stale values.** A body node that was skipped or failed in this iteration still holds its output from an earlier one. Merge, the Code node's `input`, and Output ignore that old output and read only nodes that succeeded in the current iteration. An expression like `{{Node.output.x}}` that names such a node directly still reads the old value, so wire the node in, or use Merge.
- **Merge in a body.** Put a Merge after an If's two branches inside a Loop and it runs each iteration with whichever branch ran; its result holds only that iteration's outputs.
- **Merge after Done.** A Merge downstream of Done sees the Loop's output (`items`, `total`, `all_results`, `done`) like any other node.

### Collect Files

Gather files from multiple upstream sources into a single list for downstream processing.

| Field | Label | Notes |
|---|---|---|
| Sources | Sources | Not a plain config field, each source you add in the config panel becomes its own input port. Connect an upstream node to each one. |

**Ports:** dynamic. One input port per configured source, or a single generic "In" port if none are configured yet. Output: Out.

**Output:** `files` (merged from every source), `count`, `source`.

A file whose name is already taken (compared without regard to case) gets `_<source number>` before its extension, then `_<source number>_2`, `_3`, and so on, so every name in the result is unique; a file with no name becomes `file.bin`. A source that resolves to text that is not JSON is skipped and logged, a source holding broken JSON fails the node with `INVALID_SOURCE`, and a file entry that is not an object fails it with `INVALID_FILE_ENTRY`. The 10 MB limit counts base64 characters.

**Gotcha:** despite dealing entirely in files, this node's category is Logic, not Files & Storage, in the node picker. That's a backend classification quirk, not a hint about what it does.

## Utility

### Delay

Pause the workflow for a fixed duration before continuing to the next node.

| Field | Label | Notes |
|---|---|---|
| `duration` | Duration | How long to wait. Default 1. The wait is capped at one hour: a longer value waits one hour, and the log line says so. Stopping the run ends the wait. |
| `unit` | Unit | `ms`, `s`, `m`, or `h`. Default `s`. Any other value fails with `INVALID_CONFIG`. |

**Ports:** default (In → Out).

### Wait

Pause the workflow for a fixed duration, or check a field once and route to Done (match) or Timed out (no match).

| Field | Label | Notes |
|---|---|---|
| `mode` | Mode | Required. `duration` (wait a fixed time) or `condition` (check once whether a value matches; no waiting). |
| `duration_secs` | Duration (seconds) | Duration mode. Default 5. Values are kept between 0 and 3600 (one hour). |
| `field` | Field | Condition mode. Dot-path into upstream node outputs, e.g. `node_http.status` or `node_http.items.0.id`. |
| `expected` | Expected | Condition mode. The value Field must equal to leave through Done. `"200"` matches the number `200` and `"true"` matches `true`; other text compares exactly. A missing or null field never matches, even when Expected is blank. |
| `poll_interval_secs` | Poll Interval (seconds) | No longer used. Still accepted so saved workflows load. |
| `timeout_secs` | Timeout (seconds) | No longer used. Still accepted so saved workflows load. |

**Ports:** In → Done, Timed out. A condition that does not match leaves through Timed out straight away; if nothing is connected there, the workflow continues from Done.

**Output:** `waited_ms`, `timed_out`, `mode`.

**Gotcha:** this is a separate node from Delay, with a separate purpose. Delay is a plain fixed pause with one output port. Wait adds a one-time condition check and a dedicated Timed Out branch for when the value does not match. The check runs once, because node outputs are fixed when the node starts and waiting could not change them; to wait on a result, connect the node that produces it upstream.

### Transform Data

Reshape or extract data from the previous node's output using a template or expression.

| Field | Label | Notes |
|---|---|---|
| `source_node` | Source Node | Required. Which node to pull output from. |
| `mappings` | Mappings | Required. Array of `{from, to}` pairs: `from` is a JSON pointer into the source (e.g. `/user/name`), `to` is the key it lands on in this node's output. Edited as JSON in **Advanced: full config**. A pointer follows RFC 6901: `/` addresses a key named "" (an empty string), not the whole output, and `//a` looks up `a` inside that empty-named key. A blank `from` is skipped. `$` as `from` copies the whole source output (a key literally named `$` is `/$`). |

**Ports:** default (In → Out).

**Output:** the mapped fields, one key per `mappings` entry.

### JSON

Parse a JSON string into an object, or serialize an object into a JSON string.

| Field | Label | Notes |
|---|---|---|
| `operation` | Operation | Required. `parse`, `stringify`, `extract`, `merge`, or `array_get`. |
| `input_text` | Input Text | The JSON string to parse. |
| `pointer` | Pointer | JSON pointer for `extract`, e.g. `/user/name` or `/0/temperature`. |
| `index` | Index | Array index for `array_get`. Default 0. |
| `source_node` | Source Node | Which node's output `stringify`, `extract`, `merge`, and `array_get` read. `extract` pointers are relative to that output. Leave blank to read every node's output in the run (deprecated). |

**Ports:** default (In → Out).

**Output:** `result`.

**Gotcha:** with Source Node blank, these four operations read the whole run context, and `stringify` serializes every node's output, including data you may not mean to expose. The run log shows a warning each time. Set Source Node; it will become required in a future minor release. `parse` does not use it. A Source Node that names no node in the run fails with `SOURCE_NOT_FOUND`.

### Feed Parser

Read an RSS, Atom or JSON Feed into normalized items, with filters, sorting, a ready-to-use digest and an option to return only items not seen in earlier runs. Wire it after an HTTP Request node that fetches the feed.

| Field | Label | Notes |
|---|---|---|
| `text` | Text | Required. The feed document as text, normally `{{HTTP Request.output.body}}`. A feed the HTTP Request node already parsed as JSON (a JSON Feed) is accepted too. Up to 10 MiB. |
| `base_url` | Base URL | The feed's own address. Turns relative links in the feed into absolute ones. |
| `max_items` | Max Items | Default 20, from 1 to 500. |
| `sort` | Sort | `newest` (default) puts the most recent items first and items without a date last. `feed` keeps the document's order. |
| `include_keywords` | Include Keywords | Comma-separated. Keep only items whose title or summary contains at least one, ignoring case. |
| `exclude_keywords` | Exclude Keywords | Comma-separated. Drop items whose title or summary contains any, ignoring case. |
| `since` | Since | A date or timestamp such as `2026-10-31` or `2026-10-31T08:00:00Z`. Drops older items. Items without a date are kept. |
| `only_new` | Only New | Return only items not seen in earlier runs of this node. Default off. Needs the app's database. |
| `on_first_run` | On First Run | With Only New. `baseline` (default) marks every current item as seen and returns none, so the first run does not flood the workflow. `emit` returns them. |
| `dedup_by` | Dedup By | With Only New. What identifies an item: `id` (default), `link` or `title`. Use `link` or `title` for feeds whose ids change. |
| `max_text_chars` | Max Text Chars | Longest plain-text `summary` and `content`. Default 2000. Longer text is cut and ends with an ellipsis. |

**Ports:** default (In → Out).

**Output:** `feed` (`title`, `link`, `description`, `language`, `updated`, `type`: `rss2`, `rss1`, `rss0`, `atom` or `json`), `items`, `latest` (the first returned item, or `null`), `count` (items returned), `total` (items in the feed before filtering), `new_count` (only with Only New: new items before the Max Items limit), `digest` (a Markdown bullet list, one `- [title](link)` line per returned item, ready for an AI Prompt, Send Email or File node). Each entry in `items` has `id`, `title`, `link`, `published`, `updated`, `author`, `authors`, `categories`, `summary`, `content`, `summary_html`, `content_html`, `image` and `enclosures` (a list of `url`, `type`, `size`). Dates are ISO-8601 timestamps, or `null` when the feed gives none.

**Loop over the items:** set a Loop node's Array Field to `items` and its Source Node to this node. A Loop cannot sit inside another Loop.

**Gotcha, Only New is at most once.** Items are marked as seen when this node runs. If a later node fails, those items are not offered again. To retry failed items, leave Only New off and keep your own list with Set Variable and Get Variable. Runs of one workflow that overlap in the same app or server take turns on the list, so an item is still delivered once. If something else has overwritten the saved list (the workflow variable `__feed_seen__<node id>`) with a value that is not a list of text keys, the node fails with `STATE_ERROR` instead of starting a new list; add a new Feed Parser node to start a fresh one.

**Gotcha, Only New needs a database.** The seen list lives in the workflow database, per node, up to 1000 items (the oldest are dropped first), and is removed with the workflow. Where no database is available, for example `aerini-server serve` without one, the node fails with `PERSIST_UNAVAILABLE` instead of returning every item on every run.

**Gotcha, `summary_html` and `content_html` are raw feed HTML.** Do not put them into Send Email with HTML on, or into a widget, unescaped. `summary` and `content` are plain text with the tags removed.

**Gotcha, only web addresses are kept.** `link`, `image`, `enclosures[].url` and the feed's own `link` keep `http`, `https` and relative addresses. A value with another scheme (`javascript:`, `data:` or `file:`, for example), or one that is not a valid address, is dropped: `link` becomes empty text, `image` becomes `null` and the enclosure is left out. When an entry has several links, the first usable one is used. In `digest`, spaces, parentheses, angle brackets and control characters in a link are percent-encoded. Titles and links are still text chosen by whoever runs the feed, so treat them as untrusted input when you pass them to an AI Prompt.

**Gotcha, encoding.** HTTP Request turns the response into text as UTF-8 before this node sees it, so a feed in another encoding (for example ISO-8859-1) can arrive with replacement characters that this node cannot repair. Feed Parser itself ignores the encoding named in the feed's XML header, because the text is already decoded.

**Errors:** `MISSING_INPUT` (Text is blank), `INPUT_TOO_LARGE` (over 10 MiB), `NOT_A_FEED` (the text is not a feed, often an HTML page or an error response), `INVALID_CONFIG` (a field holds a value it cannot read), `PERSIST_UNAVAILABLE`, `STATE_ERROR` (the seen list could not be read or saved).

### Set Variable

Store a value in a named workflow variable, so any node downstream in the same run can read it back, either through the Get Variable node or an expression.

| Field | Label | Notes |
|---|---|---|
| `key` | Key | Required. Variable name. |
| `value` | Value | Value to store, any JSON type. |
| `persist` | Persist | When on, also saves the value to disk so it survives between runs, instead of only lasting for this one. Default off. In server mode running a single workflow with no database attached, this has no effect: the value still works for the rest of the current run, and the workflow logs a warning that nothing was saved to disk. If the save to disk fails, the node fails with `DB_ERROR` instead of succeeding. |

**Ports:** default (In → Out).

**Output:** `key`, `value`.

**Gotcha:** run logs for Set Variable and Get Variable show the variable's name and the type and size of its value, never the value itself. A variable set here is readable by name from the moment this node succeeds onward, using `{{$vars.key}}` in any downstream node's field, or from a Get Variable node placed later in the same branch. See [Expressions](expressions.md) for the `$vars` syntax. Inside a Loop body it works the same way: the value is written each time the node succeeds, so later body nodes and later iterations read it. A Set Variable that is skipped in an iteration (disabled, or on an If or Switch branch that did not fire) writes nothing and the variable keeps its earlier value.

### Get Variable

Read a named workflow variable set earlier in the run by a Set Variable node.

| Field | Label | Notes |
|---|---|---|
| `key` | Key | Required. Variable name to retrieve. |
| `persist` | Persist | When on, falls back to the on-disk value if the variable wasn't set earlier in this run. Default off. |
| `default` | Default | Value to return if the variable isn't found anywhere. |

**Ports:** default (In → Out).

**Output:** `key`, `value`, `found`.

**Gotcha:** `{{$vars.key}}` does the same lookup inline, without a dedicated node. Reach for Get Variable when you want the missing-variable case to be an explicit, visible step in the workflow (with its own Default field); reach for `$vars` when you just need the value slotted into another field's text.

### Text to File

Convert a text string into a file object. Commonly used between AI Prompt and Save to Folder, to write an AI model's reply to disk. Sets the filename, extension, and MIME type together through a combined picker.

The config panel replaces the raw Filename/MIME Type/Format fields with a combined picker: pick a format and the filename's extension and MIME type update together; type your own filename and, if it ends in a recognized extension, format and MIME type sync back the other way.

| Field | Label | Notes |
|---|---|---|
| `filename` | File Name | E.g. `report.pdf`. |
| `format` | Format | Set by the Format picker: Plain Text (`.txt`), Markdown (`.md`), HTML (`.html`), CSV (`.csv`), JSON (`.json`), PDF (`.pdf`), or Word (`.docx`). |
| `mime_type` | Mime Type | Auto-set by the Format picker. Only override this directly if you actually need a non-standard MIME type for the format you picked. |

**Ports:** default (In → Out).

PDF output uses the built-in Helvetica font with real glyph widths, so long lines and long words wrap inside the margins. That font covers Latin-1 plus common punctuation; any other character (CJK, emoji) is replaced with `?` and the node log says how many. In PDF and Word output only matched markdown emphasis is interpreted: `2 * 3 * 4` and `*.txt` stay as typed. An unrecognized `format` fails with `INVALID_FORMAT`; an unrecognized filename extension is passed through as plain text. When `mime_type` is blank it follows the format (`text/csv`, `application/json`, `text/html`, `text/markdown`, `text/plain`, `application/pdf`, or the Word type).

### Output

Mark the final output of the workflow. Required for the Chat Panel and the [embeddable widget](widget-embedding.md).

| Field | Label | Notes |
|---|---|---|
| `label` | Label | Shown above the result. Default `Result`. |
| `source_node` | Source Node | Which node's output to display. Leave blank to use whatever data reaches this node directly: the output of the node wired into this one. |
| `field` | Field | A specific field to pull out, e.g. `content` or `body.text`. Leave blank to show everything. |

**Ports:** default (In → Out).

**Output:** `value`, `label`, `type` (detected type: string, number, boolean, object, array, or null), `output_type` (set to `media_batch` when Value is a media payload).

## Notes and group frames

Notes are not nodes. They have no ports, never run and never appear in a run's results, but they are saved with the workflow.

- **Sticky note.** Press `N`, or right-click empty canvas and choose **Add sticky note here**. Double-click to type. A note's height never drops below its text. Drag any edge or corner of a selected note to resize it; the height grows with the text.
- **Group frame.** A titled, translucent box for labelling a stage such as "Fetch → Parse → Summarize". Select some nodes and press `Ctrl+G` to draw one around them, or right-click empty canvas for an empty one. Drag its title bar to move the frame together with every node inside it (hold `Alt` to move only the frame); drag the edges to resize it. Only the title bar and border react to the mouse, so you can still pan and box-select across a frame. **Convert to group frame** and **Convert to sticky note** are in a note's right-click menu.
- **Right-click menu.** Right-click a note or frame to edit its text or title, pick a colour and a text size (S, M, L or XL; a frame's size is its title's), duplicate or delete it, or convert it. A frame also has **Fit to contents**, which resizes it to wrap the nodes and notes inside it as one undo step. Select some nodes, right-click, and choose **Group in frame** to draw a frame around them; it does the same as `Ctrl+G`.
- **Templates.** Right-click empty canvas and choose **Add section frame here** for a frame titled "Section", or **Add to-do note here** for a note with a heading and three checklist lines.
- **Drop target.** While you drag nodes, the smallest frame that fully contains everything you are dragging gets a solid, thicker border, so you can see which frame they will sit in. It is only a highlight; frames do not store which nodes they hold.
- **Notes list.** The **Notes** button in the sidebar lists every note and frame, frames first, each group from top to bottom. Click one to select it and bring it to the middle of the canvas; if notes are hidden, this shows them again.
- **Layers.** Frames and notes are drawn under the wires and every node, so a note never covers a node.
- **Formatting.** `**bold**`, `[text](https://example.com)` links, `- [ ]` / `- [x]` checklist lines and a heading when a line starts with `# `. Click a checkbox on the canvas to tick it. Nothing else is interpreted, and notes never run code or load anything. The editor has buttons for bold, link and checklist, plus `Ctrl+B` and `Ctrl+K`.
- **Links.** Only `http` and `https` links without a user name or password are made clickable; anything else stays plain text. `Ctrl`/`Cmd`+click a link to follow it. A dialog first shows the real site and the full address, because the label can say anything, and nothing opens until you confirm. An international site name is shown in its `xn--` form. The desktop app opens the link in your default browser, and the browser version opens a new tab.
- **Show or hide.** `Shift+N`, or the notes button next to the zoom controls, hides every note and frame, for a screenshot or a busy canvas. Hidden notes are kept, and a **Notes hidden** chip in the status bar (click it to show them again) appears while any are hidden. This setting is stored on your computer and not in the workflow, so it applies to every workflow and does not mark the workflow as changed.

## What's next

- [Expressions](expressions.md): the `{{...}}` syntax referenced throughout this page, full syntax and available context.
- [Concepts](../getting-started/concepts.md): the mental model this page assumes.
- [Glossary](../glossary.md): quick lookup for any term on this page.
