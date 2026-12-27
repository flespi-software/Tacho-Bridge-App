// The connection test of the settings dialog (`test_connection`): the steps
// the backend ran against a server address, and how the dialog words them.

/** One step of the test: the address, the name lookup, the port or TLS. */
export interface ProbeStep {
  name: string
  ok: boolean
  /** What the step found, as a sentence. */
  text: string
}

export interface ProbeReport {
  ok: boolean
  steps: ProbeStep[]
  /** What to do about the failed step. */
  advice?: string | null
  /** The TLS switch the port seems to need, when it is not the tested one. */
  suggest_tls?: boolean | null
}

function isProbeStep(raw: unknown): raw is ProbeStep {
  const step = raw as Partial<ProbeStep> | null
  return (
    typeof step?.name === 'string' &&
    typeof step?.ok === 'boolean' &&
    typeof step?.text === 'string'
  )
}

/** Runtime guard for the `test_connection` result. */
export function isProbeReport(raw: unknown): raw is ProbeReport {
  const report = raw as Partial<ProbeReport> | null
  return (
    typeof report?.ok === 'boolean' &&
    Array.isArray(report.steps) &&
    report.steps.every(isProbeStep)
  )
}

/**
 * The line under the steps: what to do about a failure, or what a passed
 * test does and does not prove (it stops short of the sign-in).
 */
export function probeConclusion(report: ProbeReport): string {
  if (!report.ok) return report.advice ?? ''
  return 'The address and the TLS setting are right. Whether the server knows this application shows once the settings are saved.'
}
