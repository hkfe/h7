--!strict
-- Type-checks plugin code against the generated sample definitions.
local function use()
	local sample = h7:GetService("Sample")
	local item: SampleItem? = sample:Get("a"):Await()
	if item then
		local phase: SamplePhase = item.Phase
		local tags: { string } = item.Tags
		local note: string? = item.Note
		local blob: OtherBlob? = item.Blob
		local labels: { [string]: string } = item.Labels
		print(phase, tags, note, blob, labels)
	end
	sample:Rename("a", "b"):Await()
	local stream: Stream<SampleItem> = sample:Watch(nil)
	stream:Close()
	sample.Renamed:Connect(function(id: string, title: string)
		print(id, title)
	end)
	sample.KeyRotated:Connect(function(fingerprint: string)
		print(fingerprint)
	end)
	local code: ErrorCode = "h7/busy"
	local class: ErrorClass = "transient"
	print(code, class)
end
return use
