# Writing a Plugin Node

A plugin is a node type distributed as a compiled `.wasm` file instead of Rust source merged into `aerini-engine`. You write it in any language that targets `wasm32-wasip2`, build it, and drop the file into a plugin directory; Aerini loads it at startup or on demand and it behaves like any other node in the palette, on the canvas, and in a running workflow. This page covers that path end to end: the interface you implement, what the optional extensions cost, the sandbox you run inside, and how installation and signing actually work. It assumes you've read [Architecture](architecture.md), which covers `plugin_loader/` in outline, and [Nodes Reference](../guide/nodes.md), for what a node looks like from a workflow author's side. Adding a node compiled directly into the engine instead is [Adding a Built-in Node](node-authoring.md)'s job, a different artifact with a different build and registration story.

## Plugin licensing

A plugin runs in-process, inside the same Wasmtime sandbox as the host, linked against `aerini-engine/wit/node.wit` — not a separate process talking over a socket or pipe. That's the kind of tight coupling AGPL-3.0 treats as part of the same combined work rather than an independent one, so a plugin distributed alongside Aerini needs an AGPL-3.0-compatible license: AGPL-3.0, GPL-3.0, LGPL-3.0, Apache-2.0, MIT, and BSD all qualify; a closed, source-unavailable license doesn't. If you need to keep a plugin's source closed, the commercial license that covers the rest of Aerini covers this too — see [Why Aerini is dual-licensed](../dual-licensing.md).

## The node interface

Every plugin implements one required WIT interface, declared in `aerini-engine/wit/node.wit`:

```wit
interface node {
    describe: func() -> node-descriptor;
    execute: func(input: node-input) -> node-output;
}
```

`describe()` runs once, at load time, and its return value (`type_id`, `display_name`, `category`, `description`, and the two JSON Schema strings) is cached for the process's whole lifetime. Nothing you return from it can change without a reload. `category` is one of `"action"`, `"ai"`, `"logic"`, or `"utility"`, the same four `NodeType` variants built-in nodes use; anything else falls back to `"action"` with a warning logged, not a load failure.

`execute()` runs once per workflow run that reaches the node. `node-input.params` carries your node's resolved configuration as a flat list of key/value pairs, already past credential resolution: if a workflow author connects a saved credential to one of your fields, you receive the plaintext value directly, the same as a built-in node would, never an id you have to look up. A nested object or array in the config comes through as its JSON text under that key, which is awkward to reconstruct field by field, so the host also always includes one extra entry, key `__aerini_input_json`, whose value is the entire merged config as one JSON object string. Parse that once instead of walking the flat list if your schema has anything beyond flat scalars. On the rare chance your own schema already defines a field literally named `__aerini_input_json`, the host skips synthesizing its own entry rather than overwriting yours, so you always get your own value back and never host-synthesized data standing in for it silently. The `credentials` field on `node-input` also carries every resolved credential value, keyed by the same config field name — the same values `params` carries, kept there too for backward compatibility with plugins that only read `params`. Read `credentials` directly if you want the resolved secrets without the rest of the merged config alongside them.

In the config panel, string, number, boolean, enum, and string-array properties get ordinary form fields. A property declared as `type: "object"`, or as an array whose `items` aren't plain strings, has no form control, so the panel edits the node's config as JSON in an **Advanced: full config (JSON)** section instead (headed **Configuration** when no other property gets a form field). The same happens for any property whose stored value is an object or array its ordinary form field couldn't keep intact, such as an array of file objects under a property declared without `items`, and for a saved node whose plugin is no longer installed, which is edited from the schema saved in the workflow. That node shows a "?" chip on the canvas, and its panel opens with a **Node type not available** notice, shown whenever the type isn't registered in the running app (a plugin that isn't installed, or a retired built-in id). Test still runs and reports the engine's `Node type '...' is not registered` error. Credential fields (`api_key`, `password`, or anything annotated `x-aerini-credential`) are left out of that JSON and managed in the **Connection** section. A property called `files`, `sources`, `subfolders`, `folder_path`, `overwrite`, or `attachments` gets an ordinary field like any other. Built-in nodes use those names for their own custom controls, but that special handling is limited to the built-in nodes themselves.

Return `node-output` with `success` and `data` set for a normal result, or `success: false` with `error-code`/`error-message` for an expected failure, the same distinction `NodeOutput::failure` and `NodeOutput::success` make for a built-in node. Set `recoverable` when the executor's retry policy should get another attempt at the same input; don't set it for a failure that will produce the identical result every time. Never rely on a Rust panic, or your host language's equivalent, to signal failure: a trap is treated as unrecoverable no matter what actually went wrong, and the workflow just sees `wasm_trap` with no detail from inside your code.

## Building the template

`examples/plugin-template/` is a complete, minimal plugin: an Echo node that returns whatever you pass into a `message` field.

```toml
[package]
name = "aerini-plugin-echo"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
wit-bindgen = "0.63.0"
```

```rust
wit_bindgen::generate!({ world: "aerini-node" });

use exports::aerini::plugin::node::{Guest, NodeDescriptor, NodeInput, NodeOutput};

struct EchoPlugin;

impl Guest for EchoPlugin {
    fn describe() -> NodeDescriptor {
        NodeDescriptor {
            type_id: "com.example.echo".to_string(),
            display_name: "Echo".to_string(),
            category: "utility".to_string(),
            description: "Echoes the message parameter to output.".to_string(),
            input_schema: r#"{"type":"object","properties":{"message":{"type":"string"}},"required":["message"]}"#.to_string(),
            output_schema: r#"{"type":"object","properties":{"echo":{"type":"string"}}}"#.to_string(),
        }
    }

    fn execute(input: NodeInput) -> NodeOutput {
        let message = input.params.iter().find(|p| p.key == "message").map(|p| p.value.as_str()).unwrap_or("");
        NodeOutput {
            success: true,
            data: format!(r#"{{"echo":"{message}"}}"#),
            error_code: String::new(),
            error_message: String::new(),
            recoverable: false,
        }
    }
}

export!(EchoPlugin);
```

Build it with the `wasm32-wasip2` target, added once via `rustup target add wasm32-wasip2`:

```bash
cargo build --target wasm32-wasip2 --release
```

The output lands at `target/wasm32-wasip2/release/aerini_plugin_echo.wasm`. Use `type_id` in reverse-domain form (`com.yourname.your-node`) so it doesn't collide with a future built-in or someone else's plugin; see [Installing your plugin](#installing-your-plugin) for what actually happens on a collision. Rename the crate, fill in your own `describe()` and `execute()`, and you have a working node. Everything past this point is optional.

## Icon and identity metadata

By default a plugin gets no icon (a generic glyph is shown instead), an empty author field, and version `"1.0.0"`. To set your own, export a second, additive interface alongside `node`:

```wit
interface metadata {
    record plugin-metadata {
        version: string,
        author: string,
        icon: string,
    }
    describe-metadata: func() -> plugin-metadata;
}
```

Target the `aerini-node-with-metadata` world in your `generate!` call instead of plain `aerini-node`; the host tries this shape first when loading any plugin and falls back to the base interface automatically, so this costs you nothing in compatibility either direction. `icon` is inner SVG shape markup only, not a full `<svg>` document: `<path>`, `<circle>`, `<rect>`, `<line>`, `<ellipse>`, `<polygon>`, `<polyline>`, and `<g>` are allowed, rendered stroke-only inside a fixed 24x24 viewBox to match the built-in node icon style. Anything outside that allowlist, including `<script>`, `<style>`, `<image>`, `<use>`, event-handler attributes, and a `style` attribute, is stripped by the host before it ever reaches the page; an empty or invalid icon just falls back to the generic glyph rather than failing the load. Leaving any field in `plugin-metadata` empty falls back to the same default that field would have gotten without the interface at all, so you can implement only the parts you care about.

## Trigger plugins

A plugin can supply its own trigger instead of running once per execution: export `trigger` alongside `node`, targeting the `aerini-node-with-trigger` world.

```wit
interface trigger {
    record trigger-event {
        data: string,
    }
    events: async func(config: string) -> stream<trigger-event>;
}
```

The host keeps one instance of a trigger-capable plugin alive per placement and reads events from the stream `events()` returns; each event starts a new workflow run with that event's `data` as input. This is genuinely a different build, not just a different function: `events` is async, which requires the WASI Preview 3 / component-model-async ABI instead of the synchronous one `describe`/`execute` use, so a trigger plugin needs the `wasip3` crate (which re-exports its own `wit_bindgen::generate!`) rather than plain `wit-bindgen`. The host detects trigger capability by actually compiling and link-checking your file against a second, async-only engine at load time, not by anything you declare in `describe()`; there's no `"trigger"` category, and `category` in `describe()` stays one of the four normal values regardless. `examples/plugin-template/trigger-example/` is a complete reference implementation of a fixed-interval heartbeat trigger, built the same way (`cargo build --target wasm32-wasip2 --release` from inside that directory).

The 30-second deadline described below still bounds the initial `events(config)` call itself, the same figure and same reason: the host has to know the call started, not just handed back an inert stream. Once that stream is returned, it stays open indefinitely: a trigger is meant to keep running, so waiting between events is never timed out, and the 64 MiB memory cap and SSRF-filtered outbound HTTP still apply throughout. What is stopped is a trigger that keeps *executing* without doing anything the host can see: if the guest runs for 30 seconds without calling an import (WASI, `wasi:http`, `storage` or `fs-watch`) and without delivering an event, the host stops it and reports a trigger error. A trigger parked in a host call such as a sleep, or waiting for its next event, is not affected, so a long computation between events needs an occasional host call (reading the clock is enough).

When a trigger fails to start, stops, or its stream ends, the host starts it again after a pause that begins at 5 seconds and doubles up to 5 minutes. A run that delivers an event or lasts at least a minute resets the pause, and an identical error is reported at most once every 5 minutes. The host looks for the plugin in the plugin directory: the one set in the desktop app's Settings (a change applies to the next workflow started in the background; a running one keeps the directory it started with) or the one passed to `aerini-server` with `--plugin-dir`.

A trigger plugin can also set its icon, author, and version. Export `metadata`, described in [Icon and identity metadata](#icon-and-identity-metadata), next to `node` and `trigger` by targeting the `aerini-node-with-trigger-and-metadata` world. Plugins built against `aerini-node-with-trigger` load unchanged and get the same defaults as any plugin without `metadata`.

In the editor, a trigger-capable plugin is listed under **Triggers** in the node palette with its **Plugin** badge, whatever category it declares, and is accepted as a workflow's entry node: it has no input port, Run no longer stops with "No trigger node found", and the Monitor and Background Runs panels treat the workflow as one with a trigger. **Run** executes the plugin node once as an ordinary step, without starting `events()`; only starting the workflow in the background starts the event stream. The Monitor shows **Listening** for a running trigger-plugin workflow while it waits for an event. A plugin that reports its next event keeps a countdown instead; see [Showing a countdown to the next event](#showing-a-countdown-to-the-next-event).

## Showing a countdown to the next event

By default the Background Runs panel shows a running trigger plugin as "running", because the host cannot know when your plugin will emit next. A plugin that does know can say so by importing `trigger-schedule`:

```wit
interface trigger-schedule {
    enum schedule-error {
        in-past,
        unavailable,
    }
    report-next-fire: func(unix-millis: u64) -> result<_, schedule-error>;
}
```

Target the `aerini-node-with-trigger-and-next-fire` world, which exports `node` and `trigger` and imports `trigger-schedule`. Call `report-next-fire` with the time of the next expected event, in milliseconds since the Unix epoch, once when `events` starts and again after each event. The panel then shows "next in Ns" and counts down. `examples/plugin-template/trigger-example/` does exactly this.

The report is for display only. It never starts, delays, or skips a run: an event starts a run only when your plugin writes it to the stream, whatever time you reported. The host checks each report:

- A time up to 5 seconds in the past is accepted and shown as now. An earlier time returns `in-past` and is ignored.
- A time more than 30 days ahead is shown as 30 days ahead and still returns success.
- Calling it where no trigger instance is running, such as from `describe` or `execute`, returns `unavailable`.

Treat any error as harmless and carry on. The host keeps only the latest accepted time for each running trigger and clears it when the workflow is stopped or the plugin restarts, so report again after a restart. If the reported time passes and no new report arrives, the panel shows "running…" until one does. Reports are published at most about once a second.

A plugin that never calls `report-next-fire`, and every plugin built against an earlier world, keeps showing "running". A plugin that wants `metadata` as well declares its own world with both exports and the import, the same way [Storage](#storage) describes for combining optional capabilities; the host links `trigger-schedule` for every trigger plugin.

## Storage

A plugin can also import a small key-value store the host provides, scoped per plugin `type_id` rather than per placement, so every workflow using your plugin shares one namespace:

```wit
interface storage {
    get: func(key: string) -> option<string>;
    set: func(key: string, value: string) -> result<_, storage-error>;
    delete: func(key: string);
    list-keys: func(prefix: string) -> result<list<string>, storage-error>;
}
```

This is an import, not an export: the host links it into every plugin's linker unconditionally, so a plugin built before this interface existed is unaffected, and one that wants it just declares the import in its own hand-written world (or targets `aerini-node-with-storage`, the convenience world that pairs it with `node`). It's meant for small durable notes, not a general-purpose database: hosts enforce a per-plugin quota on total bytes and key count, and `set`/`list-keys` return a `storage-error` on `key-too-long`, `value-too-large`, `quota-exceeded`, or a backend `unavailable`. `get` and `delete` never fail; a backend problem there just looks like "key absent" rather than an error, since neither can lose data you've already confirmed was written. Every call is a no-op during `describe()`, before your plugin's own `type_id` is even known to scope storage by; it's only backed by a real store once `execute()` runs.

## Filesystem watching

A plugin can also import a filesystem-watching capability, distinct from `trigger`'s async event stream:

```wit
interface fs-watch {
    record watch-target {
        path: string,
        recursive: bool,
        events: list<string>,
    }
    record fs-event {
        event-type: string,
        path: string,
        previous-path: string,
        name: string,
        extension: string,
        size: u64,
        is-directory: bool,
        observed-at: string,
    }
    enum watch-error {
        path-not-found,
        permission-denied,
        invalid-config,
        quota-exceeded,
        unavailable,
    }
    record poll-result {
        events: list<fs-event>,
        overflowed: bool,
    }
    poll: func(target: watch-target) -> result<poll-result, watch-error>;
    unwatch: func(target: watch-target);
}
```

Like `storage`, this is an import the host links into every plugin's linker unconditionally, so a plugin built before this interface existed is unaffected, and one that wants it just declares the import in its own hand-written world (or targets `aerini-node-with-fs-watch`, the convenience world that pairs it with `node`). Unlike `trigger`, `poll` is fully synchronous and callable from a normal `execute()` — call it once per run, typically driven by a Schedule node on whatever interval you want, rather than from a trigger plugin's event stream (see "Trigger plugins" above).

`path` must be absolute — the host has no concept of a plugin's working directory to resolve a relative one against — and `events` must be a non-empty list drawn from `"created"`, `"modified"`, `"deleted"`, `"renamed"`; either mistake fails with `invalid-config` before any watch starts. Two `poll` calls are "the same target," sharing one continuously-running watch and one event buffer, when `path` (after canonicalizing), `recursive`, and `events` all match exactly; changing any of them starts a distinct watch. Watches are scoped per plugin `type_id`, the same way `storage` is: every execution of your plugin, across every workflow and placement, that polls an equivalent target shares one buffer. `unwatch` stops a watch early and is not an error if none is running; a target nobody polls for long enough is reaped automatically either way.

The host applies its own limits before any of this reaches your plugin: at most 25 distinct active targets per plugin `type_id` (`quota-exceeded` once hit, not a value your plugin can raise), a 500-event buffer per target (oldest dropped first, `overflowed` set on the next `poll` when that happens), and a 300ms coalescing window that folds rapid duplicate notifications for the same path and event kind into one buffered event rather than many. A rename's split `From`/`To` notifications are paired into one `renamed` event if they arrive within 500ms of each other; past that, each is reported on its own as a plain `deleted` or `created`. A target left unpolled for an hour has its underlying watcher stopped and its buffer discarded, freeing the OS watch descriptor; polling it again starts a fresh watch. When the server runs with `--file-sandbox-dir`, a `path` outside that directory fails with `permission-denied` (so does a path that does not exist, so a plugin cannot probe for files outside it), and a recursive watch there does not follow a symlink out of the directory. The desktop app has no such directory: a plugin may watch any absolute path, recursively, and learns whether it exists and the names, sizes and times of what changes under it, never file contents. The host does not ask the user per plugin, so installing a plugin that imports `fs-watch` is a decision to let it see that activity.

## The plugin sandbox

Each `execute()` call gets a fresh Wasmtime instance, never reused between calls, capped at 64 MiB of linear memory in total (summed over every memory it declares), 100,000 elements per table, and a 30-second wall-clock deadline; a trigger plugin's `events()` call is bound by the same 30 seconds to start its stream, but the returned stream has no deadline beyond the stall limit described under "Trigger plugins". When a trigger starts, the host tries each `.wasm` file in the plugin directory for up to 30 seconds to instantiate and `describe()`, starts no further file once the scan has run for 90 seconds, and skips any file whose signature sidecar is invalid without compiling or running it; a file that does not finish is named in the start error. Reading and writing files is fully denied; there are no preopened directories, so any file operation your plugin attempts fails (`fs-watch` above is the one exception, and it only reports changes). When a run is cancelled or times out, the guest is stopped at its next check, about 100 ms later; a host call already in progress, such as an HTTP request, finishes first. A successful result whose `data` is over 10 MiB fails with `wasm_output_too_large`, and an error code or message is cut to 4,096 characters. Outbound HTTP is the only network access available, and every request goes through the same SSRF policy the built-in HTTP Request and Database nodes enforce, with no per-plugin opt-out. [Security](../guide/security.md) covers this sandbox boundary as part of Aerini's overall security model, including how it compares to the Code (JS) node's much looser default; this page only restates the parts that change what you can build against.

## What happens to a bad plugin

A file that fails to compile against the Component Model, fails to link (missing an import the host doesn't provide), or doesn't export the `node` interface at all is skipped and logged as a warning; it never reaches the registry, and it doesn't stop any other plugin in the same directory from loading. A plugin that compiles and loads correctly but then panics, exceeds the 64 MiB memory cap, or runs past its deadline during `execute()` traps: the executor sees that as an unrecoverable failure with error code `wasm_trap`, with no way to recover the actual panic message or line from inside the sandbox. Design your `execute()` to return a normal `success: false` output for anything you can anticipate, and treat a trap as a bug to fix in your own code, not a condition a workflow author can work around.

## Signing your plugin

`examples/plugin-template/sign_plugin.py` generates and checks an optional `<file>.wasm.sig` sidecar next to your `.wasm` file: an Ed25519 signature over a BLAKE3 hash of the file's contents, under a keypair you generate and hold yourself.

```bash
python sign_plugin.py keygen --out publisher.key
python sign_plugin.py sign --key publisher.key --wasm aerini_plugin_echo.wasm
python sign_plugin.py verify --sig aerini_plugin_echo.wasm.sig
```

There's no central registry or certificate authority behind this: signing proves the file matches what you published under a given key and hasn't been altered since, not that anyone has reviewed it. An unsigned plugin loads exactly the same as a signed one; nothing here is required. What signing does change is what happens if the file changes later: if the content no longer matches the hash the sidecar declares, or the signature itself doesn't verify against the declared key, the plugin is rejected outright at load time rather than silently loaded anyway. The desktop app's Plugins panel shows a signature status per installed file and remembers the public key the first time it sees a valid one for a given `type_id`, so a later install claiming that same `type_id` under a different key is visibly a key change, not a silent takeover. Keep `publisher.key` private; anyone who has it can sign updates that your users' trust store will accept as coming from you.

## Installing your plugin

In the desktop app, the **Plugins** tab sets a plugin directory (a folder picker), then installs a `.wasm` file into it either through the file picker or by dragging the file onto the window; both paths end up at the same install step, and Aerini reloads the plugin registry live afterward, no restart needed. Picking a folder that already contains `.wasm` files loads them right away too; files you copy into the folder yourself aren't picked up until you press **Reload Plugins**. `aerini-server` instead reads every `.wasm` file in the directory passed via `--plugin-dir` at startup. A `type_id` that collides with a built-in node, or with another already-installed plugin, doesn't crash anything: the file stays on disk and shows up in the Plugins list, but with a warning that it isn't active until the id is changed. Multiple plugins can also be bundled and signed together as one `.aerinipkg` package for distribution; that packaging format is a separate concern from writing a single node and isn't covered here.

## The danger badge and plugin badge

Every plugin node triggers the same confirmation dialog as Shell Command, Code (JS), and Database, covered in [Nodes Reference](../guide/nodes.md). This is set by the host, not something your `describe()` or `execute()` can influence either way; there's no field to opt out of it, and there shouldn't be, since the warning exists for whoever's running a workflow, not for you as the plugin's author. The red canvas warning-triangle those three built-ins also show, though, stays scoped to just those three — plugin nodes don't get it. What every plugin node gets instead is a small, neutral badge (a filled circle with a "P") on the corner of its icon on the canvas, and next to its name in the config panel header: a plain identity marker, not a danger signal, with no bearing on the confirmation dialog above.

## What this page doesn't cover

[Adding a Built-in Node](node-authoring.md) covers the Rust-compiled-into-`aerini-engine` path, the same `Node` trait from a different, non-sandboxed side. [Desktop IPC Reference](desktop-ipc-reference.md) covers the Tauri commands behind the Plugins panel itself (`install_plugin_from_path`, `reload_plugins`, and the rest), if you need the exact request/response shape rather than the UI flow described above. [Security](../guide/security.md) is the full account of the sandbox this page only summarizes, including how it compares to every other node type Aerini treats as dangerous.
