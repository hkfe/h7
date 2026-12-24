--!strict
-- Tasks: timers and tasks. Every callback runs as a task under the plugin's
-- budgets; Await yields only the task. A task ends 60 s after it started,
-- waiting in Await included (h7/deadline_exceeded): longer waits belong in
-- Every or Delay. A wait (ms) is clamped to at most a day; a negative one
-- is 0. A plugin holds at most 32 spawned tasks, 64 timers (Delay, Every
-- and a pending Debounce), 256 pending sleeps and 256 tasks waiting at
-- once; one more is h7/too_many.

declare extern type Tasks with
	--- Once, after ms.
	--- Errors: h7/too_many (64 timers already).
	--- @since 2.0
	function Delay(self, ms: number, fn: () -> ()): Timer
	--- Every ms; a shorter ms is raised to 250.
	--- Errors: h7/too_many (64 timers already).
	--- @since 2.0
	function Every(self, ms: number, fn: () -> ()): Timer
	--- Run fn as its own task after the current entry returns. The Future
	--- has fn's result, or nil when fn returns nothing. When fn raises, the
	--- Future fails with the error's code and message (h7/task_failed when
	--- it has no code), or h7/deadline_exceeded past the wall cap. A
	--- failure the plugin awaits or takes with Then is logged, not counted
	--- against the plugin; one nothing observes is a plugin error.
	--- Errors: h7/too_many (32 tasks already).
	--- @since 2.0
	Spawn: (<T>(self: Tasks, fn: () -> T) -> Future<T>) & ((self: Tasks, fn: () -> ()) -> Future<nil>)
	--- Resolves after ms. A task that awaits it still ends 60 s after it
	--- started.
	--- Errors: h7/too_many (256 sleeps pending).
	--- @since 2.0
	function Sleep(self, ms: number): Future<nil>
	--- A function that calls fn once, ms after the last of a burst of calls.
	--- Its pending call is a timer: calling it raises h7/too_many when the
	--- plugin holds 64 timers already.
	--- @since 2.0
	function Debounce(self, ms: number, fn: () -> ()): () -> ()
	--- Server time, Unix milliseconds (the fake clock in tests).
	--- @since 2.0
	function Now(self): number
end
