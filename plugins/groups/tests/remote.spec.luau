--!strict
local Remote = require("../src/remote")

describe("Remote.name", function()
	it("labels an https or ssh origin owner/name", function()
		expect(Remote.name("https://github.com/acme/api.git")):toBe("acme/api")
		expect(Remote.name("git@github.com:acme/api")):toBe("acme/api")
	end)

	it("never keeps a user, password, query or fragment", function()
		expect(Remote.name("https://me:secret@github.com/acme/api.git?x=1#top")):toBe("acme/api")
	end)

	it("is nil for something that is not a remote", function()
		expect(Remote.name("")):toBeNil()
	end)
end)
