//! Contract data, part 2.
//! Generated from crates/opencode-plugin-spec/contract.json by `cargo run -p opencode-plugin-spec -- --write`. Do not edit.

use super::*;

/// A new session's draft, opened with `Layout.OpenDraft`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftSpec {
    /// The server it runs on: a `ServerInfo.key`. Defaults to the server this window works with.
    pub server_key: Option<String>,
    /// Its workspace folder on that server.
    pub directory: String,
    /// Text typed into its composer.
    pub prompt: Option<String>,
}
impl_record!(DraftSpec, ["serverKey", "directory", "prompt"], [], []);

/// How to open a panel tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenPanelOptions {
    /// The session. Defaults to the routed session.
    pub session_id: Option<String>,
    /// The tab of an instance panel.
    pub instance: Option<String>,
    /// Opens the tab without selecting it or switching the narrow-screen view.
    pub background: Option<bool>,
    /// How the side region opens.
    pub transition: Option<Transition>,
    /// How to place or activate the panel tab (`open`, `preview`, `append`, or `select`).
    pub mode: Option<OpenPanelMode>,
    /// Optional physical pane preference when opening a closed panel tab (`side`, `split`, or `bottom`).
    pub pane: Option<ResolvedPanelPane>,
}
impl_record!(OpenPanelOptions, ["sessionId", "instance", "background", "transition", "mode", "pane"], [], []);

/// A local link the app routes to a link handler.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    /// The target: a path, a URL or a `file://` link.
    pub href: String,
    /// The plugin that produced the linked item.
    pub origin: Option<String>,
    /// The path is a known workspace file, not a guess from text.
    pub exact: Option<bool>,
    /// Must not switch the narrow-screen view.
    pub background: Option<bool>,
    /// The workspace-relative folder the link was written in.
    pub base: Option<String>,
    /// The session the link belongs to.
    pub session_id: Option<String>,
}
impl_record!(Link, ["href", "origin", "exact", "background", "base", "sessionId"], [], []);

/// A system notification. It follows the user's notification settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSpec {
    /// Optional deduplication key. Reusing an id deduplicates repeats and cross-window alerts.
    pub id: Option<String>,
    /// The title.
    pub title: String,
    /// The text under it.
    pub body: Option<String>,
    /// Clicking it opens this session.
    pub session_id: Option<String>,
    /// Optional server key paired with `sessionId` when clicking the notification.
    pub server: Option<String>,
    /// Follows the user's Agent (`default`) or Errors (`error`) notification preference.
    pub variant: Option<NotificationVariant>,
    /// Plays the user's notification sound.
    pub sound: Option<bool>,
}
impl_record!(NotificationSpec, ["id", "title", "body", "sessionId", "server", "variant", "sound"], ["onClick"], []);

/// The window's theme.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeInfo {
    /// The theme's key.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// The color scheme in use.
    pub scheme: ColorScheme,
}
impl_record!(ThemeInfo, ["id", "name", "scheme"], [], []);

/// Where a file was saved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    /// Its path.
    pub path: Option<String>,
    /// Why it could not be saved.
    pub error: Option<String>,
}
impl_record!(SaveResult, ["path", "error"], [], []);

/// A file's text.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadResult {
    /// Its text, as UTF-8.
    pub text: Option<String>,
    /// Why it could not be read.
    pub error: Option<String>,
}
impl_record!(ReadResult, ["text", "error"], [], []);

/// An app that can open a path, such as an editor or a file manager.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenInApp {
    /// Its id, for `Workspace.OpenIn`.
    pub id: String,
    /// Its display name.
    pub name: String,
}
impl_record!(OpenInApp, ["id", "name"], [], ["icon"]);

/// A diff's size.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffTotals {
    /// Changed files.
    pub files: i64,
    /// Added lines.
    pub added: i64,
    /// Removed lines.
    pub removed: i64,
}
impl_record!(DiffTotals, ["files", "added", "removed"], [], []);

/// One changed file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    /// Its path.
    pub path: String,
    /// `added`, `modified`, `deleted` or `renamed`.
    pub status: String,
    /// Added lines.
    pub added: i64,
    /// Removed lines.
    pub removed: i64,
}
impl_record!(DiffFile, ["path", "status", "added", "removed"], [], []);

/// Which changes to open.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffOpenSpec {
    /// The session.
    pub session_id: String,
    /// What to compare.
    pub source: DiffSource,
    /// A `turn` source's user message.
    pub message_id: Option<String>,
}
impl_record!(DiffOpenSpec, ["sessionId", "source", "messageId"], [], []);

/// A terminal session to start on the server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSpec {
    /// The workspace folder.
    pub directory: String,
    /// The shell's working folder. Defaults to `directory`.
    pub cwd: Option<String>,
    /// Its initial title.
    pub title: Option<String>,
    /// A program to run instead of the user's shell.
    pub command: Option<String>,
    /// Its arguments.
    #[serde(default, deserialize_with = "crate::lenient::opt_seq")]
    pub args: Option<Vec<String>>,
}
impl_record!(TerminalSpec, ["directory", "cwd", "title", "command", "args"], [], []);

/// One terminal of a session, as its tab lists it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    /// The server's id for it.
    pub id: String,
    /// Its title, as the shell or a rename set it. Empty before the server names it.
    pub title: String,
    /// Its place among the session's terminals, from 1: what a default title says.
    pub number: i64,
    /// Listed only to hold a restored tab until the server lists the session's terminals.
    pub hidden: bool,
}
impl_record!(TerminalInfo, ["id", "title", "number", "hidden"], [], []);

/// How `Workspace.OpenFile` opens a file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenFileOptions {
    /// Opens it in the preview tab, which the next preview replaces, instead of a kept one.
    pub preview: Option<bool>,
    /// The first line to select and scroll into view, from 1.
    pub start_line: Option<i64>,
    /// The last line to select. Defaults to `startLine`.
    pub end_line: Option<i64>,
}
impl_record!(OpenFileOptions, ["preview", "startLine", "endLine"], [], []);

/// The terminal tab `Terminal.OpenAsync` showed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOpened {
    /// The terminal's id; `null | undefined` when the session has none and can't start one.
    pub id: Option<String>,
    /// Where a session's first terminal opens (Settings > Terminal): `side` or `bottom`.
    pub placement: String,
}
impl_record!(TerminalOpened, ["id", "placement"], [], []);

/// A page to open.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpenSpec {
    /// The URL, or a local `:port`. Defaults to `about:blank`.
    pub url: String,
    /// The session whose side region gets the page's tab. Defaults to the routed session.
    pub session_id: Option<String>,
    /// Opens the tab without moving the keyboard: focus stays where it is.
    pub background: Option<bool>,
    /// The side-region pane (`side`, `split`, or `bottom`) to open the page's tab in.
    pub pane: Option<String>,
}
impl_record!(BrowserOpenSpec, ["url", "sessionId", "background", "pane"], [], []);

/// Where to show a page's tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserShowOptions {
    /// The session whose side region shows it. Defaults to the routed session.
    pub session_id: Option<String>,
    /// Selects the tab without moving the keyboard.
    pub background: Option<bool>,
}
impl_record!(BrowserShowOptions, ["sessionId", "background"], [], []);

/// One page of a session, as its tab lists it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabInfo {
    /// The host's id for it.
    pub id: String,
    /// Its address; empty for a blank page.
    pub url: String,
    /// Its title; empty before the page names itself.
    pub title: String,
    /// The page exists. A stored tab the engine never opened in this run is listed, not open.
    pub open: bool,
}
impl_record!(BrowserTabInfo, ["id", "url", "title", "open"], [], []);

/// Where the browser engine stands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserEngine {
    /// Its state.
    pub state: BrowserEngineState,
    /// Why it failed, for `failed`.
    pub message: Option<String>,
    /// The engine that runs (or last ran) keeps a page's downloads for `BrowserTab.Files`; false before one has run, and for an engine from before downloads.
    pub downloads: bool,
    /// The engine that runs (or last ran) confines frame and sub-resource requests to the page's URL policy; false before one has run, and for an engine from before URL policy.
    pub policy: bool,
}
impl_record!(BrowserEngine, ["state", "message", "downloads", "policy"], [], []);

/// An element the user picked in a page with the element picker.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPick {
    /// The page.
    pub tab_id: String,
    /// The element's `@eN` reference.
    pub r#ref: String,
    /// A CSS selector for it.
    pub selector: String,
}
impl_record!(BrowserPick, ["tabId", "ref", "selector"], [], []);

/// An Office file the host opened, laid out on a thread of its own. `ui.officePages` and `ui.officeSheet` draw it; `Office.Close` releases it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeDocument {
    /// The host's id for it.
    pub id: i64,
    /// Its format.
    pub kind: OfficeKind,
    /// Pages or slides; 0 for a workbook.
    pub pages: i64,
    /// A workbook's sheet names, in order.
    #[serde(deserialize_with = "crate::lenient::seq")]
    pub sheets: Vec<String>,
}
impl_record!(OfficeDocument, ["id", "kind", "pages", "sheets"], [], []);

/// What `Office.OpenAsync` found: the file's size and first bytes, and the document when they are an Office Open XML package that opened.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeFile {
    /// The file's size in bytes.
    pub size: i64,
    /// What its first bytes are.
    pub signature: OfficeSignature,
    /// The opened document; `null | undefined` when the bytes are no package or the engine failed.
    pub document: Option<OfficeDocument>,
    /// Why it did not open.
    pub error: Option<String>,
}
impl_record!(OfficeFile, ["size", "signature", "document", "error"], [], []);

/// Where the app updater stands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterState {
    /// The phase.
    pub phase: UpdaterPhase,
    /// The available version.
    pub version: Option<String>,
    /// How far the staging step (`stage`) is, 0 to 1. Missing while it can't say.
    pub progress: Option<f64>,
    /// The release notes, as Markdown.
    pub notes: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// The step a release staging now is at: while `downloading`, or behind a `ready` update a newer one replaces.
    pub stage: Option<UpdaterStage>,
    /// While `stage` is `downloading`: the bytes so far.
    pub bytes_downloaded: Option<i64>,
    /// While `stage` is `downloading`: the download's size in bytes.
    pub total_bytes: Option<i64>,
    /// The release staging now: `version` while downloading, or a newer one behind a `ready` update.
    pub staging_version: Option<String>,
    /// Whether this install supports staging and installing updates automatically on quit (macOS, Windows, and self-updatable Linux installs such as writable AppImages).
    pub supports_install_on_quit: bool,
}
impl_record!(UpdaterState, ["phase", "version", "progress", "notes", "error", "stage", "bytesDownloaded", "totalBytes", "stagingVersion", "supportsInstallOnQuit"], [], []);

/// A QR code's module matrix.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrCode {
    /// Modules per side.
    pub size: i64,
    /// `size * size` modules, row by row: true is dark.
    #[serde(deserialize_with = "crate::lenient::seq")]
    pub modules: Vec<bool>,
    /// Its dark modules inside a 4-module quiet zone, as an icon `ui.icon` draws crisp at any size in its color.
    pub icon: String,
}
impl_record!(QrCode, ["size", "modules", "icon"], [], []);

/// Where an image stands, from `Images.State`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageState {
    /// Loading, loaded or failed.
    pub status: ImageStatus,
    /// Its width in pixels, once loaded.
    pub width: Option<f64>,
    /// Its height in pixels, once loaded.
    pub height: Option<f64>,
    /// Why it failed.
    pub error: Option<String>,
}
impl_record!(ImageState, ["status", "width", "height", "error"], [], []);

/// Initial playback options for `Video.Open`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoOpenOptions {
    /// Start playing immediately. Defaults to false.
    pub playing: Option<bool>,
    /// Start muted. Defaults to false.
    pub muted: Option<bool>,
    /// Loop playback at end-of-stream. Defaults to false.
    pub r#loop: Option<bool>,
    /// Initial audio gain in `[0, 1]`. Defaults to 1.
    pub volume: Option<f64>,
}
impl_record!(VideoOpenOptions, ["playing", "muted", "loop", "volume"], [], []);

/// Playback state and metadata of a video handle, from `Video.State`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoState {
    /// Explicit playback lifecycle state.
    pub status: VideoStatus,
    /// Whether the player is currently playing.
    pub playing: bool,
    /// Whether audio is muted.
    pub muted: bool,
    /// Whether playback loops.
    pub r#loop: bool,
    /// Current audio gain in `[0, 1]`.
    pub volume: f64,
    /// Playback speed multiplier, including while paused.
    pub rate: f64,
    /// Current playback position in seconds.
    pub time: f64,
    /// Total duration in seconds, or 0 until known.
    pub duration: f64,
    /// Natural video width in pixels, or 0 until known.
    pub width: i64,
    /// Natural video height in pixels, or 0 until known.
    pub height: i64,
    /// Failure message when `status` is `failed`.
    pub error: Option<String>,
}
impl_record!(VideoState, ["status", "playing", "muted", "loop", "volume", "rate", "time", "duration", "width", "height", "error"], [], []);

/// A snapshot of the current clip from `Audio.Position`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPosition {
    /// Playback position in seconds.
    pub time: f64,
    /// Clip length in seconds, or 0 until known.
    pub duration: f64,
    /// Playback speed multiplier, including while paused.
    pub rate: f64,
}
impl_record!(AudioPosition, ["time", "duration", "rate"], [], []);

/// Options for `Audio.SpeakAsync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSpeakOptions {
    /// Optional platform voice name.
    pub voice: Option<String>,
    /// Speech rate multiplier (1.0 is normal speed).
    pub rate: Option<f64>,
}
impl_record!(AudioSpeakOptions, ["voice", "rate"], [], []);

/// Options for `Audio.PlayFileAsync` and `Audio.PlayBytesAsync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlayOptions {
    /// Audio gain in `[0, 1]`. Defaults to 1.
    pub volume: Option<f64>,
}
impl_record!(AudioPlayOptions, ["volume"], [], []);

/// An installed OS text-to-speech voice returned by `Audio.VoicesAsync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioVoice {
    /// Platform voice identifier accepted by `Audio.SpeakAsync`.
    pub id: String,
    /// Human-readable voice name.
    pub name: String,
    /// Voice locale tag, such as `en-US` or `en_US`.
    pub locale: String,
}
impl_record!(AudioVoice, ["id", "name", "locale"], [], []);

/// An audio capture device returned by `Audio.ListInputDevicesAsync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioInputDevice {
    /// Device identifier accepted by `Audio.StartCaptureAsync`.
    pub id: String,
    /// Human-readable microphone name.
    pub name: String,
    /// Whether this is the system default input device.
    pub is_default: bool,
}
impl_record!(AudioInputDevice, ["id", "name", "isDefault"], [], []);

/// Options for `Audio.StartCaptureAsync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioCaptureOptions {
    /// Optional input device id from `Audio.ListInputDevicesAsync`. Defaults to the system default microphone.
    pub device_id: Option<String>,
    /// Target sample rate in Hz (clamped to 8000..48000). Defaults to 16000.
    pub sample_rate: Option<i64>,
    /// Target channel count (1 mono or 2 stereo). Defaults to 1.
    pub channels: Option<i64>,
    /// Output buffer encoding (`wav` or `pcm16`). Defaults to `wav`.
    pub format: Option<AudioCaptureFormat>,
    /// Maximum recording duration in seconds (clamped to 1..600). Defaults to 120.
    pub max_seconds: Option<i64>,
}
impl_record!(AudioCaptureOptions, ["deviceId", "sampleRate", "channels", "format", "maxSeconds"], [], []);

/// One line of the plugin console.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleLine {
    /// The plugin that wrote it.
    pub plugin: String,
    /// How serious it is.
    pub level: ConsoleLevel,
    /// What it says. An error's traceback follows its first line.
    pub message: String,
    /// The `.js` file the message names, such as `init.js`.
    pub file: Option<String>,
    /// The line in `file`.
    pub line: Option<i64>,
    /// A `file://` link to that line, when the plugin runs from a folder.
    pub href: Option<String>,
    /// How many times it was written in a row.
    pub count: i64,
}
impl_record!(ConsoleLine, ["plugin", "level", "message", "file", "line", "href", "count"], [], []);

/// What `Console.Eval` gave back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleEvalResult {
    /// It ran without an error.
    pub ok: bool,
    /// Its value as text.
    pub value: Option<String>,
    /// The error it raised.
    pub error: Option<String>,
}
impl_record!(ConsoleEvalResult, ["ok", "value", "error"], [], []);

/// A plugin's live costs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginMetrics {
    /// JavaScript heap in KB.
    pub memory_kb: f64,
    /// The last render's cost in microseconds.
    pub render_us: f64,
    /// Share of memo lookups that reused their subtree, 0 to 1.
    pub memo_hit_rate: f64,
}
impl_record!(PluginMetrics, ["memoryKb", "renderUs", "memoHitRate"], [], []);

/// One tab an instance panel lists.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelTab {
    /// The instance id.
    pub instance: String,
    /// The accessible name, and the label without a `label` render.
    pub title: String,
    /// Listed before every other tab, never closed or dragged.
    pub pinned: Option<bool>,
    /// Struck through, such as a deleted file.
    pub missing: Option<bool>,
    /// The workspace file the tab shows.
    pub file: Option<String>,
    /// Its icon, instead of the panel's. A tab showing `file` defaults to the file's type icon.
    pub icon: Option<String>,
    /// A launcher tab: the next preview replaces it, and closing it keeps nothing in Recently closed.
    pub transient: Option<bool>,
    /// Drags between panes. Defaults to true.
    pub draggable: Option<bool>,
    /// Selected when the selected tab closes.
    pub fallback: Option<bool>,
    /// Listed but not drawn in the strip: it holds a restored selection until the panel can show it.
    pub hidden: Option<bool>,
}
impl_record!(PanelTab, ["instance", "title", "pinned", "missing", "file", "icon", "transient", "draggable", "fallback", "hidden"], [], []);

/// What a titlebar item shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TitlebarItemView {
    /// The visible label.
    pub label: String,
    /// The accessible name, when it differs from the label.
    pub title: Option<String>,
    /// Its icon. Defaults to a download arrow.
    pub icon: Option<String>,
    /// Shows a spinner and disables it.
    pub busy: Option<bool>,
    /// Shows it pressed.
    pub pressed: Option<bool>,
}
impl_record!(TitlebarItemView, ["label", "title", "icon", "busy", "pressed"], [], []);

/// Current window route reported by `App.Route()` and `App.RouteChanged`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteInfo {
    /// One of `"home"`, `"draft"`, `"session"`, `"automations"`, or `"settings"`.
    pub kind: String,
    /// Active server key, when applicable.
    pub server: Option<String>,
    /// Active session id on `"session"` route.
    pub session_id: Option<String>,
    /// Workspace directory, when applicable.
    pub directory: Option<String>,
    /// Active settings page id when `kind` is `"settings"`.
    pub settings_page: Option<String>,
}
impl_record!(RouteInfo, ["kind", "server", "sessionId", "directory", "settingsPage"], [], []);

/// Ownership annotation set via `Sessions.SetOwner(sessionId, spec)`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOwnerSpec {
    /// Hide this session from the sidebar session/tab list while owned.
    pub hide_from_list: Option<bool>,
    /// Optional custom icon name stored with ownership metadata for future sidebar icon rendering.
    pub icon: Option<String>,
    /// Optional short badge label for owned session rows.
    pub badge: Option<String>,
}
impl_record!(SessionOwnerSpec, ["hideFromList", "icon", "badge"], [], []);

/// Payload fired by `Composer.Submitted` when a prompt is submitted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerSubmittedEvent {
    /// Target session id, if submitting inside a session.
    pub session_id: Option<String>,
    /// Workspace directory of the composer.
    pub directory: Option<String>,
    /// Submit mode (`"default"`, `"alternate"`, `"in-place"`, or `"queue-first"`).
    pub mode: String,
}
impl_record!(ComposerSubmittedEvent, ["sessionId", "directory", "mode"], [], []);

/// Context passed to `MentionProviderSpec.query`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionProviderContext {
    /// Active session id, if any.
    pub session_id: Option<String>,
    /// Active composer workspace directory, if any.
    pub directory: Option<String>,
}
impl_record!(MentionProviderContext, ["sessionId", "directory"], [], []);

/// One suggestion returned by `MentionProviderSpec.query`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionItem {
    /// Stable id within the provider.
    pub id: String,
    /// Primary display label.
    pub label: String,
    /// Optional muted secondary detail.
    pub description: Option<String>,
    /// Text inserted into the composer (defaults to `@<label>`).
    pub text: Option<String>,
    /// Optional structured note automatically attached on selection.
    pub note: Option<String>,
}
impl_record!(MentionItem, ["id", "label", "description", "text", "note"], [], []);

/// One row of the menu a composer pill opens.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerPillRow {
    /// Its id within the pill.
    pub id: String,
    /// Its text.
    pub label: String,
    /// Its icon.
    pub icon: Option<String>,
    /// Colors its icon.
    pub tone: Option<Tone>,
    /// Muted text at its end.
    pub detail: Option<String>,
}
impl_record!(ComposerPillRow, ["id", "label", "icon", "tone", "detail"], ["run"], []);

/// What a composer pill shows above one session's composer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerPillView {
    /// The capsule's text.
    pub label: String,
    /// The capsule's icon.
    pub icon: Option<String>,
    /// Colors the icon.
    pub tone: Option<Tone>,
    /// The accessible name, when it differs from `label`. It names the popover `renderMenu` fills, which has no heading of the host's.
    pub title: Option<String>,
    /// The menu it opens, when the pill has no `renderMenu`.
    #[serde(default, deserialize_with = "crate::lenient::opt_seq")]
    pub rows: Option<Vec<ComposerPillRow>>,
}
impl_record!(ComposerPillView, ["label", "icon", "tone", "title", "rows"], [], []);
