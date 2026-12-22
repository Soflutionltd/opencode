//! Contract enums, part 2.
//! Generated from crates/opencode-plugin-spec/contract.json by `cargo run -p opencode-plugin-spec -- --write`. Do not edit.

use super::*;

string_enum! {
    /// How an image fills its box.
    pub enum ImageFit {
        /// Whole, aspect kept. The default.
        Contain = "contain",
        /// Fills the box, aspect kept, cropped.
        Cover = "cover",
        /// Stretched to the box.
        Fill = "fill",
    }
}

string_enum! {
    /// Where an image stands (`Images.State`): an explicit machine, loading then loaded or failed.
    pub enum ImageStatus {
        /// Its bytes are on their way or decoding, off the UI thread.
        Loading = "loading",
        /// Decoded, with a size.
        Loaded = "loaded",
        /// It could not be read or decoded, or it has no pixels. It stays failed for the window's life, so later loads of the same source fail at once, as a browser remembers a broken image.
        Failed = "failed",
    }
}

string_enum! {
    /// Where a video handle stands (`Video.State`): an explicit machine.
    pub enum VideoStatus {
        /// Opening the source or decoding its first frame.
        Loading = "loading",
        /// Loaded and paused.
        Ready = "ready",
        /// Actively playing frames.
        Playing = "playing",
        /// Reached the end without looping.
        Ended = "ended",
        /// The source could not be opened or decoded.
        Failed = "failed",
    }
}

string_enum! {
    /// An Office document's format.
    pub enum OfficeKind {
        /// Word.
        Docx = "docx",
        /// Excel.
        Xlsx = "xlsx",
        /// PowerPoint.
        Pptx = "pptx",
    }
}

string_enum! {
    /// A toast button's look.
    pub enum ToastActionVariant {
        /// The app's neutral button.
        Primary = "primary",
        /// A ghost button.
        Secondary = "secondary",
    }
}

string_enum! {
    /// What an Office file's first bytes are.
    pub enum OfficeSignature {
        /// A zip archive, as every Office Open XML package is.
        Zip = "zip",
        /// A Compound File: an encrypted file, or one in the binary .doc, .xls or .ppt formats.
        Compound = "compound",
        /// Neither.
        Other = "other",
        /// The file could not be read.
        Unreadable = "unreadable",
    }
}

string_enum! {
    /// Where the app updater stands.
    pub enum UpdaterPhase {
        /// Updates are off in this build or for this install.
        Disabled = "disabled",
        /// Nothing checked yet.
        Idle = "idle",
        /// Asking for a newer version.
        Checking = "checking",
        /// This is the newest version.
        UpToDate = "up-to-date",
        /// Downloading the update. `progress` says how far.
        Downloading = "downloading",
        /// Downloaded. `Install` restarts into it.
        Ready = "ready",
        /// A newer version this install can't update to by itself (Linux). `Install` opens its download.
        DownloadRequired = "download-required",
        /// The release is installed. This process still runs the previous version until the next launch.
        Installed = "installed",
        /// Installing.
        Installing = "installing",
        /// Failed. `error` says why.
        Error = "error",
    }
}

string_enum! {
    /// The step a staging release is at, while `UpdaterState.progress` says how far it is.
    pub enum UpdaterStage {
        /// Downloading it: a delta patch or the full archive. `bytesDownloaded` and `totalBytes` say how much.
        Downloading = "downloading",
        /// Rebuilding it from the running version and a delta patch.
        Patching = "patching",
        /// Unpacking the downloaded archive.
        Unpacking = "unpacking",
        /// Checking its signature before it can install.
        Verifying = "verifying",
    }
}

string_enum! {
    /// What a `UiEvent` reports.
    pub enum UiEventKind {
        /// A click, a tap, or Enter or Space on a focused element.
        Press = "press",
        /// A middle click: the wheel button went down on the element and came up over it.
        MiddlePress = "middle-press",
        /// The pointer entered or left. `entered` says which.
        Hover = "hover",
        /// Enter in a field. `text` holds its text.
        Submit = "submit",
        /// A switch or radio changed. `checked` holds the new state.
        Change = "change",
        /// A file tree row was picked. `path` holds it.
        Select = "select",
        /// A virtual list's visible rows changed. `first` and `last` hold them.
        VisibleRows = "visible-rows",
        /// A pointer button went down on a `ui.surface`.
        PointerDown = "pointer-down",
        /// The pointer moved over or dragged a `ui.surface`.
        PointerMove = "pointer-move",
        /// A pointer button went up on a `ui.surface`.
        PointerUp = "pointer-up",
        /// A wheel or trackpad scroll over a `ui.surface`.
        Scroll = "scroll",
        /// A key went down while a `ui.surface` had keyboard focus.
        KeyDown = "key-down",
        /// A key went up while a `ui.surface` had keyboard focus.
        KeyUp = "key-up",
        /// A pointer drag gesture updated on an element with `onDrag`.
        Drag = "drag",
        /// An inline link inside `ui.rich` was activated (`href` holds its target).
        Link = "link",
    }
}

string_enum! {
    /// A pointer drag gesture's phase (`onDrag`).
    pub enum DragPhase {
        /// The pointer pressed down to start the drag.
        Down = "down",
        /// The pointer moved during the drag.
        Move = "move",
        /// The pointer was released to end the drag.
        Up = "up",
    }
}

string_enum! {
    /// A kind of menu entry.
    pub enum MenuEntryKind {
        /// A row the user can pick. The default.
        Item = "item",
        /// A group title over the rows that follow.
        Group = "group",
        /// A divider.
        Separator = "separator",
    }
}

string_enum! {
    /// A dialog's size: one of Desktop's four presets, each clamped to the window.
    pub enum DialogSize {
        /// Confirmations, sign-ins and small forms: 480 points wide, as tall as its content. The default.
        Normal = "normal",
        /// A short form that reveals a list under a choice: 480 points wide, as tall as its content up to 600 points, its top edge kept so that it only grows downward.
        Tall = "tall",
        /// Palettes, pickers and lists: 680 by 600 points.
        Large = "large",
        /// Long documents and settings-like panels: 880 by 680 points.
        XLarge = "x-large",
        /// Full-viewport dialog inset 16 points from each window edge.
        Fullscreen = "fullscreen",
        /// Deprecated: the same as `normal`.
        Small = "small",
        /// Deprecated: the same as `normal`.
        Medium = "medium",
    }
}

string_enum! {
    /// How `Layout.OpenPanel` places or activates a panel tab.
    pub enum OpenPanelMode {
        /// Opens or focuses the tab, replacing any preview tab. The default.
        Open = "open",
        /// Opens the tab as a transient preview tab.
        Preview = "preview",
        /// Appends the tab without replacing a preview tab.
        Append = "append",
        /// Adds the tab at the strip's end if missing without replacing a preview tab, selects it, and shows its pane.
        Select = "select",
    }
}

string_enum! {
    /// Where a dragged item lands relative to a `ui.dropZone`.
    pub enum DropPlacement {
        /// Near the leading/top edge of the drop zone.
        Before = "before",
        /// Inside the middle area of the drop zone.
        Inside = "inside",
        /// Near the trailing/bottom edge of the drop zone.
        After = "after",
    }
}

string_enum! {
    /// Orientation of a `ui.splitPane`.
    pub enum SplitDirection {
        /// Side-by-side panes split by a vertical divider. The default.
        Horizontal = "horizontal",
        /// Stacked top-and-bottom panes split by a horizontal divider.
        Vertical = "vertical",
    }
}

string_enum! {
    /// Which modal overlay layer a plugin dialog sits in.
    pub enum DialogLayer {
        /// Standard modal dialog layer, beneath elevated system recovery and server dialogs.
        Standard = "standard",
        /// Elevated modal dialog layer, above standard dialogs and recovery prompts. The default.
        Elevated = "elevated",
    }
}

string_enum! {
    /// What a declared store keeps a value for.
    pub enum StoreScope {
        /// One value for the whole app.
        Global = "global",
        /// One value per session.
        Session = "session",
    }
}

string_enum! {
    /// How `ui.progressCircle` draws, as the app's ProgressCircle.
    pub enum ProgressAppearance {
        /// A 14-unit ring with a 1.5 stroke: the session header's.
        Compact = "compact",
        /// A 16-unit ring with a thicker stroke and an overlay over its track: a tab's.
        Indicator = "indicator",
    }
}

string_enum! {
    /// How serious a console line is.
    pub enum ConsoleLevel {
        /// `console.log`, `console.info`, `console.debug`, and `Console.Log`, plus the host's own notes such as reloads.
        Info = "info",
        /// `console.warn` and `Console.Warn`.
        Warn = "warn",
        /// An error a plugin raised or wrote with `console.error` or `Console.Error`.
        Error = "error",
    }
}

string_enum! {
    /// Which way the interface language reads.
    pub enum TextDirection {
        /// Left to right.
        Ltr = "ltr",
        /// Right to left: Arabic, Hebrew, Urdu, Punjabi, Persian, Dhivehi.
        Rtl = "rtl",
    }
}

string_enum! {
    /// A CLDR plural category: which form of a counted message the language uses for a count.
    pub enum PluralCategory {
        /// Zero.
        Zero = "zero",
        /// One.
        One = "one",
        /// Two.
        Two = "two",
        /// Few.
        Few = "few",
        /// Many.
        Many = "many",
        /// Every other count, and the fallback form.
        Other = "other",
    }
}

string_enum! {
    /// A date and time format, as the app writes dates.
    pub enum DateStyle {
        /// The time: `3:45 PM`, `15:45`.
        Time = "time",
        /// Month and day: `Nov 3`.
        MonthDay = "monthDay",
        /// Month, day and year: `Nov 3, 2026`.
        MonthDayYear = "monthDayYear",
        /// Medium date and short time: `Nov 3, 2026, 3:45 PM`.
        DateTime = "dateTime",
        /// Month, day and time: `Nov 3, 3:45 PM`.
        MonthDayTime = "monthDayTime",
        /// Month, day, year and time: `Nov 3, 2026, 3:45 PM`.
        MonthDayYearTime = "monthDayYearTime",
        /// Month, day, time and the zone's offset: `Nov 3, 3:45 PM GMT-7`.
        MonthDayTimeZone = "monthDayTimeZone",
        /// The local time zone's short offset at that moment: `GMT-7`, `GMT+5:30`, `UTC`.
        TimeZone = "timeZone",
    }
}

string_enum! {
    /// A unit of relative time.
    pub enum TimeUnit {
        /// Seconds.
        Second = "second",
        /// Minutes.
        Minute = "minute",
        /// Hours.
        Hour = "hour",
        /// Days.
        Day = "day",
        /// Weeks.
        Week = "week",
        /// Months.
        Month = "month",
        /// Years.
        Year = "year",
    }
}

string_enum! {
    /// What a number means.
    pub enum NumberStyle {
        /// A plain number: `12,345.6`.
        Decimal = "decimal",
        /// A share, where 1 is 100%: `42%`.
        Percent = "percent",
        /// Money in `currency`: `$1,234.50`.
        Currency = "currency",
    }
}

string_enum! {
    /// How a number is written.
    pub enum NumberNotation {
        /// Every digit: `12,345`.
        Standard = "standard",
        /// Short, with a unit, lowercased: `12k`, `3m`.
        Compact = "compact",
    }
}

string_enum! {
    /// Whether a window tab holds a session or a new-session draft.
    pub enum TabKind {
        /// A session tab.
        Session = "session",
        /// A new-session draft tab.
        Draft = "draft",
    }
}

string_enum! {
    /// Where a plugin WebSocket connection stands.
    pub enum WsState {
        /// Dialing the server and performing the WebSocket handshake.
        Connecting = "connecting",
        /// Connected and ready to send and receive frames.
        Open = "open",
        /// Close handshake in flight.
        Closing = "closing",
        /// Disconnected.
        Closed = "closed",
    }
}

string_enum! {
    /// Whether a timeline turn summary represents a user prompt or an assistant reply.
    pub enum TurnRole {
        /// A user prompt.
        User = "user",
        /// An assistant turn.
        Assistant = "assistant",
    }
}

string_enum! {
    /// Visual style for inline composer ghost text.
    pub enum GhostTextKind {
        /// Inline completion suggestion.
        Suggestion = "suggestion",
        /// Subtle keyboard or usage hint.
        Hint = "hint",
        /// Transient status cue.
        Status = "status",
    }
}

string_enum! {
    /// How submitting the active composer currently delivers a prompt.
    pub enum ComposerDelivery {
        /// Starts or sends a prompt immediately.
        Send = "send",
        /// Steers an active run.
        Steer = "steer",
        /// Queues behind an active run.
        Queue = "queue",
    }
}

string_enum! {
    /// Assistive technology announcement priority for `App.Announce`.
    pub enum AnnouncePoliteness {
        /// Speaks when the screen reader finishes its current utterance.
        Polite = "polite",
        /// Interrupts immediately for urgent status updates.
        Assertive = "assertive",
    }
}

string_enum! {
    /// Which side of a diff a draft line comment attaches to.
    pub enum CommentSide {
        /// The before (deleted/original) side of a diff.
        Old = "old",
        /// The after (added/modified) side of a diff.
        New = "new",
    }
}

string_enum! {
    /// File change status for entries passed to `Diff.FromFiles`.
    pub enum CustomDiffFileStatus {
        /// Newly created file.
        Added = "added",
        /// Modified existing file.
        Modified = "modified",
        /// Removed file.
        Deleted = "deleted",
        /// Renamed file.
        Renamed = "renamed",
    }
}

string_enum! {
    /// Output encoding returned by `AudioCaptureHandle.StopAsync`.
    pub enum AudioCaptureFormat {
        /// RIFF/WAVE 16-bit signed PCM container.
        Wav = "wav",
        /// Raw little-endian 16-bit signed PCM samples.
        Pcm16 = "pcm16",
    }
}

string_enum! {
    /// Which notification preference and sound category a plugin notification follows.
    pub enum NotificationVariant {
        /// Follows the user's Agent notification and sound preferences.
        Default = "default",
        /// Follows the user's Errors notification and sound preferences.
        Error = "error",
    }
}

string_enum! {
    /// Why a plugin half is being disposed (`ctx.Disposing`).
    pub enum DisposeReason {
        /// The application is quitting.
        Quit = "quit",
        /// The plugin is reloading.
        Reload = "reload",
        /// The plugin was disabled, put to sleep, or lost trust.
        Disable = "disable",
        /// The host window closed.
        WindowClose = "window-close",
    }
}

string_enum! {
    /// Detailed activity status of a session, distinguishing waiting-for-input from active work.
    pub enum SessionStatus {
        /// No active run and no pending prompts or failures.
        Idle = "idle",
        /// A turn or subagent in this session is running.
        Busy = "busy",
        /// A permission request is waiting for user approval.
        WaitingPermission = "waiting-permission",
        /// A question or form is waiting for user input.
        WaitingQuestion = "waiting-question",
        /// The last run failed.
        Error = "error",
    }
}

string_enum! {
    /// How `Http.FetchAsync` returns the response body.
    pub enum HttpResponseType {
        /// Decode the body as UTF-8 text (default, up to 16 MiB).
        Text = "text",
        /// Return the raw body as a `Uint8Array` in `bytes` (up to 64 MiB).
        Bytes = "bytes",
    }
}

string_enum! {
    /// The resolved physical pane. `dock` is an opening preference, never a resolved pane.
    pub enum ResolvedPanelPane {
        /// The upper/primary right-hand side pane.
        Side = "side",
        /// The lower right-hand split pane.
        Split = "split",
        /// The bottom dock pane across the session.
        Bottom = "bottom",
    }
}

string_enum! {
    /// Which native GPU vector chart `ui.perfChart` renders from the window's live performance snapshot.
    pub enum PerfChartKind {
        /// 180-frame oscilloscope bar histogram with over-budget band, hairline, over-ceiling cap ticks and rolling p99.5 polyline.
        Histogram = "histogram",
        /// 180-frame monochrome UI-thread allocation bar lane.
        Alloc = "alloc",
        /// Compact horizontal 180-frame seismograph tape.
        TapeH = "tapeH",
        /// Compact vertical 180-frame seismograph wall tape (newest at bottom).
        TapeV = "tapeV",
        /// Hollow stage attribution donut ring with 1.5° radial kerf cuts.
        StageRing = "stageRing",
        /// Process memory area sparkline with dashed peak line, rest-reclaim tick, dashed heap live line and endpoint dot.
        MemorySpark = "memorySpark",
        /// Compact process memory area sparkline for the vertical tape strip.
        MemorySparkMini = "memorySparkMini",
    }
}

string_enum! {
    /// A privileged host capability a plugin requests in `plugin.toml` (`capabilities = [...]`). Third-party and package plugins are default-deny and must declare every privileged capability they use.
    pub enum Capability {
        /// Spawn local processes and listen for askpass prompts (`Process`, `Askpass`).
        Process = "process",
        /// Make outbound HTTP and WebSocket connections (`Http`, `WebSocket`).
        Network = "network",
        /// Write, rename, delete, download, or open workspace files externally (`Workspace.WriteFileAsync`, `CreateDirAsync`, `DeleteFileAsync`, `RenameFileAsync`, `SaveDownloadAsync`, `SaveFileAsAsync`, `OpenIn`).
        WorkspaceWrite = "workspace-write",
        /// Create, attach to, and control workspace terminals (`Terminal`).
        Terminal = "terminal",
        /// Send mutating requests to OpenCode servers (`Server.RequestAsync` non-GET/HEAD, `Server.PairAsync`, `Server.RpcAsync`, `Composer.SendAttachment`, and session-mutating `Commands.Run` ids: `session.undo`, `session.redo`, `session.compact`, `prompt.stop`).
        ServerWrite = "server-write",
        /// Register server sources and switch connected servers (`ctx.AddServerSource`, `Servers.Connect`).
        Servers = "servers",
        /// Read, write, and delete credentials in the OS keychain (`Secrets`).
        Secrets = "secrets",
        /// Create and control embedded web views and browser tabs (`Embeds`, `Browser`, `Contracts.Use("browser")`).
        Embeds = "embeds",
        /// Register and control auxiliary plugin windows (`ctx.AddWindow`, `Windows`).
        Windows = "windows",
        /// Capture audio from the system microphone (`Audio.StartCaptureAsync`).
        Microphone = "microphone",
        /// Read content from the system clipboard (`System.ClipboardImageAsync`).
        ClipboardRead = "clipboard-read",
        /// Prevent the display or system from sleeping (`Power`).
        Power = "power",
        /// Call server plugin RPC methods (`Server.RpcAsync`). Automatically implied by `server-write` for backwards compatibility.
        ServerRpc = "server-rpc",
        /// Compile and run custom WGSL fragment shaders (`Shaders.Create`, `Load`, `Release`, `Status`, `SetWindowShader`, and `ui.shader` with `shader`) and attach whole-window `ColorMatrix` filters (`Shaders.SetWindowFilter("window", ...)`). High-impact: an adversarial infinite loop can stall or reset the GPU driver, and a whole-window filter can obscure all window chrome.
        Shaders = "shaders",
    }
}

string_enum! {
    /// Shell region a plugin window shader or color filter attaches to.
    pub enum ShaderTarget {
        /// The entire window root.
        Window = "window",
        /// The main content column (excluding `window.top`/`bottom`/`right` slots).
        Content = "content",
        /// The navigation sidebar surface when mounted.
        Sidebar = "sidebar",
        /// The active session's timeline container.
        Timeline = "timeline",
    }
}

string_enum! {
    /// Asynchronous GPU compilation state of a custom WGSL shader.
    pub enum ShaderStatus {
        /// Not yet compiled or currently compiling on a background worker.
        Pending = "pending",
        /// Compiled and ready to draw.
        Ready = "ready",
        /// WGSL validation or pipeline creation failed; affected elements render unshaded.
        Failed = "failed",
        /// Unknown shader id, released, or owned by another plugin.
        Missing = "missing",
    }
}

string_enum! {
    /// Fallback presentation while a shader pipeline compiles asynchronously.
    pub enum ShaderPending {
        /// Draw the element unshaded until compilation finishes (default).
        Unshaded = "unshaded",
        /// Hide the element while compiling so reveal masks never flash unmasked.
        Hidden = "hidden",
    }
}

string_enum! {
    /// Placement mode for an auxiliary shader texture inside the element bounds.
    pub enum ShaderTextureFit {
        /// Scale uniformly to fit inside bounds (letterboxed transparent outside).
        Fit = "fit",
        /// Scale uniformly to cover bounds, cropping overflow.
        Fill = "fill",
        /// Stretch to fill `0..1` UV space.
        Stretch = "stretch",
    }
}
