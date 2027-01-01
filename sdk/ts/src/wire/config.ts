// Link settings, with Plan 3's defaults.

export interface WireConfig {
  maxFrame: number
  laneWindow: number
  ackTimeoutMs: number
  maxRetryAfterMs: number
  laneBlockTtlMs: number
  busyHintMs: number
  dedupeWindow: number
  dedupeSenders: number
  handshakeTimeoutMs: number
  redialInitialMs: number
  redialMaxMs: number
}

export const DEFAULT_WIRE: WireConfig = {
  maxFrame: 16 * 1024 * 1024,
  laneWindow: 64,
  ackTimeoutMs: 30_000,
  maxRetryAfterMs: 60_000,
  laneBlockTtlMs: 30_000,
  busyHintMs: 50,
  dedupeWindow: 4096,
  dedupeSenders: 4096,
  handshakeTimeoutMs: 5_000,
  redialInitialMs: 100,
  redialMaxMs: 10_000,
}

export function wireConfig(over: Partial<WireConfig> = {}): WireConfig {
  return { ...DEFAULT_WIRE, ...over }
}
