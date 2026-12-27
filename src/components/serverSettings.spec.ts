import { describe, it, expect } from 'vitest'
import {
  credentialsChanged,
  darkToTheme,
  debugLogHint,
  identDigits,
  identTail,
  identWithPrefix,
  isHostValid,
  isIdentValid,
  isMissingManifestError,
  parseServerSettings,
  seedScope,
  serverChanged,
  themeToDark,
} from './serverSettings'
import type { GlobalConfigServerPayload } from './models'

describe('isHostValid', () => {
  it('accepts host:port, an address and a bracketed IPv6 literal', () => {
    expect(isHostValid('mqtt.flespi.io:8883')).toBe(true)
    expect(isHostValid('localhost:1')).toBe(true)
    expect(isHostValid('192.168.1.10:1883')).toBe(true)
    expect(isHostValid('[::1]:8883')).toBe(true)
    expect(isHostValid('[2001:db8::1]:65535')).toBe(true)
  })

  it('checks the trimmed value', () => {
    expect(isHostValid('  mqtt.flespi.io:8883 ')).toBe(true)
  })

  it('keeps the port within 1..65535', () => {
    expect(isHostValid('host:0')).toBe(false)
    expect(isHostValid('host:65535')).toBe(true)
    expect(isHostValid('host:65536')).toBe(false)
    expect(isHostValid('host:99999')).toBe(false)
    expect(isHostValid('host:123456')).toBe(false)
    expect(isHostValid('host:08883')).toBe(true)
  })

  it('rejects a missing host or port', () => {
    expect(isHostValid('')).toBe(false)
    expect(isHostValid('mqtt.flespi.io')).toBe(false)
    expect(isHostValid('mqtt.flespi.io:')).toBe(false)
    expect(isHostValid(':8883')).toBe(false)
    expect(isHostValid('[::1]')).toBe(false)
  })

  it('rejects a non-numeric port, inner spaces and an IPv6 literal without brackets', () => {
    expect(isHostValid('host:port')).toBe(false)
    expect(isHostValid('host:88a3')).toBe(false)
    expect(isHostValid('my host:8883')).toBe(false)
    expect(isHostValid('host: 8883')).toBe(false)
    expect(isHostValid('host :8883')).toBe(false)
    expect(isHostValid('[::1 ]:8883')).toBe(false)
    expect(isHostValid('::1:8883')).toBe(false)
    expect(isHostValid('a:b:1883')).toBe(false)
  })
})

describe('the ident field', () => {
  it('takes the digits typed after the prefix', () => {
    expect(identDigits('TBA0000000000001')).toBe('0000000000001')
    expect(identDigits('TBA12')).toBe('12')
    expect(identDigits('TBA')).toBe('')
    expect(identDigits('')).toBe('')
  })

  it('keeps the digits when an edit clipped the prefix', () => {
    expect(identDigits('BA0000000000001')).toBe('0000000000001')
    expect(identDigits('A0000000000001')).toBe('0000000000001')
    expect(identDigits('TB0000000000001')).toBe('0000000000001')
    expect(identDigits('TA12')).toBe('12')
    expect(identDigits('0000000000001')).toBe('0000000000001')
  })

  it('takes a full ident pasted after the prefix or in any case', () => {
    expect(identDigits('TBATBA0000000000001')).toBe('0000000000001')
    expect(identDigits('tba0000000000001')).toBe('0000000000001')
  })

  it('drops everything that is not a digit and stops at 13 digits', () => {
    expect(identDigits('TBA 0000-0000 00001')).toBe('0000000000001')
    expect(identDigits('TBA12x3')).toBe('123')
    expect(identDigits('TBA00000000000019999')).toBe('0000000000001')
  })

  it('shows and saves the prefix with the tail', () => {
    expect(identWithPrefix('0000000000001')).toBe('TBA0000000000001')
    expect(identWithPrefix('')).toBe('TBA')
  })

  it('accepts only the prefix and exactly 13 digits', () => {
    expect(isIdentValid('TBA0000000000001')).toBe(true)
    expect(isIdentValid('TBA000000000001')).toBe(false)
    expect(isIdentValid('TBA00000000000011')).toBe(false)
    expect(isIdentValid('tba0000000000001')).toBe(false)
    expect(isIdentValid('TBA000000000000A')).toBe(false)
    expect(isIdentValid('TBA')).toBe(false)
  })

  it('round-trips a valid persisted ident', () => {
    expect(identWithPrefix(identTail('TBA0000000000001'))).toBe('TBA0000000000001')
    expect(identTail(undefined)).toBe('')
    expect(identTail('')).toBe('')
  })

  it('keeps the tail of a persisted ident of another form, so the validation flags it', () => {
    expect(identTail('TBA-0000-0001')).toBe('-0000-0001')
    expect(isIdentValid(identWithPrefix(identTail('TBA-0000-0001')))).toBe(false)
    expect(identTail('device-17')).toBe('device-17')
    expect(isIdentValid(identWithPrefix(identTail('device-17')))).toBe(false)
  })

  it('shows a persisted ident with a lowercase prefix as a valid uppercase one', () => {
    expect(identWithPrefix(identTail('tba0000000000001'))).toBe('TBA0000000000001')
  })
})

describe('theme and Quasar dark mode', () => {
  it('maps every theme to its dark mode and back', () => {
    expect(themeToDark('Auto')).toBe('auto')
    expect(themeToDark('Dark')).toBe(true)
    expect(themeToDark('Light')).toBe(false)
    for (const theme of ['Auto', 'Dark', 'Light'] as const) {
      expect(darkToTheme(themeToDark(theme))).toBe(theme)
    }
  })
})

describe('debugLogHint', () => {
  it('is empty while the debug log is off, whatever the end time says', () => {
    expect(debugLogHint({})).toBe('')
    expect(debugLogHint({ debug_log_enabled: 'false', debug_log_until: '1795700000' })).toBe('')
  })

  it('tells an open-ended window from one with an end', () => {
    expect(debugLogHint({ debug_log_enabled: 'true', debug_log_until: '0' })).toBe(
      'Active until switched off',
    )
    expect(debugLogHint({ debug_log_enabled: 'true' })).toBe('Active until switched off')
    expect(debugLogHint({ debug_log_enabled: 'true', debug_log_until: '' })).toBe(
      'Active until switched off',
    )
    expect(debugLogHint({ debug_log_enabled: 'true', debug_log_until: '1795700000' })).toBe(
      `Active until ${new Date(1795700000 * 1000).toLocaleString()}`,
    )
  })
})

describe('parseServerSettings', () => {
  const payload: GlobalConfigServerPayload = {
    host: 'mqtt.flespi.io:8883',
    tls: 'true',
    ident: 'TBA0000000000001',
    dark_theme: 'Dark',
    beta_updates: 'true',
    auto_install_updates: 'false',
    os_notifications: 'false',
    auth_enabled: 'true',
    auth_username: 'user',
    auth_password: 'secret',
    auth_saved: 'true',
    auth_active: 'true',
    expiry_warn_days: '60',
    debug_log_enabled: 'true',
    debug_log_until: '0',
  }

  it('turns the string payload into form values', () => {
    expect(parseServerSettings(payload)).toEqual({
      host: 'mqtt.flespi.io:8883',
      tls: true,
      identTail: '0000000000001',
      betaUpdates: true,
      autoInstallUpdates: false,
      osNotifications: false,
      expiryWarnDays: 60,
      authUsername: 'user',
      authPassword: 'secret',
      authEnabled: true,
      saveCredentials: true,
      debugLogEnabled: true,
      debugLogHint: 'Active until switched off',
      theme: 'Dark',
    })
  })

  it('falls back to an empty, switched-off form on an empty payload', () => {
    expect(parseServerSettings({})).toEqual({
      host: '',
      tls: false,
      identTail: '',
      betaUpdates: false,
      autoInstallUpdates: false,
      // a backend older than the switch sends no value: notifications stay on
      osNotifications: true,
      expiryWarnDays: 30,
      authUsername: '',
      authPassword: '',
      authEnabled: false,
      saveCredentials: true,
      debugLogEnabled: false,
      debugLogHint: '',
      theme: null,
    })
  })

  it('takes only the exact "true" for a switch', () => {
    const seed = parseServerSettings({ tls: 'True', beta_updates: '1', auth_enabled: 'yes' })
    expect([seed.tls, seed.betaUpdates, seed.authEnabled]).toEqual([false, false, false])
  })

  it('unchecks saving only for a pair in effect that is not in the file', () => {
    const save = (auth_active: string, auth_saved: string) =>
      parseServerSettings({ auth_active, auth_saved }).saveCredentials
    expect(save('true', 'false')).toBe(false)
    expect(save('true', 'true')).toBe(true)
    expect(save('false', 'false')).toBe(true)
    expect(save('false', 'true')).toBe(true)
    expect(parseServerSettings({ auth_active: 'true' }).saveCredentials).toBe(false)
  })

  it('names no theme for an unknown value', () => {
    expect(parseServerSettings({ dark_theme: 'true' }).theme).toBeNull()
  })
})

describe('seedScope', () => {
  const idle = {
    saving: false,
    credentialsDirty: false,
    authChoiceDirty: false,
    debugLogDirty: false,
  }
  const all = { server: true, credentials: true, authChoice: true, debugLog: true }

  it('takes the whole payload when forced, whatever is being edited', () => {
    expect(seedScope(true, idle)).toEqual(all)
    expect(
      seedScope(true, {
        saving: true,
        credentialsDirty: true,
        authChoiceDirty: true,
        debugLogDirty: true,
      }),
    ).toEqual(all)
  })

  it('never takes the server part into an open dialog', () => {
    expect(seedScope(false, idle)).toEqual({ ...all, server: false })
  })

  it('keeps a typed pair, and with it the authentication choice', () => {
    expect(seedScope(false, { ...idle, credentialsDirty: true })).toEqual({
      server: false,
      credentials: false,
      authChoice: false,
      debugLog: true,
    })
  })

  it('keeps a changed authentication choice but follows the pair', () => {
    expect(seedScope(false, { ...idle, authChoiceDirty: true })).toEqual({
      server: false,
      credentials: true,
      authChoice: false,
      debugLog: true,
    })
  })

  it('keeps a touched debug log switch only', () => {
    expect(seedScope(false, { ...idle, debugLogDirty: true })).toEqual({
      server: false,
      credentials: true,
      authChoice: true,
      debugLog: false,
    })
  })

  it('takes nothing while a save is in progress', () => {
    expect(seedScope(false, { ...idle, saving: true })).toEqual({
      server: false,
      credentials: false,
      authChoice: false,
      debugLog: false,
    })
  })
})

describe('the reconnect decision of a save', () => {
  const before: GlobalConfigServerPayload = {
    host: 'mqtt.flespi.io:8883',
    tls: 'true',
    ident: 'TBA0000000000001',
    auth_enabled: 'false',
  }
  const form = { host: 'mqtt.flespi.io:8883', tls: true, ident: 'TBA0000000000001' }

  it('does not reconnect when the server part is as the backend has it', () => {
    expect(serverChanged(before, form)).toBe(false)
  })

  it('reconnects on a change of the address, of TLS or of the ident', () => {
    expect(serverChanged(before, { ...form, host: 'mqtt.flespi.io:1883' })).toBe(true)
    expect(serverChanged(before, { ...form, tls: false })).toBe(true)
    expect(serverChanged(before, { ...form, ident: 'TBA0000000000002' })).toBe(true)
  })

  it('reconnects without a backend state to compare with', () => {
    expect(serverChanged(null, form)).toBe(true)
    expect(credentialsChanged(null, false, false)).toBe(true)
  })

  it('compares missing backend fields as empty and switched off', () => {
    expect(serverChanged({}, { host: '', tls: false, ident: '' })).toBe(false)
    expect(serverChanged({}, form)).toBe(true)
    expect(credentialsChanged({}, false, false)).toBe(false)
  })

  it('reconnects for the credentials on a flipped switch or a typed pair', () => {
    expect(credentialsChanged(before, false, false)).toBe(false)
    expect(credentialsChanged(before, true, false)).toBe(true)
    expect(credentialsChanged(before, false, true)).toBe(true)
    expect(credentialsChanged({ ...before, auth_enabled: 'true' }, true, false)).toBe(false)
    expect(credentialsChanged({ ...before, auth_enabled: 'true' }, false, false)).toBe(true)
  })
})

describe('isMissingManifestError', () => {
  it('recognizes a channel without a published manifest by the text of the updater', () => {
    expect(isMissingManifestError('Could not fetch a valid release JSON from the remote')).toBe(
      true,
    )
    expect(isMissingManifestError(new Error('Could not fetch a valid release JSON'))).toBe(true)
    expect(isMissingManifestError('network error')).toBe(false)
    expect(isMissingManifestError(null)).toBe(false)
  })
})
