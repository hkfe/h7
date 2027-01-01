-- One item of each kind: no code, its own code, an h7/ code, and a code
-- nobody declares.
return function()
	return {
		{ Level = "ok", Text = "ready" },
		{ Level = "error", Text = "offline", Next = "check your connection", Code = "offline" },
		{ Level = "warn", Text = "not a repo", Code = "h7/git_not_repo" },
		{ Level = "info", Text = "a code nobody declares", Code = "nobody" },
	}
end
