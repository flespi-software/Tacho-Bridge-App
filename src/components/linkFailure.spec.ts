import { describe, expect, it } from 'vitest'
import { isLinkFailure, retryLine, type LinkFailure } from './linkFailure'

const failure: LinkFailure = {
  kind: 'dns_lookup_failed',
  text: 'The server name could not be resolved.',
  at: 1_800_000_000,
  retry_in_secs: 30,
}

describe('isLinkFailure', () => {
  it('accepts a failure with every field', () => {
    expect(isLinkFailure(failure)).toBe(true)
  })

  it('rejects no failure and a missing or mistyped field', () => {
    expect(isLinkFailure(null)).toBe(false)
    expect(isLinkFailure(undefined)).toBe(false)
    expect(isLinkFailure('timeout')).toBe(false)
    expect(isLinkFailure({ ...failure, text: undefined })).toBe(false)
    expect(isLinkFailure({ ...failure, at: '1800000000' })).toBe(false)
    expect(isLinkFailure({ ...failure, retry_in_secs: null })).toBe(false)
  })
})

describe('retryLine', () => {
  const at = (secondsAfterFailure: number) => (failure.at + secondsAfterFailure) * 1000

  it('counts the seconds down to the next attempt', () => {
    expect(retryLine(failure, at(0))).toBe('Next attempt in 30 s.')
    expect(retryLine(failure, at(18))).toBe('Next attempt in 12 s.')
    expect(retryLine(failure, at(29.2))).toBe('Next attempt in 1 s.')
  })

  it('says the attempt is under way once the delay has passed', () => {
    expect(retryLine(failure, at(30))).toBe('Connecting again now.')
    expect(retryLine(failure, at(95))).toBe('Connecting again now.')
  })

  it('rounds a long delay up to minutes', () => {
    const slow = { ...failure, retry_in_secs: 300 }
    expect(retryLine(slow, at(0))).toBe('Next attempt in 5 min.')
    expect(retryLine(slow, at(170))).toBe('Next attempt in 3 min.')
    expect(retryLine(slow, at(241))).toBe('Next attempt in 59 s.')
  })
})
