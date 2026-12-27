import { describe, expect, it } from 'vitest'
import {
  authFailureText,
  authHistory,
  authHistoryLines,
  authHistorySummary,
  parseAuthRecord,
} from './authHistory'
import { formatAuthDate } from './cardFormatters'

describe('parseAuthRecord', () => {
  it('reads a success and a failure with or without a reason', () => {
    expect(parseAuthRecord('1700000000 ok')).toEqual({ at: 1700000000, ok: true, why: '' })
    expect(parseAuthRecord('1700000100 fail no_card_reply')).toEqual({
      at: 1700000100,
      ok: false,
      why: 'no_card_reply',
    })
    expect(parseAuthRecord('7 fail')).toEqual({ at: 7, ok: false, why: '' })
    // a reason says nothing about a success
    expect(parseAuthRecord('7 ok whatever')).toEqual({ at: 7, ok: true, why: '' })
  })

  it('rejects what is not a record', () => {
    for (const line of ['', 'ok', 'yesterday ok', '7', '7 maybe', '-7 ok', null, 7, ['7 ok']]) {
      expect(parseAuthRecord(line)).toBeNull()
    }
  })
})

describe('authHistory', () => {
  it('lists the records newest first and skips unreadable lines', () => {
    const card = { auth_log: ['100 ok', 'nonsense', '300 fail card_reset_failed', '200 ok'] }
    expect(authHistory(card).map((r) => r.at)).toEqual([300, 200, 100])
  })

  it('is empty for a card without a history', () => {
    expect(authHistory(undefined)).toEqual([])
    expect(authHistory({})).toEqual([])
    expect(authHistory({ auth_log: null })).toEqual([])
  })
})

describe('authFailureText', () => {
  it('words the known codes', () => {
    expect(authFailureText('no_card_reply')).toBe('the card did not answer a command')
    expect(authFailureText('card_reset_failed')).toBe(
      'the card could not be reset after the session',
    )
    expect(authFailureText('not_finished')).toBe('the session was never finished by the server')
    expect(authFailureText('no_reply')).toBe('the rack did not answer')
    expect(authFailureText('')).toBe('failed')
  })

  it('shows an unknown code as it is, readable', () => {
    expect(authFailureText('serial_transaction_expired')).toBe('serial transaction expired')
  })
})

describe('authHistoryLines', () => {
  it('says when each one ended and how', () => {
    const lines = authHistoryLines({ auth_log: ['1700000000 ok', '1700000100 fail no_reply'] })
    expect(lines.map(({ when, ok, text }) => ({ when, ok, text }))).toEqual([
      { when: formatAuthDate(1700000100), ok: false, text: 'the rack did not answer' },
      { when: formatAuthDate(1700000000), ok: true, text: 'success' },
    ])
    expect(new Set(lines.map((line) => line.key)).size).toBe(2)
  })
})

describe('authHistorySummary', () => {
  it('counts the successes among what is kept', () => {
    expect(authHistorySummary({ auth_log: ['1 ok', '2 fail', '3 ok', '4 ok'] })).toBe(
      '3 of the last 4 succeeded',
    )
  })

  it('says nothing about a single authentication or none', () => {
    expect(authHistorySummary({ auth_log: ['1 ok'] })).toBe('')
    expect(authHistorySummary({})).toBe('')
  })
})
