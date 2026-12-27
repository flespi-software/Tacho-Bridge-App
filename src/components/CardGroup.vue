<template>
  <!-- One location (USB readers, a rack, or not-inserted cards): a sticky
       header with the group's health at a glance, and its rows below. -->
  <section class="cb-group">
    <div class="cb-group__head" :class="{ 'cb-group__head--open': open }">
      <button type="button" class="cb-group__toggle" :aria-expanded="open" @click="emit('toggle')">
        <q-icon
          name="mdi-chevron-right"
          size="20px"
          class="cb-group__chevron"
          :class="{ 'cb-group__chevron--open': open }"
        />
        <span class="cb-group__icon" :class="iconClass">
          <q-icon :name="icon" size="20px" />
        </span>
        <span class="cb-group__titles">
          <span class="cb-group__titleline">
            <span class="cb-group__title">{{ group.title }}</span>
            <span
              class="cb-group__subtitle"
              :class="[group.down ? 'cb-tone--danger' : noServerTone]"
            >
              {{ noServerText || (scanning ? 'scanning slots…' : group.subtitle) }}
            </span>
          </span>
        </span>
      </button>
      <div class="cb-group__stats">
        <span class="cb-group__count">{{ countLine }}</span>
        <!-- The slot table of a rack: counters here, the slot grid on click.
             Nothing to show while the rack has no table. -->
        <button
          v-if="slotsLineText"
          type="button"
          class="cb-slots-toggle"
          :class="{ 'cb-slots-toggle--open': slotsOpen }"
          :aria-expanded="slotsOpen"
          :aria-label="slotsOpen ? 'Hide the slot map' : 'Show the slot map'"
          :title="slotsOpen ? 'Hide the slot map' : 'Show the slot map'"
          @click="slotsOpen = !slotsOpen"
        >
          <q-icon name="mdi-view-grid-outline" size="14px" />
          <span>{{ slotsLineText }}</span>
          <q-icon name="mdi-chevron-down" size="16px" class="cb-slots-toggle__chevron" />
        </button>
        <span v-if="allGood" class="cb-tone--ok">all good</span>
      </div>
      <span class="cb-segs" aria-hidden="true">
        <span
          v-for="s in segments"
          :key="s.status"
          :class="`cb-seg--${s.status}`"
          :style="{ flexGrow: s.n }"
        />
      </span>
    </div>
    <!-- Indeterminate: the server sends no total, so there is no honest
         percentage to show while the rack is still being enumerated. -->
    <q-linear-progress
      v-if="scanning"
      indeterminate
      size="2px"
      color="primary"
      class="rack-scan-bar"
    />

    <!-- A single wrapping map: cells keep their size and address order. -->
    <div v-if="slotsOpen && slotCells.length" class="cb-slots">
      <div class="cb-slots__grid">
        <!-- Spans keep their status colours instead of the board's button reset. -->
        <span
          v-for="c in slotCells"
          :key="c.slot"
          class="cb-slot"
          :class="[
            `cb-slot--${c.cls}`,
            c.status ? `cb-slot--${c.status}` : '',
            { 'cb-slot--pick': canBlink(c) },
          ]"
          :title="canBlink(c) ? `${c.title} · click to blink it on the rack` : c.title"
          :role="canBlink(c) ? 'button' : undefined"
          :tabindex="canBlink(c) ? 0 : undefined"
          @click="canBlink(c) && (blinkSlot = c.slot)"
          @keydown.enter.prevent="canBlink(c) && (blinkSlot = c.slot)"
          @keydown.space.prevent="canBlink(c) && (blinkSlot = c.slot)"
        >
          {{ c.slot }}
        </span>
      </div>
      <div class="cb-slots__hint">Click a slot to blink it on the rack.</div>
      <div class="cb-slots__legend">
        <span><i class="cb-slot cb-slot--free" /> free</span>
        <span><i class="cb-slot cb-slot--faulty" /> reader not answering</span>
        <span><i class="cb-slot cb-slot--card" /> unknown / not identified</span>
        <span><i class="cb-slot cb-slot--discovered cb-slot--online" /> card online</span>
        <span><i class="cb-slot cb-slot--discovered cb-slot--active" /> authenticating</span>
        <span><i class="cb-slot cb-slot--discovered cb-slot--offline" /> card offline</span>
        <span><i class="cb-slot cb-slot--error" /> error</span>
      </div>
    </div>

    <div v-if="open">
      <!-- In the tile views the rows flow in a grid, and an opened card's
           panel spans the full grid width under its tile (see .cb-tiles). -->
      <div
        v-if="shownRows.length"
        :class="view === 'list' ? undefined : ['cb-tiles', `cb-tiles--${view}`]"
      >
        <CardRow
          v-for="e in shownRows"
          :key="e.key"
          :entry="e"
          :open="openRow === e.key"
          :view="view"
          :now="now"
          :cards="cards"
          :save="save"
          :remove="remove"
          :unlink="unlink"
          :can-blink="canBlinkEntry(group, e)"
          @blink="blinkSlot = e.slot"
          @toggle="emit('row-toggle', e.key)"
          @close="emit('row-close', e.key)"
        />
      </div>
      <div v-if="rows.length === 0" class="cb-group__empty" :class="noServerTone">
        {{ emptyText }}
      </div>
      <button
        v-if="rows.length > shownRows.length"
        type="button"
        class="cb-group__more"
        @click="emit('show-all')"
      >
        Show all {{ rows.length }} cards
      </button>
    </div>
    <SlotBlinkDialog
      v-if="group.rack"
      :rack-id="group.rack.id"
      :rack-name="group.rack.name"
      :slot-number="blinkSlot"
      @close="blinkSlot = null"
    />
  </section>
</template>

<script setup lang="ts">
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import { APP_LINK } from '@/composables/useTauriListeners'
import CardRow from './CardRow.vue'
import SlotBlinkDialog from './SlotBlinkDialog.vue'
import type { SmartCard } from './models'
import {
  slotMapCells,
  slotsLine,
  summarize,
  type CardEntry,
  type CardGroup,
  type CardView,
  type SlotCell,
} from './cardBoard'
import {
  canBlinkEntry,
  canBlinkSlot,
  groupCountLine,
  groupEmptyText,
  groupIcon,
  groupIconClass,
  isAllGood,
  isScanning,
  noServerReason,
  rowsToShow,
  statusSegments,
  type LinkState,
} from './cardGroup'

const props = defineProps<{
  group: CardGroup
  /** Rows matching the filters, sorted. */
  rows: CardEntry[]
  /** How many rows to render before the "Show all" button. */
  limit: number
  view: CardView
  open: boolean
  openRow: string | null
  now: number
  cards: Record<string, SmartCard>
  save: (number: string, data: SmartCard) => Promise<boolean>
  remove: (number: string) => Promise<boolean>
  unlink: (number: string) => Promise<boolean>
}>()

const emit = defineEmits<{
  (e: 'toggle'): void
  (e: 'show-all'): void
  (e: 'row-toggle', key: string): void
  // the row that asked: another row opened meanwhile stays open
  (e: 'row-close', key: string): void
}>()

const shownRows = computed(() => rowsToShow(props.rows, props.limit, props.openRow))
const summary = computed(() => summarize(props.group, props.now))

// The slot grid of a rack is opened per group and survives the parent
// replacing the rack list on every `rack-state` event: the toggle lives here,
// the cells are recomputed from the fresh table.
const slotsOpen = ref(false)

const blinkSlot = ref<number | null>(null)
function canBlink(c: SlotCell): boolean {
  return canBlinkSlot(props.group, c)
}
const slotsLineText = computed(() => (props.group.rack ? slotsLine(props.group.rack) : ''))
const slotCells = computed(() =>
  props.group.rack ? slotMapCells(props.group.rack, props.group.entries) : [],
)

const icon = computed(() => groupIcon(props.group.kind))
const iconClass = computed(() => groupIconClass(props.group))
const segments = computed(() => statusSegments(summary.value))
const countLine = computed(() => groupCountLine(props.group, summary.value))

// The header carries no per-status badges: the status chips on top of the
// list filter by status. It only says so when nothing in the group needs a look.
const allGood = computed(() => isAllGood(props.group, summary.value))

const appLink = inject(APP_LINK, null)
const link = computed<LinkState | null>(() =>
  appLink
    ? {
        connected: appLink.connected.value,
        refused: appLink.refused.value,
        ident: appLink.ident.value,
      }
    : null,
)

const noServerText = computed(() => noServerReason(props.group, link.value))
const noServerTone = computed(() => (noServerText.value ? 'cb-tone--warn' : ''))

/**
 * Silence fallback for the scan indicator. `scan_complete` is the real signal:
 * the backend raises it on the first card set of the server, or when its own
 * first walk over the slots ends (local mode). A server that never sends a
 * card set, or a broker that stays unreachable, would leave the indicator (and
 * suppress the "no cards" message) forever. So the indicator also ends after
 * this long without any progress: no new card reported, no state change. Long
 * enough that a slow slot walk (a few seconds per card) cannot trip it.
 */
const SCAN_SILENCE_TIMEOUT_MS = 30_000

const scanTimedOut = ref(false)
let scanTimer: ReturnType<typeof setTimeout> | undefined

function clearScanTimer() {
  if (scanTimer !== undefined) {
    clearTimeout(scanTimer)
    scanTimer = undefined
  }
}

// Any progress (connect, a new card row, a scan_complete flip) restarts the
// silence window; a finished or disconnected rack needs no timer at all.
// So does the server link coming up or going down: the scan runs through it,
// and a window that ran out while the link was down must not hide the scan
// that starts when it comes up.
//
// The sources are an ARRAY OF GETTERS on purpose: Vue compares each source's
// value element-wise, so the callback runs only when one of the values
// actually changes. A single getter returning a tuple would produce a fresh
// array each run (compared with Object.is → always different), and since the
// parent replaces the whole rack list on every `rack-state` event, the timer
// would then restart on every emit from ANY rack — keeping the fallback from
// ever firing exactly where it is needed (a server that never sends a card
// set, with any card actively exchanging).
watch(
  [
    () => props.group.rack?.connected,
    () => props.group.rack?.scan_complete,
    () => props.group.rack?.cards.length,
    () => appLink?.connected.value,
  ],
  ([connected, scanComplete]) => {
    clearScanTimer()
    scanTimedOut.value = false
    if (connected && !scanComplete) {
      scanTimer = setTimeout(() => {
        scanTimedOut.value = true
      }, SCAN_SILENCE_TIMEOUT_MS)
    }
  },
  { immediate: true },
)

onUnmounted(clearScanTimer)

const scanning = computed(() => isScanning(props.group, scanTimedOut.value, noServerText.value))
const emptyText = computed(() => groupEmptyText(props.group, link.value, scanning.value))
</script>
