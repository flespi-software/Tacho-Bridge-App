import { describe, it, expect } from 'vitest'
import { isCardsSyncConflict, isGlobalConfigServerPayload, isInstallRefusal } from './models'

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
