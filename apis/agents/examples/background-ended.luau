--!strict
-- BackgroundEnded fires once for each turn that ends, then "ended" when the
-- process exits, then "dropped" if no chat keeps the thread. The process may
-- exit before any turn ends, so check Reason before reading the turn.
local Agents = h7:GetService("Agents")

Agents.BackgroundEnded:Connect(function(_session: Session, done: BackgroundEnd)
	if done.Reason == "turn_ended" then
		local _cost: number? = done.Turn.CostUsd
	elseif done.Reason == "ended" then
		local _why: string = done.Text or "its process exited"
	else
		local _dropped: string = done.Text
	end
end)
