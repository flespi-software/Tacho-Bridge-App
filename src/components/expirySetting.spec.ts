import { describe, it, expect, afterEach } from 'vitest'
import {
  EXPIRY_WARN_DAYS_DEFAULT,
  expiryWarnDays,
  expiryWarnOptions,
  parseExpiryWarnDays,
} from './expirySetting'
import { needsAttention, type CardEntry } from './cardBoard'

afterEach(() => {
  expiryWarnDays.value = EXPIRY_WARN_DAYS_DEFAULT
})

describe('parseExpiryWarnDays', () => {
  it('takes a whole number of days from one day to a year', () => {
    expect(parseExpiryWarnDays('7')).toBe(7)
    expect(parseExpiryWarnDays('365')).toBe(365)
  })

  it('falls back to the default on anything else', () => {
    for (const raw of [undefined, '', '0', '-3', '366', '12.5', 'soon']) {
      expect(parseExpiryWarnDays(raw)).toBe(EXPIRY_WARN_DAYS_DEFAULT)
    }
  })
})

describe('expiryWarnOptions', () => {
  it('offers the usual periods', () => {
    expect(expiryWarnOptions(30).map((o) => o.value)).toEqual([7, 14, 30, 60, 90])
    expect(expiryWarnOptions(30)[0]?.label).toBe('7 days')
  })

  it('keeps a period set by hand in its place', () => {
    expect(expiryWarnOptions(45).map((o) => o.value)).toEqual([7, 14, 30, 45, 60, 90])
    expect(expiryWarnOptions(1)[0]).toEqual({ value: 1, label: '1 day' })
  })
})

describe('the period in effect', () => {
  const NOW = Date.UTC(2026, 9, 28, 12, 0, 0)
  const DAY = 86_400_000
  const entry = (days: number): CardEntry => ({
    key: 'k',
    groupId: 'readers',
    slot: 0,
    slotLabel: '',
    place: 'Reader',
    status: 'online',
    iccid: '01',
    number: 'AAAA000000000001',
    name: 'A',
    rackDown: false,
    card: { name: 'A', iccid: '01', expire: Math.floor((NOW + days * DAY) / 1000) },
  })

  it('moves the cards that need attention with the setting', () => {
    expect(needsAttention(entry(45), NOW)).toBe(false)
    expiryWarnDays.value = 60
    expect(needsAttention(entry(45), NOW)).toBe(true)
    expiryWarnDays.value = 7
    expect(needsAttention(entry(20), NOW)).toBe(false)
  })
})
