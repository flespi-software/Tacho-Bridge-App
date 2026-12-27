// View model of the unified card list: every card the app knows about, joined
// with where it physically is (a USB reader, a rack slot, or nowhere), grouped
// by location. Pure functions only, so the grouping and filter rules are unit
// tested without mounting a component.

import {
  SLOT_CLASSES,
  SLOT_FAULT,
  UNSERVED,
  type RackSlotStates,
  type RackState,
  type Reader,
  type SmartCard,
} from './models'
import { formatExpire } from './cardFormatters'
import { expiryWarnDays } from './expirySetting'
import { plural } from './plural'

/** Company smart card number: 16 alphanumeric uppercase characters. */
export const CARD_NUMBER_REGEXP = /^[A-Z0-9]{16}$/

const DAY_MS = 86_400_000

/**
 * State of one row:
 *   active   — an APDU exchange is running right now
 *   online   — its MQTT session is up, idle
 *   offline  — inserted and configured, but no session, or the server does not serve it
 *   unlinked — inserted, but its ICCID is not in the configuration
 *   absent   — configured, but not inserted anywhere
 *   empty    — a reader with no card in it
 *   error    — a rack slot holds a card that could not be identified
 */
export type CardStatus = 'active' | 'online' | 'offline' | 'unlinked' | 'absent' | 'empty' | 'error'

/** Status filter of the chip row; `attention` is a cross-cutting check. */
export type StatusFilter = 'all' | 'active' | 'online' | 'offline' | 'unlinked' | 'attention'

export type SortKey = 'slot' | 'name' | 'exp' | 'auth'

export type GroupKind = 'reader' | 'rack' | 'none'

export const READERS_GROUP = 'readers'
export const NOT_INSERTED_GROUP = 'none'

export interface CardEntry {
  /** Stable row identity across state pushes. */
  key: string
  groupId: string
  /** Position inside the group, the default sort order. */
  slot: number
  slotLabel: string
  /** Human-readable location, e.g. "Rack A, slot 005". */
  place: string
  status: CardStatus
  iccid: string
  /** Configured card number; empty for an unlinked card or an empty reader. */
  number: string
  name: string
  /** Reader model as reported by PC/SC, without common instance suffixes. */
  readerModel?: string
  /** Full PC/SC device name, retained to distinguish identical readers. */
  readerName?: string
  /** Configuration entry, when the card is configured. */
  card?: SmartCard | undefined
  /** The card sits in a rack that is disconnected. */
  rackDown: boolean
  /**
   * The rack slot of the card is in error: the reason code from the slot
   * table ('' when the backend gave none). Set on every `error` row, and on
   * an identified card whose slot the rack reports in error.
   */
  fault?: string | undefined
  /**
   * The session of the card is up but the server does not serve it: the
   * reason code it gave, or UNSERVED.unconfirmed while its answer is awaited.
   */
  unserved?: string | undefined
}

export interface CardGroup {
  id: string
  kind: GroupKind
  title: string
  /** Title unique among the groups, for the location selector. */
  label: string
  subtitle: string
  /** A disconnected rack. */
  down: boolean
  entries: CardEntry[]
  rack?: RackState | undefined
}

/** The server has yet to answer whether it serves the card: nothing is wrong so far. */
export function isAwaitingServer(unserved: string | undefined): boolean {
  return unserved === UNSERVED.unconfirmed
}

/**
 * Session state of a configured card, and why the server does not serve it.
 * `live` is false for a card whose rack is disconnected: it is offline and
 * nothing is known about the server side.
 */
function sessionState(
  live: boolean,
  online: boolean | null | undefined,
  authentication: boolean | null | undefined,
  problem: string | null | undefined,
): { status: CardStatus; unserved: string | undefined } {
  const unserved = live && online && problem ? problem : undefined
  // A card the server does not serve is not online, whatever its session says.
  // No session means offline, even if a stale authentication flag is still set.
  if (!live || unserved || !online) return { status: 'offline', unserved }
  return { status: authentication ? 'active' : 'online', unserved }
}

export function readerModelName(name: string): string {
  return (
    name
      .trim()
      .replace(/\s+\d{2}\s+\d{2}$/, '')
      .replace(/(\breader)\s+\d{1,2}$/i, '$1')
      .replace(/\s+/g, ' ')
      .trim() || 'Unknown reader'
  )
}

export function readerGroupId(model: string): string {
  return `${READERS_GROUP}:${encodeURIComponent(model.toLowerCase())}`
}

function readerEntry(reader: Reader, index: number, cards: Record<string, SmartCard>): CardEntry {
  const model = readerModelName(reader.name)
  const base = {
    key: `${READERS_GROUP}:${reader.name}`,
    groupId: readerGroupId(model),
    slot: index + 1,
    slotLabel: `R${index + 1}`,
    place: `${reader.name} reader`,
    iccid: reader.iccid,
    rackDown: false,
    readerModel: model,
    readerName: reader.name,
  }
  // A reader without a card is shown as an empty slot (a reader PC/SC no
  // longer knows never gets here: `applyReaderEvent` removes it). A card that
  // is present but whose ICCID could not be read is not empty: it stays an
  // unlinked card with the hint to reinsert it.
  if (reader.status !== 'PRESENT' && !reader.iccid && !reader.card_number) {
    return { ...base, status: 'empty', iccid: '', number: '', name: reader.name }
  }
  if (!reader.card_number) {
    return { ...base, status: 'unlinked', number: '', name: '' }
  }
  const card = cards[reader.card_number]
  return {
    ...base,
    ...sessionState(true, reader.online, reader.authentication, reader.problem),
    number: reader.card_number,
    name: card?.name ?? '',
    card,
  }
}

/** Short text of a slot fault, for the row and the tile. */
export function faultShort(reason: string): string {
  return reason === SLOT_FAULT.rackError ? 'card error' : 'identification failed'
}

/** What went wrong in a slot, in a sentence fragment for the opened row. */
export function faultDetail(reason: string): string {
  switch (reason) {
    case SLOT_FAULT.rackError:
      return 'the rack reports the card in this slot in error'
    case SLOT_FAULT.unexpectedReply:
      return 'the reader of the slot answered with an unexpected reply'
    case SLOT_FAULT.noReply:
    case SLOT_FAULT.serialQueueTimeout:
      return 'the reader of the slot did not answer'
    case SLOT_FAULT.truncated:
      return 'the reply of the reader was cut off'
    default:
      return 'the card in this slot could not be read'
  }
}

/** Short text of why the server does not serve a card, for the row and the tile. */
export function unservedShort(reason: string): string {
  switch (reason) {
    case UNSERVED.unconfirmed:
      return 'waiting for the server'
    case UNSERVED.notRegistered:
      return 'not created on the server'
    case UNSERVED.wrongDeviceType:
      return 'wrong device type on the server'
    default:
      return 'not served by the server'
  }
}

/** What is wrong on the server side and what to do about it, for the opened row. */
export function unservedDetail(reason: string): string {
  switch (reason) {
    case UNSERVED.unconfirmed:
      return 'The server has not confirmed this card yet.'
    case UNSERVED.notRegistered:
      return "There is no device for this card on the server. Create a device of the 'Tacho Bridge Card' type with the card number as its ident; the app asks the server again every few minutes."
    case UNSERVED.wrongDeviceType:
      return "The device of this card on the server has another device type. It must be 'Tacho Bridge Card'; the app asks the server again every few minutes."
    default:
      return 'The server does not serve this card. Check its device on the server.'
  }
}

function rackEntries(rack: RackState, cards: Record<string, SmartCard>): CardEntry[] {
  const groupId = rackGroupId(rack)
  // Slots in error, with their reasons. Only a connected rack has a live
  // table; a disconnected one keeps its card rows, nothing more.
  const faults = new Map<number, string>()
  if (rack.connected && rack.slots) {
    for (const slot of rack.slots.states.error) faults.set(slot, '')
    for (const e of rack.slots.errors) if (faults.has(e.slot)) faults.set(e.slot, e.reason)
  }
  const base = (slot: number, iccid: string) => {
    const slotLabel = String(slot).padStart(3, '0')
    return {
      key: `${groupId}:${slot}`,
      groupId,
      slot,
      slotLabel,
      place: `${rack.name}, slot ${slotLabel}`,
      iccid,
      rackDown: !rack.connected,
      fault: faults.get(slot),
    }
  }
  const rows: CardEntry[] = rack.cards.map((rc): CardEntry => {
    const b = base(rc.slot, rc.iccid ?? '')
    if (!rc.card_number) {
      return { ...b, status: 'unlinked', number: '', name: '' }
    }
    const card = cards[rc.card_number]
    return {
      ...b,
      ...sessionState(rack.connected, rc.online, rc.authentication, rc.problem),
      number: rc.card_number,
      // The live config wins over the name the rack snapshot carried.
      name: card?.name ?? rc.name ?? '',
      card,
    }
  })
  // A slot in error without an identified card still gets a row: the card is
  // physically there, and the operator has to find and fix it.
  const taken = new Set(rows.map((e) => e.slot))
  for (const slot of faults.keys()) {
    if (!taken.has(slot)) rows.push({ ...base(slot, ''), status: 'error', number: '', name: '' })
  }
  return rows.sort((a, b) => a.slot - b.slot)
}

/** Class of one cell of the slot map: every class of the slot table but the addressing gaps. */
export type SlotClass = Exclude<keyof RackSlotStates, 'absent'>

const CELL_CLASSES = SLOT_CLASSES.filter((c): c is SlotClass => c !== 'absent')

export interface SlotCell {
  slot: number
  cls: SlotClass
  /** Session state of a discovered card, from the card rows of the group. */
  status?: CardStatus | undefined
  /** Tooltip: slot, state, card. */
  title: string
}

/** Slots of a rack per what the operator can do with them. */
interface SlotCounts {
  total: number
  /** Slots holding a card, in any state (cards in error included). */
  used: number
  /** Working readers without a card: a card can go here. */
  free: number
  /** Empty readers that do not answer the rack. */
  faulty: number
  /** Cards in error, a part of `used`. */
  error: number
}

/** "20 slots · 3 used · 16 free", plus the faulty readers and cards in error when there are any. */
function countsLine(c: SlotCounts): string {
  const parts = [plural(c.total, 'slot'), `${c.used} used`, `${c.free} free`]
  if (c.faulty) parts.push(`${c.faulty} faulty`)
  if (c.error) parts.push(plural(c.error, 'error'))
  return parts.join(' · ')
}

const SLOT_CLASS_TEXT: Record<SlotClass, string> = {
  free: 'free',
  faulty: 'empty reader, not answering',
  card: 'unknown / not identified',
  discovered: 'card',
  error: 'card in error',
}

const SESSION_TEXT: Partial<Record<CardStatus, string>> = {
  active: 'authenticating',
  online: 'online',
  offline: 'offline',
  unlinked: 'unknown / not identified',
}

/**
 * The cells of the slot map of a rack, in address order. The addressing gaps
 * the backend marks `absent` (between DIP-set blocks, e.g. 21..30 when a block
 * starts at 31) get no cell, nor does an address the table does not classify.
 * Discovered cards carry the session state of their card row, so the map and
 * the list never disagree.
 */
export function slotMapCells(rack: RackState, entries: CardEntry[]): SlotCell[] {
  const table = rack.slots
  if (!table) return []
  const cls = new Map<number, SlotClass>()
  for (const c of CELL_CLASSES) for (const slot of table.states[c]) cls.set(slot, c)
  const absent = new Set(table.states.absent)
  const bySlot = new Map(entries.map((e) => [e.slot, e]))

  const cells: SlotCell[] = []
  for (let slot = 1; slot <= table.hi; slot++) {
    const c = cls.get(slot)
    // an address the table does not classify is a gap too: a class this code
    // does not know must not get a cell
    if (absent.has(slot) || c === undefined) continue
    const entry = c === 'discovered' || c === 'error' ? bySlot.get(slot) : undefined
    const status = c === 'discovered' ? entry?.status : undefined
    const parts = [`Slot ${slot}`, SLOT_CLASS_TEXT[c]]
    if (c === 'error' && entry?.fault !== undefined) parts.push(faultDetail(entry.fault))
    if (entry) {
      if (entry.number) parts.push(entry.name ? `${entry.number} (${entry.name})` : entry.number)
      const text = status ? SESSION_TEXT[status] : undefined
      if (text) parts.push(text)
    }
    cells.push({ slot, cls: c, status, title: parts.join(' · ') })
  }
  return cells
}

/**
 * "26 slots · 3 used · 20 free · 3 faulty · 1 error" for the rack header; ''
 * without a table. The table counts every empty reader as free; here the
 * faulty ones are told apart, since a card cannot be put to work there.
 */
export function slotsLine(rack: RackState): string {
  const t = rack.slots
  if (!t) return ''
  const faulty = t.states.faulty.length
  return countsLine({
    total: t.total,
    used: t.occupied,
    free: Math.max(0, t.free - faulty),
    faulty,
    error: t.states.error.length,
  })
}

export function rackGroupId(rack: RackState): string {
  // Prefixed so a rack id can never collide with the fixed group ids.
  return `rack:${rack.id}`
}

/**
 * Builds the location groups: USB reader models first, then every rack, then the
 * configured cards that are not inserted anywhere (only when there are any).
 */
export function buildGroups(
  readers: Reader[],
  racks: RackState[],
  cards: Record<string, SmartCard>,
): CardGroup[] {
  const readerRows = readers.map((r, i) => readerEntry(r, i, cards))
  const readerGroups = new Map<string, CardGroup>()
  for (const entry of readerRows) {
    let group = readerGroups.get(entry.groupId)
    if (!group) {
      group = {
        id: entry.groupId,
        kind: 'reader',
        title: 'USB Readers',
        label: `USB · ${entry.readerModel!}`,
        subtitle: '',
        down: false,
        entries: [],
      }
      readerGroups.set(entry.groupId, group)
    }
    group.entries.push(entry)
  }
  const groups = [...readerGroups.values()].sort((a, b) => a.label.localeCompare(b.label))
  for (const group of groups) {
    const withCard = group.entries.filter((e) => e.status !== 'empty').length
    group.subtitle = `${plural(group.entries.length, 'reader')} · ${withCard} with a card`
  }
  if (!groups.length) {
    groups.push({
      id: READERS_GROUP,
      kind: 'reader',
      title: 'USB Readers',
      label: 'USB readers',
      subtitle: 'no readers connected',
      down: false,
      entries: readerRows,
    })
  }

  const nameCount = new Map<string, number>()
  for (const rack of racks) nameCount.set(rack.name, (nameCount.get(rack.name) ?? 0) + 1)
  for (const rack of racks) {
    const subtitle = [
      rack.serial ? `SN ${rack.serial}` : '',
      rack.connected ? 'connected' : 'disconnected',
    ]
      .filter(Boolean)
      .join(' · ')
    groups.push({
      id: rackGroupId(rack),
      kind: 'rack',
      title: rack.name,
      label:
        (nameCount.get(rack.name) ?? 0) > 1
          ? `${rack.name} · ${rack.serial || rack.id}`
          : rack.name,
      subtitle,
      down: !rack.connected,
      entries: rackEntries(rack, cards),
      rack,
    })
  }

  const inserted = new Set<string>()
  for (const g of groups) for (const e of g.entries) if (e.number) inserted.add(e.number)
  const absent = Object.keys(cards)
    .filter((number) => !inserted.has(number))
    .sort((a, b) => (cards[a]?.name || a).localeCompare(cards[b]?.name || b))
    .map((number, i): CardEntry => ({
      key: `${NOT_INSERTED_GROUP}:${number}`,
      groupId: NOT_INSERTED_GROUP,
      slot: i + 1,
      slotLabel: '—',
      place: 'Not inserted',
      status: 'absent',
      iccid: cards[number]?.iccid ?? '',
      number,
      name: cards[number]?.name ?? '',
      card: cards[number],
      rackDown: false,
    }))
  if (absent.length) {
    groups.push({
      id: NOT_INSERTED_GROUP,
      kind: 'none',
      title: 'Not inserted',
      label: 'Not inserted',
      subtitle: 'configured, not in a reader or rack',
      down: false,
      entries: absent,
    })
  }
  return groups
}

/** Whole days until expiry (negative once expired), or null without a date. */
export function daysToExpiry(entry: CardEntry, now: number): number | null {
  const expire = entry.card?.expire
  if (!expire) return null
  return Math.floor((expire * 1000 - now) / DAY_MS)
}

/**
 * The number the card itself reports, when it is not the number it is
 * configured under: the server then takes the card for another one.
 * Undefined while the two agree or the card has not been read yet.
 */
export function mismatchedNumber(entry: CardEntry): string | undefined {
  const onCard = entry.card?.number_on_card
  if (!onCard || !entry.number) return undefined
  return onCard.toUpperCase() === entry.number.toUpperCase() ? undefined : onCard
}

/**
 * The card needs a look: its slot is in error, the server refuses to serve
 * it, it reports another card number than it is configured under, it is
 * expired or expires soon, or its last authentication failed.
 */
export function needsAttention(entry: CardEntry, now: number): boolean {
  if (entry.fault !== undefined) return true
  if (entry.unserved !== undefined && !isAwaitingServer(entry.unserved)) return true
  if (entry.status === 'unlinked' || entry.status === 'empty') return false
  if (mismatchedNumber(entry) !== undefined) return true
  const days = daysToExpiry(entry, now)
  if (days !== null && days <= expiryWarnDays.value) return true
  return entry.card?.last_auth?.[1] === false
}

export function matchesStatus(entry: CardEntry, filter: StatusFilter, now: number): boolean {
  if (filter === 'all') return true
  if (entry.status === 'empty') return false
  if (filter === 'attention') return needsAttention(entry, now)
  // An authenticating card keeps its session, so it stays among the online ones.
  if (filter === 'online') return entry.status === 'online' || entry.status === 'active'
  return entry.status === filter
}

/** Case-insensitive substring search; `query` is expected lowercased. */
export function matchesSearch(entry: CardEntry, query: string): boolean {
  if (!query) return true
  if (entry.status === 'empty') return false
  const hay = [
    entry.name,
    entry.number,
    entry.iccid,
    entry.card?.company_name ?? '',
    entry.place,
    entry.slotLabel,
    entry.readerModel ?? '',
    entry.readerName ?? '',
  ]
    .join(' ')
    .toLowerCase()
  return hay.includes(query)
}

function title(entry: CardEntry): string {
  return entry.name || entry.number
}

/** Comparators for the sort selector; rows without the value sort last. */
export const SORTERS: Record<SortKey, (a: CardEntry, b: CardEntry) => number> = {
  slot: (a, b) => a.slot - b.slot,
  name: (a, b) => {
    const ta = title(a)
    const tb = title(b)
    if (!ta || !tb) return ta ? -1 : tb ? 1 : a.slot - b.slot
    return ta.localeCompare(tb)
  },
  exp: (a, b) => (a.card?.expire || Infinity) - (b.card?.expire || Infinity) || a.slot - b.slot,
  auth: (a, b) =>
    (b.card?.last_auth?.[0] ?? -Infinity) - (a.card?.last_auth?.[0] ?? -Infinity) ||
    a.slot - b.slot,
}

/** "5 min ago", "3 h ago", "2 d ago". */
export function formatAgo(unixTs: number, now: number): string {
  const mins = Math.max(0, Math.floor((now - unixTs * 1000) / 60_000))
  if (mins < 1) return 'just now'
  if (mins < 60) return `${mins} min ago`
  if (mins < 1440) return `${Math.floor(mins / 60)} h ago`
  return `${Math.floor(mins / 1440)} d ago`
}

export type Tone = 'muted' | 'active' | 'warn' | 'danger'

export interface ToneText {
  text: string
  tone: Tone
}

/** The right-hand top line of a collapsed row: session / last authentication. */
export function authLine(entry: CardEntry, now: number): ToneText {
  if (entry.status === 'empty') return { text: '', tone: 'muted' }
  if (entry.rackDown) return { text: 'rack disconnected', tone: 'danger' }
  if (entry.status === 'active') return { text: 'authenticating…', tone: 'active' }
  if (entry.fault !== undefined) return { text: faultShort(entry.fault), tone: 'danger' }
  // Ahead of the server's refusal: a wrong number is what the server refuses.
  if (mismatchedNumber(entry) !== undefined) return { text: 'wrong card number', tone: 'danger' }
  if (entry.unserved !== undefined)
    return {
      text: unservedShort(entry.unserved),
      tone: isAwaitingServer(entry.unserved) ? 'muted' : 'danger',
    }
  if (entry.status === 'unlinked') return { text: 'not in configuration', tone: 'muted' }
  const last = entry.card?.last_auth
  if (!last) return { text: 'no auth yet', tone: 'muted' }
  if (entry.status === 'offline') return { text: 'no session', tone: 'muted' }
  const ago = formatAgo(last[0], now)
  if (entry.status === 'absent')
    return { text: `last auth ${ago}`, tone: last[1] ? 'muted' : 'danger' }
  return last[1]
    ? { text: `auth ${ago}`, tone: 'muted' }
    : { text: `auth failed · ${ago}`, tone: 'danger' }
}

/** The right-hand bottom line of a collapsed row: card expiry. */
export function expiryLine(entry: CardEntry, now: number): ToneText {
  const days = daysToExpiry(entry, now)
  if (days === null || entry.status === 'unlinked' || entry.status === 'error')
    return { text: '', tone: 'muted' }
  const date = formatExpire(entry.card?.expire)
  if (days < 0) return { text: `expired ${date}`, tone: 'danger' }
  if (days <= expiryWarnDays.value) return { text: `expires in ${days} d`, tone: 'warn' }
  return { text: `exp ${date}`, tone: 'muted' }
}

/**
 * The single status line of a tile: an urgent expiry wins over the session
 * line, since a tile has no room for both, unless the session line reports
 * something worse than an upcoming expiry (a failed auth, a disconnected rack).
 */
export function tileLine(entry: CardEntry, now: number): ToneText {
  if (entry.status === 'empty') return { text: 'empty reader', tone: 'muted' }
  if (entry.status === 'error') return authLine(entry, now)
  if (entry.status === 'unlinked' && entry.fault === undefined) {
    return { text: entry.iccid ? 'not configured · click to link' : 'ICCID not read', tone: 'warn' }
  }
  const session = authLine(entry, now)
  const days = daysToExpiry(entry, now)
  if (days !== null && days <= expiryWarnDays.value) {
    const expiry = expiryLine(entry, now)
    if (expiry.tone === 'danger' || session.tone !== 'danger') return expiry
  }
  return session
}

/** How cards are drawn inside a group. */
export type CardView = 'list' | 'tiles' | 'mini'

export const CARD_VIEWS: readonly CardView[] = ['list', 'tiles', 'mini']

/** Default window width, as set in tauri.conf.json. */
export const BASE_WINDOW_WIDTH = 620

/**
 * Window width (px) above which the window counts as stretched: more than 15%
 * wider than the default.
 */
export const WIDE_WINDOW_AT = Math.round(BASE_WINDOW_WIDTH * 1.15)

/**
 * The view chosen for a normal and for a stretched window, remembered
 * separately: stretching the window switches to medium tiles until the user
 * picks another view there, narrowing it brings the list back.
 */
export interface ViewPrefs {
  narrow: CardView
  wide: CardView
}

export const DEFAULT_VIEW_PREFS: ViewPrefs = { narrow: 'list', wide: 'tiles' }

export function viewSlot(windowWidth: number): keyof ViewPrefs {
  return windowWidth > WIDE_WINDOW_AT ? 'wide' : 'narrow'
}

/**
 * How far below WIDE_WINDOW_AT a stretched window must shrink before the
 * normal view comes back. Without this band a window edge resting on the
 * threshold flips between tiles and list on every pixel of hand jitter, and
 * the two layouts differ enough that the content visibly jumps each time.
 */
export const VIEW_SWITCH_BAND = 24

/** The next view slot for `windowWidth`, with hysteresis around the threshold. */
export function nextViewSlot(current: keyof ViewPrefs, windowWidth: number): keyof ViewPrefs {
  if (current === 'wide') return windowWidth < WIDE_WINDOW_AT - VIEW_SWITCH_BAND ? 'narrow' : 'wide'
  return viewSlot(windowWidth)
}

/** Reads stored prefs, falling back per field on anything unexpected. */
export function parseViewPrefs(raw: string | null): ViewPrefs {
  let parsed: unknown
  try {
    parsed = raw ? JSON.parse(raw) : null
  } catch {
    parsed = null
  }
  const p = parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : {}
  const pick = (v: unknown, fallback: CardView): CardView =>
    CARD_VIEWS.includes(v as CardView) ? (v as CardView) : fallback
  return {
    narrow: pick(p.narrow, DEFAULT_VIEW_PREFS.narrow),
    wide: pick(p.wide, DEFAULT_VIEW_PREFS.wide),
  }
}

/** Reads the stored fold state of the groups, dropping anything unexpected. */
export function parseOpenGroups(raw: string | null): Record<string, boolean> {
  let parsed: unknown
  try {
    parsed = raw ? JSON.parse(raw) : null
  } catch {
    parsed = null
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
  return Object.fromEntries(
    Object.entries(parsed).filter((kv): kv is [string, boolean] => typeof kv[1] === 'boolean'),
  )
}

/**
 * Whether a group is shown expanded: the saved choice, else readers and racks
 * expanded and the not-inserted list folded. A reader model group without a
 * choice of its own takes the one saved for the group of no readers.
 */
export function isGroupOpen(saved: Record<string, boolean>, id: string): boolean {
  return (
    saved[id] ??
    (id.startsWith(`${READERS_GROUP}:`) ? saved[READERS_GROUP] : undefined) ??
    id !== NOT_INSERTED_GROUP
  )
}

export interface GroupSummary {
  counts: Record<Exclude<CardStatus, 'empty'>, number>
  /** Cards in the group, not counting empty readers. */
  total: number
  attention: number
}

export function summarize(group: CardGroup, now: number): GroupSummary {
  const counts = { active: 0, online: 0, offline: 0, unlinked: 0, absent: 0, error: 0 }
  let total = 0
  let attention = 0
  for (const e of group.entries) {
    if (e.status === 'empty') continue
    total++
    counts[e.status]++
    if (needsAttention(e, now)) attention++
  }
  return { counts, total, attention }
}

export interface LinkableCard {
  number: string
  card: SmartCard
}

/** Configured cards without an ICCID: the ones an unknown card can be linked to. */
export function linkableCards(cards: Record<string, SmartCard>): LinkableCard[] {
  return Object.entries(cards)
    .filter(([, card]) => !card.iccid)
    .map(([number, card]) => ({ number, card }))
    .sort((a, b) => (a.card.name || a.number).localeCompare(b.card.name || b.number))
}

/**
 * Validates a number typed for a new card. Returns the error text, or '' when
 * the number can be saved.
 */
export function newCardNumberError(number: string, cards: Record<string, SmartCard>): string {
  if (!CARD_NUMBER_REGEXP.test(number)) return 'Card number must be 16 characters (A-Z, 0-9 only)'
  // hasOwnProperty instead of `in`, so prototype names like "constructor"
  // cannot falsely report "already exists".
  if (Object.prototype.hasOwnProperty.call(cards, number)) return 'Card number already exists'
  return ''
}

/**
 * The hint under a new card number field: `emptyHint` until something is
 * typed, then 'Looks good' for a number that can be saved, and nothing while
 * the field shows its error.
 */
export function newCardNumberHint(input: string, error: string, emptyHint: string): string {
  if (!input) return emptyHint
  return error ? '' : 'Looks good'
}
