// How the card list synchronization looks in the header. Pure functions, so
// they are unit tested without mounting the indicator.

import type { CardsSyncChange, CardsSyncStatus } from './models'
import { plural } from './plural'

/** "3 added, 1 removed": what a taken server copy changed, by kind. */
export function changesSummary(changes: CardsSyncChange[]): string {
  return (['added', 'updated', 'removed'] as const)
    .map((kind) => ({ kind, count: changes.filter((card) => card.change === kind).length }))
    .filter(({ count }) => count > 0)
    .map(({ kind, count }) => `${count} ${kind}`)
    .join(', ')
}

/** The synchronization waits for the server, and the wait has not been given up. */
export function isSyncBusy(status: CardsSyncStatus | null, gaveUp: boolean): boolean {
  return (status?.state === 'checking' || status?.state === 'switching') && !gaveUp
}

export interface SyncView {
  icon: string
  tone: 'busy' | 'ok' | 'warn'
  title: string
  detail: string
}

/**
 * How a status looks; null hides the indicator: no status, an idle one, or a
 * wait for the server that was given up (`gaveUp`).
 */
export function syncView(
  status: CardsSyncStatus | null,
  host: string,
  gaveUp: boolean,
): SyncView | null {
  if (!status) return null
  switch (status.state) {
    case 'checking':
    case 'switching':
      if (gaveUp) return null
      return {
        icon: 'mdi-sync',
        tone: 'busy',
        title: 'Synchronizing the card list with the server…',
        detail: '',
      }
    case 'in_sync':
      return {
        icon: 'mdi-cloud-check-outline',
        tone: 'ok',
        title: 'Card list is synchronized',
        detail: `The server keeps the same list: ${plural(status.cards, 'card')}.`,
      }
    case 'taken':
      return {
        icon: 'mdi-cloud-download-outline',
        tone: 'ok',
        title: 'Card list received from the server',
        detail:
          status.changes.length > 0
            ? `${plural(status.cards, 'card')}: ${changesSummary(status.changes)}.`
            : `${plural(status.cards, 'card')}, nothing changed.`,
      }
    case 'sent':
      return {
        icon: 'mdi-cloud-upload-outline',
        tone: 'ok',
        title: 'Card list sent to the server',
        detail: `From this application to the server ${host}: ${plural(status.cards, 'card')}.`,
      }
    case 'conflict':
      return {
        icon: 'mdi-sync-alert',
        tone: 'warn',
        title: 'Card list differs from the server',
        detail: 'The local list stays in use until you choose which one to keep.',
      }
    case 'failed':
      return {
        icon: 'mdi-cloud-alert-outline',
        tone: 'warn',
        title: 'Card list is not synchronized',
        detail: status.message,
      }
    default:
      return null
  }
}
