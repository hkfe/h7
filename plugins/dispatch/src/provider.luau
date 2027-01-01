--!strict
-- The agent a thread runs on, without the account.

local M = {}

--- `claude` for `claude.k7fm2q9x`: a thread's log names the account it is
--- on after a dot. That is nobody's business in an issue, and a new thread
--- starts on the agent's default account, as every thread does.
function M.of(backend: string): string
	return (string.match(backend, "^[^.]*") :: string)
end

return M
