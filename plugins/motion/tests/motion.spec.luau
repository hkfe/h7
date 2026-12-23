--!strict
local Spec = require("../src/spec")

describe("start", function()
	-- parity: P-MOTION-02
	it("gives the client tokens, easings, presets and fps", function()
		local h = H7Test.new()
		h:Start()
		local motion = h.Theme.Motion :: any
		expect(motion):toBeTruthy()
		expect(motion.Tokens.normal):toBe(240)
		expect(motion.Tokens.step):toBe(80)
		expect(motion.Easings.standard):toEqual({ 0.4, 0, 0.2, 1 })
		expect(motion.Presets.spinner.kind):toBe("spin")
		expect(motion.Presets.spinner.ms):toBe(80)
		expect(motion.Presets.ember_sweep.delay_ms):toBe(3800)
		expect(motion.Fps):toBe(60)
		expect(motion.Reduced):toBe(false)
	end)

	it("carries sparkle's effects as presets", function()
		local h = H7Test.new()
		h:Start()
		local presets = (h.Theme.Motion :: any).Presets
		-- sparkle.line: text breathing towards gold; sparkle.star: a twinkling star
		expect(presets.sparkle_text):toEqual({ kind = "pulse", ms = 1200, to = "gold", ease = "sine", strength = 0.7 })
		expect(presets.sparkle_star.kind):toBe("spin")
		expect(presets.sparkle_star.frames):toEqual({ "·", "+", "×", "*", "×", "+" })
		expect(presets.twinkle):toEqual(presets.sparkle_star)
	end)

	it("names only presets the Theme service knows", function()
		local h = H7Test.new()
		h:Start()
		local known = {
			"spinner", "spinner_dots", "spinner_line", "twinkle", "flicker", "pulse", "ember_sweep",
			"bead", "bead_idle", "sparkle_text", "sparkle_star", "fade_in", "fade_out", "tween",
		}
		local names = {}
		for name in (h.Theme.Motion :: any).Presets do
			table.insert(names, name)
		end
		table.sort(names)
		table.sort(known)
		expect(names):toEqual(known)
	end)
end)

describe("reduced motion", function()
	-- parity: P-MOTION-01
	it("asks for still frames, and a change applies at once", function()
		local h = H7Test.new()
		h:SetSetting("reduced", true)
		h:Start()
		expect((h.Theme.Motion :: any).Reduced):toBe(true)

		h:SetSetting("reduced", false)
		expect((h.Theme.Motion :: any).Reduced):toBe(false)
	end)
end)

describe("ease", function()
	it("follows its curve and holds the ends", function()
		expect(Spec.ease("linear", 0.25)):toBe(0.25)
		expect(Spec.ease("standard", 0)):toBe(0)
		expect(Spec.ease("standard", 1)):toBe(1)
		expect(string.format("%.2f", Spec.ease("standard", 0.5))):toBe("0.78")
		expect(Spec.ease("nonsense", 2)):toBe(1)
	end)

	it("is exported for plugins that work out a frame themselves", function()
		local h = H7Test.new()
		h:Start()
		local exports = h.Plugins.Exports :: any
		expect(exports):toBeTruthy()
		expect(exports.Ease("linear", 0.25)):toBe(0.25)
		expect(string.format("%.2f", exports.Ease("standard", 0.5))):toBe("0.78")
	end)
end)
