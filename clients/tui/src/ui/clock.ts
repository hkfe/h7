// The frame clock: one for the whole window. While something moves it
// ticks on the renderer's shared animation clock, whose due times are
// whole multiples of the frame period, so frames come at a steady pace and
// a late one is not followed by a burst. Each tick that is due redraws the
// window once, whatever number of animations run, and the renderer paints
// once in that frame, writing only the cells that changed. When nothing
// moves it stops; when the next change is far off (the home screen's
// light rests for seconds) it sleeps until just before it. If frames take
// longer than the terminal can take, it lowers the rate, and raises it
// again when they are quick.

/** What the clock needs from the renderer. */
export interface ClockHost {
  /** Now, in ms, on the same clock as everything the app times. */
  now(): number
  setTimeout(fn: () => void, ms: number): unknown
  clearTimeout(handle: unknown): void
  /** Calls `tick` `fps` times a second on the shared clock, in frames; returns the unsubscribe. */
  onAnimationTick(fps: number, tick: () => void): () => void
}

/** Rates the clock steps down through when frames are slow. */
const RATES = [120, 90, 60, 48, 40, 30, 24, 20]
/** Ticking stops when the next change is further off than this. */
const LEAD_MS = 100

export class FrameClock {
  /** The rate it runs at now. */
  fps: number
  private stopTicks: (() => void) | undefined
  private wake: unknown
  /** When the window next looks different; `undefined`: never, until something changes. */
  private due: number | undefined
  private dirty = true
  /** Average milliseconds a frame takes (draw and paint). */
  private cost = 0
  private quick = 0
  /** Frames drawn, for tests and the stats. */
  draws = 0
  /** When the frame being drawn started, on `perf`'s clock. */
  private started: number | undefined
  /** When the last frame was drawn (`now`'s clock). */
  private drawnAt = Number.NEGATIVE_INFINITY

  constructor(
    private host: ClockHost,
    /** Draws the window; returns when it next changes (absolute ms). */
    private draw: () => number | undefined,
    /** The rate to aim for (the motion piece's `fps`). */
    private target: () => number = () => 60,
    /** A clock for how long frames take to draw and paint. */
    private perf: () => number = () => performance.now(),
  ) {
    this.fps = target()
  }

  /** The frame period now. */
  get period(): number {
    return 1000 / this.fps
  }

  /** True while it ticks. */
  get ticking(): boolean {
    return this.stopTicks !== undefined
  }

  /**
   * Something changed: the next tick draws it, in its frame, so the frame
   * paints once. (A frame that comes first, a key's, draws it instead.)
   */
  changed() {
    this.dirty = true
    this.tick()
  }

  /** Ticks on the shared clock, if not yet. */
  private tick() {
    this.stopTicks ??= this.host.onAnimationTick(this.fps, () => this.frame())
  }

  /** In a frame, before it paints: draws if anything is due, once a frame. */
  frame() {
    const now = this.host.now()
    if (!this.dirty && (this.due === undefined || now < this.due - this.period / 2 || now - this.drawnAt < this.period / 2)) return
    this.dirty = false
    this.drawnAt = now
    this.draws++
    this.started = this.perf()
    this.plan(this.draw(), now)
  }

  /** The renderer painted a frame: how long it took since this one began drawing. */
  painted() {
    if (this.started === undefined) return
    this.measure(this.perf() - this.started)
    this.started = undefined
  }

  /** How long the last frame took, in ms, drawing and painting. */
  measure(ms: number) {
    this.cost = this.cost === 0 ? ms : this.cost * 0.8 + ms * 0.2
    const budget = 1000 / this.fps
    let rate = this.fps
    if (this.cost > budget * 0.8) {
      // Slow: the fastest rate the frames fit in, with room to spare.
      rate = RATES.find((r) => r < this.fps && 1000 / r >= this.cost * 1.25) ?? RATES[RATES.length - 1]!
      this.quick = 0
    } else if (this.cost < budget * 0.35 && this.fps < this.target()) {
      // Quick for a second: one step back up.
      if (++this.quick >= this.fps) {
        rate = RATES.slice().reverse().find((r) => r > this.fps) ?? this.target()
        this.quick = 0
      }
    } else this.quick = 0
    this.setRate(Math.min(rate, this.target()))
  }

  /** The terminal could not take a frame: a step down. */
  dropped() {
    this.setRate(RATES.find((r) => r < this.fps) ?? this.fps)
  }

  private setRate(fps: number) {
    if (fps === this.fps) return
    this.fps = fps
    if (this.stopTicks) {
      this.stopTicks()
      this.stopTicks = this.host.onAnimationTick(this.fps, () => this.frame())
    }
  }

  /** Ticks if the next change is close, sleeps until just before it if not, stops if there is none. */
  private plan(next: number | undefined, now: number) {
    if (this.target() !== this.fps && this.cost === 0) this.fps = this.target()
    this.due = next
    if (this.wake !== undefined) {
      this.host.clearTimeout(this.wake)
      this.wake = undefined
    }
    if (next === undefined) return this.stop()
    const wait = next - now
    if (wait <= LEAD_MS) return this.tick()
    this.stop()
    // Ticking again when it is due: its first tick, on the frame grid, draws it.
    this.wake = this.host.setTimeout(() => {
      this.wake = undefined
      this.tick()
    }, wait)
  }

  private stop() {
    this.stopTicks?.()
    this.stopTicks = undefined
  }

  /** Stops for good. */
  dispose() {
    this.stop()
    if (this.wake !== undefined) this.host.clearTimeout(this.wake)
    this.wake = undefined
  }
}
