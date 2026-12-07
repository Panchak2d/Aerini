# Workflow File Format

This page documents the JSON shape of a workflow: every top-level field, what a node and a connection look like on the wire, and which fields are required. It assumes you already know what a workflow, node, and connection are; see [Concepts](../getting-started/concepts.md) first if not.

## The file itself

A workflow is plain JSON, saved with a `.aerini` extension by convention. A `.json` file with the same shape works the same way, see [Workflow file](../glossary.md#workflow-file). This is the shape Aerini's own database stores, the shape exchanged between the desktop frontend and the engine, and the shape the scheduler loads for a background run.

## JSON Schema

A JSON Schema (draft 2020-12) for this shape is generated from the engine's own types and kept in the repository as `docs/reference/workflow.schema.json`. Use it to check a hand-written or generated file before you import it. It checks field names, value types, and which fields are required, the same things the tables below describe. It does not check that a `node_type_id` exists, that a node's `config` is valid for that node, or that connections fit a node's ports; the [Node Catalog](node-catalog.md) lists what each node accepts. The schema describes the current [schema version](#schema-version).

## Top-level fields

| Field | Type | Required | Default / notes |
|---|---|---|---|
| `schema_version` | string | No | See [Schema version](#schema-version) below. |
| `id` | string | Yes | Unique ID for this workflow. |
| `name` | string | Yes | Display name shown in the Workflows sidebar and window title. |
| `description` | string | No | Defaults to an empty string. Not currently editable from the desktop UI; present in the schema for hand-authored or generated files. |
| `nodes` | array of [node objects](#nodes) | Yes | Every box on the canvas, including trigger nodes. |
| `edges` | array of [connection objects](#connections) | Yes | Called a "connection" everywhere else in these docs; the JSON key is `edges`. |
| `metadata` | object | No | Defaults per field if omitted, see [Metadata](#metadata) below. |
| `max_duration_secs` | number | No | Wall-clock limit for the whole run, in seconds. The executor clamps any value to the 10 to 86400 range. Omit for no limit. |
| `unlimited_duration` | boolean | No | Defaults to `false`. Only takes effect on a manual run started from the desktop app; scheduled and background runs never read this field. When `true`, the run ignores both the server's duration ceiling and this workflow's own `max_duration_secs`. |
| `parallel_execution` | boolean | No | Defaults to `false`. When `true`, independent branches run concurrently instead of one after another. |
| `max_concurrent_nodes` | number | No | Caps simultaneous node tasks when `parallel_execution` is `true`. Falls back to 8 if unset. |
| `settings` | object | No | Currently holds only `chat`, see [Chat settings](#chat-settings) below. |
| `annotations` | array of [annotation objects](#annotations) | No | Defaults to `[]` and is left out of a saved file when empty. Sticky notes and group frames drawn on the canvas; the engine never runs them. At most 500 are kept. |

### Annotations

An annotation is a sticky note or a group frame drawn on the canvas. It has no ports, never runs and never appears in `nodes`. A workflow saved before annotations existed, or by an older build, simply has none.

| Field | Type | Required | Default / notes |
|---|---|---|---|
| `id` | string | Yes | Unique ID within the workflow. |
| `kind` | string | No | `"note"` (default) or `"frame"`, a titled box for labelling a group of nodes. An entry with any other `kind` is skipped when the file is opened. |
| `x`, `y` | number | Yes | Top-left corner on the canvas. |
| `w` | number | No | Width in canvas units. Absent means the default for the kind. |
| `h` | number | No | Height in canvas units. Absent means a note grows to fit its text; a frame uses a default height. |
| `text` | string | No | A note's text, up to 10 000 characters (longer text is cut). `**bold**`, `[label](https://…)` links, `- [ ]` / `- [x]` checkbox lines and a leading `# ` heading are drawn; nothing else is interpreted. |
| `title` | string | No | A frame's title, up to 120 characters (longer text is cut). A frame has no `text`. |
| `color` | string | No | `default`, `yellow`, `blue`, `green` or `red`. Any other value is shown as `default`. |
| `size` | string | No | Text size: `s`, `m`, `l` or `xl`. Absent, or any other value, is shown as `m`. A note's size applies to its text, a frame's to its title. |

Extra annotations beyond 500 are dropped and over-long text is cut rather than rejected, so saving never fails because of a note. A workflow whose `nodes` list still holds an old `note` entry is read as an annotation.

### Metadata

The `metadata` object as a whole is optional: leave it out entirely and every field below falls back to its default. Include it, though, and `author`, `created_at`, and `updated_at` are required inside it; only `tags` and `collection_id` keep their own per-field defaults regardless.

| Field | Type | Default when `metadata` is absent |
|---|---|---|
| `author` | string | `"user"` |
| `created_at` | string, ISO-8601 | current time |
| `updated_at` | string, ISO-8601 | current time |
| `version` | string | `"1.0.0"`. A free-form label, not the same field as the top-level `schema_version`. |
| `tags` | array of strings | `[]` |
| `collection_id` | string or `null` | `null` |

`collection_id` references a named collection in the Workflows sidebar by ID. The collection's own name and color live outside the workflow file; a missing or `null` `collection_id` leaves the workflow Uncategorized.

The desktop app cleans `tags` when it opens a workflow: entries that are not strings or are empty after trimming are dropped, tags that differ only by letter case count as one (the first spelling is kept), a tag is cut to 32 characters, and only the first 20 are kept. The file on disk is not rewritten until the workflow is saved.

### Chat settings

`settings.chat` mirrors the Chat Panel toggles set from the Workflow Settings modal. Each field defaults independently, so a file that sets only some of them still loads correctly. See [Chat Panel](../guide/chat-panel.md) for what each toggle actually does in the app.

| Field | Type | Default |
|---|---|---|
| `allow_attachments` | boolean | `false` |
| `allow_image_responses` | boolean | `true` |
| `max_message_length` | number | `2000` |
| `session_persistence` | boolean | `true` |
| `show_branding` | boolean | `true` |

## Nodes

Aerini has no separate top-level list for triggers. Manual Trigger, Schedule, and Webhook are ordinary entries in `nodes`, identified by the `node_type_id` values `manual_trigger`, `schedule`, and `webhook`.

| Field | Type | Required | Default / notes |
|---|---|---|---|
| `id` | string | Yes | Unique within this workflow, e.g. `"node_abc123"`. A second node with the same ID makes the run fail before any node starts. |
| `node_type_id` | string | Yes | Which node implementation to run, e.g. `"http_request"`. See [Nodes Reference](../guide/nodes.md) for every valid value. |
| `node_type` | string | Yes | One of `"action"`, `"ai"`, `"logic"`, `"utility"`. Controls which palette section the node appears in; has no effect on execution. |
| `name` | string | Yes | Label shown on the canvas block. |
| `config` | object | No | Defaults to `{}`. Node-specific settings from the config panel; shape depends entirely on `node_type_id`, see [Nodes Reference](../guide/nodes.md). |
| `credentials` | object | No | Defaults to `{}`. Maps a config field name to a saved credential's ID, e.g. `{"api_key": "openai-prod"}`. The secret itself never appears in this file, see [Credentials](../guide/credentials.md). |
| `input_schema` | object | Yes | JSON Schema the node's input must match. The app always writes `{}` for a node with no schema of its own; the key still has to be present. |
| `output_schema` | object | Yes | Same rule as `input_schema`, for the node's output. |
| `retry` | object | No | Defaults to one attempt, no automatic retry, see [Retry](#retry) below. |
| `fallback_node` | string or `null` | No | Reserved for future use. Not read by the executor in the current version. |
| `disabled` | boolean | No | Defaults to `false`. When `true`, the executor skips the node and treats it as if it succeeded with empty output. |
| `position` | object | No | Defaults to `{"x": 0, "y": 0}`. Canvas coordinates, `{"x": number, "y": number}`, ignored by the executor. |

The desktop app also writes `ports` and `dynamic_ports` into every saved node object, canvas metadata it uses to draw connection points. Neither is read by the engine; a file that leaves them out loads fine.

A number, integer or true-or-false config field may hold a string that is a single `{{...}}` reference. The engine converts the resolved text to the field's type before the node runs. Older builds keep the string as is, so the node falls back to that field's default.

### Retry

| Field | Type | Default |
|---|---|---|
| `max_attempts` | number | `1` |
| `backoff_ms` | number | `500` |

`max_attempts: 1` means no automatic retry. A node with side effects, an email send or an HTTP POST, only retries on its own if a workflow author raises this above 1 from the Retry UI.

The engine clamps `max_attempts` to between 1 and 10 when it runs a node, and the Tries field (under Advanced) in the desktop app stops at 10 to match.

## Connections

A connection is the line drawn from one node's output to another's input; the JSON key for the array holding them is `edges`, and each entry below is one connection.

| Field | Type | Required | Default / notes |
|---|---|---|---|
| `id` | string | Yes | Unique ID for this connection. |
| `from_node` | string | Yes | Source node's `id`. |
| `from_port` | string | Yes | Output port name on the source node, e.g. `"output"`, or a branch name such as `"on_true"` for a node with more than one output. |
| `to_node` | string | Yes | Target node's `id`. |
| `to_port` | string | Yes | Input port name on the target node, e.g. `"input"`. At most one connection may end on a given input port unless that port is multi-input; see [Input port arity](#input-port-arity). |
| `condition` | string or `null` | No | Expression the canvas uses to decide whether to draw the line. Not evaluated by the executor: routing follows `from_port` alone. |
| `on_success` | string or `null` | No | Alternate target node ID activated when the source node succeeds, used to register an extra reachability edge. |
| `on_failure` | string or `null` | No | Target node ID the executor routes to when the source node fails after every retry attempt, instead of aborting the run. The target runs only when the route fires, after the source node, and does not need a connection from it. It cannot be a node that runs before the source: that is a cycle and the run fails with `CycleDetected`. |

### Input port arity

An input port accepts one connection unless its node type declares it multi-input; Merge's input is the only built-in one. Any number of connections may leave an output port. A node type marks a multi-input port with `"arity": "multi"` on the port in its descriptor; ports without `arity` accept one connection. The desktop app copies descriptor ports into each saved node's `ports`, but the engine reads arity from the node type, not from the file.

Before any node runs, the engine rejects a workflow that puts two or more connections on a single-input port and returns `PortArityViolation`: `Input port 'input' on node 'n_c' accepts one connection but has 2; remove the extra wires or route them through a Merge node`. Only the first violation, in `edges` order, is reported. The desktop app opens such a file with every connection intact, marks the port in red, and warns once; Run then fails with the error above.

## Schema version

Every workflow file carries a `schema_version` field so whatever loads it knows which shape to expect. As of Aerini 0.4.0 the format hasn't changed since it was introduced, so this is `"1.0"` everywhere and there is nothing to migrate yet. A file with no `schema_version` field at all, saved before the field existed, is treated as the oldest version this build knows and loads normally.

What happens for a version that's older, newer, or otherwise mismatched, and what runs when a migration path actually exists, is covered in [Updating §Opening older or newer workflow files](../operations/updating.md#opening-older-or-newer-workflow-files) rather than repeated here. A version-by-version history of format changes will live in `schema-migrations.md` once there is more than one version to show.

## aerini-server's exported config

Choosing **Export → Export for Server** writes a config file, `aerini-server.json`, whose `workflow_json` field holds this exact schema, unmodified, as a JSON string, the same shape the desktop app already has saved to its own database. `aerini-server serve` reads that file and loads the workflow the same way the desktop app does. See [Server Deployment](../operations/server-deploy.md) and [Server CLI Reference](../operations/server-cli-reference.md#serve) for the rest of that config file and the flags around it.

## What Export writes

**Export → Export workflow** and **Export → Export All** write this same schema, field for field, with one deliberate exception: `metadata.collection_id` is always written as `null`. Collection membership is this sidebar's local folder organization, not a portable property of the workflow itself, so it never leaves the app through an exported file.

Everything else, including `parallel_execution`, `unlimited_duration`, `max_concurrent_nodes`, `settings`, and the rest of `metadata`, is written exactly as it stands in the workflow being exported, omitted only where [Top-level fields](#top-level-fields) above already says the native format omits an at-default field. Re-importing an exported file restores all of it; the workflow lands in Uncategorized, since collection membership is the one thing an export never carries.

A `.json` file works the same as a `.aerini` file here too, see [Workflow file](../glossary.md#workflow-file).

## What's next

- [Concepts](../getting-started/concepts.md), for what a workflow, node, and connection are before reading their JSON shape
- [Nodes Reference](../guide/nodes.md), for what belongs inside a given node type's `config`
- [Credentials](../guide/credentials.md), for how the `credentials` map resolves to a real secret at run time
- `schema-migrations.md`, for a version-by-version history once the format has more than one version to show
