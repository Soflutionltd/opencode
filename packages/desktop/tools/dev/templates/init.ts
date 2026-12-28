import plugin from "@opencode/plugin";
import ui from "@opencode/ui";

interface PluginState {
  clicks: number;
  status: string;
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
    description: "Starter panel for plugin-name",
    icon: "code",
    render: (view) => {
      return view.Memo(
        "panel-body",
        `${state.clicks}:${state.status}`,
        () =>
          ui.col({ w: "full", h: "full", pad: 16, gap: 12 }, [
            ui.text("Plugin Name", {
              size: 16,
              weight: "semibold",
              color: "text-strong",
            }),
            ui.rich(
              [
                "Plugin ",
                { text: "plugin-name", mono: true, color: "text-interactive" },
                " is running on contract ",
                { text: ctx.contract, bold: true, mono: true },
                ". Status: ",
                {
                  text: state.status,
                  bold: true,
                  color: state.status === "Ready" ? "status-success" : "status-warning",
                },
                ".",
              ],
              { size: 13, lineHeight: 20, color: "text-base", wrap: true },
            ),
            ui.row({ gap: 8, align: "center" }, [
              ui.button({
                key: "plugin-name-ping",
                text: `Run ping (${state.clicks})`,
                variant: "contrast",
                onPress: () => {
                  triggerPing();
                },
              }),
              ui.button({
                key: "plugin-name-log",
                text: "Log status",
                variant: "ghost",
                onPress: () => {
                  console.log(`[plugin-name] clicks=${state.clicks} status=${state.status}`);
                  Toast.Info("Plugin Name", "Logged status to Plugin Inspector");
                },
              }),
            ]),
          ]),
      );
    },
  });

  console.log(`[plugin-name] loaded on contract ${ctx.contract}`);
});
