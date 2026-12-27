// Header and body texts of one group of the card board (USB readers, a rack,
// the not-inserted cards). Pure functions, so they are unit tested without
// mounting the group.

import type {
  CardEntry,
  CardGroup,
  CardStatus,
  GroupKind,
  GroupSummary,
  SlotCell,
} from './cardBoard'
import { plural } from './plural'

/** The app connection as a group sees it. */
export interface LinkState {
  connected: boolean
  /** The server refuses the connection: no device for the ident, or the credentials. */
  refused: boolean
  ident: string
}

/**
 * The rows a group renders: the first `limit`, stretched to include the
 * opened one. An opened card stays rendered past the limit, or a limit that
 * shrinks with the window would drop its half-typed name or pending remove
 * confirmation.
 */
export function rowsToShow(rows: CardEntry[], limit: number, openRow: string | null): CardEntry[] {
  const openAt = openRow ? rows.findIndex((e) => e.key === openRow) : -1
  return rows.slice(0, Math.max(limit, openAt + 1))
}

/**
 * Whether a slot can be blinked on the rack to find it there: any working
 * reader of a connected rack, except one whose card is authenticating right
 * now (the indicator writes must not slip into its session).
 */
export function canBlinkSlot(group: CardGroup, cell: SlotCell): boolean {
  return !group.down && cell.cls !== 'faulty' && cell.status !== 'active'
}

/**
 * Whether the slot of a card row can be blinked: a card that sits in a slot
 * of a connected rack and is not authenticating right now. The row offers
 * what the slot map does, without looking the slot number up there.
 */
export function canBlinkEntry(group: CardGroup, entry: CardEntry): boolean {
  return group.kind === 'rack' && !!group.rack && !group.down && entry.status !== 'active'
}

export function groupIcon(kind: GroupKind): string {
  return kind === 'rack'
    ? 'mdi-server-network'
    : kind === 'reader'
      ? 'mdi-usb-port'
      : 'mdi-card-bulleted-off-outline'
}

export function groupIconClass(group: CardGroup): string {
  return group.kind === 'none'
    ? 'cb-tone--icon'
    : group.down
      ? 'cb-tone--danger'
      : group.kind === 'rack'
        ? 'cb-tone--active'
        : 'cb-tone--ok'
}

export interface StatusSegment {
  status: Exclude<CardStatus, 'empty'>
  n: number
}

/** The statuses present in a group with their counts, in the order of the header bar. */
export function statusSegments(summary: GroupSummary): StatusSegment[] {
  const c = summary.counts
  return (
    [
      { status: 'active', n: c.active },
      { status: 'online', n: c.online },
      { status: 'unlinked', n: c.unlinked },
      { status: 'error', n: c.error },
      { status: 'offline', n: c.offline },
      { status: 'absent', n: c.absent },
    ] as const
  ).filter((s) => s.n > 0)
}

/** "2 / 5 online" for a rack, "2 online" for readers, "5 cards" for the not-inserted list. */
export function groupCountLine(group: CardGroup, summary: GroupSummary): string {
  const { counts, total } = summary
  const online = counts.online + counts.active
  if (group.kind === 'none') return plural(total, 'card')
  if (group.kind === 'reader') return `${online} online`
  return `${online} / ${total} online`
}

/** Nothing in the group needs a look: every card of a connected location is online. */
export function isAllGood(group: CardGroup, summary: GroupSummary): boolean {
  return (
    summary.attention === 0 &&
    summary.counts.unlinked === 0 &&
    summary.counts.offline === 0 &&
    !group.down &&
    group.kind !== 'none' &&
    summary.total > 0
  )
}

/**
 * Why a connected rack is not being scanned: the scan is driven through the
 * app connection, so without it nothing will come. Empty once the rack has
 * been scanned (a later connection loss keeps what is known), for any other
 * group, and without a link state.
 */
export function noServerReason(group: CardGroup, link: LinkState | null): string {
  const rack = group.rack
  if (!link || !rack?.connected || rack.scan_complete || link.connected) return ''
  return link.refused
    ? `no 'Tacho Bridge App' device with the ident ${link.ident} on the server`
    : 'waiting for the server connection'
}

/**
 * The rack is still being enumerated: connected, the scan not reported as
 * finished, the silence fallback (`timedOut`) not fired, and the server link
 * (`noServer` is the reason it is missing) there to drive it.
 */
export function isScanning(group: CardGroup, timedOut: boolean, noServer: string): boolean {
  return !!group.rack?.connected && !group.rack.scan_complete && !timedOut && !noServer
}

/** What a group without rows to show says instead. */
export function groupEmptyText(
  group: CardGroup,
  link: LinkState | null,
  scanning: boolean,
): string {
  if (group.entries.length) return 'No cards in this group match the filter'
  if (group.kind === 'reader') return 'No connected smart card readers'
  if (group.kind === 'rack') {
    if (group.down) return 'Rack disconnected'
    const noServer = noServerReason(group, link)
    if (noServer && link?.refused) {
      return `Create a device of the 'Tacho Bridge App' type with the ident ${link.ident} on the server: the rack is scanned and the cards are synchronized right after.`
    }
    if (noServer) return `Cards are not identified yet: ${noServer}`
    return scanning ? 'Scanning rack slots…' : 'No cards in the rack'
  }
  return 'No cards'
}
