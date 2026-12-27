// The failed app connection as the header tells about it: why the last
// attempt failed and when the next one comes. Pure functions, so the wording
// is unit tested without mounting the layout.

/**
 * Payload of `app-connection-failure`: the last failed attempt of the app
 * connection. The event carries null once the connection is up.
 */
export interface LinkFailure {
  /** Short stable kind, as in the log (`dns_lookup_failed`, `io_TimedOut`). */
  kind: string
  /** The same as a sentence for the user. */
  text: string
  /** Unix time of the failure, seconds. */
  at: number
  /** Delay until the next attempt, counted from `at`. */
  retry_in_secs: number
}

/** Runtime guard for the `app-connection-failure` payload; null (no failure) fails it. */
export function isLinkFailure(raw: unknown): raw is LinkFailure {
  const value = raw as Partial<LinkFailure> | null
  return (
    typeof value?.kind === 'string' &&
    typeof value?.text === 'string' &&
    typeof value?.at === 'number' &&
    typeof value?.retry_in_secs === 'number'
  )
}

/** "Next attempt in 12 s.", "Next attempt in 3 min.", "Connecting again now." */
export function retryLine(failure: LinkFailure, nowMs: number): string {
  const left = Math.ceil(failure.at + failure.retry_in_secs - nowMs / 1000)
  if (left <= 0) return 'Connecting again now.'
  if (left < 60) return `Next attempt in ${left} s.`
  return `Next attempt in ${Math.ceil(left / 60)} min.`
}
