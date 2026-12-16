<template>
  <q-btn
    v-if="view"
    flat
    round
    dense
    size="sm"
    class="sync-indicator"
    :class="`sync-indicator--${view.tone}`"
    aria-label="Card list synchronization"
  >
    <q-icon :name="view.icon" size="18px" :class="{ 'sync-indicator__spin': busy }" />
    <q-tooltip v-if="!menuOpen">{{ view.title }}</q-tooltip>
    <q-menu v-model="menuOpen" anchor="bottom right" self="top right" :offset="[0, 8]">
      <div class="sync-panel">
        <div class="sync-panel__title">{{ view.title }}</div>
        <q-linear-progress v-if="busy" indeterminate color="primary" rounded class="q-mt-sm" />
        <div v-if="view.detail" class="sync-panel__detail">{{ view.detail }}</div>
        <q-btn
          v-if="changes.length > 0"
          v-close-popup
          flat
          dense
          no-caps
          color="primary"
          label="Show the list"
          class="q-mt-sm"
          @click="openList"
        />
      </div>
    </q-menu>
    <q-dialog v-model="listOpen" @hide="waiting = false">
      <q-card style="width: 460px; max-width: 95vw">
        <q-card-section class="row items-center q-pb-sm">
          <q-icon
            :name="waiting ? 'mdi-cloud-sync-outline' : 'mdi-cloud-download-outline'"
            size="28px"
            :color="waiting ? 'primary' : 'positive'"
            class="q-mr-sm"
          />
          <div class="text-h6">{{ waiting ? 'Synchronization' : 'Card list synchronized' }}</div>
        </q-card-section>
        <q-separator />
        <q-card-section v-if="waiting" class="q-pt-md q-pb-md">
          <div class="text-body2 text-grey-7">
            Reading the card list from the server <b class="sync-host">{{ host }}</b>…
          </div>
          <q-linear-progress indeterminate color="primary" rounded class="q-mt-md" />
        </q-card-section>
        <q-card-section v-else class="q-pt-md q-pb-sm">
          <div class="text-body2 text-grey-7">
            From the server <b class="sync-host">{{ host }}</b> to this application:
            {{ changesText }}.
          </div>
          <div ref="listElement" class="sync-list">
            <transition-group name="sync-row">
              <div v-for="card in shown" :key="card.number" class="sync-row">
                <q-icon
                  :name="CHANGE_VIEW[card.change].icon"
                  size="14px"
                  :class="`sync-row__icon--${card.change}`"
                />
                <div class="sync-row__text">
                  <div class="sync-row__name">{{ card.name || 'Unnamed card' }}</div>
                  <div class="sync-row__number">{{ card.number }}</div>
                </div>
                <div class="sync-row__change">{{ CHANGE_VIEW[card.change].label }}</div>
              </div>
            </transition-group>
          </div>
        </q-card-section>
        <q-card-actions align="right" class="q-px-md q-pb-md">
          <q-btn v-close-popup unelevated rounded label="OK" color="primary" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </q-btn>
</template>

<script setup lang="ts">
import { computed, inject, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { APP_LINK } from '@/composables/useTauriListeners'
import type { CardsSyncChange, CardsSyncStatus } from './models'

defineOptions({ name: 'CardsSyncIndicator' })

const props = defineProps<{ status: CardsSyncStatus | null; host: string }>()

/** A server without the synchronization never answers: stop waiting for it. */
const CHECKING_TIMEOUT_MS = 10_000
/** Pause between two cards appearing in the list. */
const REVEAL_STEP_MS = 90

const CHANGE_VIEW: Record<CardsSyncChange['change'], { icon: string; label: string }> = {
  added: { icon: 'mdi-check', label: 'added' },
  updated: { icon: 'mdi-check', label: 'updated' },
  removed: { icon: 'mdi-minus-circle-outline', label: 'removed' },
}

const menuOpen = ref(false)
const gaveUp = ref(false)
const listOpen = ref(false)
/**
 * The dialog is up ahead of the answer: the ident or the server was just
 * changed, and the list of the new one is being read.
 */
const waiting = ref(false)
/** The changed cards shown so far: they come in one by one. */
const shown = ref<CardsSyncChange[]>([])
const listElement = ref<HTMLElement | null>(null)
const appLink = inject(APP_LINK, null)
let checkingTimer: ReturnType<typeof setTimeout> | null = null
let waitTimer: ReturnType<typeof setTimeout> | null = null
let revealTimer: ReturnType<typeof setInterval> | null = null

const changes = computed(() => (props.status?.state === 'taken' ? props.status.changes : []))
const busy = computed(
  () =>
    (props.status?.state === 'checking' || props.status?.state === 'switching') && !gaveUp.value,
)

/** "3 added, 1 removed": what the taken copy changed, by kind. */
const changesText = computed(() =>
  (['added', 'updated', 'removed'] as const)
    .map((kind) => ({ kind, count: changes.value.filter((card) => card.change === kind).length }))
    .filter(({ count }) => count > 0)
    .map(({ kind, count }) => `${count} ${kind}`)
    .join(', '),
)

function cardsText(count: number): string {
  return `${count} card${count === 1 ? '' : 's'}`
}

/** How the current status looks; null hides the indicator. */
const view = computed(() => {
  const status = props.status
  if (!status) return null
  switch (status.state) {
    case 'checking':
    case 'switching':
      if (gaveUp.value) return null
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
        detail: `The server keeps the same list: ${cardsText(status.cards)}.`,
      }
    case 'taken':
      return {
        icon: 'mdi-cloud-download-outline',
        tone: 'ok',
        title: 'Card list received from the server',
        detail:
          status.changes.length > 0
            ? `${cardsText(status.cards)}: ${changesText.value}.`
            : `${cardsText(status.cards)}, nothing changed.`,
      }
    case 'sent':
      return {
        icon: 'mdi-cloud-upload-outline',
        tone: 'ok',
        title: 'Card list sent to the server',
        detail: `From this application to the server ${props.host}: ${cardsText(status.cards)}.`,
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
})

function stopTimers(): void {
  if (checkingTimer) clearTimeout(checkingTimer)
  checkingTimer = null
}

function stopReveal(): void {
  if (revealTimer) clearInterval(revealTimer)
  revealTimer = null
}

/**
 * Ends the wait for the list of a new ident or server; `keepOpen` when the
 * dialog goes on to show what came.
 */
function endWaiting(keepOpen: boolean): void {
  if (waitTimer) clearTimeout(waitTimer)
  waitTimer = null
  if (waiting.value && !keepOpen) listOpen.value = false
  waiting.value = false
}

/** The list again, from the indicator: all of it at once. */
function openList(): void {
  stopReveal()
  shown.value = [...changes.value]
  listOpen.value = true
}

/** Shows the changed cards one by one, keeping the last in view. */
function reveal(): void {
  stopReveal()
  shown.value = []
  revealTimer = setInterval(() => {
    const next = changes.value[shown.value.length]
    if (!next) {
      stopReveal()
      return
    }
    shown.value.push(next)
    void nextTick(() => {
      const list = listElement.value
      if (list) list.scrollTop = list.scrollHeight
    })
  }, REVEAL_STEP_MS)
}

watch(
  () => props.status,
  (status) => {
    stopTimers()
    gaveUp.value = false
    const state = status?.state
    if (state === 'checking' || state === 'switching') {
      checkingTimer = setTimeout(() => {
        gaveUp.value = true
        menuOpen.value = false
      }, CHECKING_TIMEOUT_MS)
    }
    if (state === 'switching') {
      // Shown at once: until the answer nothing else in the window changes.
      waiting.value = true
      listOpen.value = true
      if (waitTimer) clearTimeout(waitTimer)
      waitTimer = setTimeout(() => endWaiting(false), CHECKING_TIMEOUT_MS)
    } else if (status?.state === 'taken') {
      const changed = status.changes.length > 0
      endWaiting(changed)
      listOpen.value = changed
      if (changed) reveal()
    } else if (
      state === 'in_sync' ||
      state === 'sent' ||
      state === 'conflict' ||
      state === 'failed'
    ) {
      // Nothing came from the server: nothing to show either.
      endWaiting(false)
    } else if (!status) {
      menuOpen.value = false
    }
  },
  { immediate: true },
)

// The menu and the dialog live inside the indicator button: when the button
// goes (the link dropped, the status went idle) they go with it, and Quasar
// keeps their models as they were — so the remounted button would pop the
// dialog up again on its own, with the list of a sync long past.
watch(view, (current) => {
  if (current) return
  menuOpen.value = false
  stopReveal()
  endWaiting(false)
  listOpen.value = false
})

// A refused connection gets no answer: its own message takes over.
watch(
  () => appLink?.refused.value,
  (refused) => {
    if (refused) endWaiting(false)
  },
)

onBeforeUnmount(() => {
  stopTimers()
  stopReveal()
  if (waitTimer) clearTimeout(waitTimer)
})
</script>

<style scoped lang="scss">
.sync-indicator {
  &--ok,
  &--busy {
    color: var(--cb-ok-text);
  }

  &--warn {
    color: var(--cb-warn-text);
  }

  &__spin {
    animation: sync-indicator-spin 1.2s linear infinite;
  }
}

@keyframes sync-indicator-spin {
  to {
    transform: rotate(-360deg);
  }
}

.sync-panel {
  width: 320px;
  max-width: 90vw;
  padding: 12px 14px;

  &__title {
    font-size: 13px;
    font-weight: 600;
  }

  &__detail {
    margin-top: 6px;
    font-size: 12px;
    opacity: 0.7;
  }
}

.sync-list {
  max-height: 300px;
  margin-top: 10px;
  overflow-y: auto;
}

.sync-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 2px 0;
  line-height: 1.25;

  &__text {
    flex: 1;
    min-width: 0;
  }

  &__name {
    overflow: hidden;
    font-size: 13px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  &__number,
  &__change {
    font-size: 11px;
    opacity: 0.6;
  }

  &__number {
    font-family: monospace;
  }

  &__icon--added {
    color: var(--q-positive);
  }

  &__icon--updated {
    color: var(--q-positive);
  }

  &__icon--removed {
    color: var(--q-negative);
  }
}

.sync-host {
  color: var(--cb-text);
  font-weight: 700;
}

.sync-row-enter-active {
  transition:
    opacity 0.2s ease,
    transform 0.2s ease;
}

.sync-row-enter-from {
  opacity: 0;
  transform: translateY(-4px);
}
</style>
