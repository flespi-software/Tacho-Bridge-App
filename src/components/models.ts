// Payloads of the backend events and commands, with their runtime guards.

export interface SmartCard {
  name?: string
  iccid?: string
  expire?: number | null
  card_type?: number | null
  structure_version?: [number, number] | null
  company_name?: string | null
  company_address?: string | null
  last_auth?: [number, boolean] | null
  // The card number the card itself reported during an authentication; the
  // entry is keyed by the number the user typed.
  number_on_card?: string | null
  // The latest finished authentications, oldest first, one line of text
  // each: `<unix time> ok` or `<unix time> fail <reason>` (see authHistory.ts).
  auth_log?: string[] | null
}

export interface Reader {
  name: string
  status: string
  iccid: string
  card_number: string
  online?: boolean | undefined
  authentication?: boolean | undefined
  // Why the server does not serve the card although its session is up: an
  // UNSERVED code. Unset when it does.
  problem?: string | undefined
}

/**
 * Reason codes of `problem`: why the server does not serve a card whose
 * session is up. The server may send a code that is not listed here.
 */
export const UNSERVED = {
  /** The answer of the server is still awaited. */
  unconfirmed: 'unconfirmed',
  notRegistered: 'not_registered',
  wrongDeviceType: 'wrong_device_type',
} as const

// One card held in a rack slot, as reported by the server's rack discovery.
// card_number/name are null when the card's ICCID is not in the local config —
// the card is visible in the rack section but not served yet.
export interface RackCard {
  slot: number
  iccid?: string | null
  card_number?: string | null
  name?: string | null
  // Session state of this rack-backed card, mirroring Reader.online /
  // Reader.authentication: `online` is true once its MQTT session is up,
  // `authentication` is true while an APDU exchange is actually running.
  // Both absent for a card the rack reports but TBA does not serve.
  online?: boolean | null
  authentication?: boolean | null
  // Why the server does not serve the card although its session is up: an
  // UNSERVED code. Unset once confirmed.
  problem?: string | null
}

/**
 * The classes of the slot table of a rack:
 *   free       - working empty reader: a card can go here
 *   faulty     - empty reader that does not answer the rack
 *   card       - a card the server has not identified (yet), or a busy one
 *   discovered - identified card, handed over in the card set
 *   error      - card in error: the rack reports it failed, or its discovery did
 *   absent     - addressing gap between DIP-set blocks, not a slot
 */
export const SLOT_CLASSES = ['free', 'faulty', 'card', 'discovered', 'error', 'absent'] as const

// Slot table of a rack, as the backend classes the rack's status polls:
// every address of the reader chain is in exactly one list. Slot numbers.
export type RackSlotStates = Record<(typeof SLOT_CLASSES)[number], number[]>

// Why a slot is in error: SLOT_FAULT.rackError when the rack itself reports
// the card in error, otherwise the reason its identification failed.
export interface RackSlotError {
  slot: number
  reason: string
}

/** Reason codes of a slot in error; the backend may send a code that is not listed here. */
export const SLOT_FAULT = {
  rackError: 'rack_error',
  unexpectedReply: 'unexpected_reply',
  noReply: 'no_reply',
  serialQueueTimeout: 'serial_queue_timeout',
  truncated: 'truncated',
} as const

export interface RackSlots {
  hi: number // highest address that answered: the end of the reader chain
  total: number // readers in the chain, gaps excluded
  occupied: number // readers holding a card, in any state
  free: number // total - occupied: working and faulty empty readers alike
  states: RackSlotStates
  errors: RackSlotError[] // one per slot of states.error
}

// State of one connected card rack. The backend pushes the full rack list as
// an array via `rack-state` — several racks can be connected at once, each on
// its own USB port. Unlike a plain reader, one rack holds many cards.
export interface RackState {
  // Stable identity of the rack (its rack id, derived from the device
  // serial); keys the rack rows in the UI.
  id: string
  connected: boolean
  name: string
  serial?: string | null
  cards: RackCard[]
  // True once the rack has been enumerated: the first card set of the server
  // arrived, or the first local walk over the slots ended.
  scan_complete: boolean
  // The slot table of the rack; absent or null until its first status poll
  // (or for a rack the server drives itself), then no slot view.
  slots?: RackSlots | null
}

/**
 * The app identifier the backend generates and the server registers a device
 * under: literal "TBA" followed by exactly 13 digits. Shared so the header's
 * reconnect gate and the settings dialog's validation cannot drift apart on
 * what counts as a valid identity.
 */
export const TBA_IDENT_REGEXP = /^TBA\d{13}$/

// Payload of the `global-config-server` event (the config module
// `emit_global_config_server`): every value is a string, booleans as
// "true"/"false", timestamps as decimal unix seconds.
export interface GlobalConfigServerPayload {
  host?: string
  tls?: string
  ident?: string
  dark_theme?: string
  beta_updates?: string
  auto_install_updates?: string
  os_notifications?: string
  expiry_warn_days?: string
  auth_enabled?: string
  auth_username?: string
  auth_password?: string
  auth_saved?: string
  auth_active?: string
  debug_log_enabled?: string
  debug_log_until?: string
}

const GLOBAL_CONFIG_SERVER_KEYS: readonly (keyof GlobalConfigServerPayload)[] = [
  'host',
  'tls',
  'ident',
  'dark_theme',
  'beta_updates',
  'auto_install_updates',
  'os_notifications',
  'expiry_warn_days',
  'auth_enabled',
  'auth_username',
  'auth_password',
  'auth_saved',
  'auth_active',
  'debug_log_enabled',
  'debug_log_until',
]

/**
 * Runtime guard for the `global-config-server` payload: a plain object whose
 * known fields, when present, are strings (the backend sends every value as
 * a string). Fails closed so a changed contract is ignored, not half-applied.
 */
export function isGlobalConfigServerPayload(raw: unknown): raw is GlobalConfigServerPayload {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return false
  const p = raw as Record<string, unknown>
  return GLOBAL_CONFIG_SERVER_KEYS.every((k) => p[k] === undefined || typeof p[k] === 'string')
}

/**
 * A card list conflict (`cards-sync-conflict` event): the list was changed
 * both locally and on the server, and the user chooses which one to keep.
 */
export interface CardsSyncConflict {
  server_rev: number
  /** Unix time the server stored its copy at; 0 = unknown. */
  server_updated: number
  /** null = the server copy came without its list: it cannot be taken. */
  server_cards: number | null
  local_cards: number
}

const CARDS_SYNC_CONFLICT_KEYS = ['server_rev', 'server_updated', 'local_cards'] as const

/**
 * Runtime guard for the `cards-sync-conflict` payload; null (no conflict) and
 * any other shape fail it.
 */
export function isCardsSyncConflict(raw: unknown): raw is CardsSyncConflict {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return false
  const p = raw as Record<string, unknown>
  return (
    CARDS_SYNC_CONFLICT_KEYS.every((k) => typeof p[k] === 'number') &&
    (p.server_cards === null || typeof p.server_cards === 'number')
  )
}

/** One card a taken server copy added, changed or removed. */
export interface CardsSyncChange {
  number: string
  name: string | null
  change: 'added' | 'updated' | 'removed'
}

/**
 * What the card list synchronization is doing (`cards-sync-status` event).
 * `checking` lasts until the server answers; one without the feature never does.
 * `switching`: the ident or the server was changed, its list is read next.
 */
export type CardsSyncStatus =
  | { state: 'idle' | 'checking' | 'switching' | 'conflict' }
  | { state: 'in_sync' | 'sent'; cards: number }
  | { state: 'taken'; cards: number; changes: CardsSyncChange[] }
  | { state: 'failed'; message: string }

const CARDS_SYNC_CHANGES = ['added', 'updated', 'removed']

function isCardsSyncChange(raw: unknown): raw is CardsSyncChange {
  if (!raw || typeof raw !== 'object') return false
  const p = raw as Record<string, unknown>
  return (
    typeof p.number === 'string' &&
    (p.name === null || typeof p.name === 'string') &&
    typeof p.change === 'string' &&
    CARDS_SYNC_CHANGES.includes(p.change)
  )
}

/** Runtime guard for the `cards-sync-status` payload. */
export function isCardsSyncStatus(raw: unknown): raw is CardsSyncStatus {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return false
  const p = raw as Record<string, unknown>
  switch (p.state) {
    case 'idle':
    case 'checking':
    case 'switching':
    case 'conflict':
      return true
    case 'in_sync':
    case 'sent':
      return typeof p.cards === 'number'
    case 'taken':
      return (
        typeof p.cards === 'number' &&
        Array.isArray(p.changes) &&
        p.changes.every(isCardsSyncChange)
      )
    case 'failed':
      return typeof p.message === 'string'
    default:
      return false
  }
}

export type ThemeMode = 'Auto' | 'Light' | 'Dark'

/**
 * Narrows the persisted `dark_theme` value; empty/unknown (an old config
 * without an appearance section) yields null so callers keep the current mode.
 */
export function parseThemeMode(value: string | undefined): ThemeMode | null {
  return value === 'Auto' || value === 'Light' || value === 'Dark' ? value : null
}

function isRackSlotError(raw: unknown): raw is RackSlotError {
  if (!raw || typeof raw !== 'object') return false
  const p = raw as Record<string, unknown>
  return typeof p.slot === 'number' && typeof p.reason === 'string'
}

/**
 * Runtime guard for the slot table of a rack: counters are numbers, every
 * class list is a list of numbers, every error names its slot and reason.
 * A malformed table fails the whole rack payload closed, like any other
 * shape mismatch.
 */
export function isRackSlotsPayload(raw: unknown): raw is RackSlots {
  if (!raw || typeof raw !== 'object') return false
  const p = raw as Record<string, unknown>
  const states = p.states as Record<string, unknown> | undefined
  return (
    ['hi', 'total', 'occupied', 'free'].every((k) => typeof p[k] === 'number') &&
    !!states &&
    typeof states === 'object' &&
    SLOT_CLASSES.every(
      (k) => Array.isArray(states[k]) && states[k].every((n) => typeof n === 'number'),
    ) &&
    Array.isArray(p.errors) &&
    p.errors.every(isRackSlotError)
  )
}

/**
 * Runtime guard for one card of a rack: an object with its slot number, the
 * only field the backend always fills (the others may be null).
 */
function isRackCardPayload(raw: unknown): raw is RackCard {
  return (
    !!raw &&
    typeof raw === 'object' &&
    !Array.isArray(raw) &&
    typeof (raw as Record<string, unknown>).slot === 'number'
  )
}

/**
 * Runtime guard for one rack of the `rack-state` payload — fails closed on a
 * malformed shape.
 */
export function isRackStatePayload(raw: unknown): raw is RackState {
  if (!raw || typeof raw !== 'object') return false
  const p = raw as Record<string, unknown>
  return (
    typeof p.id === 'string' &&
    typeof p.connected === 'boolean' &&
    typeof p.name === 'string' &&
    typeof p.scan_complete === 'boolean' &&
    Array.isArray(p.cards) &&
    p.cards.every(isRackCardPayload) &&
    (p.slots === undefined || p.slots === null || isRackSlotsPayload(p.slots))
  )
}

/**
 * Payload of `global-card-config-updated`: the card's config, or no content
 * when the card was removed.
 */
export interface CardConfigPayload {
  card_number: string
  content?: SmartCard | null
}

/**
 * Runtime guard for `global-card-config-updated`: a non-empty card number,
 * and a content that is an object when present.
 */
export function isCardConfigPayload(raw: unknown): raw is CardConfigPayload {
  if (!raw || typeof raw !== 'object') return false
  const p = raw as Record<string, unknown>
  return (
    typeof p.card_number === 'string' &&
    p.card_number.length > 0 &&
    (p.content === undefined ||
      p.content === null ||
      (typeof p.content === 'object' && !Array.isArray(p.content)))
  )
}

/** Why an install the user asked for did not happen (the `install_update` error). */
export interface InstallRefusal {
  /** `postponed`: try later. `failed`: try again. `withdrawn`: nothing to install. */
  kind: 'postponed' | 'failed' | 'withdrawn'
  message: string
}

/** Runtime guard for the `install_update` error. */
export function isInstallRefusal(raw: unknown): raw is InstallRefusal {
  if (!raw || typeof raw !== 'object') return false
  const p = raw as Record<string, unknown>
  return (
    (p.kind === 'postponed' || p.kind === 'failed' || p.kind === 'withdrawn') &&
    typeof p.message === 'string'
  )
}

/**
 * Payload of `tls-failure`: a TLS connection the server's certificate (or
 * handshake) refused. The event carries null once the failure is gone.
 */
export interface TlsFailure {
  host: string
  reason: string
  advice: string
}

/** Runtime guard for the `tls-failure` payload; null (no failure) fails it. */
export function isTlsFailure(raw: unknown): raw is TlsFailure {
  const value = raw as Partial<TlsFailure> | null
  return (
    typeof value?.host === 'string' &&
    typeof value?.reason === 'string' &&
    typeof value?.advice === 'string'
  )
}

/**
 * Something on this computer that keeps the readers or a rack port from
 * working (`station-problems` carries the list in effect): a service that is
 * not running, a permission the user lacks.
 */
export interface StationProblem {
  /** `pcsc_not_running`, `pcsc_denied`, `port_denied`. */
  kind: string
  /** What is wrong, as a sentence. */
  text: string
  /** A command that fixes it, when there is one. */
  fix?: string | null
}

/** Runtime guard for the `station-problems` payload. */
export function isStationProblems(raw: unknown): raw is StationProblem[] {
  return (
    Array.isArray(raw) &&
    raw.every((item) => {
      const problem = item as Partial<StationProblem> | null
      return (
        typeof problem?.kind === 'string' &&
        typeof problem?.text === 'string' &&
        (problem.fix === undefined || problem.fix === null || typeof problem.fix === 'string')
      )
    })
  )
}
