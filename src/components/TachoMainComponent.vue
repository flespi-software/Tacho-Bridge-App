<template>
  <CardBoard
    :readers="state.readers"
    :racks="racks"
    :problems="problems"
    :cards="state.cards"
    :save="saveCardNumber"
    :remove="removeCard"
    :unlink="unlinkPhysicalCard"
  />
</template>
<script setup lang="ts">
import CardBoard from './CardBoard.vue'
import type { SmartCard, Reader, RackState, StationProblem } from './models'
import { isCardConfigPayload, isRackStatePayload, isStationProblems } from './models'
import { applyReaderEvent, isCardsSyncPayload, unlinkCard } from './readerEvents'
import { shallowRef, reactive, onMounted, inject } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { emit } from '@tauri-apps/api/event'
import { useTauriListeners, LAYOUT_LISTENERS_READY } from '@/composables/useTauriListeners'
import { notifyError, TOAST_LONG } from '@/composables/notify'

// reactive state for the readers and cards
const state = reactive<{ readers: Reader[]; cards: Record<string, SmartCard> }>({
  readers: [],
  cards: {},
})

// Card rack states, pushed from the backend via `rack-state` as the full list
// keyed by rack id. Empty until the backend reports a rack at least once;
// racks that disconnect stay listed with connected=false. Always replaced
// wholesale, never mutated, so a shallow ref is enough and the payload is not
// deep-proxied on every push.
const racks = shallowRef<RackState[]>([])

// What on this computer keeps readers or a rack port from working; the
// backend sends the whole list whenever it changes.
const problems = shallowRef<StationProblem[]>([])

function handleStationProblems(raw: unknown): void {
  if (!isStationProblems(raw)) {
    console.warn('station-problems: ignoring malformed payload', raw)
    return
  }
  problems.value = raw
}

// Registered Tauri listeners, detached together when the component unmounts.
const { on } = useTauriListeners()
const layoutListenersReady = inject(LAYOUT_LISTENERS_READY, Promise.resolve())

// Events from the backend

function handleCardsSync(raw: unknown): void {
  if (!isCardsSyncPayload(raw)) {
    console.warn('global-cards-sync: ignoring malformed payload', raw)
    return
  }
  applyReaderEvent(state.readers, raw)
}

function handleRackState(raw: unknown): void {
  // The backend always sends the full rack list, so the local one is replaced
  // wholesale — no delta merging.
  if (!Array.isArray(raw) || !raw.every(isRackStatePayload)) {
    console.warn('rack-state: ignoring malformed payload', raw)
    return
  }
  racks.value = raw
}

// Saving and removing cards

const saveCardNumber = async (cardNumber: string, content: SmartCard): Promise<boolean> => {
  // The backend reconnects the affected card itself after a successful save
  // (PCSC rescan + pending rack cards), no explicit sync call is needed here.
  // The local card list is NOT updated here: on success the backend emits
  // `global-card-config-updated`, the single source of truth — an optimistic
  // local write would show a "saved" card that a failed write never persisted.
  try {
    // The command rejects with a human-readable reason (e.g. an ICCID already
    // linked to another card), so the message below can be shown verbatim.
    await invoke('update_card', {
      cardnumber: cardNumber,
      content: content,
    })
    return true
  } catch (error) {
    console.error(`Failed to update card ${cardNumber}:`, error)
    notifyError(`Failed to save card ${cardNumber}`, error, TOAST_LONG)
    return false
  }
}

// Removes a card from the config; resolves to whether it was removed. As with
// a save, the local list is updated by the backend's config event only.
const removeCard = async (cardNumber: string): Promise<boolean> => {
  try {
    await invoke('remove_card', { cardnumber: cardNumber })
    return true
  } catch (error) {
    console.error('Failed to remove card:', error)
    notifyError(`Failed to remove card ${cardNumber}`, error, TOAST_LONG)
    return false
  }
}

// Cuts a card entry loose from its physical card; resolves to whether it was
// done. The entry stays, so the backend's config event carries it without ICCID.
const unlinkPhysicalCard = async (cardNumber: string): Promise<boolean> => {
  try {
    await invoke('unlink_card', { cardnumber: cardNumber })
    return true
  } catch (error) {
    console.error('Failed to unlink card:', error)
    notifyError(`Failed to unlink card ${cardNumber}`, error, TOAST_LONG)
    return false
  }
}

function handleCardConfigUpdated(raw: unknown): void {
  if (!isCardConfigPayload(raw)) {
    console.warn('global-card-config-updated: ignoring malformed payload', raw)
    return
  }

  if (raw.content) {
    state.cards[raw.card_number] = { ...raw.content }
    // An entry without ICCID is no card in a reader: one just unlinked
    // leaves its reader row to the physical card, which is unknown now.
    if (!raw.content.iccid) unlinkCard(state.readers, raw.card_number)
  } else {
    delete state.cards[raw.card_number]
    unlinkCard(state.readers, raw.card_number)
  }
}

onMounted(async () => {
  // Register listeners BEFORE notifying the backend that we're loaded.
  // Otherwise the initial sync burst can race the channel registration and
  // arrive into the void, leaving the UI stuck on stale empty state.
  // In parallel: each registration is an IPC round trip.
  await Promise.all([
    on('global-cards-sync', handleCardsSync),
    on('global-card-config-updated', handleCardConfigUpdated),
    on('rack-state', handleRackState),
    on('station-problems', handleStationProblems),
  ])

  // The layout's listeners too (notifications, server config).
  await layoutListenersReady

  // Now that the listeners are wired, tell the backend it can start
  // emitting initial state. The card map of this mount starts empty: the
  // replay of one event per existing card is what fills it.
  try {
    await emit('frontend-loaded', { message: 'Hello from frontend!' })
  } catch (error) {
    console.error('Error emitting frontend-loaded event:', error)
  }
})
</script>
