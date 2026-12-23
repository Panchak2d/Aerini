# Chat Panel

The Chat Panel is a built-in chat window for talking to one of your workflows directly inside the desktop app, without building a separate front end or embedding anything on a web page. This page covers what makes it appear, starting a workflow so it can reply, sending and receiving messages, managing sessions, the settings that control it, and how it relates to the embeddable [Widget](widget-embedding.md) and the [AI Memory](nodes.md#ai-memory) node.

If you haven't read [Concepts](../getting-started/concepts.md) yet, do that first for what a node and a run are. To build a workflow Chat can talk to, see [Build a Chat Bot](chat-bot.md). This page also assumes you've seen the Webhook and Output entries in [Nodes Reference](nodes.md#webhook); it won't repeat their field-by-field settings.

## Opening Chat

There's no toggle for turning Chat on. The **Chat** button in the toolbar, and its shortcut `Ctrl+Shift+C` (`Cmd+Shift+C` on macOS), only appear once the current workflow has a **Webhook** node and an **Output** node somewhere on the canvas — add both and the button un-hides itself. Try the shortcut before that and Aerini tells you exactly what's missing: "This workflow needs a Webhook trigger and an Output node to use Chat."

With more than one Webhook or Output node on the same canvas, Chat uses whichever one it finds first while scanning the workflow; there's currently no way to pick a specific pair if you have several.

## Starting the workflow

Chat needs the workflow running as a background job to reply — the same "handed off to the scheduler" state [Background Runs](background-runs.md) describes, not a foreground **Run**. While the workflow isn't running, the panel shows one notice with a **Start** button: centered in the panel when the session has no messages yet, and as a banner above the conversation once there are some. Once the workflow is running, the centered notice loses its button and just tells you to send a message. **Start** does exactly what the toolbar's **Schedule Run** does: saves the workflow if needed and hands it to the scheduler. If the workflow's configured port is already taken, Chat automatically retries on the next few ports up and tells you which one it landed on, the same fallback [Monitor](monitor.md#start-all-and-stop-all)'s Start All uses.

Pressing the main **Run** button on a workflow with a Webhook trigger prompts instead of running once — a plain Run waits up to the Webhook node's own timeout for a single request and Chat can never get a reply that way. If Chat is open, the prompt offers **Start Instead**. If Chat is closed but available for the workflow, it offers **Open Chat**. Either prompt's **Run Once** button runs the workflow once as usual; after you pick it for a workflow, Aerini doesn't ask again for that workflow until you restart the app. **Cancel**, **Esc** and clicking outside the dialog run nothing.

## Sending and receiving messages

Type a message and press **Enter** (`Shift+Enter` for a newline) or click send. With attachments turned on, you can also send files with no text; the message is then posted as an empty string, so a workflow that assumes `{{Webhook.output.body.message}}` is never empty needs to handle that case. An AI Prompt node whose prompt resolves to empty still runs when it has a readable attachment, using a default instruction in place of the text. Aerini posts `{"message": "...", "session_id": "..."}` — plus `attachments` if you've attached any files — straight to the workflow's own Webhook listener on `127.0.0.1`. Reference the message in your workflow as `{{Webhook.output.body.message}}`, same as any other Webhook-triggered run. Wiring a Webhook into an AI Prompt with an empty Prompt fills that expression in for you, and if the Prompt is still empty when Chat opens, the banner offers **Use chat message**.

The HTTP call itself resolves immediately; it isn't what carries the reply back. Chat waits for the background run to finish and reads whatever the **Output** node produced — the same per-node output [Run history](background-runs.md#run-history) records for every background run. While the model works, the reply shows a typing indicator, and after 30 seconds it adds a note that the model is still working on your task. That is not a failure: Chat keeps waiting, with the input locked, until the reply arrives or the run fails, because the workflow handles one message at a time and drops one sent while a run is still going. While a reply is pending the send button becomes **Stop**. Stop cancels only that run: the typing indicator disappears, the input unlocks, and the workflow keeps running, so your next message works without a restart. A model request still in flight is dropped immediately; work a node had already finished is not undone. A run that fails shows an error with a **Retry** button; if the webhook can't be reached at all (most often because the job stopped in between), you get **Restart & Retry** instead, which restarts the background job before resending.

A reply's Output value is rendered as Markdown (sanitized before display, so a workflow returning stray HTML can't inject anything into the app). If the Output node's value is a media batch containing images, Chat renders them as image bubbles instead of text — click one to view it full-size, or use the copy/download buttons on it — unless **Allow image responses** is off, in which case Chat shows a placeholder note that image responses are disabled, instead of the images. Any other non-string reply is pretty-printed as JSON. An AI Prompt's raw result is such an object, so an Output node with an empty **Field** shows `content`, token counts and the model name as JSON. Wiring an AI Prompt into an Output sets **Field** to `content` for you, and the banner offers **Show reply text only** when it is still empty. There's no partial or streaming reply: the whole thing appears at once when the run completes.

### Attachments

With **Allow file attachments** on, the paperclip button accepts `.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.pdf`, `.txt`, and `.md` files — the same types the AI Prompt node's static attachments accept. There's a running byte budget shown under the attachment chips as the request fills up: the whole request body, message text plus attachments plus JSON overhead, has to fit in the Webhook listener's own 1 MB hard cap, the same limit the [Widget](widget-embedding.md#what-each-error-means)'s "message too large" error refers to and shared with any other traffic hitting that same listener. Chat blocks an attachment that would exceed it before sending, rather than letting the request fail. Attached files reach the workflow on the Webhook node's `files` output (`{{Webhook.output.files}}`) as well as in `body.attachments`, so you can wire the Webhook node's output to a Files input such as an AI Prompt node's. Nothing is attached to a model automatically: if no node references those files, the model sees only the message text. The same goes for later messages: a model sees a file only on the message that carried it, unless an AI Memory node stores it (see [Remembering files](nodes.md#remembering-files)); the 1 MB cap applies to each message's request, not to files stored that way. To catch that before it costs you a confusing reply, the panel checks the wiring whenever it opens, when you change the attachments setting, and after each canvas change. While files can be sent but nothing reads them, a banner above the messages says so and offers **Connect to "AI Prompt"** (one button per AI node that runs after the Webhook), which wires the Webhook's files to that node's Files port. The same banner also flags any node that uses another node's output without running after it, with a **Connect them** button when the fix is unambiguous. A connection made this way can be undone with `Ctrl+Z` on the canvas. A running workflow keeps the wiring it started with, so after a fix the banner offers **Restart**, which stops and starts it again.

Once a message with attachments is sent, each file appears as a chip showing its filename inside your message. Click an image chip to view it full-size; any other chip downloads the file. With Session persistence on, the file itself is saved with the session in the app's local database, so the chip is still there after you switch sessions or restart the app. Clearing or deleting the session removes the stored files with it, along with any files an AI Memory node remembered for that session.

## Changing the workflow while chat is running

The banner above the messages flags wiring that would make replies fail or ignore attached files, and its buttons (**Connect to**, **Connect them**) fix the common cases. A fix is saved immediately and applies from the next message; the workflow doesn't need to restart. **Ctrl+Z** on the canvas undoes it.

The banner offers **Restart** only after you change the Webhook trigger itself (its port, path, method, secret, or dedup window), because the running job keeps the trigger it started with. If a run is in progress, Restart asks before stopping it. If a change can't be saved, the banner says so. See [Editing a workflow while it runs](background-runs.md#editing-a-workflow-while-it-runs).

## Sessions

Chat keeps any number of named conversations per workflow, stored locally so they survive an app restart (unless [Session persistence](#configuring-chat) is turned off). The session menu (the label at the top of the panel) lists them, lets you switch, and creates a new one via **+ New Session**. Switching or creating is blocked while a reply is still pending, so you can't abandon a message mid-flight. Only the open conversation is loaded from disk; switching to another one may briefly show "Loading conversation…" while its messages are read, and the input is locked until it finishes. If the load fails, an error appears and you stay in the session you were in.

**Clear** empties the current session's messages but keeps its name; deleting a session from the menu removes it entirely (you can't delete the only remaining session). Both actions also clear that session's stored history in the **AI Memory** node, files included, not just the Chat Panel's own message list — see [Chat Panel, Widget Embedding, and AI Memory](#chat-panel-widget-embedding-and-ai-memory) below for why.

## Configuring Chat

Open **Workflow Settings** in the toolbar and choose **Chat** in the section list. Each setting is per-workflow and saved in the workflow file.

| Setting | What it does |
|---|---|
| Allow file attachments | Shows the paperclip button. Off by default. |
| Allow image responses | Renders image replies as images; off shows a placeholder note instead. On by default. |
| Max message length | Character limit per message, enforced before sending. Default 2000. |
| Session persistence | On by default: sessions are saved in the app's local database and survive a restart. Off: the conversation stays in memory only. See below. |
| Show "Built with Aerini" | Toggles the small footer credit at the bottom of the panel. On by default. |

With **Session persistence** off, Chat writes nothing to the local database and reads nothing from it. The conversation exists only in memory and is lost when you restart the app or switch workflow. Sessions saved earlier stay on disk, hidden. To remove them, turn persistence back on, open Chat and delete the sessions. If you turn it back on while the conversation is still open, what was said in the meantime is saved. Saved attachments are stored unencrypted in the local database: credentials are encrypted there, chat is not. The setting does not control **AI Memory**, which follows the workflow's own AI Memory nodes; **Clear** and deleting a session still clear it.

These map directly to `settings.chat` in the workflow file; see [Workflow File Format §Chat settings](../reference/workflow-file-format.md#chat-settings) for the raw field names, types, and JSON defaults.

## Chat Panel, Widget Embedding, and AI Memory

Chat Panel and the [embeddable Widget](widget-embedding.md) look similar — both are a chat window in front of a Webhook-and-Output workflow — but they're separate features with no shared code path:

- **Chat Panel** is desktop-only — there's no equivalent in `aerini-server`. It calls the workflow's webhook directly over the loopback address, the same machine and app, so it needs no secret or token of its own (if the Webhook node has a Secret, Chat sends it, and a message the Webhook rejects shows as an error) — the trust boundary is "you're running the app," the same model [Security §Desktop security model](security.md#desktop-security-model) describes for the rest of the desktop app. Replies arrive over an internal Tauri event, not a network response.
- **Widget Embedding** is for a workflow reachable from *outside* the machine, on a web page you host somewhere else — including a headless deployment with no desktop app at all. It only works through `aerini-server api` mode, goes through an authenticated relay endpoint with a secret, a scoped token, CORS, and rate limits, and gets its replies over Server-Sent Events. None of that applies to Chat Panel.

Both happen to pair well with an **AI Memory** node for conversation continuity, and the connection between Chat Panel and AI Memory is closer than "pairs well": Chat Panel's **Clear** button and session delete both call directly into the AI Memory node's own `clear` operation, using the Chat Panel's session ID as the AI Memory session ID. If your workflow reads and appends to AI Memory using `{{Webhook.output.body.session_id}}` — exactly the pattern in [Chatbot with AI Memory and Widget](https://github.com/Panchak2d/Aerini/blob/main/examples/Chatbot___AI_Memory___Widget.md) — clearing a Chat Panel session also erases that conversation's memory, keeping the two in sync automatically. That includes any files the node remembered for the session: the `clear` operation deletes them together with the messages, in one step, so a cleared chat never keeps sending files the panel no longer shows. A workflow that doesn't use AI Memory at all is unaffected; the call still runs but has nothing to delete.

## See also

- [Nodes Reference](nodes.md#webhook), for the Webhook and Output nodes' full field tables, and [§AI Memory](nodes.md#ai-memory) for the node Chat Panel's Clear button reaches into
- [Widget Embedding](widget-embedding.md), for the public, server-hosted equivalent
- [Background Runs](background-runs.md), for what "running in the background" means and how Schedule Run works
- [Workflow File Format §Chat settings](../reference/workflow-file-format.md#chat-settings), for the raw `settings.chat` JSON shape
- [Keyboard Shortcuts](keyboard-shortcuts.md), for `Ctrl+Shift+C` alongside every other shortcut
