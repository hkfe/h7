--!strict
-- Alpha: a plain service.

--- One row.
--- @since 2.0
export type Row = {
	Id: string,
	--- Shown when set.
	Label: string?,
}

declare extern type Alpha with
	--- Once, after ms.
	--- @since 2.0
	function Delay(self, ms: number, fn: () -> ()): ()
	--- Overloads keep their order.
	--- @since 2.0
	function Pick(self, name: "a"): number
	function Pick(self, name: "b"): string
	--- A field on two lines.
	--- @since 2.0
	Rows: <T>(
		self: Alpha,
		fn: (row: Row) -> T
	) -> { T }
	--- @since 2.0
	--- @signal
	Changed: Signal<Row>
end
