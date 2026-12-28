// The app half, once per process: holds the display awake (`Power.KeepAwake`) while the app runs,
// from launch when the remembered setting is on. Windows reach it through the `pairing` contract.

const plugin = require("@opencode/plugin");

module.exports = plugin.defineApp((ctx) => {
    const Store = ctx.GetService("Store");
    const Contracts = ctx.GetService("Contracts");
    const Console = ctx.GetService("Console");
    const Power = ctx.GetService("Power");

    // Earlier versions saved it as JSON text.
    const stored = Store.Value("keepScreenActive", false);
    let lock = null;
    let provided = null;

    function publish() {
        provided = Contracts.Provide("pairing", { screenActive: lock != null, setScreen });
    }

    // Holds or releases the display; false when the system refused.
    function hold(enabled) {
        if (!enabled) {
            if (lock) {
                lock.Release();
                lock = null;
            }
            return true;
        }
        if (lock) {
            return true;
        }
        try {
            lock = Power.KeepAwake("Keep screen active");
            return true;
        } catch (err) {
            Console.Error(`[pairing] keep screen active failed: ${err}`);
            return false;
        }
    }

    function setScreen(enabled) {
        const done = hold(enabled === true);
        if (done) {
            stored.Set(enabled === true);
        }
        publish();
        return done;
    }

    const saved = stored.Get();
    if (saved === true || saved === "true") {
        hold(true);
    }
    publish();

    ctx.Disposing.Connect(() => {
        hold(false);
        provided.Withdraw();
    });
});
