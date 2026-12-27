// The latest authentications of a card, as its opened row lists them. The
// backend keeps them as one line of text each (`<unix time> ok`,
// `<unix time> fail <reason>`), oldest first. Pure functions, unit tested.

import { formatAuthDate } from './cardFormatters'
import type { SmartCard } from './models'

export interface AuthRecord {
  /** Unix time the session ended, seconds. */
  at: number
  ok: boolean
  /** Short code of what failed; '' when none was recorded or it succeeded. */
  why: string
}

/** One record of the history; null for a line that is not one. */
export function parseAuthRecord(line: unknown): AuthRecord | null {
  if (typeof line !== 'string') return null
  const [at, outcome, why] = line.trim().split(/\s+/)
  if (!at || !/^\d+$/.test(at) || (outcome !== 'ok' && outcome !== 'fail')) return null
  const ok = outcome === 'ok'
  return { at: Number(at), ok, why: ok ? '' : (why ?? '') }
}

/** The history of a card, newest first; lines that cannot be read are left out. */
export function authHistory(card: Pick<SmartCard, 'auth_log'> | undefined): AuthRecord[] {
  const log = card?.auth_log
  if (!Array.isArray(log)) return []
  return log
    .map(parseAuthRecord)
    .filter((record): record is AuthRecord => record !== null)
    .sort((a, b) => b.at - a.at)
}

/** What a failure code means, in a few words. */
export function authFailureText(why: string): string {
  switch (why) {
    case '':
      return 'failed'
    case 'no_card_reply':
      return 'the card did not answer a command'
    case 'card_reset_failed':
      return 'the card could not be reset after the session'
    case 'not_finished':
      return 'the session was never finished by the server'
    case 'no_reply':
    case 'serial_queue_timeout':
      return 'the rack did not answer'
    case 'truncated':
      return 'the reply of the rack was cut off'
    case 'write_failed':
      return 'the command could not be sent to the rack'
    case 'card_busy':
      return 'the card was busy with another session'
    default:
      // A code this version has no words for: shown as it is, readable.
      return why.replace(/_/g, ' ')
  }
}

export interface AuthHistoryLine {
  key: string
  when: string
  ok: boolean
  text: string
}

/** The lines of the history list: when, and how it ended. */
export function authHistoryLines(card: Pick<SmartCard, 'auth_log'> | undefined): AuthHistoryLine[] {
  return authHistory(card).map((record, index) => ({
    key: `${record.at}:${index}`,
    when: formatAuthDate(record.at),
    ok: record.ok,
    text: record.ok ? 'success' : authFailureText(record.why),
  }))
}

/** "8 of the last 10 succeeded"; '' for a history too short to say anything. */
export function authHistorySummary(card: Pick<SmartCard, 'auth_log'> | undefined): string {
  const history = authHistory(card)
  if (history.length < 2) return ''
  const ok = history.filter((record) => record.ok).length
  return `${ok} of the last ${history.length} succeeded`
}
