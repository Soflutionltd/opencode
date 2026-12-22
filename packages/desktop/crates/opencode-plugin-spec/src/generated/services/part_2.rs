//! Contract services, part 2.
//! Generated from crates/opencode-plugin-spec/contract.json by `cargo run -p opencode-plugin-spec -- --write`. Do not edit.

use super::*;

/// Static contract descriptor for the `Terminal` service.
pub static TERMINAL_SERVICE: ServiceSpec = ServiceSpec {
    name: "Terminal",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Create", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "TerminalSpec", optional: false }], ret: "PtySession" },
        MethodSpec { name: "Attach", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "PtySession?" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "open", ty: "{ string }", optional: true }], ret: "{ TerminalInfo }" },
        MethodSpec { name: "Available", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "New", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "()" },
        MethodSpec { name: "Toggle", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "Select", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "focus", ty: "boolean", optional: false }], ret: "()" },
        MethodSpec { name: "OpenAsync", yields: true, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "newTerminal", ty: "boolean", optional: true }], ret: "TerminalOpened" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Browser` service.
pub static BROWSER_SERVICE: ServiceSpec = ServiceSpec {
    name: "Browser",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "OpenAsync", yields: true, halves: &[], params: &[ParamSpec { name: "spec", ty: "BrowserOpenSpec", optional: false }], ret: "BrowserTab?" },
        MethodSpec { name: "Tabs", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "{ BrowserTab }" },
        MethodSpec { name: "Get", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "BrowserTab?" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "open", ty: "{ string }", optional: true }], ret: "{ BrowserTabInfo }" },
        MethodSpec { name: "Active", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }], ret: "BrowserTab?" },
        MethodSpec { name: "Selected", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "BrowserTab?" },
        MethodSpec { name: "Focused", yields: false, halves: &[], params: &[], ret: "BrowserTab?" },
        MethodSpec { name: "Available", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Engine", yields: false, halves: &[], params: &[], ret: "BrowserEngine" },
        MethodSpec { name: "NormalizeUrl", yields: false, halves: &[], params: &[ParamSpec { name: "url", ty: "string", optional: false }, ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "string" },
        MethodSpec { name: "Prepare", yields: false, halves: &[], params: &[ParamSpec { name: "seconds", ty: "number", optional: true }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }, SignalSpec { name: "Picked", halves: &[] }],
};

/// Static contract descriptor for the `Composer` service.
pub static COMPOSER_SERVICE: ServiceSpec = ServiceSpec {
    name: "Composer",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "InsertPill", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "label", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Active", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Directory", yields: false, halves: &[], params: &[], ret: "string" },
        MethodSpec { name: "Model", yields: false, halves: &[], params: &[], ret: "ComposerModel?" },
        MethodSpec { name: "Picker", yields: false, halves: &[], params: &[], ret: "ComposerPicker?" },
        MethodSpec { name: "Text", yields: false, halves: &[], params: &[], ret: "string" },
        MethodSpec { name: "SetText", yields: false, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "InsertText", yields: false, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Focus", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "SetModel", yields: false, halves: &[], params: &[ParamSpec { name: "providerId", ty: "string", optional: false }, ParamSpec { name: "modelId", ty: "string", optional: false }, ParamSpec { name: "variant", ty: "string", optional: true }], ret: "()" },
        MethodSpec { name: "Quotable", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "AttachQuote", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "ComposerQuoteSpec", optional: false }], ret: "()" },
        MethodSpec { name: "SetGhostText", yields: false, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: true }, ParamSpec { name: "opts", ty: "GhostTextOptions", optional: true }], ret: "()" },
        MethodSpec { name: "ClearGhostText", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "Focused", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Composing", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "SetVariant", yields: false, halves: &[], params: &[ParamSpec { name: "variant", ty: "string", optional: true }], ret: "boolean" },
        MethodSpec { name: "Delivery", yields: false, halves: &[], params: &[], ret: "ComposerDelivery?" },
        MethodSpec { name: "AttachFile", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "ComposerFileAttachmentSpec", optional: false }], ret: "string?" },
        MethodSpec { name: "AttachNote", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "ComposerNoteAttachmentSpec", optional: false }], ret: "string?" },
        MethodSpec { name: "UpdateAttachment", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "patch", ty: "ComposerAttachmentPatch", optional: false }], ret: "boolean" },
        MethodSpec { name: "DetachAttachment", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "SendAttachment", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "IsEmpty", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Agent", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "SetAgent", yields: false, halves: &[], params: &[ParamSpec { name: "agent", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "Selection", yields: false, halves: &[], params: &[], ret: "EditorSelection" },
        MethodSpec { name: "SetSelection", yields: false, halves: &[], params: &[ParamSpec { name: "anchor", ty: "integer", optional: false }, ParamSpec { name: "focus", ty: "integer", optional: false }], ret: "boolean" },
        MethodSpec { name: "RevealCaret", yields: false, halves: &[], params: &[], ret: "()" },
    ],
    signals: &[SignalSpec { name: "PickerChanged", halves: &[] }, SignalSpec { name: "TextChanged", halves: &[] }, SignalSpec { name: "FocusChanged", halves: &[] }, SignalSpec { name: "Submitted", halves: &[] }],
};

/// Static contract descriptor for the `Office` service.
pub static OFFICE_SERVICE: ServiceSpec = ServiceSpec {
    name: "Office",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "OpenAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "directory", ty: "string", optional: false }, ParamSpec { name: "kind", ty: "OfficeKind", optional: false }], ret: "OfficeFile" },
        MethodSpec { name: "Version", yields: false, halves: &[], params: &[ParamSpec { name: "document", ty: "OfficeDocument", optional: false }], ret: "number" },
        MethodSpec { name: "SetSheet", yields: false, halves: &[], params: &[ParamSpec { name: "document", ty: "OfficeDocument", optional: false }, ParamSpec { name: "index", ty: "integer", optional: false }], ret: "()" },
        MethodSpec { name: "Sheet", yields: false, halves: &[], params: &[ParamSpec { name: "document", ty: "OfficeDocument", optional: false }], ret: "integer" },
        MethodSpec { name: "Close", yields: false, halves: &[], params: &[ParamSpec { name: "document", ty: "OfficeDocument", optional: false }], ret: "()" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Updater` service.
pub static UPDATER_SERVICE: ServiceSpec = ServiceSpec {
    name: "Updater",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "State", yields: false, halves: &[], params: &[], ret: "UpdaterState?" },
        MethodSpec { name: "CheckAsync", yields: true, halves: &[], params: &[], ret: "UpdaterState" },
        MethodSpec { name: "InstallAsync", yields: true, halves: &[], params: &[], ret: "string?" },
    ],
    signals: &[SignalSpec { name: "StateChanged", halves: &[] }],
};

/// Static contract descriptor for the `Diagnostics` service.
pub static DIAGNOSTICS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Diagnostics",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Memory", yields: false, halves: &[], params: &[], ret: "{ [string]: any }?" },
        MethodSpec { name: "Metrics", yields: false, halves: &[], params: &[ParamSpec { name: "pluginId", ty: "string", optional: true }], ret: "PluginMetrics?" },
        MethodSpec { name: "Plugins", yields: false, halves: &[], params: &[], ret: "{ string }" },
        MethodSpec { name: "Get", yields: false, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }], ret: "any" },
        MethodSpec { name: "Set", yields: false, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }, ParamSpec { name: "value", ty: "any", optional: false }], ret: "()" },
        MethodSpec { name: "HeapSnapshotAsync", yields: true, halves: &[], params: &[], ret: "SaveResult" },
        MethodSpec { name: "Perf", yields: false, halves: &[], params: &[], ret: "PerfSnapshot?" },
        MethodSpec { name: "PerfControl", yields: false, halves: &[], params: &[ParamSpec { name: "action", ty: "PerfAction", optional: false }, ParamSpec { name: "arg", ty: "PerfCapture", optional: true }], ret: "PerfControlResult" },
        MethodSpec { name: "PerfSummary", yields: false, halves: &[], params: &[], ret: "PerfSummary?" },
        MethodSpec { name: "PerfExportAsync", yields: true, halves: &[], params: &[], ret: "SaveResult" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Power` service.
pub static POWER_SERVICE: ServiceSpec = ServiceSpec {
    name: "Power",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "KeepAwake", yields: false, halves: &[], params: &[ParamSpec { name: "reason", ty: "string", optional: true }], ret: "PowerLock" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Qr` service.
pub static QR_SERVICE: ServiceSpec = ServiceSpec {
    name: "Qr",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Encode", yields: false, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: false }], ret: "QrCode" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Askpass` service.
pub static ASKPASS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Askpass",
    halves: &[Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Listen", yields: false, halves: &[], params: &[], ret: "AskpassListener" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Images` service.
pub static IMAGES_SERVICE: ServiceSpec = ServiceSpec {
    name: "Images",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Load", yields: false, halves: &[], params: &[ParamSpec { name: "src", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "ImageLoadOptions", optional: true }], ret: "ImageId" },
        MethodSpec { name: "LoadWorkspace", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "ImageLoadOptions", optional: true }], ret: "ImageId?" },
        MethodSpec { name: "State", yields: false, halves: &[], params: &[ParamSpec { name: "image", ty: "ImageId", optional: false }], ret: "ImageState" },
        MethodSpec { name: "VideoFailed", yields: false, halves: &[], params: &[ParamSpec { name: "src", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "FromEncoded", yields: false, halves: &[], params: &[ParamSpec { name: "data", ty: "buffer | string", optional: false }], ret: "ImageId?" },
        MethodSpec { name: "FromSvg", yields: false, halves: &[], params: &[ParamSpec { name: "svg", ty: "string", optional: false }], ret: "ImageId?" },
        MethodSpec { name: "FromRgba", yields: false, halves: &[], params: &[ParamSpec { name: "pixels", ty: "buffer | string", optional: false }, ParamSpec { name: "width", ty: "number", optional: false }, ParamSpec { name: "height", ty: "number", optional: false }], ret: "ImageId?" },
        MethodSpec { name: "CreateSurface", yields: false, halves: &[], params: &[ParamSpec { name: "width", ty: "integer", optional: false }, ParamSpec { name: "height", ty: "integer", optional: false }], ret: "ImageId?" },
        MethodSpec { name: "UpdateRgba", yields: false, halves: &[], params: &[ParamSpec { name: "image", ty: "ImageId", optional: false }, ParamSpec { name: "pixels", ty: "buffer | string", optional: false }, ParamSpec { name: "width", ty: "integer", optional: false }, ParamSpec { name: "height", ty: "integer", optional: false }], ret: "boolean" },
        MethodSpec { name: "UpdateRgbaRect", yields: false, halves: &[], params: &[ParamSpec { name: "image", ty: "ImageId", optional: false }, ParamSpec { name: "x", ty: "integer", optional: false }, ParamSpec { name: "y", ty: "integer", optional: false }, ParamSpec { name: "width", ty: "integer", optional: false }, ParamSpec { name: "height", ty: "integer", optional: false }, ParamSpec { name: "bytes", ty: "buffer | string", optional: false }], ret: "boolean" },
        MethodSpec { name: "UpdateEncodedAsync", yields: true, halves: &[], params: &[ParamSpec { name: "image", ty: "ImageId", optional: false }, ParamSpec { name: "bytes", ty: "buffer | string", optional: false }], ret: "boolean" },
        MethodSpec { name: "Release", yields: false, halves: &[], params: &[ParamSpec { name: "image", ty: "ImageId", optional: false }], ret: "()" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Video` service.
pub static VIDEO_SERVICE: ServiceSpec = ServiceSpec {
    name: "Video",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "src", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "VideoOpenOptions", optional: true }], ret: "VideoId?" },
        MethodSpec { name: "Play", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }], ret: "()" },
        MethodSpec { name: "Pause", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }], ret: "()" },
        MethodSpec { name: "Seek", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }, ParamSpec { name: "seconds", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "SetRate", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }, ParamSpec { name: "rate", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "SetMuted", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }, ParamSpec { name: "muted", ty: "boolean", optional: false }], ret: "()" },
        MethodSpec { name: "SetVolume", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }, ParamSpec { name: "volume", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "SetLoop", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }, ParamSpec { name: "looping", ty: "boolean", optional: false }], ret: "()" },
        MethodSpec { name: "State", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }], ret: "VideoState" },
        MethodSpec { name: "Release", yields: false, halves: &[], params: &[ParamSpec { name: "video", ty: "VideoId", optional: false }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `Audio` service.
pub static AUDIO_SERVICE: ServiceSpec = ServiceSpec {
    name: "Audio",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "SpeakAsync", yields: true, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "AudioSpeakOptions", optional: true }], ret: "boolean" },
        MethodSpec { name: "StopSpeaking", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "VoicesAsync", yields: true, halves: &[], params: &[], ret: "{ AudioVoice }" },
        MethodSpec { name: "PlayFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "src", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "AudioPlayOptions", optional: true }], ret: "boolean" },
        MethodSpec { name: "PlayBytesAsync", yields: true, halves: &[], params: &[ParamSpec { name: "bytes", ty: "buffer | string", optional: false }, ParamSpec { name: "mime", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "AudioPlayOptions", optional: true }], ret: "boolean" },
        MethodSpec { name: "Pause", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "Resume", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "Stop", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "SetVolume", yields: false, halves: &[], params: &[ParamSpec { name: "volume", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "Position", yields: false, halves: &[], params: &[], ret: "AudioPosition?" },
        MethodSpec { name: "Seek", yields: false, halves: &[], params: &[ParamSpec { name: "seconds", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "SetRate", yields: false, halves: &[], params: &[ParamSpec { name: "rate", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "ListInputDevicesAsync", yields: true, halves: &[], params: &[], ret: "{ AudioInputDevice }" },
        MethodSpec { name: "StartCaptureAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "AudioCaptureOptions", optional: true }], ret: "AudioCaptureHandle?" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `I18n` service.
pub static I18N_SERVICE: ServiceSpec = ServiceSpec {
    name: "I18n",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "T", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }, ParamSpec { name: "args", ty: "{ [string]: any }", optional: true }], ret: "string" },
        MethodSpec { name: "Has", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "Locale", yields: false, halves: &[], params: &[], ret: "LocaleInfo" },
        MethodSpec { name: "Direction", yields: false, halves: &[], params: &[], ret: "TextDirection" },
        MethodSpec { name: "Plural", yields: false, halves: &[], params: &[ParamSpec { name: "count", ty: "number", optional: false }], ret: "PluralCategory" },
        MethodSpec { name: "Number", yields: false, halves: &[], params: &[ParamSpec { name: "value", ty: "number", optional: false }, ParamSpec { name: "format", ty: "NumberFormat", optional: true }], ret: "string" },
        MethodSpec { name: "Date", yields: false, halves: &[], params: &[ParamSpec { name: "ms", ty: "number", optional: false }, ParamSpec { name: "style", ty: "DateStyle", optional: false }], ret: "string" },
        MethodSpec { name: "RelativeTime", yields: false, halves: &[], params: &[ParamSpec { name: "value", ty: "number", optional: false }, ParamSpec { name: "unit", ty: "TimeUnit", optional: false }], ret: "string" },
        MethodSpec { name: "RelativeDay", yields: false, halves: &[], params: &[ParamSpec { name: "days", ty: "number", optional: false }], ret: "string?" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[ParamSpec { name: "items", ty: "{ string }", optional: false }], ret: "string" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `WebSocket` service.
pub static WEB_SOCKET_SERVICE: ServiceSpec = ServiceSpec {
    name: "WebSocket",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Connect", yields: false, halves: &[], params: &[ParamSpec { name: "url", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "WsConnectOptions", optional: true }], ret: "WebSocketHandle" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Plugins` service.
pub static PLUGINS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Plugins",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "ListAsync", yields: true, halves: &[], params: &[ParamSpec { name: "dir", ty: "string", optional: true }], ret: "{ ServerPluginInfo }" },
        MethodSpec { name: "CheckUpdatesAsync", yields: true, halves: &[], params: &[ParamSpec { name: "target", ty: "string", optional: true }], ret: "{ ServerPluginInfo }" },
        MethodSpec { name: "UpdateAsync", yields: true, halves: &[], params: &[ParamSpec { name: "targets", ty: "{ string }", optional: false }], ret: "boolean" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Embeds` service.
pub static EMBEDS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Embeds",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Available", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "CreateAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "EmbedCreateOptions", optional: true }], ret: "string" },
        MethodSpec { name: "Navigate", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "url", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Reload", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Back", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Forward", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Close", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "State", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "EmbedState" },
        MethodSpec { name: "EvalAsync", yields: true, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "js", ty: "string", optional: false }], ret: "any" },
        MethodSpec { name: "InsertCss", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "css", ty: "string", optional: false }], ret: "string?" },
        MethodSpec { name: "RemoveCss", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "cssKey", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "PostMessage", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "payload", ty: "any", optional: false }], ret: "boolean" },
        MethodSpec { name: "CaptureAsync", yields: true, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "ImageId?" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }, SignalSpec { name: "Message", halves: &[] }],
};

/// Static contract descriptor for the `Windows` service.
pub static WINDOWS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Windows",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "WindowOpenOptions", optional: true }], ret: "()" },
        MethodSpec { name: "Close", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "IsOpen", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "SetTitle", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "title", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "SetAlwaysOnTop", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "alwaysOnTop", ty: "boolean", optional: false }], ret: "()" },
        MethodSpec { name: "Focus", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[], ret: "{ WindowInfo }" },
        MethodSpec { name: "Displays", yields: false, halves: &[], params: &[], ret: "{ DisplayInfo }" },
        MethodSpec { name: "ParentBounds", yields: false, halves: &[], params: &[], ret: "WindowBounds?" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `Timeline` service.
pub static TIMELINE_SERVICE: ServiceSpec = ServiceSpec {
    name: "Timeline",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Turns", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "{ TurnSummary }" },
        MethodSpec { name: "ActiveMessage", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "ScrollToMessage", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "messageId", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "TimelineScrollOptions", optional: true }], ret: "boolean" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }, SignalSpec { name: "ActiveMessageChanged", halves: &[] }],
};

/// Static contract descriptor for the `Comments` service.
pub static COMMENTS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Comments",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "List", yields: false, halves: &[], params: &[ParamSpec { name: "file", ty: "string", optional: true }], ret: "{ DraftComment }" },
        MethodSpec { name: "Add", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "DraftCommentSpec", optional: false }], ret: "string?" },
        MethodSpec { name: "Update", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "comment", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "Remove", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "Focused", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "SetFocused", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: true }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `Shaders` service.
pub static SHADERS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Shaders",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Create", yields: false, halves: &[], params: &[ParamSpec { name: "source", ty: "string", optional: false }, ParamSpec { name: "entryPoint", ty: "string", optional: true }], ret: "string?" },
        MethodSpec { name: "Load", yields: false, halves: &[], params: &[ParamSpec { name: "relPath", ty: "string", optional: false }, ParamSpec { name: "entryPoint", ty: "string", optional: true }], ret: "string?" },
        MethodSpec { name: "Release", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "Status", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "ShaderStatus" },
        MethodSpec { name: "Uniforms", yields: false, halves: &[], params: &[ParamSpec { name: "values", ty: "{ number }", optional: true }], ret: "string?" },
        MethodSpec { name: "SetUniforms", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "values", ty: "{ number }", optional: false }, ParamSpec { name: "offset", ty: "integer", optional: true }], ret: "boolean" },
        MethodSpec { name: "ReleaseUniforms", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "SetWindowShader", yields: false, halves: &[], params: &[ParamSpec { name: "target", ty: "ShaderTarget", optional: false }, ParamSpec { name: "spec", ty: "WindowShaderSpec", optional: false }], ret: "Contribution" },
        MethodSpec { name: "SetWindowFilter", yields: false, halves: &[], params: &[ParamSpec { name: "target", ty: "ShaderTarget", optional: false }, ParamSpec { name: "filter", ty: "ColorFilterSpec", optional: false }, ParamSpec { name: "order", ty: "number", optional: true }], ret: "Contribution" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Secrets` service.
pub static SECRETS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Secrets",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Available", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "GetAsync", yields: true, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "string?" },
        MethodSpec { name: "SetAsync", yields: true, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }, ParamSpec { name: "value", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "DeleteAsync", yields: true, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "boolean" },
    ],
    signals: &[],
};
