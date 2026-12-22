//! Contract services, part 1.
//! Generated from crates/opencode-plugin-spec/contract.json by `cargo run -p opencode-plugin-spec -- --write`. Do not edit.

use super::*;

/// Static contract descriptor for the `Sessions` service.
pub static SESSIONS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Sessions",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Get", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "server", ty: "string", optional: true }], ret: "Session?" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[ParamSpec { name: "options", ty: "SessionListOptions", optional: true }], ret: "{ Session }" },
        MethodSpec { name: "Routed", yields: false, halves: &[], params: &[], ret: "Session?" },
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[], ret: "{ Session }" },
        MethodSpec { name: "SetOwner", yields: false, halves: &[Half::Window], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "spec", ty: "SessionOwnerSpec", optional: true }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }, SignalSpec { name: "RoutedChanged", halves: &[] }],
};

/// Static contract descriptor for the `Models` service.
pub static MODELS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Models",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Get", yields: false, halves: &[], params: &[ParamSpec { name: "providerId", ty: "string", optional: false }, ParamSpec { name: "modelId", ty: "string", optional: false }], ret: "ModelInfo" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[], ret: "{ ModelEntry }" },
        MethodSpec { name: "SetBadges", yields: false, halves: &[], params: &[ParamSpec { name: "badges", ty: "{ ModelBadge }", optional: false }], ret: "()" },
        MethodSpec { name: "SetGoUsage", yields: false, halves: &[], params: &[ParamSpec { name: "go", ty: "GoUsage", optional: true }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `Server` service.
pub static SERVER_SERVICE: ServiceSpec = ServiceSpec {
    name: "Server",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "RequestAsync", yields: true, halves: &[], params: &[ParamSpec { name: "method", ty: "HttpMethod", optional: false }, ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "body", ty: "any", optional: true }, ParamSpec { name: "options", ty: "ServerRequestOptions", optional: true }], ret: "ServerResponse" },
        MethodSpec { name: "Resource", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "version", ty: "MemoVersion", optional: false }, ParamSpec { name: "items", ty: "boolean", optional: true }, ParamSpec { name: "options", ty: "ServerResourceOptions", optional: true }], ret: "Resource" },
        MethodSpec { name: "Invalidate", yields: false, halves: &[], params: &[ParamSpec { name: "prefix", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "OnEvent", yields: false, halves: &[], params: &[ParamSpec { name: "prefix", ty: "string", optional: false }, ParamSpec { name: "options", ty: "ServerEventOptions", optional: true }], ret: "Signal<ServerEvent>" },
        MethodSpec { name: "EncodeUri", yields: false, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: false }], ret: "string" },
        MethodSpec { name: "Version", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "IsLocal", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "IsLive", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "CanWrite", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "PairAsync", yields: true, halves: &[], params: &[ParamSpec { name: "options", ty: "ServerRequestOptions", optional: true }], ret: "PairingCode?" },
        MethodSpec { name: "RpcAsync", yields: true, halves: &[], params: &[ParamSpec { name: "rpcId", ty: "string", optional: false }, ParamSpec { name: "method", ty: "string", optional: false }, ParamSpec { name: "input", ty: "any", optional: true }, ParamSpec { name: "options", ty: "ServerRequestOptions", optional: true }], ret: "ServerResponse" },
    ],
    signals: &[SignalSpec { name: "Connected", halves: &[] }],
};

/// Static contract descriptor for the `Servers` service.
pub static SERVERS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Servers",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "List", yields: false, halves: &[], params: &[], ret: "{ ServerInfo }" },
        MethodSpec { name: "Current", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "Health", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "ServerHealth?" },
        MethodSpec { name: "Connect", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Endpoint", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: true }], ret: "ServerEndpointInfo?" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `Http` service.
pub static HTTP_SERVICE: ServiceSpec = ServiceSpec {
    name: "Http",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "FetchAsync", yields: true, halves: &[], params: &[ParamSpec { name: "request", ty: "HttpRequest", optional: false }], ret: "HttpResponse" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Process` service.
pub static PROCESS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Process",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Spawn", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "ProcessSpec", optional: false }], ret: "ProcessHandle" },
        MethodSpec { name: "RunAsync", yields: true, halves: &[], params: &[ParamSpec { name: "spec", ty: "ProcessSpec", optional: false }], ret: "ProcessOutput" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Store` service.
pub static STORE_SERVICE: ServiceSpec = ServiceSpec {
    name: "Store",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Value", yields: false, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }, ParamSpec { name: "default", ty: "T", optional: false }], ret: "StoreValue<T>" },
        MethodSpec { name: "SessionValue", yields: false, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }, ParamSpec { name: "default", ty: "T", optional: false }], ret: "SessionStoreValue<T>" },
        MethodSpec { name: "Memory", yields: false, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }, ParamSpec { name: "initial", ty: "T", optional: false }], ret: "StoreValue<T>" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Contracts` service.
pub static CONTRACTS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Contracts",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Provide", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "value", ty: "any", optional: false }], ret: "Contribution" },
        MethodSpec { name: "Use", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "Live<any>" },
        MethodSpec { name: "Summary", yields: false, halves: &[], params: &[], ret: "{ [string]: LiveState }" },
        MethodSpec { name: "Register", yields: false, halves: &[], params: &[ParamSpec { name: "registryId", ty: "string", optional: false }, ParamSpec { name: "item", ty: "any", optional: false }], ret: "Contribution" },
        MethodSpec { name: "List", yields: false, halves: &[], params: &[ParamSpec { name: "registryId", ty: "string", optional: false }], ret: "{ any }" },
        MethodSpec { name: "RegistryChanged", yields: false, halves: &[], params: &[ParamSpec { name: "registryId", ty: "string", optional: false }], ret: "Signal<string>" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Console` service.
pub static CONSOLE_SERVICE: ServiceSpec = ServiceSpec {
    name: "Console",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Log", yields: false, halves: &[], params: &[ParamSpec { name: "", ty: "...any", optional: false }], ret: "()" },
        MethodSpec { name: "Warn", yields: false, halves: &[], params: &[ParamSpec { name: "", ty: "...any", optional: false }], ret: "()" },
        MethodSpec { name: "Error", yields: false, halves: &[], params: &[ParamSpec { name: "", ty: "...any", optional: false }], ret: "()" },
        MethodSpec { name: "Lines", yields: false, halves: &[], params: &[], ret: "{ ConsoleLine }" },
        MethodSpec { name: "Clear", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "Eval", yields: false, halves: &[], params: &[ParamSpec { name: "pluginId", ty: "string", optional: false }, ParamSpec { name: "source", ty: "string", optional: false }], ret: "ConsoleEvalResult" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Toast` service.
pub static TOAST_SERVICE: ServiceSpec = ServiceSpec {
    name: "Toast",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Show", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "ToastSpec", optional: false }], ret: "ToastHandle" },
        MethodSpec { name: "Info", yields: false, halves: &[], params: &[ParamSpec { name: "title", ty: "string", optional: false }, ParamSpec { name: "description", ty: "string", optional: true }], ret: "ToastHandle" },
        MethodSpec { name: "Success", yields: false, halves: &[], params: &[ParamSpec { name: "title", ty: "string", optional: false }, ParamSpec { name: "description", ty: "string", optional: true }], ret: "ToastHandle" },
        MethodSpec { name: "Error", yields: false, halves: &[], params: &[ParamSpec { name: "title", ty: "string", optional: false }, ParamSpec { name: "description", ty: "string", optional: true }], ret: "ToastHandle" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Popover` service.
pub static POPOVER_SERVICE: ServiceSpec = ServiceSpec {
    name: "Popover",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "PopoverOpenSpec", optional: false }], ret: "()" },
        MethodSpec { name: "Toggle", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "PopoverOpenSpec", optional: false }], ret: "()" },
        MethodSpec { name: "Close", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "IsOpen", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Dialog` service.
pub static DIALOG_SERVICE: ServiceSpec = ServiceSpec {
    name: "Dialog",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }, ParamSpec { name: "data", ty: "{ [string]: any }", optional: true }], ret: "()" },
        MethodSpec { name: "Close", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "IsOpen", yields: false, halves: &[], params: &[ParamSpec { name: "id", ty: "string", optional: false }], ret: "boolean" },
        MethodSpec { name: "AnyOpen", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "ConfirmAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "DialogConfirmSpec", optional: false }], ret: "boolean" },
        MethodSpec { name: "AlertAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "DialogAlertSpec", optional: false }], ret: "()" },
        MethodSpec { name: "PromptAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "DialogPromptSpec", optional: false }], ret: "string?" },
        MethodSpec { name: "SelectAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "DialogSelectSpec", optional: false }], ret: "string?" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Tabs` service.
pub static TABS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Tabs",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "List", yields: false, halves: &[], params: &[], ret: "{ TabInfo }" },
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "TabOpenSpec", optional: true }], ret: "string?" },
        MethodSpec { name: "Focus", yields: false, halves: &[], params: &[ParamSpec { name: "tabId", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Close", yields: false, halves: &[], params: &[ParamSpec { name: "tabId", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Move", yields: false, halves: &[], params: &[ParamSpec { name: "tabId", ty: "string", optional: false }, ParamSpec { name: "index", ty: "integer", optional: false }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `Menu` service.
pub static MENU_SERVICE: ServiceSpec = ServiceSpec {
    name: "Menu",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "OpenAsync", yields: true, halves: &[], params: &[ParamSpec { name: "spec", ty: "MenuOpenSpec", optional: false }], ret: "string?" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Layout` service.
pub static LAYOUT_SERVICE: ServiceSpec = ServiceSpec {
    name: "Layout",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "OpenPanel", yields: false, halves: &[], params: &[ParamSpec { name: "panelId", ty: "string", optional: false }, ParamSpec { name: "options", ty: "OpenPanelOptions", optional: true }], ret: "()" },
        MethodSpec { name: "TogglePanel", yields: false, halves: &[], params: &[ParamSpec { name: "panelId", ty: "string", optional: false }, ParamSpec { name: "options", ty: "OpenPanelOptions", optional: true }], ret: "()" },
        MethodSpec { name: "ClosePanel", yields: false, halves: &[], params: &[ParamSpec { name: "panelId", ty: "string", optional: false }, ParamSpec { name: "options", ty: "OpenPanelOptions", optional: true }], ret: "()" },
        MethodSpec { name: "HidePanel", yields: false, halves: &[], params: &[ParamSpec { name: "panelId", ty: "string", optional: false }, ParamSpec { name: "options", ty: "OpenPanelOptions", optional: true }], ret: "()" },
        MethodSpec { name: "PanelState", yields: false, halves: &[], params: &[ParamSpec { name: "panelId", ty: "string", optional: false }, ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "PanelState" },
        MethodSpec { name: "SideWidth", yields: false, halves: &[], params: &[], ret: "number" },
        MethodSpec { name: "ResizeSide", yields: false, halves: &[], params: &[ParamSpec { name: "width", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "SetPanelCompact", yields: false, halves: &[], params: &[ParamSpec { name: "panelId", ty: "string", optional: false }, ParamSpec { name: "compact", ty: "boolean", optional: false }], ret: "()" },
        MethodSpec { name: "StoredPanels", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "{ string }" },
        MethodSpec { name: "ScrollGet", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "number?" },
        MethodSpec { name: "ScrollSet", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }, ParamSpec { name: "offset", ty: "number", optional: false }], ret: "()" },
        MethodSpec { name: "OpenSettings", yields: false, halves: &[], params: &[ParamSpec { name: "pageId", ty: "string", optional: true }], ret: "()" },
        MethodSpec { name: "NewDraft", yields: false, halves: &[], params: &[ParamSpec { name: "directory", ty: "string", optional: false }, ParamSpec { name: "prompt", ty: "string", optional: true }], ret: "()" },
        MethodSpec { name: "OpenDraft", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "DraftSpec", optional: false }], ret: "()" },
        MethodSpec { name: "OpenProject", yields: false, halves: &[], params: &[ParamSpec { name: "serverKey", ty: "string", optional: false }, ParamSpec { name: "title", ty: "string", optional: true }], ret: "()" },
        MethodSpec { name: "Narrow", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "PanelSidebar", yields: false, halves: &[], params: &[], ret: "PanelSidebarInfo" },
        MethodSpec { name: "TogglePanelSidebar", yields: false, halves: &[], params: &[], ret: "()" },
        MethodSpec { name: "MovePanelSidebar", yields: false, halves: &[], params: &[ParamSpec { name: "side", ty: "PanelSidebarSide", optional: false }], ret: "()" },
        MethodSpec { name: "OpenDrawerView", yields: false, halves: &[], params: &[ParamSpec { name: "title", ty: "string", optional: false }, ParamSpec { name: "data", ty: "{ [string]: any }", optional: true }], ret: "()" },
        MethodSpec { name: "RegionOpen", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "boolean" },
        MethodSpec { name: "RegionFocused", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Focus", yields: false, halves: &[], params: &[ParamSpec { name: "key", ty: "string", optional: false }], ret: "()" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Links` service.
pub static LINKS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Links",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "link", ty: "Link", optional: false }], ret: "boolean" },
        MethodSpec { name: "Exists", yields: false, halves: &[], params: &[ParamSpec { name: "link", ty: "Link", optional: false }], ret: "boolean" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Commands` service.
pub static COMMANDS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Commands",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Run", yields: false, halves: &[], params: &[ParamSpec { name: "commandId", ty: "string", optional: false }, ParamSpec { name: "input", ty: "string", optional: true }], ret: "boolean" },
        MethodSpec { name: "Keybind", yields: false, halves: &[], params: &[ParamSpec { name: "commandId", ty: "string", optional: false }], ret: "string?" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Theme` service.
pub static THEME_SERVICE: ServiceSpec = ServiceSpec {
    name: "Theme",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Current", yields: false, halves: &[], params: &[], ret: "ThemeInfo" },
        MethodSpec { name: "IsDark", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Resolve", yields: false, halves: &[], params: &[ParamSpec { name: "color", ty: "Color", optional: false }], ret: "string" },
        MethodSpec { name: "Font", yields: false, halves: &[], params: &[ParamSpec { name: "family", ty: "FontFamily", optional: false }], ret: "string" },
        MethodSpec { name: "Scheme", yields: false, halves: &[], params: &[], ret: "ThemeScheme" },
        MethodSpec { name: "SetScheme", yields: false, halves: &[Half::Window], params: &[ParamSpec { name: "scheme", ty: "ThemeScheme", optional: false }], ret: "()" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};

/// Static contract descriptor for the `App` service.
pub static APP_SERVICE: ServiceSpec = ServiceSpec {
    name: "App",
    halves: &[Half::Window, Half::App],
    fields: &[FieldSpec { name: "Version", ty: "string" }, FieldSpec { name: "Channel", ty: "Channel" }, FieldSpec { name: "Platform", ty: "Platform" }, FieldSpec { name: "Commit", ty: "string?" }, FieldSpec { name: "BetaNotes", ty: "any?" }],
    methods: &[
        MethodSpec { name: "Locale", yields: false, halves: &[], params: &[], ret: "string" },
        MethodSpec { name: "Arg", yields: false, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }], ret: "string?" },
        MethodSpec { name: "LogsDir", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "DownloadsDir", yields: false, halves: &[], params: &[], ret: "string?" },
        MethodSpec { name: "ReducedMotion", yields: false, halves: &[], params: &[], ret: "boolean" },
        MethodSpec { name: "Announce", yields: false, halves: &[], params: &[ParamSpec { name: "message", ty: "string", optional: false }, ParamSpec { name: "politeness", ty: "AnnouncePoliteness", optional: true }], ret: "()" },
        MethodSpec { name: "CliCommand", yields: false, halves: &[], params: &[], ret: "CliCommand?" },
        MethodSpec { name: "HostWindowCount", yields: false, halves: &[], params: &[], ret: "integer" },
        MethodSpec { name: "PluginOptions", yields: false, halves: &[], params: &[], ret: "{ [string]: any }" },
        MethodSpec { name: "PluginDataDir", yields: false, halves: &[], params: &[], ret: "string" },
        MethodSpec { name: "TempDir", yields: false, halves: &[], params: &[], ret: "string" },
        MethodSpec { name: "ReadDataFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "relPath", ty: "string", optional: false }, ParamSpec { name: "options", ty: "DataFileOptions", optional: true }], ret: "string?" },
        MethodSpec { name: "ReadDataBytesAsync", yields: true, halves: &[], params: &[ParamSpec { name: "relPath", ty: "string", optional: false }, ParamSpec { name: "options", ty: "DataFileOptions", optional: true }], ret: "buffer?" },
        MethodSpec { name: "WriteDataFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "relPath", ty: "string", optional: false }, ParamSpec { name: "content", ty: "string | buffer", optional: false }, ParamSpec { name: "options", ty: "DataFileOptions", optional: true }], ret: "WriteFileResult" },
        MethodSpec { name: "ListDataDirAsync", yields: true, halves: &[], params: &[ParamSpec { name: "relPath", ty: "string", optional: true }, ParamSpec { name: "options", ty: "DataFileOptions", optional: true }], ret: "{ DirEntry }?" },
        MethodSpec { name: "DeleteDataFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "relPath", ty: "string", optional: false }, ParamSpec { name: "options", ty: "DataFileOptions", optional: true }], ret: "boolean" },
        MethodSpec { name: "SetBadge", yields: false, halves: &[], params: &[ParamSpec { name: "count", ty: "integer", optional: true }], ret: "()" },
        MethodSpec { name: "Route", yields: false, halves: &[Half::Window], params: &[], ret: "RouteInfo" },
    ],
    signals: &[SignalSpec { name: "LocaleChanged", halves: &[] }, SignalSpec { name: "ReducedMotionChanged", halves: &[] }, SignalSpec { name: "BeforeQuit", halves: &[Half::App] }, SignalSpec { name: "HostWindowClosed", halves: &[] }, SignalSpec { name: "RouteChanged", halves: &[Half::Window] }, SignalSpec { name: "VisibilityChanged", halves: &[Half::Window] }],
};

/// Static contract descriptor for the `System` service.
pub static SYSTEM_SERVICE: ServiceSpec = ServiceSpec {
    name: "System",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "CopyText", yields: false, halves: &[], params: &[ParamSpec { name: "text", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "ClipboardImageAsync", yields: true, halves: &[Half::Window], params: &[], ret: "ClipboardImageResult?" },
        MethodSpec { name: "ClipboardTextAsync", yields: true, halves: &[Half::Window], params: &[], ret: "string?" },
        MethodSpec { name: "OpenExternal", yields: false, halves: &[], params: &[ParamSpec { name: "url", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Reveal", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Now", yields: false, halves: &[], params: &[], ret: "number" },
        MethodSpec { name: "UtcOffset", yields: false, halves: &[], params: &[ParamSpec { name: "ms", ty: "number", optional: false }], ret: "number" },
        MethodSpec { name: "FreePort", yields: false, halves: &[], params: &[], ret: "number?" },
        MethodSpec { name: "RandomId", yields: false, halves: &[], params: &[], ret: "string" },
        MethodSpec { name: "OpenPath", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "boolean" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Notifications` service.
pub static NOTIFICATIONS_SERVICE: ServiceSpec = ServiceSpec {
    name: "Notifications",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "Notify", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "NotificationSpec", optional: false }], ret: "()" },
    ],
    signals: &[],
};

/// Static contract descriptor for the `Workspace` service.
pub static WORKSPACE_SERVICE: ServiceSpec = ServiceSpec {
    name: "Workspace",
    halves: &[Half::Window, Half::App],
    fields: &[],
    methods: &[
        MethodSpec { name: "ReadFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "ReadResult" },
        MethodSpec { name: "SaveDownloadAsync", yields: true, halves: &[], params: &[ParamSpec { name: "name", ty: "string", optional: false }, ParamSpec { name: "content", ty: "string", optional: false }], ret: "SaveResult" },
        MethodSpec { name: "OpenDocument", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "CodeDocument" },
        MethodSpec { name: "OpenTree", yields: false, halves: &[], params: &[ParamSpec { name: "directory", ty: "string", optional: false }], ret: "FileTreeModel" },
        MethodSpec { name: "OpenInApps", yields: false, halves: &[], params: &[], ret: "{ OpenInApp }" },
        MethodSpec { name: "OpenIn", yields: false, halves: &[], params: &[ParamSpec { name: "appId", ty: "string", optional: false }, ParamSpec { name: "path", ty: "string", optional: false }], ret: "()" },
        MethodSpec { name: "Relative", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "directory", ty: "string", optional: false }], ret: "string?" },
        MethodSpec { name: "OpenFile", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: false }, ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "options", ty: "OpenFileOptions", optional: true }], ret: "()" },
        MethodSpec { name: "WriteFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "content", ty: "string | buffer", optional: false }, ParamSpec { name: "opts", ty: "WriteFileOptions", optional: true }], ret: "WriteFileResult" },
        MethodSpec { name: "ListDirAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: true }], ret: "{ DirEntry }" },
        MethodSpec { name: "StatAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "StatResult" },
        MethodSpec { name: "SearchFilesAsync", yields: true, halves: &[], params: &[ParamSpec { name: "query", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "SearchFilesOptions", optional: true }], ret: "{ string }" },
        MethodSpec { name: "PickFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "PickFileOptions", optional: true }], ret: "{ string }?" },
        MethodSpec { name: "PickDirectoryAsync", yields: true, halves: &[], params: &[ParamSpec { name: "opts", ty: "PickDirectoryOptions", optional: true }], ret: "string?" },
        MethodSpec { name: "WatchPath", yields: false, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "WatchHandle" },
        MethodSpec { name: "CreateDirAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "CreateDirOptions", optional: true }], ret: "WriteFileResult" },
        MethodSpec { name: "DeleteFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "DeleteFileOptions", optional: true }], ret: "WriteFileResult" },
        MethodSpec { name: "RenameFileAsync", yields: true, halves: &[], params: &[ParamSpec { name: "from", ty: "string", optional: false }, ParamSpec { name: "to", ty: "string", optional: false }, ParamSpec { name: "opts", ty: "RenameFileOptions", optional: true }], ret: "WriteFileResult" },
        MethodSpec { name: "ReadBytesAsync", yields: true, halves: &[], params: &[ParamSpec { name: "path", ty: "string", optional: false }], ret: "buffer?" },
        MethodSpec { name: "SaveFileAsAsync", yields: true, halves: &[Half::Window], params: &[ParamSpec { name: "name", ty: "string", optional: false }, ParamSpec { name: "content", ty: "string | buffer", optional: false }], ret: "boolean" },
    ],
    signals: &[SignalSpec { name: "FileChanged", halves: &[] }, SignalSpec { name: "Removed", halves: &[] }],
};

/// Static contract descriptor for the `Diff` service.
pub static DIFF_SERVICE: ServiceSpec = ServiceSpec {
    name: "Diff",
    halves: &[Half::Window],
    fields: &[],
    methods: &[
        MethodSpec { name: "Open", yields: false, halves: &[], params: &[ParamSpec { name: "spec", ty: "DiffOpenSpec", optional: false }], ret: "DiffDocument" },
        MethodSpec { name: "Mode", yields: false, halves: &[], params: &[], ret: "DiffMode" },
        MethodSpec { name: "SetMode", yields: false, halves: &[], params: &[ParamSpec { name: "mode", ty: "DiffMode", optional: false }], ret: "()" },
        MethodSpec { name: "Summary", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "DiffSummary" },
        MethodSpec { name: "Files", yields: false, halves: &[], params: &[ParamSpec { name: "sessionId", ty: "string", optional: true }], ret: "{ DiffFile }" },
        MethodSpec { name: "FromFiles", yields: false, halves: &[], params: &[ParamSpec { name: "files", ty: "{ CustomDiffFile }", optional: false }], ret: "DiffDocument" },
        MethodSpec { name: "FromPatch", yields: false, halves: &[], params: &[ParamSpec { name: "patch", ty: "string", optional: false }], ret: "DiffDocument" },
    ],
    signals: &[SignalSpec { name: "Changed", halves: &[] }],
};
