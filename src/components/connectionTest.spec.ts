import { describe, expect, it } from 'vitest'
import { isProbeReport, probeConclusion, type ProbeReport } from './connectionTest'

const passed: ProbeReport = {
  ok: true,
  steps: [
    { name: 'name', ok: true, text: 'mqtt.flespi.io is 185.213.2.121.' },
    { name: 'port', ok: true, text: 'Port 8883 accepts connections.' },
    { name: 'tls', ok: true, text: 'TLS works and the server certificate is trusted.' },
  ],
  advice: null,
  suggest_tls: null,
}

const failed: ProbeReport = {
  ok: false,
  steps: [
    { name: 'port', ok: true, text: 'Port 1883 accepts connections.' },
    { name: 'tls', ok: false, text: 'This port does not answer as a TLS port.' },
  ],
  advice: 'If TLS is not enabled for this server port, switch TLS off in Settings.',
  suggest_tls: false,
}

describe('isProbeReport', () => {
  it('accepts what the backend sends', () => {
    expect(isProbeReport(passed)).toBe(true)
    expect(isProbeReport(failed)).toBe(true)
    expect(isProbeReport({ ok: false, steps: [] })).toBe(true)
  })

  it('rejects anything else', () => {
    expect(isProbeReport(null)).toBe(false)
    expect(isProbeReport('ok')).toBe(false)
    expect(isProbeReport({ ok: true })).toBe(false)
    expect(isProbeReport({ ok: 'yes', steps: [] })).toBe(false)
    expect(isProbeReport({ ok: true, steps: [{ name: 'port', ok: true }] })).toBe(false)
  })
})

describe('probeConclusion', () => {
  it('gives the advice of a failed test', () => {
    expect(probeConclusion(failed)).toBe(failed.advice)
    expect(probeConclusion({ ok: false, steps: [] })).toBe('')
  })

  it('says what a passed test leaves open', () => {
    expect(probeConclusion(passed)).toContain('Whether the server knows this application')
  })
})
