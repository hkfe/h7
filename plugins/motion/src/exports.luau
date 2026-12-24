--!strict
-- What motion shares with other plugins.

export type Exports = {
	--- An easing's value at `x` (0 to 1): "standard", "enter", "exit",
	--- "linear" or "sine"; an unknown name eases as "standard".
	Ease: (name: string, x: number) -> Future<number>,
}
