// How a change reaches what draws it, without Solid in the state: each
// thing that changes by itself (one transcript item, the list of items, the
// shown thread, the sidebar) has a Watch of its own, and its owner calls
// `changed()` once after each step. src/ui/watch.ts turns one into a signal.
//
// Two rules everyone keeps:
// - A field read through a Watch is replaced, never changed in place (a new
//   array, a new record), so a reader sees by `===` whether it changed.
//   Only a transcript's items change in place: each has its own Watch.
// - `changed()` comes last, once everything the step changes is in place:
//   listeners run at once.

export class Watch {
  /** Most items are never drawn, so none is made until someone listens. */
  private listeners: Set<() => void> | undefined

  /** Calls `listener` after every change, until the function returned is called. */
  on(listener: () => void): () => void {
    const listeners = (this.listeners ??= new Set())
    // A function of its own: the same listener given twice is two.
    const own = () => listener()
    listeners.add(own)
    return () => void listeners.delete(own)
  }

  changed() {
    if (!this.listeners) return
    // A copy: a listener may stop listening, or another start.
    for (const listener of [...this.listeners]) if (this.listeners.has(listener)) listener()
  }
}
