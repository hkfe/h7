-- A live value cannot pass between plugins yet (plugin API v3 spec 13.2),
-- so this export fails the load.
h7:GetService("Plugins"):Export({
	Count = h7.Root:Value(0),
})
