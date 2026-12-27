import { describe, it, expect } from 'vitest'
import {
  isCardConfigPayload,
  isCardsSyncConflict,
  isCardsSyncStatus,
  isGlobalConfigServerPayload,
  isInstallRefusal,
  isRackSlotsPayload,
  isRackStatePayload,
  isTlsFailure,
  isStationProblems,
  parseThemeMode,
} from './models'

describe('isGlobalConfigServerPayload', () => {
  it('accepts the backend payload, every value a string', () => {
    expect(
      isGlobalConfigServerPayload({
        host: 'mqtt.flespi.io:8883',
        ident: 'TBA0000000000001',
        dark_theme: 'Auto',
        auth_enabled: 'false',
        debug_log_until: '0',
      }),
    ).toBe(true)
    expect(isGlobalConfigServerPayload({})).toBe(true)
  })

  it('ignores unknown fields', () => {
    expect(isGlobalConfigServerPayload({ host: 'h:1', extra: 42 })).toBe(true)
  })

  it('rejects non-objects and known fields of the wrong type', () => {
    expect(isGlobalConfigServerPayload(null)).toBe(false)
    expect(isGlobalConfigServerPayload('host')).toBe(false)
    expect(isGlobalConfigServerPayload(['host'])).toBe(false)
    expect(isGlobalConfigServerPayload({ host: 1 })).toBe(false)
    expect(isGlobalConfigServerPayload({ auth_enabled: true })).toBe(false)
  })
})

describe('isCardsSyncConflict', () => {
  const conflict = { server_rev: 6, server_updated: 1795700000, server_cards: 3, local_cards: 2 }

  it('accepts a conflict with or without the server card count', () => {
    expect(isCardsSyncConflict(conflict)).toBe(true)
    expect(isCardsSyncConflict({ ...conflict, server_cards: null })).toBe(true)
  })

  it('rejects no conflict and other shapes', () => {
    expect(isCardsSyncConflict(null)).toBe(false)
    expect(isCardsSyncConflict({ ...conflict, server_cards: undefined })).toBe(false)
    expect(isCardsSyncConflict({ ...conflict, local_cards: null })).toBe(false)
    expect(isCardsSyncConflict([conflict])).toBe(false)
  })
})

describe('isInstallRefusal', () => {
  it('accepts every refusal kind the backend sends', () => {
    for (const kind of ['postponed', 'failed', 'withdrawn']) {
      expect(isInstallRefusal({ kind, message: 'why' })).toBe(true)
    }
  })

  it('rejects a plain string, an unknown kind and a missing message', () => {
    expect(isInstallRefusal('no pending update')).toBe(false)
    expect(isInstallRefusal({ kind: 'other', message: 'why' })).toBe(false)
    expect(isInstallRefusal({ kind: 'failed' })).toBe(false)
    expect(isInstallRefusal(null)).toBe(false)
  })
})

describe('isStationProblems', () => {
  const problem = { kind: 'port_denied', text: 'No access.', fix: 'sudo usermod -aG dialout $USER' }

  it('accepts the list in effect, empty or not, with or without a fix', () => {
    expect(isStationProblems([])).toBe(true)
    expect(isStationProblems([problem, { kind: 'pcsc_denied', text: 'Refused.', fix: null }])).toBe(
      true,
    )
    expect(isStationProblems([{ kind: 'pcsc_denied', text: 'Refused.' }])).toBe(true)
  })

  it('rejects anything else', () => {
    expect(isStationProblems(null)).toBe(false)
    expect(isStationProblems(problem)).toBe(false)
    expect(isStationProblems([{ ...problem, text: undefined }])).toBe(false)
    expect(isStationProblems([{ ...problem, fix: 1 }])).toBe(false)
    expect(isStationProblems([null])).toBe(false)
  })
})

describe('isTlsFailure', () => {
  const failure = { host: 'mqtt.flespi.io:8883', reason: 'Expired.', advice: 'Renew it.' }

  it('accepts a failure with every field', () => {
    expect(isTlsFailure(failure)).toBe(true)
  })

  it('rejects no failure and a missing or non-string field', () => {
    expect(isTlsFailure(null)).toBe(false)
    expect(isTlsFailure(undefined)).toBe(false)
    expect(isTlsFailure('Expired.')).toBe(false)
    expect(isTlsFailure({ ...failure, advice: undefined })).toBe(false)
    expect(isTlsFailure({ ...failure, host: 8883 })).toBe(false)
  })
})

describe('isCardsSyncStatus', () => {
  it('accepts every state the backend sends', () => {
    for (const state of ['idle', 'checking', 'switching', 'conflict']) {
      expect(isCardsSyncStatus({ state })).toBe(true)
    }
    expect(isCardsSyncStatus({ state: 'in_sync', cards: 3 })).toBe(true)
    expect(isCardsSyncStatus({ state: 'sent', cards: 0 })).toBe(true)
    expect(isCardsSyncStatus({ state: 'taken', cards: 2, changes: [] })).toBe(true)
    expect(
      isCardsSyncStatus({
        state: 'taken',
        cards: 2,
        changes: [
          { number: 'A000000000000001', name: 'Fleet 1', change: 'added' },
          { number: 'A000000000000002', name: null, change: 'updated' },
          { number: 'A000000000000003', name: 'Fleet 3', change: 'removed' },
        ],
      }),
    ).toBe(true)
    expect(isCardsSyncStatus({ state: 'failed', message: 'timeout' })).toBe(true)
  })

  it('rejects unknown states and states without their fields', () => {
    expect(isCardsSyncStatus(null)).toBe(false)
    expect(isCardsSyncStatus([{ state: 'idle' }])).toBe(false)
    expect(isCardsSyncStatus({ state: 'other' })).toBe(false)
    expect(isCardsSyncStatus({})).toBe(false)
    expect(isCardsSyncStatus({ state: 'in_sync' })).toBe(false)
    expect(isCardsSyncStatus({ state: 'sent', cards: '3' })).toBe(false)
    expect(isCardsSyncStatus({ state: 'taken', cards: 2 })).toBe(false)
    expect(
      isCardsSyncStatus({
        state: 'taken',
        cards: 1,
        changes: [{ number: 'A000000000000001', name: null, change: 'renamed' }],
      }),
    ).toBe(false)
    expect(isCardsSyncStatus({ state: 'failed' })).toBe(false)
  })
})

describe('isRackSlotsPayload', () => {
  const slots = {
    hi: 6,
    total: 6,
    occupied: 2,
    free: 4,
    states: { free: [1, 3, 5], faulty: [4], card: [], discovered: [2], error: [6], absent: [] },
    errors: [{ slot: 6, reason: 'rack_error' }],
  }

  it('accepts a slot table, with or without slots in error', () => {
    expect(isRackSlotsPayload(slots)).toBe(true)
    expect(isRackSlotsPayload({ ...slots, errors: [] })).toBe(true)
  })

  it('rejects missing counters, class lists and non-numeric slots', () => {
    expect(isRackSlotsPayload(null)).toBe(false)
    expect(isRackSlotsPayload({ ...slots, hi: '6' })).toBe(false)
    expect(isRackSlotsPayload({ ...slots, states: undefined })).toBe(false)
    expect(isRackSlotsPayload({ ...slots, states: { ...slots.states, absent: undefined } })).toBe(
      false,
    )
    expect(isRackSlotsPayload({ ...slots, states: { ...slots.states, free: ['1'] } })).toBe(false)
    expect(isRackSlotsPayload({ ...slots, errors: {} })).toBe(false)
    expect(isRackSlotsPayload({ ...slots, errors: undefined })).toBe(false)
    expect(isRackSlotsPayload({ ...slots, errors: [{ slot: 6 }] })).toBe(false)
    expect(isRackSlotsPayload({ ...slots, errors: [{ slot: '6', reason: 'rack_error' }] })).toBe(
      false,
    )
  })
})

describe('isRackStatePayload', () => {
  const rack = {
    id: 'LSL-1',
    connected: true,
    name: 'Rack',
    serial: null,
    cards: [
      {
        slot: 2,
        iccid: 'I2',
        card_number: null,
        name: null,
        online: null,
        authentication: null,
        problem: null,
      },
    ],
    scan_complete: false,
    slots: null,
  }

  it('accepts a rack with or without cards and a slot table', () => {
    expect(isRackStatePayload(rack)).toBe(true)
    expect(isRackStatePayload({ ...rack, cards: [] })).toBe(true)
    expect(isRackStatePayload({ ...rack, slots: undefined })).toBe(true)
    expect(
      isRackStatePayload({
        ...rack,
        slots: {
          hi: 2,
          total: 2,
          occupied: 1,
          free: 1,
          states: { free: [1], faulty: [], card: [2], discovered: [], error: [], absent: [] },
          errors: [],
        },
      }),
    ).toBe(true)
  })

  it('rejects a rack without its identity or with a malformed card or table', () => {
    expect(isRackStatePayload(null)).toBe(false)
    expect(isRackStatePayload({ ...rack, id: 1 })).toBe(false)
    expect(isRackStatePayload({ ...rack, connected: 'true' })).toBe(false)
    expect(isRackStatePayload({ ...rack, scan_complete: undefined })).toBe(false)
    expect(isRackStatePayload({ ...rack, cards: undefined })).toBe(false)
    expect(isRackStatePayload({ ...rack, cards: [null] })).toBe(false)
    expect(isRackStatePayload({ ...rack, cards: [[2]] })).toBe(false)
    expect(isRackStatePayload({ ...rack, cards: [{ iccid: 'I2' }] })).toBe(false)
    expect(isRackStatePayload({ ...rack, cards: [{ slot: '2' }] })).toBe(false)
    expect(isRackStatePayload({ ...rack, slots: { hi: 2 } })).toBe(false)
  })
})

describe('isCardConfigPayload', () => {
  it('accepts a card config and a removal', () => {
    expect(
      isCardConfigPayload({ card_number: 'A000000000000001', content: { name: 'Fleet 1' } }),
    ).toBe(true)
    expect(isCardConfigPayload({ card_number: 'A000000000000001', content: null })).toBe(true)
    expect(isCardConfigPayload({ card_number: 'A000000000000001' })).toBe(true)
  })

  it('rejects an empty or missing card number and a non-object content', () => {
    expect(isCardConfigPayload(null)).toBe(false)
    expect(isCardConfigPayload({ card_number: '' })).toBe(false)
    expect(isCardConfigPayload({ content: {} })).toBe(false)
    expect(isCardConfigPayload({ card_number: 'A000000000000001', content: 'card' })).toBe(false)
    expect(isCardConfigPayload({ card_number: 'A000000000000001', content: [] })).toBe(false)
  })
})

describe('parseThemeMode', () => {
  it('keeps the three modes the config stores', () => {
    expect(parseThemeMode('Auto')).toBe('Auto')
    expect(parseThemeMode('Light')).toBe('Light')
    expect(parseThemeMode('Dark')).toBe('Dark')
  })

  it('yields null for a missing, empty or unknown value, whatever its case', () => {
    expect(parseThemeMode(undefined)).toBeNull()
    expect(parseThemeMode('')).toBeNull()
    expect(parseThemeMode('dark')).toBeNull()
    expect(parseThemeMode('AUTO')).toBeNull()
    expect(parseThemeMode('true')).toBeNull()
    expect(parseThemeMode(' Dark')).toBeNull()
  })
})
