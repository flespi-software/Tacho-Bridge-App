// Rules of the settings dialog: field validation, what the form takes from a
// backend payload, and whether a save has to reconnect. Pure functions, so
// they are unit tested without mounting the dialog.

import { parseExpiryWarnDays } from './expirySetting'
import {
  TBA_IDENT_REGEXP,
  parseThemeMode,
  type GlobalConfigServerPayload,
  type ThemeMode,
} from './models'

/** The fixed start of every app ident; the ident field edits only what follows it. */
const IDENT_PREFIX = 'TBA'

/** The ident as it is shown and saved: the fixed prefix and the tail the field keeps. */
export function identWithPrefix(tail: string): string {
  return `${IDENT_PREFIX}${tail}`
}

/**
 * The digits of an ident typed into the field: the prefix is dropped even
 * when an edit clipped it, so it never wipes the digits typed after it.
 */
export function identDigits(input: string): string {
  return input
    .replace(/^T?B?A?/i, '')
    .replace(/\D/g, '')
    .slice(0, 13)
}

/**
 * The tail of a persisted ident, kept as it is: an ident of another form is
 * not rewritten into digits, so the validation flags it and a Save cannot
 * replace the identity of a device registered on the server.
 */
export function identTail(ident: string | undefined): string {
  return (ident ?? '').replace(/^TBA/i, '')
}

export function isIdentValid(ident: string): boolean {
  return TBA_IDENT_REGEXP.test(ident)
}

/**
 * Server address check: host:port, an IPv6 literal in brackets, port
 * 1..65535. The backend's `split_host_to_parts` checks the address again on a
 * save.
 */
export function isHostValid(value: string): boolean {
  const match = /^(\[[^\]\s]+\]|[^:\s]+):(\d{1,5})$/.exec(value.trim())
  const port = Number(match?.[2])
  return match !== null && port >= 1 && port <= 65535
}

/** The Quasar dark mode of a theme. */
export function themeToDark(theme: ThemeMode): boolean | 'auto' {
  return theme === 'Auto' ? 'auto' : theme === 'Dark'
}

/** The theme a Quasar dark mode stands for. */
export function darkToTheme(dark: boolean | 'auto'): ThemeMode {
  return dark === 'auto' ? 'Auto' : dark ? 'Dark' : 'Light'
}

/** When the running debug log window ends; '' while the debug log is off. */
export function debugLogHint(payload: GlobalConfigServerPayload): string {
  if (payload.debug_log_enabled !== 'true') return ''
  const until = Number(payload.debug_log_until ?? '0')
  return until === 0
    ? 'Active until switched off'
    : `Active until ${new Date(until * 1000).toLocaleString()}`
}

/** The values of a `global-config-server` payload as the form holds them. */
export interface ServerSettingsSeed {
  host: string
  tls: boolean
  identTail: string
  betaUpdates: boolean
  autoInstallUpdates: boolean
  /** Operating system notifications; on unless the payload switches them off. */
  osNotifications: boolean
  expiryWarnDays: number
  authUsername: string
  authPassword: string
  authEnabled: boolean
  /** False only for a pair in effect that was entered for this run and is not in the file. */
  saveCredentials: boolean
  debugLogEnabled: boolean
  debugLogHint: string
  /** null: the payload names no theme, the current one stays. */
  theme: ThemeMode | null
}

export function parseServerSettings(payload: GlobalConfigServerPayload): ServerSettingsSeed {
  return {
    host: payload.host ?? '',
    tls: payload.tls === 'true',
    identTail: identTail(payload.ident),
    betaUpdates: payload.beta_updates === 'true',
    autoInstallUpdates: payload.auto_install_updates === 'true',
    osNotifications: payload.os_notifications !== 'false',
    expiryWarnDays: parseExpiryWarnDays(payload.expiry_warn_days),
    authUsername: payload.auth_username ?? '',
    authPassword: payload.auth_password ?? '',
    authEnabled: payload.auth_enabled === 'true',
    saveCredentials: !(payload.auth_active === 'true' && payload.auth_saved !== 'true'),
    debugLogEnabled: payload.debug_log_enabled === 'true',
    debugLogHint: debugLogHint(payload),
    theme: parseThemeMode(payload.dark_theme),
  }
}

/** What the user is doing in the open dialog. */
export interface SettingsEditState {
  saving: boolean
  /** The username or the password was typed into. */
  credentialsDirty: boolean
  /** The authentication switch or the save choice was changed by hand. */
  authChoiceDirty: boolean
  debugLogDirty: boolean
}

/** The parts of the form a backend payload may overwrite. */
export interface SeedScope {
  /** Address, TLS, ident, the update switches and the notifications switch. */
  server: boolean
  /** Username and password. */
  credentials: boolean
  /** The authentication switch and the save choice. */
  authChoice: boolean
  debugLog: boolean
}

/**
 * Which parts of the form follow a backend payload. `force` (the dialog is
 * opening, or closed) takes all of it. An open dialog never takes the server
 * part, and takes the rest only where the user is not editing and no save is
 * in progress: the payload a save or a reconnect fires carries the state still
 * in effect, and must not replace an edit before it is applied.
 */
export function seedScope(force: boolean, edit: SettingsEditState): SeedScope {
  const idle = !edit.saving
  return {
    server: force,
    credentials: force || (idle && !edit.credentialsDirty),
    authChoice: force || (idle && !edit.credentialsDirty && !edit.authChoiceDirty),
    debugLog: force || (idle && !edit.debugLogDirty),
  }
}

/**
 * Whether a save changes what the connections are built from: address, TLS or
 * ident. `before` is the last backend state; without one everything is new.
 */
export function serverChanged(
  before: GlobalConfigServerPayload | null,
  form: { host: string; tls: boolean; ident: string },
): boolean {
  return (
    !before ||
    (before.host ?? '') !== form.host ||
    (before.tls === 'true') !== form.tls ||
    (before.ident ?? '') !== form.ident
  )
}

/** Whether a save changes how the connections sign in: the switch, or a typed pair. */
export function credentialsChanged(
  before: GlobalConfigServerPayload | null,
  enabled: boolean,
  dirty: boolean,
): boolean {
  return !before || (before.auth_enabled === 'true') !== enabled || dirty
}

/**
 * An update check that failed because the channel has no manifest published
 * yet (the stable channel before its first release): not a failure to alarm
 * the user with. Recognized by the error text of the updater.
 */
export function isMissingManifestError(error: unknown): boolean {
  return String(error).includes('Could not fetch a valid release JSON')
}
