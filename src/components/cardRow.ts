// Texts of one card row of the board: its title, the facts of its opened
// panel, the cards an unknown card can be linked to. Pure functions, so they
// are unit tested without mounting the row.

import { formatAuthDate, formatCardMeta, formatExpire } from './cardFormatters'
import {
  authLine,
  daysToExpiry,
  expiryLine,
  faultDetail,
  isAwaitingServer,
  unservedDetail,
  EXPIRY_WARN_DAYS,
  type CardEntry,
  type CardStatus,
  type LinkableCard,
  type Tone,
} from './cardBoard'

/** The session badge of a configured card; '' for a row without a session state. */
export function statusLabel(status: CardStatus): string {
  switch (status) {
    case 'active':
      return 'Authenticating'
    case 'online':
      return 'Online'
    case 'offline':
      return 'Offline'
    case 'absent':
      return 'Not inserted'
    default:
      return ''
  }
}

export function rowTitle(entry: CardEntry): string {
  if (entry.status === 'error') return 'Unreadable card'
  if (entry.status === 'unlinked') return 'Unknown card'
  return entry.name.trim() || 'No name'
}

/** The line under the title: what identifies the card, as far as it is known. */
export function rowSub(entry: CardEntry): string {
  if (entry.status === 'empty') return 'no card inserted'
  if (entry.number) return `SN: ${entry.number}`
  if (entry.iccid) return `ICCID: ${entry.iccid}`
  return 'ICCID: not read'
}

/** Tooltip of a tile: everything the collapsed list row shows, in one line. */
export function tileTip(entry: CardEntry, now: number): string {
  return [
    rowTitle(entry),
    rowSub(entry),
    entry.place,
    authLine(entry, now).text,
    expiryLine(entry, now).text,
  ]
    .filter(Boolean)
    .join(' · ')
}

/** What follows the expiry date in the facts: ' · expired', ' · in 5 d', or nothing. */
export function expirySuffix(days: number | null): string {
  if (days === null) return ''
  if (days < 0) return ' · expired'
  return days <= EXPIRY_WARN_DAYS ? ` · in ${days} d` : ''
}

export interface CardFact {
  k: string
  v: string
  tone?: Tone
}

/** The facts of an opened configured card, in display order. */
export function cardFacts(entry: CardEntry, now: number): CardFact[] {
  const card = entry.card
  const days = daysToExpiry(entry, now)
  const last = card?.last_auth
  const out: CardFact[] = [
    { k: 'Card number', v: entry.number },
    {
      k: 'ICCID',
      v: entry.iccid || 'not linked yet',
      ...(entry.iccid ? {} : { tone: 'warn' as const }),
    },
    { k: 'Company', v: card?.company_name || '— (read on first auth)' },
    { k: 'Address', v: card?.company_address || '—' },
    { k: 'Card', v: (card && formatCardMeta(card)) || '—' },
    {
      k: 'Expires',
      v: expiryLine(entry, now).text ? formatExpire(card?.expire) + expirySuffix(days) : '—',
      ...(days !== null && days <= EXPIRY_WARN_DAYS ? { tone: 'danger' as const } : {}),
    },
    {
      k: 'Last auth',
      v: last ? `${formatAuthDate(last[0])} · ${last[1] ? 'success' : 'fail'}` : 'never',
      ...(last && !last[1] ? { tone: 'danger' as const } : {}),
    },
    { k: 'Location', v: entry.place },
  ]
  if (entry.readerModel) {
    out.push({ k: 'Reader model', v: entry.readerModel })
    out.push({ k: 'Reader device', v: entry.readerName || entry.readerModel })
  }
  if (entry.fault !== undefined) {
    out.push({ k: 'Problem', v: faultDetail(entry.fault), tone: 'danger' })
  }
  if (entry.unserved !== undefined) {
    out.push({
      k: 'Server',
      v: unservedDetail(entry.unserved),
      ...(isAwaitingServer(entry.unserved) ? {} : { tone: 'danger' as const }),
    })
  }
  return out
}

/** The question of the remove confirmation; an inserted card also loses its session. */
export function removeText(entry: CardEntry): string {
  return entry.status === 'absent'
    ? `Remove ${entry.number} from the configuration?`
    : `Remove ${entry.number} from the configuration? Its session will be closed.`
}

/** The linkable cards whose name, number or company contains the search text. */
export function filterLinkable(list: LinkableCard[], search: string | null): LinkableCard[] {
  const q = (search ?? '').trim().toLowerCase()
  if (!q) return list
  return list.filter((c) =>
    `${c.card.name ?? ''} ${c.number} ${c.card.company_name ?? ''}`.toLowerCase().includes(q),
  )
}

/**
 * Which card a row shows. Row keys are locations, so the same row can carry
 * another card after a swap in its reader or slot: a configured card is known
 * by its number, an unknown one by its ICCID (an empty slot yields 'i:').
 */
export function cardIdentity(entry: CardEntry): string {
  return entry.number ? `n:${entry.number}` : `i:${entry.iccid}`
}
