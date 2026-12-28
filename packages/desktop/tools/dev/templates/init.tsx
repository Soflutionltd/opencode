import plugin from "@opencode/plugin";

interface PluginState {
  clicks: number;
  status: "Ready" | "Working…";
}

interface StatBadgeProps {
  label: string;
  value: string;
  tone?: Tone;
}

function StatBadge({ label, value, tone = "accent" }: StatBadgeProps): UiNode {
  const accent: Color =
    tone === "success"
      ? "status-success"
      : tone === "warning"
        ? "status-warning"
        : tone === "danger"
          ? "status-danger"
          : "text-interactive";
  return (
    <row
      px={8}
      py={4}
      gap={6}
      radius={6}
      align="center"
      fill="surface-1"
      border="border-weak"
      borderWidth={1}
    >
      <text size={11} color="text-weak">
        {label}
      </text>
      <text size={11} weight="semibold" mono color={accent}>
        {value}
      </text>
    </row>
  );
}

export default plugin.defineWindow((ctx) => {
  const { Layout, Toast } = ctx.services;
  const changed = ctx.CreateSignal();
  const state: PluginState = {
    clicks: 0,
    status: "Ready",
  };

  let resetTimer: number | null = null;

  // Clean up pending timers automatically on hot reload or teardown.
  task.signal.addEventListener(
    "abort",
    () => {
      if (resetTimer !== null) {
        clearTimeout(resetTimer);
        resetTimer = null;
      }
    },
    { once: true },
  );

  function triggerPing(): void {
    state.clicks += 1;
    state.status = "Working…";
    changed.Fire();

    if (resetTimer !== null) {
      clearTimeout(resetTimer);
    }
    resetTimer = setTimeout(() => {
      resetTimer = null;
      if (task.signal.aborted) {
        return;
      }
      state.status = "Ready";
      changed.Fire();
      Toast.Success("Plugin Name", `Completed ping #${state.clicks}`);
    }, 350);
  }

  ctx.AddCommand({
    id: "open",
    title: "Open Plugin Name",
    description: "Opens the Plugin Name panel and shows a toast",
    group: "Plugin Name",
    requiresSession: true,
    run: () => {
      Layout.OpenPanel("main");
      Toast.Info("Plugin Name", "Panel opened");
    },
  });

  ctx.AddPanel({
    id: "main",
    title: "Plugin Name",
    description: "Starter TSX panel for plugin-name",
    icon: "code",
    render: (view) =>
      view.Memo("panel-body", `${state.clicks}:${state.status}`, () => (
        <col w="full" h="full" pad={16} gap={12}>
          <row gap={8} align="center">
            <icon size={16} color="text-interactive">
              code
            </icon>
            <text size={16} weight="semibold" color="text-strong">
              Plugin Name
            </text>
          </row>
          <row gap={8} align="center">
            <StatBadge label="Contract" value={ctx.contract} />
            <StatBadge
              label="Status"
              value={state.status}
              tone={state.status === "Ready" ? "success" : "warning"}
            />
            <StatBadge label="Pings" value={String(state.clicks)} />
          </row>
          <rich size={13} lineHeight={20} color="text-base" wrap>
            {"Plugin "}
            {{ text: "plugin-name", mono: true, color: "text-interactive" }}
            {" renders native zero-build JSX directly into Rune elements."}
          </rich>
          <row gap={8} align="center">
            <button
              key="plugin-name-ping"
              text={`Run ping (${state.clicks})`}
              variant="contrast"
              onPress={() => {
                triggerPing();
              }}
            />
            <button
              key="plugin-name-log"
              text="Log status"
              variant="ghost"
              onPress={() => {
                console.log(`[plugin-name] clicks=${state.clicks} status=${state.status}`);
                Toast.Info("Plugin Name", "Logged status to Plugin Inspector");
              }}
            />
          </row>
        </col>
      )),
  });

  console.log(`[plugin-name] loaded TSX plugin on contract ${ctx.contract}`);
});
