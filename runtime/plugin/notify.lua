-- Toast keys and the global debug helpers (`dd`, `bt`, `dc`, `ds`).
require("neo.notify")
neo.keys.normal["space n"] = { "dismiss_toasts", desc = "dismiss notifications" }
neo.keys.normal["space N"] = {
  function()
    require("neo.notify").history()
  end,
  desc = "notification history",
}
