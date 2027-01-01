-- A live value passes between plugins (plugin API v3 spec 13.2), so this
-- export loads.
h7:GetService("Plugins"):Export({
	Count = h7.Root:Value(0),
})
