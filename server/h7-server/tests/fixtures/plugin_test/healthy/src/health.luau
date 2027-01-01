return function()
	return {
		{ Level = "ok", Text = "ready" },
		{ Level = "error", Text = "offline", Next = "check your connection", Code = "offline" },
	}
end
