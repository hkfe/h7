--!strict
-- Tasks: timers and tasks. Every callback runs as a task under the plugin's
-- budgets; Await yields only the task.

declare extern type Tasks with
	--- Once, after ms.
	--- @since 2.0
	function Delay(self, ms: number, fn: () -> ()): Timer
	--- Every ms (at least 250).
	--- @since 2.0
	function Every(self, ms: number, fn: () -> ()): Timer
	--- Run fn as its own task after the current entry returns. The Future
	--- has fn's result, or nil when fn returns nothing.
	--- @since 2.0
	Spawn: (<T>(self: Tasks, fn: () -> T) -> Future<T>) & ((self: Tasks, fn: () -> ()) -> Future<nil>)
	--- Resolves after ms.
	--- @since 2.0
	function Sleep(self, ms: number): Future<nil>
	--- A function that calls fn once, ms after the last of a burst of calls.
	--- @since 2.0
	function Debounce(self, ms: number, fn: () -> ()): () -> ()
	--- Server time, Unix milliseconds (the fake clock in tests).
	--- @since 2.0
	function Now(self): number
end
