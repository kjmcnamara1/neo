-- Coroutine-based async helpers for neo Lua plugins.
--
-- IMPORTANT: `neo.*` functions are `mlua::Scope` functions installed fresh
-- for each `with_host` entry and invalidated when it returns. Inside an
-- `async.run` coroutine, ALWAYS look them up on `neo` at call time
-- (`neo.lines(...)`, `neo.notify(...)`) rather than caching them in locals
-- across a yield.

local M = {}

local unpack = table.unpack or unpack

local function format_err(co, err)
  if type(debug) == "table" and type(debug.traceback) == "function" then
    return debug.traceback(co, tostring(err))
  end
  return tostring(err)
end

local function resume(co, ...)
  local ok, err = coroutine.resume(co, ...)
  if not ok then
    neo.notify(format_err(co, err), true)
  end
  return ok
end

--- Starts `fn(...)` inside a coroutine. Errors are reported via `neo.notify` with traceback.
function M.run(fn, ...)
  local co = coroutine.create(fn)
  resume(co, ...)
  return co
end

--- Wraps a callback-style function `fn(..., cb)` into an awaitable function for `async.run`.
--- Handles both synchronous callbacks (returning before `fn` returns) and async yields,
--- ignoring duplicate callback invocations.
function M.wrap(fn)
  return function(...)
    local co, is_main = coroutine.running()
    if not co or is_main then
      error("neo.async: awaitable must be called inside neo.async.run", 2)
    end
    local state = "pending"
    local results
    local function cb(...)
      if state == "done" or state == "sync" then
        return
      end
      if state == "pending" then
        state = "sync"
        results = { n = select("#", ...), ... }
      else
        state = "done"
        resume(co, ...)
      end
    end
    local nargs = select("#", ...)
    local args = { ... }
    args[nargs + 1] = cb
    fn(unpack(args, 1, nargs + 1))
    if state == "sync" then
      state = "done"
      return unpack(results, 1, results.n)
    end
    state = "suspended"
    return coroutine.yield()
  end
end

--- Awaits an external command via `neo.job(cmd, opts, cb)` and returns the job result table.
function M.system(cmd, opts)
  return M.wrap(function(c, o, cb)
    neo.job(c, o, cb)
  end)(cmd, opts)
end

--- Suspends the coroutine for `ms` milliseconds via `neo.defer_fn`.
function M.sleep(ms)
  return M.wrap(function(delay, cb)
    neo.defer_fn(delay, cb)
  end)(ms or 0)
end

--- Yields to the server event loop for one frame (`neo.defer_fn(0, ...)`).
function M.yield_now()
  return M.sleep(0)
end

--- Awaits the next key press via `neo.getkey`.
function M.getkey()
  return M.wrap(function(cb)
    neo.getkey(cb)
  end)()
end

--- Awaits a user prompt line via `neo.prompt`. Accepts `(label)` or `(label, opts)` or `({ label, secret? })`.
function M.prompt(label_or_opts, opts)
  local arg = label_or_opts
  if type(label_or_opts) == "string" and type(opts) == "table" then
    arg = { label = label_or_opts, secret = opts.secret }
  end
  return M.wrap(function(a, cb)
    neo.prompt(a, cb)
  end)(arg)
end

return M
