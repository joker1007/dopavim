-- Runs inside nvim, over the embed channel (always 1 for stdio).
local function send(...) pcall(vim.rpcnotify, 1, "dopa", ...) end
vim.g.dopavim = true

local group = vim.api.nvim_create_augroup("dopavim", { clear = true })
local function on(ev, cb) vim.api.nvim_create_autocmd(ev, { group = group, callback = cb }) end

on("BufWritePost", function() send("save") end)
on("TextYankPost", function()
  local e = vim.v.event
  local chars = vim.fn.strdisplaywidth(e.regcontents[1] or "")
  -- The cursor already sits at the start of the text here, but the screen lags behind.
  local at = vim.fn.screenpos(0, vim.fn.line("."), vim.fn.col("."))
  send(e.operator == "y" and "yank" or "delete", #e.regcontents, chars, e.regtype == "V", at.row, at.col)
end)
on("CmdlineLeave", function()
  local t = vim.fn.getcmdtype()
  if (t == "/" or t == "?") and not vim.v.event.abort then send("search") end
end)

local errors = 0
on("DiagnosticChanged", function()
  local n = #vim.diagnostic.get(0, { severity = vim.diagnostic.severity.ERROR })
  if n > errors then send("error") elseif n == 0 and errors > 0 then send("clean") end
  errors = n
end)
on("BufEnter", function()
  errors = #vim.diagnostic.get(0, { severity = vim.diagnostic.severity.ERROR })
end)

vim.on_key(function(_, typed)
  if typed ~= "u" and typed ~= "\18" then return end
  local ok, idle = pcall(function()
    return vim.api.nvim_get_mode().mode == "n" and vim.fn.state("mo") == ""
  end)
  if ok and idle then send("undo") end
end, vim.api.nvim_create_namespace("dopavim"))

local subs = {
  theme = { "synthwave", "nebula", "tunnel" },
  music = { "on", "off" }, mute = { "on", "off" }, crt = { "on", "off" },
  shake = { "on", "off" }, flash = { "on", "off" }, words = { "on", "off" }, fps = { "on", "off" },
  intensity = { "0", "0.5", "1", "1.5", "2" }, volume = { "0", "0.3", "0.6", "1" },
  boom = {},
}
vim.api.nvim_create_user_command("Dopa", function(o)
  if not subs[o.fargs[1]] then
    return vim.notify("Dopa: unknown subcommand " .. o.fargs[1], vim.log.levels.ERROR)
  end
  send("set", o.fargs[1], o.fargs[2] or "")
end, {
  nargs = "+",
  desc = "Control dopavim effects",
  complete = function(lead, line)
    local sub = line:match("^%s*Dopa%s+(%S+)%s")
    return vim.tbl_filter(function(s) return vim.startswith(s, lead) end,
      sub and (subs[sub] or {}) or vim.tbl_keys(subs))
  end,
})
