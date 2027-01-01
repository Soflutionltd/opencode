# ArcCode service

The service of ArcCode, in Rust. It holds the conversations, runs the agents and their tools, and answers the app and the
`arccode` command over HTTP. The crates:

- `host`: the service itself (`arccode-server`): its routes, the tools, the sign-ins and the model connections.
- `server`: what is stored in SQLite, and the read-only mode.
- `engine`: the order of the work of a conversation: which message is next, steps, retries, recovery.
- `runtime`: bounded frames of MCP programs, HTTP and WebSocket connections, grants.
- `tools`: the tools on files, commands and the web, without the service around them.
- `settings`: rules, approvals and their history, and `arccode-settings`, which serves the assistant panel.
- `extension`: `arccode-extension`, which runs one JavaScript extension each.
- `jsonc`: configuration files with comments, edited in place.

Nothing here needs a JavaScript runtime. The original TypeScript service left the repository; the tag `old-bun-code`
still holds it, and "the main server" below is that one.

## Isolated JavaScript tools

The internal macOS build includes a separate Rust executable,
`arccode-extension`. A package opts in by pointing its server entry to
a self-contained `.arc.js` or `.arc.mjs` ES module. An absolute directory
can also hold a flat package with a `package.json` containing a name, type
`module`, a main file and a files array listing its JavaScript helpers.
Only explicit sibling .js or .mjs files are snapshotted. Up to 64 helpers
can import one another. Links, traversal and wildcard entries fail activation.
The manifest and sources share a 1 MiB budget. The native supervisor
starts a short-lived discovery process and a fresh child per active generation.
The child uses Boa and an empty environment. Its in-memory module loader
provides the bundled sources and the built-in `@opencode/plugin` helpers `tool` and `Plugin.define`.
It provides no filesystem, network or shell API. This is process separation, not an OS sandbox or a
memory quota. Only install trusted packages.

The default export has a string `id` and `setup(context)`. Setup receives
JSON options and can register up to 64 tools through
`context.tool.transform(editor => editor.add(tool))`. The editor also
supports `list()`, `get(id)`, synchronous `update(id, callback)` and
`remove(id)` within the current worker. Set `options.namespace` on a tool
to prefix its ID, with dots mapped to underscores. An update preserves the
name, namespace and ID. Duplicate effective IDs fail activation. Each tool
supplies a name, description and an execute function returning
`{ content: string }`. Supply an object input schema for tools with arguments.
Setup may return a cleanup function. Hook and transform registrations return promises that
resolve to handles with an idempotent dispose method. The worker applies transforms still registered
at the end of setup in order, then fixes the catalog for that generation.
Late registrations cannot replace an approved definition. Promises must
settle locally. Frames including JSON overhead and newline are limited to
1 MiB. A failed or timed-out exchange (5 seconds) ends the worker without
retrying the call in the main host.

Setup can also register `context.tool.hook("execute.before", callback)`
and `context.tool.hook("execute.after", callback)` with disposable registrations.
These are scoped to this worker's own tools. The before hook runs after
approval and may veto a call. Changing the tool or its approved input aborts
the call. The after hook can edit the text of a successful result. Neither
hook is a global permission policy. The second argument to execute carries
the session, message, agent and call IDs.

The standalone supervisor also accepts legacy ES module factories.
Use a default or single named factory returning only a `tool` map. Each entry
needs a description and an execute function returning text. The optional
`args` map accepts JSON Schema properties with explicit types or common
`tool.schema` builders (string, number, boolean, string enum and array).
Builders support optional, describe, numeric int and numeric or string
min/max. Arguments are required unless marked optional. The legacy worker
checks declared types, required and unknown keys, enums, array items and
bounds before calling the tool. This is a subset of JSON Schema and Zod.
Third-party imports, Bun or Node globals and additional hooks remain
unsupported. The supervisor reports activation failures
separately so one unsupported plugin does not disable unrelated tools.

## Standalone server

### Read-only mode (default)

The internal macOS build also packages the separate `arccode-server` executable
from the `arccode-host` crate. It runs without a JS runtime. The desktop only
starts it as its service when built or told to, see below. Launching both servers would duplicate memory and
would not make the reader aware of in-flight edits.

A trusted supervisor sends one newline-terminated JSON object (at most
16 KiB) over a private stdin pipe with these fields.
Only `foldersDir` can be left out.

- `database` is the absolute path of an existing, migrated SQLite file.
- `dataDir` is the absolute application data directory for that same profile,
  containing the `blobs` directory. It can differ from the database directory.
- `foldersDir` is where the folders it makes for conversations go: `worktree`, and `scratch` for those without a
  project. By default it is `dataDir`. The background service gives the folder it shares with the main server, as the
  app recognizes these folders by their place.
- `password` is a fresh, random per-launch secret of 32 to 256 bytes. Never
  supply it on the command line, print it or reuse the live server credential.

Keep the pipe open without further input. The first stdout line returns the
loopback URL and `readOnly: true`. Use Basic authentication with username
`opencode` and the launch secret. JSON pairing codes are short lived and
single use. Closing stdin stops admission and drains connections. No database
is created or migrated. SQLite may initialize its own WAL and shared memory
files on macOS. Application reads use a read-only connection.

This process handles info, JSON pairing, project listing, session and message
pages and lookups, pending inbox entries, media, blob metadata and byte ranges, and space sync.
Without an effective per-location media flag, session messages use inline
media. No request is forwarded to the live service. Session mutations, active
streams, tools, approvals and plugin execution
remain on the existing host. Do not select this server as the desktop backend.

### Local text generation

Optionally supply `localModels` in the same private launch object, an ordered
list of unique `{ providerID, id, port }` entries. The first is the default.
With this list, the launch credential can call
`POST /api/experimental/generate/text` with `{ prompt, model?: { providerID, id } }`.
Pairing tokens do not grant generation access. The handler independently
submits a non-streaming chat completion to the selected loopback port,
without forwarding client credentials. No tool calls,
variants or history writes are supported. A maximum of four requests can
run concurrently. Without the list, generation is unavailable.

### Copying the conversations of the main server

`arccode-server --import` reads one line, `{ database, files, dataDir, takeOver? }`, makes the profile `dataDir` out of
the main server's database and files, prints `{ imported }` with what came or `{ error }`, and ends. Open the profile
with `open: true` afterwards. The original is only read, even while the main server uses it, so going back is always
possible. Nothing is kept unless every message arrived with all its parts and the copy is sound. A database with
other tables, from an older or newer version, is refused, and so is a profile that exists.

Without `takeOver`, accounts, automations and waiting messages stay behind. Both servers must never use the same
accounts, since a renewed token ends the other one. Work that was under way is closed as interrupted, and waiting
messages go with the next prompt. Models get the text, calls and results of earlier replies, not their reasoning.
Attached files and the kept states of files come too. Plugin data is copied but not used, except what is known of
Claude Code's own records. Without `takeOver` that stays behind too, or a trial would write into them.

### Interactive mode (isolated profiles only)

Set `interactive` in the private launch object to `{ directory, extensions?, terminal?, tools?, mcp?, permissions?, control?, policies?, config?, projects? }`.
Supply an absolute existing project directory, an existing private `dataDir`,
and `database` equal to `<dataDir>/interactive.sqlite`. This opens a single-owner
database and returns `readOnly: false`. Use a new directory
outside any synced profile. Existing files must match the interactive format
and the project's canonical path. Pairing is unavailable. Use the launch
credential for every request. Never import this database into desktop history.

Optional `projects` adds up to 15 entries of the form
`{ id, directory, extensions?, terminal?, tools?, mcp?, permissions? }`. Assign stable IDs starting with
`prj_`. Supply canonical, non-overlapping roots separate from storage.
The primary project keeps ID `global`. Adding projects upgrades the native
database marker. Older single-project executables cannot reopen it. Keep
all existing IDs and paths on restart. The profile shares credentials,
model catalog, storage and event stream. Use separate profiles for separate
trust domains. Extension inventories and terminals belong to each root.

Use `PATCH /api/session/{session}` to save a title, metadata,
archive state (`archived`) or ordered `permissions` rules. The last matching
action and resource rule applies per resource. Denial takes priority over
confirmation and approval across resources. Resolve pending approvals before
changing rules. Post an idle watermark to `/api/session/{session}/view`.

At least one `localModels` entry or `catalog` is required. Create a session with
`POST /api/session` and an optional `model` selected from the allowlist.
Submit `{ text, id?, delivery?, files?, agents? }` to `POST /api/session/{session}/prompt`.
Admission is durable and duplicate user message IDs preserve the first input.
Each prompt is delivered in a separate transaction. A steered prompt joins a run
under way after its current tool step. Otherwise steered prompts precede queued
prompts between runs. Read messages after
`POST /api/experimental/session/{session}/wait`, or interrupt with
`POST /api/session/{session}/interrupt`. When a run fails, the prompts that wait behind it stay in the inbox: each would
otherwise leave and fail in turn. They go on after the next one the user sends, which
`PATCH …/inbox/{message}` with `steer` does for one of them.

Work goes on without a client, and the service keeps a Mac awake meanwhile, though not for what waits for the user
nor for a command older than three hours. When the service stops or dies, the runs under way are marked interrupted.
At its next start their conversations go on by themselves, with a message that has the model check what the last action
already did before it does it again. That message holds the calls that were under way, whose reply was not recorded yet. No request or command is repeated by the service. A command that ran in the
background is recorded, so the conversation is told that it ended and where its output is, and goes on too unless the
command was older than three hours. A subagent is not started again: the conversation it worked for is told and decides.
What the user stopped, automations and comparisons do not go on. After three crashes in a row, neither does the
conversation, whose waiting prompts then stay in the inbox.

For tool-capable loopback models, `extensions` accepts up to eight absolute
local `.js` or `.mjs` paths, including `.arc.js` and `.arc.mjs`. Workers
are per prompt. Read `GET /api/plugin` for the startup inventory. It may
initially be empty. Refresh on `plugin.updated`. Each tool call needs
a fresh decision. It cannot be allowed for good, see Permissions. The limit is eight tool steps per prompt.

Set `tools: true` on the profile, or on an entry of `projects`, to offer the
built-in `read`, `glob`, `grep`, `write`, `edit`, `patch` and `shell` tools to models
that accept tools. They come from the `arccode-tools` crate, which searches
with ripgrep's libraries instead of its binary. Reads and searches inside the
project run without asking, except for `.env` files. Changes and paths outside
the project ask, with the diff in the request's `metadata`. See Permissions. A mistake, such as a missing file, or
a denial by a rule is told to the model. A refusal by the user interrupts the
execution. A file that changed between the diff and the approval is left alone.
The limit becomes 200 steps per prompt. Extensions cannot take these names.

These sessions also start with the main server's prompt for the model, followed
by the user's `AGENTS.md`, the project's from its folder up to the home folder
or repository, the date, the environment and a private temporary folder.
`CLAUDE.md` stands in where a folder has no `AGENTS.md`. The files are checked
before every model call. A change is added to the conversation, so the start of
the request stays the same and cached. Reading a file adds the instruction
files between it and the project's folder, once per session.

Compared with the main server, formatters do not run after a change, and `machine:`
paths are unknown.

#### Files and images

`files` holds up to 100 entries of the form `{ uri, name?, description?, mention?, source? }`.
An address is `file:` (with `?start=` and `end=` for some lines), `data:`, or `media:` and the
hash of a file already sent. Each is at most 20 MB and is read when the prompt arrives. A
mistake refuses the whole prompt. Text files and folder listings are written into the message.
Images, PDFs and recordings are shown to the model, and other files are only named. `read` and
MCP servers can return images, PDFs and recordings too.

What a file is comes from its content. Images over 2000 pixels or 5 MB are made smaller, large
opaque PNGs become JPEGs when that is lighter, and BMPs are converted. The catalog says what a
model accepts, or `media: ["image", "pdf"]` in the `catalog` of a launch model. Otherwise the
model is told it cannot see the file. Files are stored once by content in `<dataDir>/blobs`.

One request carries at most 20 MB of files, as base64, and 50 of them. Past that, the older half
is replaced by a line of text, and the newest message is always whole. The main server learns
these limits from refusals instead.

Compared with the main server, a PDF that needs a password is not recognized, the model is not
told where a pasted file is stored, and files stay after their messages are gone.

#### Skills

The model is told the skills that have a description, and loads one with the `skill` tool, which
asks under the action `skill` with the skill's ID. It needs no approval by default. A skill is a
folder with a `SKILL.md`, or a Markdown file at the top of a folder of skills. These are looked
for in `.claude/skills` and `.agents/skills`, of the home folder and from the top folder down to
the project, then in `skill/` and `skills/` of every configuration folder, then in the paths of
`skills` in the configuration files. The last of a name wins. `opencode` and `report` come with
the service. Without `config`, they are the only ones.

The folders are checked before every model call, and files that did not change are not read
again. The model is told what was added, changed or removed. `autoinvoke: false` hides a skill
from the model until the user names it, and the policy `skill.use` withholds it from both.

`skills` of a prompt holds `{ id, name?, mention? }`, and the message keeps the text it was given.
`GET /api/skill` lists them, `/api/experimental/skill/{id}/file/SKILL.md` gives the text of one,
and `POST /api/experimental/session/{session}/skill` adds one to a conversation and starts a run
unless `resume` is false.

An MCP server with the `io.modelcontextprotocol/skills` extension adds its own as
`<server>:<name>`. Nothing is read until one is used, and each file must have the size and digest
the server listed. Approving one covers that exact version (`<id>@sha256:…`), so a changed skill is
asked about again under a rule such as `*@sha256:*`. The model is told which server it comes from,
reads its files at `skill://<id>/<file>`, and can load one the server does not list by its address,
`<server>:skill://…/SKILL.md`, once the server confirms it. The first model call of a new connection
waits for the list as it does for tools, two seconds at most.

Compared with the main server, skills at an address (`skills` entries that are URLs) are missing, and
`skill.updated` is only sent when something asks for the list.

#### Commands

`GET /api/command` lists what the user can start by its name, and
`POST /api/session/{session}/command` with `{ name, text, files?, agents?, skills?, delivery? }`
starts it, `text` holding the arguments. It answers 204 once the prompt is recorded, 404
`CommandNotFoundError`, or 500 `CommandExecutionError` with the reason.

`init` and `review` come with the service. Each prompt of an MCP server is `server:prompt`, with its
arguments in the order the server gives them. The configuration adds its own under `commands`
(`command` in older files) and in `command/` and `commands/` of every configuration folder, where
`deep/look.md` is `deep/look`. These win over the others, the last of a name over those before it,
and files are read again each time.

`$1` stands for an argument, the last such place for all that are left, and `$ARGUMENTS` for the text
as typed. Without any, the text follows the template. `` !`script` `` is replaced with what the
script writes, run in the project folder without asking, as in the main server: a command is code
of the project that the user chose to start. `agent` and `model` switch the conversation. With `subagent: true`,
or an agent that only works for others, a subagent does the work and reports back.

Compared with the main server, the `shell` setting is not used, a command
that fills in to more than 1 MiB or to nothing is refused, and one whose model is not available
says so instead of failing later. `command.updated` is sent when servers change their prompts, and
otherwise when something asks for the list.

`shell` runs a command with the user's shell, or zsh or bash when that is fish
or nu, in its own process group and without a terminal. The script is split into
its commands with a port of the main server's scanner, and one request lists
them all. Directories outside the project ask first. A script that cannot be
split asks as a whole, and is refused when a `shell` deny rule could apply.
Approval is not a sandbox: an approved command has the user's privileges.

Output goes to `shell/<project>/sh_*.out` in the data directory, private to the
user, readable by the model without asking and deleted after seven days. The
model gets at most 2,000 lines or 50 KiB, from both ends. A command that passes
its timeout (two minutes by default, ten at most) moves to the background. When
a background command ends, its session receives a `synthetic` message and
answers it. `GET /api/shell`, `GET /api/shell/{id}`,
`GET /api/shell/{id}/output` and `DELETE /api/shell/{id}` list, read and stop
them.

Compared with the main server, commands stop with the service instead of
surviving a restart, and Windows is not supported.

### Acting on a conversation

`PATCH /api/session/{session}/inbox/{message}` with `{ delivery }` lets a waiting message join the
work under way (`steer`) or wait for its end (`queue`), and `DELETE` takes it back. A message that was
already delivered stays: the first answers 409, the second changes nothing.

`POST /api/session/{session}/fork` with `{ before? }` copies the history before a message, or all of it,
into a new session. The copy sends the provider the same request as the original up to that point, so
its cache still serves it. Replies, commands and summaries under way stay with the original, as do its
waiting messages. A copy is bound to the same account of the Codex or Claude program. Its model is told, with the
next prompt, that the original goes on by itself.

`POST /api/session/{session}/shell` with `{ command, id? }` runs a command for the user, without approval,
in the project's folder. It needs `tools` or `terminal`. The request ends with the command, which goes on
if the client leaves. The model reads the result with the next prompt. A command cut off with the service
is shown as killed. `POST /api/session/{session}/background` moves the commands the model waits for to the
background and tells it so.

### Opening folders

With `open: true` in the interactive launch object, a client can work in any folder, as with the main server:
`location[directory]` names it in requests, and a new session takes it as its location. The folder is opened
the first time it is needed, with the tools, extensions, servers and rules of the launch object and its own
configuration files, and stays open. `directory` is only the folder used when none is named. A folder that does not
exist answers 404. `projects` cannot be given with it, and such a profile has a database of its own kind.

A project has the name the main server gives it: from the address of its `origin`, else the name left in the
repository, else its first commit, else the folder. Linked worktrees and copies share it, along with what the user
always allows there. When a folder becomes a repository its conversations follow. A project whose folders are all gone
is archived within an hour and comes back when it is opened again.

Locations and project lists were compared with the main server on 17 folders: repositories with web, SSH, file and no
remotes, worktrees, subfolders, one without a commit, a broken one, a Mercurial one and plain folders. They are the same.
Opening a folder took 1 to 26 ms, 94 to 475 ms there, in one run with an empty configuration.

Project icons are not looked for, and waiting messages of a folder that is not there wait for the next start.

`POST /api/location/reload` reads every open folder again with its configuration files, and `location.shutdown`
tells clients of each. A conversation at work goes on with the new settings from its next step. The MCP servers it had
stop once no step uses them. Unlike in the main server, terminals and background commands go on, and so do the
questions and approvals that wait. A folder that becomes a repository through `/api/vcs/init` is read again too, with
those within it. Changes of the files are not watched, and a fixed list of `projects` cannot be read again.

### Worktrees and moving

`/api/worktree` lists, makes and removes the checkouts of a project, and `/api/worktree/refresh` looks for those made
or removed by other means. A new one goes to `<dataDir>/worktree/<start of the project ID>/<name>`, detached at `branch` or
`HEAD`. The project's `commands.start` runs in it, with `OPENCODE_WORKTREE_BASE` and `OPENCODE_WORKTREE_PATH`, and the
checkout is taken back when that fails. One with changes answers `forceRequired`, and the main checkout cannot be removed.
Removing one ends its terminals, commands and MCP servers. Only Git is supported, without the strategies of plugins.

`POST /api/session/{session}/move` with `{ directory, delivery? }` takes a conversation to another folder with the ones
it started beside it. At rest it moves at once. At work it moves at the next step, or at the end with `queue`, and what
is said meanwhile is delivered there. Going back to a message then only gives back files of the current folder, a
staged return is given up by a move, and `diff` refuses work that spans two folders. Background commands stay where
they run.

28 requests on worktrees, moves and errors were compared with the main server: apart from the model, agent and empty title
this service puts in a new session, the answers are the same.

`GET /api/experimental/vcs/bring` tells what a checkout made with Git's worktrees holds that the main one does not: commits,
changes not committed and new files, never ignored ones. `POST` with `bring` writes it in the main checkout as changes to
commit, or nothing at all when a part does not fit. It answers with what `return` needs to take it back.

### Background work

`GET /api/experimental/job` lists what runs in the background: commands, and conversations started by another one,
and images and videos being made. `sessionID`, `descendants`, `kind` and `status` choose among them. They leave the list when they end, as their
result is then a message, so only `running` ones are found. `experimental.job.updated` tells when one begins and
ends. `POST /api/experimental/job/{id}/cancel` stops one. The conversation it worked for is told and goes on, unless
`quiet=true`. The main server's `cancel` tool, part of its unfinished `full_codemode`, is not offered to models.

`POST /api/experimental/location/scratch` makes a folder for a conversation without a project. `/api/experimental/flag`
gives `no_project` and `sidebar_multi_select` as the `experimental` part of the configuration sets them, and
`full_codemode` and `mcp_apps` off since they do not exist here. `/api/config/shell` lists the shells of `/etc/shells`.
Extensions have no windows, updates or methods, and `/api/plugin/gui`, `check`, `update` and `/api/rpc` say so as the
main server does for plugins it does not have. Only the methods of the service itself answer: those of goals below, and
`arccode.chatgpt/matches` and `arccode.claude/matches`, which tell whether an e-mail address is that of the
account in use without giving it. For Claude the program is asked each time, without a model call. A request that cannot be read answers 400 `InvalidRequestError`.

### Goals

`/goal <objective>` keeps a conversation at work until the objective is met, and `/goal pause`, `resume` and `clear`
manage it. When the model would stop, the same model reviews the conversation without acting, and its verdict ends the
goal, pauses it, waits for a background command, or sends the model on with what is missing. All of it is one
execution, so clients are told once that the work ended. A goal pauses when the user stops the run, when a step or the
review fails, after 50 rounds, after three rounds in a row without progress, or after 30 minutes without news of the
background work it waits for. One that was active when the service stopped goes on with
its conversation at the next start, or is found paused when nothing was under way. After a summary that
leaves the objective out, the model is reminded of it once.

`POST /api/rpc/opencode.goal/get` reads a goal and `rpc.opencode.goal.changed` tells each change, as for the main
server, whose storage keys are used too. Deleting the conversation or going back before its first message drops it, and
forks start without one. Six scenarios were run on both servers with the same scripted model: the requests, verdicts
and stored goals are the same, apart from the wording of provider errors.

### Programs

With `tools: true` models get `execute`, which runs one JavaScript or TypeScript program that calls
tools, looks for them with `search` and makes requests with `fetch`. It behaves as the main server's
Code Mode without `full_codemode`:

- MCP servers are reached only this way unless their configuration says `codemode: false`. So are the
  servers of applications, the automation tools and MCP resources. When the rules deny `execute`,
  everything is offered as direct tools again.
- The model is told what exists in the `core/codemode` instructions, which list the namespaces. It gets
  signatures from `search`. A later change is told as a difference.
- Every nested call asks for the same approval as a direct one, shown on the `execute` call. A refused
  or failed call is an error the program can catch. `fetch` needs `webfetch` for its address, and each
  redirect is checked against the rules.
- The answer lists its calls in `metadata.toolCalls` and changed files in `metadata.files`. Long text is
  cut and saved as for shells.

Each program runs in its own `arccode-extension` process (Boa), with no environment, files or network.
It only sends requests to the server, and it ends with the call or when the conversation is stopped.
`oxc` removes the types in place, so errors keep the lines the model wrote.

Differences: what a program gets is sorted by field name, `read` and `shell` called from a program give
their text instead of an object, `using` declarations and `Intl` are missing, and a few things the main
server refuses work (`globalThis`, `in`, private members). `opencode://` addresses,
`cd` and the session tools are not there yet. The calls are shown while the
program runs, at most every 100 ms.

### Images, videos and classification

With a catalog, models get `classify`, `generate_image` and `generate_video` as soon as an account opens a model
that can do it. Programs call them. Agents that cannot run programs get them as direct tools. They describe
themselves, ask for approval and answer as those of the main server.

- `classify` answers yes or no, picks from a list or gives a score, with probabilities and without an approval.
- Images and videos are made beside the conversation, which is told when the file is there. The approval names the
  model. A given path also goes through the `external_directory` and `edit` rules, once more just before the file is
  written, and only the file that was named is replaced. Without a path, files go to the temporary folder.
- A video is asked for once, and an image is only asked for again while the provider has not begun it, as both are
  paid for. After a restart the service goes on waiting for a video, and says that an image was lost.
- `experimental.image_generate` and `experimental.video_generate` turn one off (`false`) or choose its model
  (`{ "model": "provider/model", "duration": 5 }`, the length for videos only).

`GET /api/model?types=image&types=video&types=decision` lists these models. Unlike elsewhere, the message of a
provider is given to the model, because it says which size or length is refused. The key is removed from it, and
account problems are only named. The same 37 programs on both servers gave the same files and notices, and the same
requests apart from the header that names the conversation, which this service sends to OpenCode here too.
Transcription, speech and music are not there.

### Servers run by applications

An application opens `/api/experimental/client-mcp?name=…` as a WebSocket and answers MCP requests on it, one message
for each frame. Models get its tools as those of any server, for as long as it is connected. This is how the desktop
offers its own controls. The last connection to come serves a name until it leaves. A tool goes before
one of a configured server with the same name, and `/api/mcp` does not list these servers. They stay when a folder is
read again, where the main server makes them connect once more. Browsers ask for a ticket first, on `…/token`.

### Conversations as files

`GET /api/experimental/session/{id}/export` gives a conversation with all its messages and files, and `?sanitize=true`
only its form. `POST /api/experimental/session/import` takes one back, also one the main server exported, in any earlier
format. What was under way is left out. It is refused whole when it is already here or when a message is not one, with
the place of what is wrong. It can hold 512 MB. Compared with the main server on 31 exchanges.

- A folder that does not exist is refused; the main server takes it.
- What providers said in private (signed reasoning) is kept and exported, but not sent to them again.
- A file that only names stored media does not get it.

`GET /api/experimental/session/{id}/asset` answers that assets are off, as the main server does in releases.

### The browser of the app

The desktop attaches its browser to a conversation with `POST /api/rpc/experimental.browser/attach`, which lasts as long
as the request does. Models then get the 43 `browser.*` tools through `execute`, or directly when the rules deny it, and
the `browser` skill. The app hears of each command by the event `rpc.experimental.browser.control`, reads it with
`command` and answers with `result`. Commands, results and messages are those of the main server, compared on 110
exchanges with the same scripted model and the same scripted app.

- Rules about `browser` name the tools (`click`, `tabs.open`), and `preview` is showing a file of the project. A denial
  refuses the call before it tells anything. An agent that is denied all of them is not offered any.
- Files go to pages with the approvals of reading them, and come back with those of changing files. They are saved in
  `<dataDir>/browser`, 5 MB at a time, and go with the conversation.
- `tunnel.open`, `.read`, `.write` and `.close` carry the connections of a browser on another computer.

The main server writes what an attached browser allows into the rules of the session, and removes it later. Here it is
never written: it ends with the attachment, also after a crash, and such rules in an imported history are left out.
Wrong arguments are named with their place but without repeating the whole signature, and tools that match a search
equally well come by name. The
faster WebSocket tunnel, off by default there, does not exist: `tunnel.ticket` says it is disabled.

### Other conversations and projects

With the tools on, models get `tools.opencode` through `execute`, or directly when the rules deny it. It behaves as the
main server does in ArcCode, where a conversation reaches those in use in its own folder, and any other one only when the
user asks for it:

- `session.team` lists those at work, `session.create` starts one, `session.prompt` writes to one and `session.receipt`
  says whether the message is `queued`, `delivered` or `unconfirmed`. `session.interrupt` stops one with its commands and
  subagents, never one the caller works for. `session.rename` only names the caller.
- `session.find` lists the conversations of every project whose title holds a text. `session.prompt` hands one of them a
  task: it asks the user like `project.message`, starts at once or waits its turn without interrupting, and is never
  sent twice for one request. The task works with the rights of that conversation, and `session.receipt` adds how far it
  is: `queued`, `working` or `finished`. What another agent wrote never counts as such a request, and nothing here makes
  a conversation in another project.
- `project.list` names the other projects whose folder is there. `project.message` asks the user, unless a rule or a
  choice allows `project_message` for that folder, then writes to its "Messages" conversation, if it has one.
  `project.reply` answers the latest message or task from another project, once.
- `models` searches the models that can be used. Only those that chat are known: other types give an empty list.

The model is told before such a message who wrote it, and that it is not the user's order. Moving a conversation and
managing worktrees stay with the user, as in ArcCode.

Before each prompt the model is also reminded of who else works in the folder, of the last three decisions of the user in
its other conversations, and of what became of the messages it sent. A decision is a short sentence that says so, such as
"Je valide SQLite pour le cache" or "We decided to use Rust". Questions, conditions, refusals and anything that looks like
a secret are left out. Decisions need `control`, and `memory: false` in its settings, for all folders or one, turns them
off. Nothing of this is stored with the conversation.

The main server reads this again at each step and puts its rules in the system prompt. Here it is read once per prompt and
goes with it, so another agent that starts or ends does not make the provider read the whole conversation again.
`session.search` and `session.read` are not offered, as in the internal profile, where McpHub keeps the memory.
`session.history` searches visible message text in the current project folder with memory enabled and the caller's permissions. Each result includes a Markdown destination with the session and message IDs. The browser uses `?session=<id>&message=<id>`; a missing message leaves the conversation open.

### Automations

`/api/experimental/automation` creates, lists, changes, pauses, resumes, runs and deletes work that starts by itself:
a prompt for a conversation or for a new subagent, or a shell command, at a time (`at`), at an interval (`every`) or
on a `cron`. Requests, answers, errors and the stored table are those of the main server, and `cron` times were
compared with it on 6,000 random expressions around clock changes. With the tools on, models get `automation_create`,
`_update`, `_list`, `_pause`, `_resume` and `_delete`, and users `/automation`. `automations: false` turns this off
for a folder, and `timezone` sets the zone of times that name none.

A command is approved once, when the automation is made. Over HTTP nobody can approve it, so only what the rules
allow is accepted. The same holds for a subagent, whose conversation reports to nobody. A prompt is not sent again
while the last one still waits. Times missed while the service was stopped run once, late. A run that cannot go on
pauses its automation and tells the conversation that made it. The service reads the times again at least every
30 seconds, and sleeps when no automation waits for a time.

A program (`code`) runs at each time without a model, at least every 15 seconds. The tools it names are found before it
is approved, so it must write them out (`tools.server.tool(...)`), and it can call no others. One approval covers them:
each run asks nobody, and what a rule about some resources, an administrator or the access settings of the user want
asked is refused. It gets `state`, `now`, `runs` and `args`, and returns nothing or `{ state?, done?, send? }`. Four run
at once, one never twice. A run that fails, or that the service stops, keeps nothing and is not counted. Automations
started by MCP events are refused with a message.

### What is attached to a conversation

`/api/experimental/session/{id}/instructions/entries` lists the entries clients attached to what the model is told; `PUT` and
`DELETE` on `…/entries/{key}` change one (256 KB at most). `GET` and `PUT /api/experimental/session/{id}/skills` read and set the
skills the user pinned, ten at most. The model has both from its next step on, summaries included, and is told once one goes. A
copy of the conversation keeps them. A model used with its `persistent` effort is told to keep going the same way; the 24-hour
budget and the clock the original service adds are not ported.

### Finished conversations

`GET /api/experimental/session/finished?before=` names the conversations at rest and read since before that time, without a
message waiting, an automation that is not over or a goal still to reach. Nothing is archived by the service itself.

`GET /api/experimental/session/pulls` tells where the pull requests stand that conversations used in the last 14 days
opened, with `gh pr create` or a tool of GitHub: their checks, their review, and whether the conversation is at rest and
read (`rest`). They are asked by address with the user's own `gh`, on github.com only. A client that puts a conversation
away once they are merged tells it with `POST /api/experimental/session/{id}/pulls/settled`, so that one the user brings
back stays (`settled`).

### Deleting a conversation

`DELETE /api/session/{id}` deletes a conversation and those it started. Their work is stopped first: runs, commands,
approvals and forms. The conversation a deleted one worked for is told and goes on. `session.deleted` is sent for
each, then nothing of them is left in the database. A file in `<dataDir>/blobs` goes with the last message that uses
it, forks included. Going back to an earlier message leaves such files until the service starts, which also removes
those an interruption left. Saved command outputs and kept file states stay, as in the main server.

### Changes and going back

With `tools: true`, in a Git repository, the state of the project's files is kept before and after each step,
as trees of a Git store under `<dataDir>/snapshot`. The store reads the objects of the project's repository
and never writes to it. What the project ignores and new files over 2 MiB are left out. Nothing is kept for the
home folder, the root of the disk or a folder that holds the service's own data, nor with `snapshots: false`.
The state is read while the request leaves, and awaited before the first tool runs.

`GET /api/session/{session}/diff` with `from`, `to` and `context` shows what the work that answered a
message changed. `POST .../revert/stage` with `{ messageID, files? }` hides that message and what follows and
gives the files changed since their former content, `DELETE .../revert` undoes this, and
`.../revert/commit` or the next prompt forgets those messages. A session at work answers 409.

A step that was stopped or failed now stays in the conversation with `finish: "error"`, the text it had
written, its calls and the files it changed.

On a copy of this repository (18,459 files) the eight trees of a trial were those of the main server, bit for bit.
A step without changes took 91 to 93 ms (88 to 94 ms there), one with two changed files 119 to 123 ms (118 to 123 ms).
Git does nearly all of this work in both.

### Terminals

`terminals: { executable, directory?, handoff? }` in the launch object adds the terminals of the conversations, with the
main server's routes under `/api/experimental/session/{id}/terminal` and `/api/experimental/persistent-pty`.
`executable` is the `opencode-pty` program, a native one that runs them outside this service. It is started with the
first terminal, writes itself down under `directory` (`pty` of the data folder by default), and ends by itself soon
after this service is gone. `/api/info` tells `persistentPty`.

- **Restarts.** `POST /api/experimental/persistent-pty/handoff` answers a ticket. Given as `handoff` to the next
  service, it keeps the terminals and what runs in them. Asking again within two minutes gives the same ticket. When
  it cannot be used, terminals start afresh and the service starts all the same.
- **Shell.** The one asked for, else `shell` of the configuration files, else `$SHELL`, else the system's. They get
  this service's environment and what the client adds.
- **Connections.** A WebSocket with a ticket good once, for a minute. A client that stops reading only holds up
  itself. A terminal whose end was seen is forgotten, and so are those of a deleted conversation.

Compared with the main server, commands of the `shell` tool do not run in this program, so they end with the service.

### Files and Git

`GET /api/location` gives the folder of a project and the root of its repository.
`fs/list`, `fs/find`, `fs/read` and `experimental/fs/write` are those of the main server. Reading
stays within the project, links included; listing and writing do not, as there. A written file
replaces the former one once it was received in full.

`fs/find` reads names with ripgrep's own libraries and ranks them with `neo_frizbee`, the matcher
of the library the main server uses. It keeps no history of what was opened. Every word must match,
with one or two typing mistakes allowed in longer ones. Names are kept 10 seconds, then read again
in the background.

`vcs`, `vcs/base`, `vcs/status`, `vcs/branch`, `vcs/diff` and `vcs/init` start the user's Git, found
beside the usual places even when the app was opened without `PATH`. Answers were compared with those of
the main server on a repository with staged, deleted, binary, renamed-mode, nested, ignored
and oddly named files, from its root and from new folders, and on a copy of this repository: they are the same.
The branch is read for each request and is therefore right from the first one.

Mercurial and `vcs.branch.updated` are missing.

`POST /api/experimental/vcs/change` acts on one change of a file, named by its first line and number of lines on each side
as a comparison without context gives them. `undo` puts the committed lines back and answers with what `restore` needs to
bring them back, while the file is as it left it. `keep` adds the change to Git's index and `release` takes it out; the
`working` comparison lists them as `kept`. Lines that are no longer there are refused, never guessed.

### Plan

The agent `plan` has a tool of its own, `plan`, which keeps the whole plan of the conversation as Markdown. `GET
/api/experimental/session/{session}/plan` reads it, `PUT` keeps what the user made of it, `DELETE` discards it. Each change
has a `version`: a `PUT` or a start from an older one is refused with 409. While that agent is chosen, the model is told of
the user's changes through `arccode.plan`. `POST .../plan/start` goes back to the usual agent, `build` when that is `plan`
itself, and asks the conversation to carry the plan out. `plan.changed` says whether the `user` or the `agent` changed it.
A copy of a conversation does not have its plan.

The agent stays unable to change files when the rules of every agent allow it: only its own rules in the configuration can
open more.

### Coordinator

The agent `coordinator` splits a large request between subagents and cannot change files itself, unless its own rules allow
it. At most three of its subagents work at once, all in the folder of the conversation: two tasks that may change the same
file are meant to follow each other, which its instructions ask for and nothing enforces. Its tool `tasks` keeps the list, a
subagent of the conversation at most on each. `GET /api/experimental/session/{session}/tasks` gives the list with who is at
work, `DELETE` clears it without stopping anyone, and `tasks.changed` is sent at each change. It is never the default agent.

### Suggested message

`POST /api/experimental/session/{session}/suggestion` asks what the user may want to send next, with the models that name
conversations: a small one of the same provider first. It is given the last 8,000 characters of the conversation, and
answers `null` when nothing clearly follows, while a reply is under way or when the last word is the user's. Nothing is
kept but the usage. The app only asks once the user turned it on.

### Comparison of models

`POST /api/experimental/session/{session}/compare` with `text`, `models` (two to four `provider/model#variant`), and
optionally `files`, `skills` and `metadata` (as with a prompt) asks each model the same question. The conversation
must be idle. Each model answers in a session of its own, `ses_cmp_*`, a copy of the conversation whose agent
`arccode-compare` has only `read`, `grep`, `glob`, `webfetch` and `websearch`. `GET` answers with the text, cost,
times and outcome of each, in the order they were asked, and with the tool a model uses at the moment (`doing`);
`stopped` tells a stop from an `error`. `DELETE` stops them and forgets the comparison. `/compare/keep` with the
`session` of one answer writes the question and that answer in the conversation, which goes on with its model; no
model is asked again. `compare.changed` is sent at each step. What the other models cost stays counted with the
conversation.

### Review of the changes

`POST /api/experimental/session/{session}/review` starts a session of its own, `ses_rev_*`, whose agent
`arccode-review` reads the uncommitted changes with `read`, `grep` and `glob` and leaves remarks with `remark`. It uses the
model of the conversation and does not write in it. `GET` answers with its state and its remarks, each on the line that
still holds what it was about. `DELETE` stops it and forgets it. `/review/fix` asks the conversation to fix one remark, or
all of them, and `DELETE /review/{remark}` dismisses one. `review.changed` is sent at each step. There are at most 60
remarks; changes over 200 KB are named to the reviewer, which reads them itself.

### The pull request of a branch

`GET /api/experimental/vcs/pull` reads the pull request of the current branch with the user's own `gh`: its state, its
checks, the discussions nobody resolved and whether it conflicts. It answers `null` on the default branch, without a
remote, without `gh`, when `gh` is not signed in, and without a pull request. Nothing is written on GitHub.
`POST /api/experimental/session/{session}/pull/fix` with `checks`, `remarks` or `conflict` sends the conversation a message
about it, with the end of the logs of up to three failed GitHub Actions jobs. Only GitHub is supported.

### Names and usage

With `tools: true`, a new conversation without a title gets one beside its first
answer, from a small model of the same provider when it has one, else from its own.
Clearing the title asks for another one. The `title` agent of the configuration can
set the model or the prompt, or turn this off with `disabled`. A name the user gives
meanwhile wins, and a failure leaves the conversation without a name.

Each reply keeps its `tokens` and `cost`, and the session their totals, announced by
`session.usage.updated`. A price the provider reports beats the catalog's. Calls that
failed and those of the `client` models are not counted. `GET /api/experimental/session/stats` adds them up by day, model
and tool. `POST /api/session/{session}/generate` answers a question beside a conversation: it reads the conversation, writes
nothing in it, and only its cost is counted. What a prompt is made of (`context/usage`) is missing.

### Long conversations

A conversation is summed up before a model call that would leave too little room for the
reply, once after a provider refuses it for its length, and when the user asks with
`POST /api/session/{session}/compact` (`{ id?, delivery? }`). A request made while another
waits joins it. The messages stay stored and shown. The model is then given the
summary, the text of the latest messages (15,000 tokens at most) and what came after.

The configuration's `compaction` applies: `auto`, `buffer` (tokens or a percentage) and
`keep.tokens`. The `compaction` agent can choose another model. The automatic start needs
the model's window from the catalog. The summary's own tokens and cost are counted.

Compared with the main server, a summary is not prepared in the background, providers'
own compaction is not used, and the summary does not list running commands and subagents.

### Permissions

What an action needs is decided in this order, as in the main server. `permissions`
rules of the profile or project entry, then those of the session: the last match
wins per resource, and a denial wins across resources. What still asks is allowed
when the user always allows it in this project. A tool whose every use is denied is
not offered to the model.

`control: { folder, internal? }` adds the access settings the user manages in
ArcCode, read again for each decision: `settings.json` for everything and under
`folders/` for one project, and the access chosen for a conversation under
`approvals/`. Until the user chooses, a conversation approves ordinary work for them (`review`):
edits of the project and usual commands, never what is sensitive, unusual or cannot be read, nor
what a rule asks about. They ask for changes, commands and paths outside the project, protect
files that usually hold secrets, and are never weakened by a project. A
conversation's choice on disk never allows anything by itself, since a command could have
written it: its request carries `metadata.arcReview`, and the window that holds the choice
answers. That window also gives the choice it shows to
`PUT /api/experimental/session/{session}/access`. As long as it is the one on disk, the
service then allows by itself what the window would, also once no window is left. Settings that
cannot be read allow nothing. Decisions are added to `history.jsonl`. With
`internal`, tools of MCP servers do not ask.

One choice is carried out by the service: with `protected`, a shell command that only
waits for what ArcCode asks by itself runs at once in the sandbox of macOS
(`host/src/cage.rs`). It can change the project, the Git folder a worktree shares, and
`TMPDIR`. It has no network, not even this computer's, reaches no other program, and
cannot read the usual places of keys nor the files of ArcCode. Git hooks and
configuration, and the files that make editors and agents run commands, cannot be
changed. The model can ask to run a command outside with `outside: true`, which the user
answers. Sensitive commands (`rm`, `git push`, `curl`…), rules of the user and denials
count as before, and a command that the rules allow runs as usual. Subagents share this
choice. It is not offered on Linux and Windows. What a command leaves in the project,
such as a build script, still runs freely if a command outside starts it later.

`POST /api/experimental/fs/watch` with `{ path }` sends `filesystem.changed` when a file
of a project changes, is removed or comes back, for 24 hours, and `DELETE` stops it. Up to
256 files per folder are looked at twice a second.

Requests are listed by `GET /api/session/{session}/permission` and
`GET /api/permission/request`. Send `{ decision, message? }` to
`POST /api/session/{session}/permission/{request}/reply`. `once` allows the call.
`always` also keeps the patterns of the request's `save`, when it has any, and
answers what they settle in the project's other conversations. `reject` ends the
execution, or tells the model `message` and lets it go on.
`GET /api/permission/saved`, `PATCH` and `DELETE /api/permission/saved/{id}` manage
what is kept.

`policies` takes the statements of the main configuration,
`{ action, resource, effect }`, for the whole profile. The last match decides, and
nothing else can allow what they deny. `tool.use`, `experimental.tool.auto` and
`experimental.permission.save` limit actions. `mcp.use`, `plugin.use`,
`provider.use`, `integration.use` and `integration.connect` withhold servers,
extensions, models and accounts, `skill.use` skills and `websearch.use` services that search the
web. `experimental.server.pair` refuses pairing and
every other device, those already paired too.

Compared with the main server, plugin hooks do not take part.

### Questions and forms

The model can ask with the `question` tool, and a run waits until the form is answered. A prompt sent with `steer`
meanwhile closes the question, and the model reads that message instead.
Closing the form ends the run, unless the client gives a reason with `?message=`, which the
model is told. Stopping a run takes its form back. The `general` agent cannot ask.

`GET /api/form` lists what waits in a project, `GET` and `POST /api/session/{session}/form`
those of a conversation, and `/form/{form}` reads, `DELETE`s or answers one (`/reply`), with
the main server's checks. `form.created`, `form.replied` and `form.cancelled` follow them.
A settled form can be read for ten minutes. Forms do not survive a restart.

### Web search

With `tools: true`, models can search the web with `websearch`, through Exa, Firecrawl, Parallel,
Perplexity, Tavily or TinyFish. All but Perplexity work without an account. A key is saved like
that of a model provider, or read from the environment (`EXA_API_KEY`…). `websearch` in a
configuration file names the service, takes `random`, or turns searches off with `false`. Without
it, the first search asks the user, whose choice is kept under the key of the main server.

`random` keeps one service per conversation. One that is rate limited, out of quota or that
reports an error rests, for as long as it says, one minute, or fifteen for a quota, and another
takes its place. A refused key is told. `GET /api/websearch/provider` lists those that can be used
and `POST /api/websearch` searches. The launch field `searchPort` is a stand-in for fixtures.

Compared with the main server, the search hosted by an OpenCode workspace does not exist, services
that rest do so for every project, and extensions cannot add services.

### Subagents

With `tools: true`, `subagent` starts a session that works beside the conversation
and is listed by `GET /api/session?parentID=`. `explore` can only read, search and run
commands, with its own prompt. `general` can do what the conversation can. Both keep
the approvals of these actions, and the rules and metadata of the conversation. A
subagent also works under the full access chosen for the conversation, never under a
narrower choice. Subagents can start their own, two levels below the user's
conversation.

The call returns at once. Each time the subagent has nothing left to do, the
conversation receives a `synthetic` message with its last answer, its error or its
cancellation, and the background work it left running. That message is stored in the
transaction that ends the work. Calling again with the `sessionID` continues a
subagent, also while it runs. When the service stops or crashes, work under way is
not repeated: the conversation is told with its next prompt.

The `plan` agent, which a conversation can use instead of `build`, talks a change over without making it:
it can only write in `~/.opencode/plan`, unless its own rules in the configuration say otherwise. The model is told when it
begins and when another agent takes over.

Compared with the main server, interrupted subagents do not resume by themselves,
and the job list, the `cancel` tool and Code Mode agents do not exist.

### Configuration files

`config: { directory?, file?, system? }` reads the same files as the main server when
the service starts: the user's folder (`~/.config/opencode` unless `directory` names
another), `file`, then `opencode.json`, `opencode.jsonc` and `.opencode` from the top
folder down to the project, and last what the administrator manages (`system` stands in
for the system's folder in tests). What the launch object gives comes after them.
Without `config`, no configuration file is read.

`permissions`, `policies`, `mcp`, `agents`, `default_agent`, `model`, `instructions`, `skills`, `commands`,
`snapshots`, `experimental.subagent_depth` and `experimental.mcp_timeout` apply, also under their
first-version names, with `{env:}` and `{file:}`. Agents can be Markdown files in
`agents/` or `modes/`. For policies the order is reversed, so a project cannot lift what
the user or the administrator forbids. A value that cannot be read is left out and named
on the standard error, never its content. Files named by `instructions` are read again
before every model call, and addresses are fetched once.

An agent has its own prompt, rules, model, request headers and body, and a number of
`steps`, the last without tools. `POST /api/session/{session}/agent` and `/model` change
what a conversation uses from its next prompt on.

A folder is opened again a few seconds after one of these files changes, whoever changed it, with `config.updated`. One
that cannot be read changes nothing until it is fixed. `GET /api/config` gives the documents from the least to the most
important, with only the settings clients use: nothing else is shown, since it may hold keys.
`PATCH /api/experimental/config` changes `shell`, the model of an agent and `experimental.mcp_apps` in the user's file and
keeps its comments and its form.

Compared with the main server, organization accounts, `config/project/<id>` and
`OPENCODE_CONFIG_CONTENT` are not used. `plugins`,
`references` (named on the standard error, and `GET /api/reference` is empty), `formatter`, `lsp`, `shell`, `tool_output`,
`websearch`, `warming` and the agent `summary` are accepted
and have nothing to act on yet.

### The library

The library offers skills, MCP servers and plugins. `arccode-library` (`library/`, feature `make`) makes its
catalog once a day from skills.sh, the plugin marketplace of Claude, the official MCP registry and the
services of `known.json`, with the stars, the license and the last change of each GitHub repository:

```sh
cargo build --release -p arccode-library --features make
GITHUB_TOKEN=… arccode-library <folder>
```

It writes `catalog.json.zst` (the lists), `files.json.zst` (the commit and the content identifiers of
each file) and `state.json` (what the next run does not have to ask again). It stops without replacing
them when a source gives far too little.

The launch key `library` (`{}`) opens it; `{"port":…}` reads a port of this computer instead of GitHub,
for fixtures. The copy lives in `<data>/library`, is asked about again after 12 hours, and leaves the
memory after five idle minutes. Everything is under `/api/experimental/library`:

| Route | Answer |
| --- | --- |
| `GET` | What fits the project, what rises, the best skills and the main services |
| `GET /items` | A list: `kind`, `category`, `sort` (`stars`, `installs`, `rising`), `text`, `limit` |
| `GET /item?kind=…&id=…` | One item with its files, its `SKILL.md` or its command, and its siblings |
| `GET /installed` | The skills and servers in use, where they come from and their state |
| `POST /installed` | Adds one of the library (`kind: "item"`), a folder with a `SKILL.md` or a server address |
| `PATCH /installed` | Turns one on or off |
| `DELETE /installed` | Removes one |

What fits a project is found from its manifest files on this computer; none of it is sent. A refusal
carries a `reason` the app has words for. Each file is checked against its content identifier before a
skill is put in place, a skill the user changed needs `force`, and nothing updates by itself. Keys of a
server are written to files only the user can read, and the configuration refers to them with
`{file:…}`. The policies of the configuration are followed: what they deny is shown as blocked.

A plugin made for other agents is put in `library/<name>` of the configuration folder. Its skills,
commands, agents and MCP servers are used under `<name>:…`, and give way to those of the user. It
brings no rights: its own configuration file is not read, its agents can only lose tools, the scripts
of its commands are left for the model to ask for, and its hooks are not run. Its servers are written
to `.arccode-plugin.json`, where a variable it wants becomes something the user is asked for.

### MCP servers

`GET /api/experimental/mcp-looks` gives how each server that ever connected is shown, for the names of its
tools in conversations: `key` (what those names start with), `title` and `icon`, a `data:` address. They come
from the server itself, else from the copy of the library. A picture is only fetched over HTTPS, outside of the
local network, up to 256 KB, and looked for again after a week. `mcp.looks.changed` tells clients.

With `tools: true`, `mcp` takes the `mcp` object of the main configuration,
`{ timeout?, servers? }`, on the profile or on an entry of `projects`. Each
enabled `local` server starts with the service, in its own process group and in
the project's folder, and stops with it: its input closes, then it is asked to
end after two seconds and killed after two more. Nothing it started is left
running. The official Rust SDK (`rmcp`, Apache-2.0) speaks the protocol, both
the `initialize` revisions and `2026-07-28`.

A `remote` server is reached over HTTP, with its `headers`. Redirects are only
followed on the same origin. Busy servers are asked twice more, and a session the
server forgot starts again. A call that failed otherwise is not repeated. A server
that answered and refused is not tried again until the user connects it.

A server that wants a sign-in shows `needs_auth` and is an integration of its own,
named as on the main server, with `metadata.source` set to `mcp`. The sign-in opens
in the browser and comes back to this computer, or takes the pasted address. It
finds the authorization server, uses `oauth.client_id`, an earlier registration, the
published client document or a new registration, and refuses a code that another
issuer sent. Accounts are kept with the others. Tokens are renewed once for all
connections, close to their end or when the server refuses them, and only sent to
that server. An account whose renewal is refused waits for a new sign-in.

Tools are named `<server>_<tool>` and offered next to the built-in ones, with
the server's instructions. A model call waits up to two seconds for a server
that is still starting. Every call asks under its tool's name, see Permissions. The server's own errors are told to
the model. A connection that ends keeps its tools, and the next call restores
it. A call that was cut off is never sent again. Interrupting an execution
cancels its call on the server. Long results are shortened as command output is,
with the whole text in a file. When a server has resources,
`opencode_list_mcp_resources` and `opencode_read_mcp_resource` are offered too.

A server can ask the user for input or send them to a page, in both protocols. The form
belongs to the `global` session, since the protocol names no conversation, and its fields are
in alphabetical order.

`GET /api/mcp` and `GET /api/mcp/resource` list servers and resources.
`PUT` and `DELETE /api/experimental/mcp/{server}`, and `POST` to its `connect`
and `disconnect`, change servers until the restart. `mcp.status.changed`,
`mcp.tools.changed` and `mcp.resources.changed` say when to read again.

Compared with the main server, `identity` is refused with a message, `pool`
changes nothing (one connection per
project). Prompts, skills, events,
apps and servers hosted by a client are not supported. Files models
cannot be shown are saved to a file. Tool lists are not kept
between two starts.

For macOS text-only sessions the supervisor can instead supply entries
`{ providerID, id: "default", client: { kind, executable } }`. Both providerID
and kind must be `claude` or both must be `codex`. The trusted supervisor must
select a verified native executable by absolute path, isolate the profile and
provide the client's authenticated environment (HOME for Claude, CODEX_HOME
for Codex). No shell wrappers, command-line credentials or HTTP-supplied paths.
The selected external client handles authentication, model defaults and network
requests. Each request sends the session text history to that client in a
temporary working directory. Client-local chat persistence is disabled.
These clients and streaming models do not receive extension tools, even
when a non-streaming loopback model uses them in the same profile. The stateless generation endpoint
supports loopback ports and direct provider connections.

### Calls with mistakes

What a model gives to a tool is compared with its schema, as on the main server. Where the schema leaves no doubt the
input is repaired: numbers and booleans written as text, lists and objects written as JSON, a value alone where a list
is wanted, empty fields and fields that do not exist. A call of `bash` runs `shell`, and a tool only programs can call
runs when it is called directly. The result then says how to call it next time. What cannot be repaired is refused with
each problem, and programs also get the type that was expected. MCP servers check their own inputs.

GPT-5 and later models are offered `patch`, the others `edit` and `write`.

### Direct provider connections

Replace `port` with `remote: { api, baseURL?, apiKey }` to call a provider
directly from Rust. `api` is `openai`, `anthropic`, `google` or
`openai-compatible`. The last one requires `baseURL`. Only HTTPS and
`http://127.0.0.1` are accepted. The key arrives over the private launch pipe
and stays in memory. It is never stored, returned or logged, and redirects
are not followed.

Replies always stream. Do not set `stream`. These models receive extension
tools and may request several calls in one reply. Each call still needs its
own decision. They run together once the reply is whole, except that calls
which change files wait for each other. If the user refuses one, those that
still run are stopped and recorded as interrupted, and so is the execution.
Provider reasoning signatures are stored with the assistant message for the next request and
omitted from the message API. `catalog.output` caps the reply length.

Throttling and temporary failures are retried as the main server does: ten
times over about a minute and a half, or for an hour while this machine has no
network. `session.retry.scheduled` says when. A reply cut off after it said
something is kept with its error, and the model is asked again without it.
Redirects and certificates that are not trusted are not retried. Text and
images generated beside a conversation are tried four times. Failures carry `ProviderRequestError` with
a category such as `authentication`, `rate_limit` or `context_overflow`.
Provider messages are not exposed. Attachments, variants and usage reporting
are not supported on this path yet.

### Connected accounts

Replace `apiKey` with `integration` to use an account the user connects, for
example `remote: { api: "openai", integration: "openai" }`. A model is listed
once its integration has a usable account or, without any account, one of its
usual environment variables.

`GET /api/integration` lists the integrations of the configured models, their
methods and connections. `POST /api/integration/{id}/connect/key` saves a key.
`POST /api/integration/openai/connect/oauth` starts a ChatGPT sign-in and
returns the page to open: "Codex browser" first, "Codex device code" for a
browser on another device, or "Sign in with ChatGPT", which asks to name the
connection. The browser comes back to a loopback port, 1455 or 1457 for Codex.
Poll the attempt for the result, paste the final address with `/complete` when
the browser runs elsewhere, or delete the attempt to cancel it. It lasts ten
minutes. `/api/credential` lists, adds, renames, activates and removes
accounts, with the main server's routes, shapes and events. Its list includes
the secrets, as on the main server.

With "Sign in with ChatGPT", the identity token's signature, issuer, client,
nonce and expiry are checked before anything is saved. Codex tokens go to
ChatGPT's own endpoint unless `baseURL` is set. Accounts are stored like the main server's, in clear
in the profile's database, readable by the user only. A token is renewed five
minutes before it ends, once for all waiting conversations. An interrupted
conversation or a shutdown does not abandon a renewal. A sign-in ended by
OpenAI stays selected and asks to connect again, so another account never
takes over unnoticed. Removing a "Sign in with ChatGPT" account signs it out at
OpenAI first. A Codex account is only forgotten here, as on the main server.

Compared with the main server, Google subscriptions, other
providers' own sign-ins, command methods and the managed connection policy
are missing. `signInPort` in the launch object replaces the sign-ins of OpenAI
and GitHub with a loopback port, for fixtures.

GitHub Copilot signs in with a code, on github.com or a company's GitHub, or
uses `COPILOT_GITHUB_TOKEN`. The other GitHub variables are not read, as they
are often set without Copilot. The account is asked every ten minutes which
models it opens and where; the catalog stands in until it answers. Its Auto
model, its free model for titles and its image models are not used yet. It was
only tried against a local stand-in, not with a real account.

### Claude subscriptions

`claude: {}` in the launch object adds the provider `claude-agent`: the models of the Claude Code program the user
installed and signed in to. `POST /api/integration/claude-agent/connect/external` with `methodID: "claude-login"`
chooses it. The program keeps its sign-in, which this service never reads. `executable` names another program and
`env` sets `CLAUDE_*` and `ANTHROPIC_*` variables. The program is otherwise looked for in `PATH`, then where its
installers put it.

- **Models.** Asked of the program when it is connected, with how much each one reads and how hard it can think
  (`low` to `max`, the model's variants), then kept in the main server's place and form. No model is called for this. A model that is no
  longer listed stays usable for the conversations that have it. A subscription shows no price.
- **One program per conversation.** It waits between the steps while the tools run here, under the same permissions,
  and is only sent what it does not know. It ends after five minutes without work, half a minute for a subagent, and
  with the service. The next prompt starts it again from its own record.
- **What it knows.** The records and hashes are the main server's, so its conversations go on. When messages were
  taken back, when a conversation is a copy, and for summaries, the program goes on from a copy of its record up to
  the last message both have. When it has no record any more, it is told the conversation as text.
- **An interruption** is told to the program, which notes what it had said, before anything else is asked.
- **Its own habits are off**: its tools, settings, hooks, memory, instruction files and summaries. It has its own main
  prompt, date and environment, so ArcCode's are left out. Names are asked for in a run that is not recorded.
- **A spent limit** fails the step with `quota_exceeded`, the reset time in the message and `retryAfterMs`.

Missing compared with the main server: several `configDir` folders in turn, the provider's settings in the
configuration files, Claude's web search, the output limit and the check of an account's e-mail address.

### Model catalog

Add `catalog: {}` to the launch object to use the models of models.dev, in
addition to `localModels` or instead of them. Each provider becomes an
integration, and its models are listed newest first once it has an account or
its environment variable. A ChatGPT account lists only the models of its plan.
A `localModels` entry hides the catalog entry with the same provider and ID.
Without an explicit choice, a new conversation uses the model of the last one.

The catalog is checked every five minutes and downloaded only when it changed.
A reduced copy in `models.json` in the data directory serves the next start,
offline too. The very first start lists nothing until the download ends: the
main server ships a snapshot for that case, this one does not yet.

The catalog lists models of the 25 provider packages in `host/src/api.rs`, each asked in its own words: 307 of the 328
providers of models.dev on 26 December 2026. Those that need a package of the AI SDK are not listed (GitLab,
SAP, watsonx, AIHubMix, Merge). Claude models reached through the gateway of Vercel are sent the beta header Anthropic
asks for, which the main server leaves out.

Amazon Bedrock, Azure, Vertex, Cloudflare, Databricks, Neon, Snowflake and Infomaniak answer at an address of the
account (`host/src/cloud.rs`). Its missing parts come from the form of the key, the `settings` of the provider or its
environment variables, in that order, and a model is only shown once its whole address is known. An answer that would
send the key to another host is refused. Three programs can stand in for a key: `aws` (profiles, also with SSO), `az`
and the application default credentials of Google. A Vertex key opens Gemini only. Azure models are narrowed to those
deployed in the resource. The browser sign-in of Snowflake and the image, video and decision models of these clouds
are missing. Bedrock with a profile, Cloudflare and Infomaniak were tried against a local stand-in;
the sign-ins of Azure, AWS SSO and Google, and every real account, were not.

Each model lists how hard it can be asked to think as its `variants`, with the names and the settings of the main
server, and the one its provider uses by default as `experimental.defaultVariant`. A conversation, an agent and a
command choose one with `variant` or `provider/model#variant`; one the model does not have is refused. Names are asked
for with the least thought. Models of launch entries have no variants. OpenAI's GPT-5 and later models are asked for
short answers, as on the main server. Changing the level in the middle of a conversation is not told to models that
could keep their prompt cache through it.

Models served by Ollama, LM Studio and vLLM are found without an account, as on the main server: their usual addresses
on this computer are asked every 30 seconds what they have, and `providers.<id>.settings` (`baseURL`, `apiKey`) names
another address or a key. A server that stops answering keeps its models until it answers again. Unlike the main
server, an Ollama model that cannot use tools is not given any, since Ollama refuses them; decision models of LM Studio
are not listed, and a key is only read from the configuration. With `catalog.port` only written addresses are asked.

`providers` adds providers and models or changes those of the catalog, in the order of the files, and the older
`provider` form is read too. Their addresses, keys, headers, bodies, settings, limits, prices, abilities and variants
are used, and a setting the API of a model does not know is sent as it is written. A configured provider needs no
account: the key is that of an account, of a variable in `env`, or `settings.apiKey`, and none is sent without one.
`timeout`, `headerTimeout` and `chunkTimeout` say how long to wait; without them, 300 seconds for an answer to start
(600 for Gemini and DeepSeek) and 900 between two pieces. Left out, with a line in the log for the first three: packages
this server has no equivalent for, `identity`, `discovery` at a gateway, `tls`, `encoding`, providers' own compaction,
and image or video models. Unlike the main server, a model said to have no tools is not given any.

Speeds and other modes of a model (`-fast`, `-ultrafast`, `-flex`, `-pro`) are listed as models of their own, with their
prices and what they add to requests. A ChatGPT account costs nothing per token. What it opens comes from the
`openai-chatgpt` and `openai-codex` lists of models.dev. A token sharing account is also asked every 10 minutes and
when it changes, and its own answer wins. Promotions are not shown yet.

Long prompts of GPT models that cost more, or use up a ChatGPT plan faster, are left out of the window of a model, and
Claude models work in 432,000 tokens, as on the main server. Requests of a conversation carry its name, or that of the
conversation it was copied from or works for, so that providers find the prompts they already read.

A steered message is read at once. A question that waits is closed, and the commands the reply waits for go on in the
background. The model answers the message first, then takes up its work again.

OpenRouter has a browser sign-in (`openrouter-browser`), which makes a key for ArcCode. An account that never had credit
only shows the free models that can use tools: the others would be refused. The account is asked again every 10 minutes
and when it changes. OpenRouter allows it 50 free requests a day, and each step of a reply is one.

The free models of OpenCode are reserved for its own app, which its gateway checks: they are only listed with an
OpenCode account. A new conversation prefers another model of an account to a free one.

### Live events and terminals

Subscribe to `GET /api/event` in interactive mode. Repeat the `types` query
parameter to filter events. After `server.connected`, read the current
snapshots. The stream covers session creation, inbox delivery, execution
and status, permission requests and replies, plugin discovery and terminal
lifecycle. Committed session events carry the original sequence and ID.
Slow subscribers disconnect on overflow. Reconnect and reread snapshots
after any gap. The feed does not replay history.

Set `stream: true` on a loopback model in an interactive profile without
extensions to request streaming chat completions. Text deltas are provisional.

A reply is shown as it is made, with the main server's events: its texts and
thoughts, the calls being written, those that run with what they are about, and
how each one ended. `session/{id}/message` has it too, so a conversation can be
opened in the middle of a reply. These events are not durable. What a reply was
is recorded once, when it ends, and its durable events follow then. The main
server also starts each call as soon as it is written, before the reply ends.
Only an explicit stop followed by the completion marker commits a response.
A truncated response fails the execution. After a failure or interruption the
part already written stays, and `session.text.ended` carries it. For both streaming and buffered responses, `session.text.ended`
carries the committed assistant message ID and full text. External clients
deliver buffered responses only.

Only enable `terminal: true` in the private launch object for trusted users.
An authenticated caller can run shell commands with the user's privileges.
The initial working directory is restricted to the project and HOME is
temporary. Neither constraint confines subsequent shell commands.
Use `/api/pty` to create or list terminals and `/api/pty/{id}` to read,
resize, rename or remove one. A connection ticket from
`POST /api/pty/{id}/connect-token` with `x-opencode-ticket: 1` is scoped to one terminal and valid for
a single WebSocket connection to `/api/pty/{id}/connect` within 60 seconds.
Reconnection can replay up to 2 MiB of recent output using a UTF-16 cursor.
These embedded terminals end with the server.

### Project and account isolation

Start `arccode-server --workspace` over private pipes. Send one JSON object per
line (32 KiB maximum). Responses contain either `ok` or `error`. No implicit
project discovery, credentials on the command line or connection file.

- `{op:"open", key, launch}` takes the interactive launch object described
  above with embedded terminals disabled. Supply an existing canonical
  project directory and a separate canonical data directory, with a unique
  launch password for each project. Up to 16 projects may be managed.
  The response gives the authenticated server URL. Each engine has a separate
  session database, event feed and plugin inventory. Its local project ID is
  `global`, scoped by the connection. Use `PATCH /api/project/global` to update
  name, icon or startup command metadata. The root cannot be reassigned.
- `{op:"terminal", key, password}` starts a dedicated terminal service on
  demand, using a distinct credential. Use its `terminalURL` for the terminal
  and event routes. The service has no chat database or model access.
- `{op:"suspend", key}` shuts down only the agent engine. Stop active work
  first. `{op:"resume", key}` starts a replacement if needed and returns its
  current URL. The terminal service keeps its shell, live connections and
  output history across this operation. `{op:"list"}` reports current URLs.
- `{op:"close", key}` shuts down the project and its terminal service.
  Closing the supervisor input terminates all services. The terminal does
  not persist across supervisor exit or machine reboot.

For named CLI profiles add `account: {id, directory}` to the private client
object and use `providerID` equal to the client kind, a dot and the alias.
Supply a canonical existing Claude configuration directory or Codex home.
The launcher remains responsible for authenticating these profiles. An alias
cannot be rebound to another directory within a project. `GET /api/provider`
and `GET /api/provider/{id}` report configured providers, not login status.
Loopback providers cannot use the reserved Claude or Codex identifiers.

By default each external request queries the selected CLI for account
status. For a trusted Codex profile known to use file storage, set
`fileIdentity: true` on its client. Both commands pin that storage mode.
The host can reuse the verified fingerprint for up to 30 seconds in the same
process while file and executable metadata match. It checks again immediately
before dispatch. Replacements, changed metadata and failed requests invalidate
reuse. A missing file fails closed. Never enable this for keychain profiles.
`ARCCODE_ACCOUNT_TIMING=1` logs only provider kind, check path and microseconds. The first successful identity check binds the session to a fingerprint
of the provider, normalized email and reported organization or workspace.
A failed check or changed fingerprint stops the request before transmitting
the conversation. Older external sessions without an identity binding stay readable but cannot send history.
The check and the request are separate processes. Do not switch the CLI
profile during execution. A renamed workspace can require a new chat.

### The service of the desktop app

`arccode-server serve --service [--port N]` runs by itself, as the main server's `serve --service` does. It listens on the
port the main server gives this profile, writes `service-arccode-internal.json` once it can be used, and ends when it is
told to (`SIGTERM`), or when another service is registered. A second one sees the first and ends without an error. It
outlasts the app, takes over the terminals of the service before it, and prints to `log/arccode-server.log`.

Its data is in `arccode-internal` of the main server's data folder. The first time, it brings the conversations over from
`opencode-arccode-internal.db`, which stays as it was. If that fails it does not start, since an empty list would look like
lost conversations. Accounts come too, so do not run the main server on this profile afterwards: a renewed sign-in ends
the other one. The password, the port and `OPENCODE_CONFIG`, `OPENCODE_CONFIG_DIR` are those of the main server. The app
applies the saved environment. `hostname` opens it to other
devices, over plain HTTP: requests for a foreign host name or from a foreign site are refused, the password is asked for, and
`/api/pair` gives a link that works once within five minutes. There is no tunnel, so a profile with `remote` is refused.

ArcCode for Mac uses it. `arccode-server`, `arccode-extension` and `opencode-pty` are
beside the app's program and run from there, with `arccode`: the Rust client of `packages/cli-rs` built with its `arccode`
feature. It finds or starts this service and never a private one, since the service alone has the conversations open.

### Measurement

For isolated performance checks, compare separate processes with identical
temporary databases and empty profiles. Verify response bodies and decoded
pagination cursors before timing requests. Alternate launch order. Measure
time to authenticated info, resident memory after warmup and latency and
throughput on the same queries. An optimized standalone executable and a
full service loaded from source have different startup work. These figures
cannot predict desktop memory or generation speed.

## Checks

```sh
cd packages/core/native/agent
export SQLITE3_NO_PKG_CONFIG=1   # the SQLite of macOS
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The tests answer with scripted models. Their time and memory do not measure the service in use.

## Connections

`connections.json`, in the folder of the access settings, lists the accounts of connectors. It is read again when it changes, and a list with a mistake gives no account at all.

```json
{
  "memory": true,
  "clients": [{ "name": "Atelier", "folders": ["/Users/me/clients/atelier"] }],
  "accounts": [
    { "id": "supabase-me", "connector": "supabase", "label": "Me", "everywhere": true,
      "server": { "type": "remote", "url": "https://mcp.supabase.com/mcp" } },
    { "id": "supabase-atelier", "connector": "supabase", "label": "Atelier",
      "folders": ["/Users/me/clients/atelier"], "fixed": { "project_id": "abc" },
      "server": { "type": "local", "command": ["/opt/homebrew/bin/example"],
        "environment": { "TOKEN": "${secret:supabase-atelier/TOKEN}" } } }
  ]
}
```

- `everywhere` is for every folder that is not of a client, `shared` for clients too. The account of the closest folder wins. When several are as close, each is offered under its label.
- `fixed` sets arguments a model cannot choose, `only` names the tools offered, `idle` is in minutes, and `shield` opens paths (`read`, `write`) or programs (`run`) a local server needs.
- Secrets are in the keychain under the service `ArcCode connections`, in base64, with the account `<id>/<NAME>`. A connection can only name its own.
- What an account offers is kept in `connections/<id>/offered.json`, so a folder knows its tools without starting it.
- Programs of an agent manage the list with `connections.list`, `find`, `add`, `change`, `remove` and `sign_in`, and the settings with `/api/experimental/connections`. Every change an agent makes is approved under the action `connections`, except with full access. Its first resource starts with the name of the tool, so that a rule can refuse `remove *`, and the others say what the account gets. Secrets only go in `values`, which every record shows as `••••`.
- From the folder of a client, an agent only sees and changes what is of that client, and what was made for a client never serves another project because an agent said so.
- The list of namespaces a model starts with takes about 4,800 characters at most, however many there are. The ones left out are found with `search`.
- `memory` is a reserved ID. The memory keeps secrets encrypted with the key `memory/KEY` of the same service, made the first time. Without a keychain, notes work and secrets are refused.
