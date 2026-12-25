--!strict
-- Stream<T>, which Plan 10 adds to apis/_shared/Core.d.luau. Delete this file
-- and its --definitions line in check.sh when Core has it.
export type Stream<T> = {
	Next: (self: Stream<T>) -> (T?, H7Error?),
	Close: (self: Stream<T>) -> (),
}
