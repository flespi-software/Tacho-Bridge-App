<template>
  <!-- Unified card list: every reader, rack slot and configured card in one
       place, grouped by location, with search and status filters on top. -->
  <div class="card-board" :class="{ 'card-board--tiles': cardView !== 'list' }">
    <div class="cb-toolbar">
      <div class="cb-toolbar__inner">
        <div class="cb-toolbar__heading">
          <div class="cb-toolbar__summary">
            <h1 class="cb-toolbar__title">Cards</h1>
            <div class="cb-toolbar__total">{{ totalLine }}</div>
          </div>
          <div class="cb-toolbar__actions">
            <div class="cb-viewswitch" role="group" aria-label="View">
              <button
                v-for="v in VIEW_BUTTONS"
                :key="v.id"
                type="button"
                :class="{ 'cb-viewswitch__on': cardView === v.id }"
                :aria-pressed="cardView === v.id"
                :aria-label="v.label"
                :title="v.label"
                @click="pickView(v.id)"
              >
                <q-icon :name="v.icon" size="18px" />
                <span>{{ v.id === 'mini' ? 'Mini' : v.label }}</span>
              </button>
            </div>
            <q-btn
              unelevated
              no-caps
              dense
              icon="mdi-plus"
              label="Add card"
              class="cb-btn-primary cb-add-button"
              @click="openAddDialog"
            />
          </div>
        </div>
        <div class="cb-toolbar__filters">
          <q-input
            v-model="search"
            class="cb-toolbar__search"
            outlined
            dense
            clearable
            placeholder="Name, number, slot, company"
            aria-label="Search cards"
          >
            <template #prepend><q-icon name="mdi-magnify" size="xs" /></template>
          </q-input>
          <q-select
            v-model="location"
            :options="locationOptions"
            emit-value
            map-options
            outlined
            dense
            options-dense
            aria-label="Filter by location"
            class="cb-toolbar__loc"
          >
            <!-- The field names itself, so the location filter and the sort
                 order cannot be mistaken for each other. -->
            <template #selected>
              <span class="cb-field-value">
                <span class="cb-field-value__prefix">Filter:</span>
                {{ locationShort }}
              </span>
            </template>
          </q-select>
          <q-select
            v-model="sort"
            :options="SORT_OPTIONS"
            emit-value
            map-options
            outlined
            dense
            options-dense
            aria-label="Sort by"
            class="cb-toolbar__sort"
          >
            <template #selected>
              <span class="cb-field-value">
                <span class="cb-field-value__prefix">Sort:</span>
                {{ sortLabel }}
              </span>
            </template>
          </q-select>
        </div>
        <div class="cb-chips">
          <button
            v-for="c in chips"
            :key="c.id"
            type="button"
            class="cb-chip"
            :class="[`cb-chip--${c.id}`, { 'cb-chip--on': status === c.id }]"
            :aria-pressed="status === c.id"
            @click="status = status === c.id ? 'all' : c.id"
          >
            <span class="cb-dot cb-dot--chip" :class="`cb-dot--${c.dot}`" />
            {{ c.label }}
            <b>{{ c.count }}</b>
          </button>
          <button v-if="filtering" type="button" class="cb-reset" @click="resetFilters">
            Reset
          </button>
        </div>
      </div>
    </div>

    <div class="cb-scroll">
      <div class="cb-scroll__inner">
        <!-- What on this computer keeps readers or a rack port from working:
             without it the hardware just looks absent. -->
        <div v-for="p in problems" :key="p.kind + p.text" class="cb-problem" role="alert">
          <q-icon name="mdi-alert-outline" size="18px" />
          <div class="cb-problem__main">
            <div>{{ p.text }}</div>
            <div v-if="p.fix" class="cb-problem__fix">
              <code class="cb-mono">{{ p.fix }}</code>
              <button type="button" class="cb-reset" @click="copyFix(p.fix)">Copy</button>
            </div>
          </div>
        </div>
        <SetupChecklist
          v-if="setupShown"
          :steps="setupList"
          @hide="finishSetup()"
          @settings="appLink?.openSettings()"
        />
        <!-- v-show rather than v-if: a group hidden by a filter keeps its
             rack scan timer instead of restarting it on the way back. -->
        <CardGroup
          v-for="v in views"
          v-show="v.visible"
          :key="v.group.id"
          :group="v.group"
          :rows="v.rows"
          :limit="v.limit"
          :view="cardView"
          :open="v.open"
          :open-row="openRow"
          :now="now"
          :cards="cards"
          :save="save"
          :remove="remove"
          :unlink="unlink"
          @toggle="toggleGroup(v.group.id, !v.open)"
          @show-all="showAll[v.group.id] = true"
          @row-toggle="(key) => (openRow = openRow === key ? null : key)"
          @row-close="(key) => openRow === key && (openRow = null)"
        />
        <div v-if="narrowing && !views.some((v) => v.visible)" class="cb-nothing">
          No cards match the filter.
          <button type="button" class="cb-reset" @click="resetFilters">Reset</button>
        </div>
      </div>
    </div>

    <q-dialog v-model="addOpen">
      <q-card class="cb-add-dialog">
        <q-card-section class="row items-center q-pb-sm">
          <q-icon name="mdi-card-plus" size="28px" color="primary" class="q-mr-sm" />
          <div class="text-h6">Add card</div>
          <q-space />
          <q-btn flat round dense icon="mdi-close" v-close-popup />
        </q-card-section>

        <q-separator />

        <q-card-section class="q-pt-md q-pb-sm q-gutter-y-sm">
          <CardNumberInput
            v-model="addNumber"
            :error="addNumberError"
            label="Card Number"
            hint="Printed on the card"
            autofocus
          >
            <template #prepend><q-icon name="mdi-numeric" size="xs" /></template>
          </CardNumberInput>
          <q-input v-model="addName" label="Card Name" outlined dense @keyup.enter="saveNewCard">
            <template #prepend><q-icon name="mdi-tag-outline" size="xs" /></template>
          </q-input>
          <q-select
            v-model="addIccid"
            :options="unknownOptions"
            emit-value
            map-options
            outlined
            dense
            options-dense
            label="Link to an inserted card (optional)"
            hint="Unknown cards currently in readers and racks. Leave empty to add the card without ICCID."
          >
            <template #prepend><q-icon name="mdi-chip" size="xs" /></template>
          </q-select>
        </q-card-section>

        <q-card-actions align="right" class="q-px-md q-pb-md">
          <q-btn flat no-caps label="Cancel" color="grey-7" v-close-popup />
          <q-btn
            unelevated
            rounded
            no-caps
            label="Save"
            class="cb-btn-primary q-px-md"
            :disable="!!addNumberError"
            :loading="adding"
            @click="saveNewCard"
          />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </div>
</template>

<script setup lang="ts">
import { computed, inject, onUnmounted, reactive, ref, watch } from 'vue'
import CardGroup from './CardGroup.vue'
import SetupChecklist from './SetupChecklist.vue'
import CardNumberInput from './CardNumberInput.vue'
import type { RackState, Reader, SmartCard, StationProblem } from './models'
import {
  buildGroups,
  matchesSearch,
  matchesStatus,
  newCardNumberError,
  isGroupOpen,
  parseOpenGroups,
  parseViewPrefs,
  nextViewSlot,
  viewSlot,
  SORTERS,
  type CardView,
  type SortKey,
  type StatusFilter,
} from './cardBoard'
import { plural } from './plural'
import { looksNew, setupComplete, setupSteps, type SetupFacts } from './setupSteps'
import { readStored, writeStored } from './storage'
import { APP_LINK } from '@/composables/useTauriListeners'
import { notifyError, notifySuccess, TOAST_SHORT } from '@/composables/notify'
import { copyToClipboard } from 'quasar'

const props = defineProps<{
  readers: Reader[]
  racks: RackState[]
  problems: StationProblem[]
  cards: Record<string, SmartCard>
  save: (number: string, data: SmartCard) => Promise<boolean>
  remove: (number: string) => Promise<boolean>
  unlink: (number: string) => Promise<boolean>
}>()

const SORT_OPTIONS: { value: SortKey; label: string }[] = [
  { value: 'slot', label: 'Slot' },
  { value: 'name', label: 'Name' },
  { value: 'exp', label: 'Expiry' },
  { value: 'auth', label: 'Last auth' },
]

// Cards rendered per group before "Show all", as [unfiltered, filtered]: a
// rack can hold 180+ cards, a filtered view is short enough to show more, and
// tiles fit several cards in the height of one list row.
const ROW_LIMITS: Record<CardView, [number, number]> = {
  list: [10, 40],
  tiles: [36, 120],
  mini: [64, 160],
}

const VIEW_BUTTONS: { id: CardView; label: string; icon: string }[] = [
  { id: 'list', label: 'List', icon: 'mdi-format-list-bulleted' },
  { id: 'tiles', label: 'Tiles', icon: 'mdi-view-grid-outline' },
  { id: 'mini', label: 'Mini tiles', icon: 'mdi-view-comfy' },
]

const search = ref<string | null>('')
const location = ref<string>('all')
const status = ref<StatusFilter>('all')
const sort = ref<SortKey>('slot')
const openRow = ref<string | null>(null)
const showAll = reactive<Record<string, boolean>>({})

// Relative times ("5 min ago") and expiry checks follow the clock.
const now = ref(Date.now())
const clock = setInterval(() => (now.value = Date.now()), 30_000)
onUnmounted(() => clearInterval(clock))

// Which groups are expanded is remembered across launches; without a storage
// the defaults apply and a toggle lasts for this session.
const OPEN_GROUPS_KEY = 'tba.cardBoard.openGroups'
const openGroups = reactive<Record<string, boolean>>(parseOpenGroups(readStored(OPEN_GROUPS_KEY)))

function toggleGroup(id: string, open: boolean): void {
  // A filtered view shows every matching group open whatever was saved, so a
  // click there would save "collapsed" for a group that stays open on screen
  // and then comes back folded once the filter is cleared.
  if (narrowing.value) return
  openGroups[id] = open
  writeStored(OPEN_GROUPS_KEY, JSON.stringify(openGroups))
}

// The view is remembered separately for a normal and a stretched window, so
// stretching the window switches to tiles and narrowing it brings the list
// back; a view picked by hand is kept for that window width.
const VIEW_PREFS_KEY = 'tba.cardBoard.view'
const viewPrefs = reactive(parseViewPrefs(readStored(VIEW_PREFS_KEY)))
// The window width is read straight from resize events rather than through
// $q.screen, whose debounce switches the view late, after the drag has already
// moved on. No requestAnimationFrame either: WebKit pauses it for a window that
// is not on screen while still delivering resize events.
const viewSlotNow = ref(viewSlot(window.innerWidth))
function onWindowResize(): void {
  viewSlotNow.value = nextViewSlot(viewSlotNow.value, window.innerWidth)
}
window.addEventListener('resize', onWindowResize, { passive: true })
onUnmounted(() => window.removeEventListener('resize', onWindowResize))

const cardView = computed(() => viewPrefs[viewSlotNow.value])

function pickView(view: CardView): void {
  viewPrefs[viewSlotNow.value] = view
  writeStored(VIEW_PREFS_KEY, JSON.stringify(viewPrefs))
}

const groups = computed(() => buildGroups(props.readers, props.racks, props.cards))

// A rack that disappears must not leave the selector pointing at nothing, nor
// a row that is gone (a removed card, an unplugged reader) stay the open one:
// a row unmounted by the config event before its own action resumes cannot
// emit `close` any more, and the key would reopen a later row under it.
watch(groups, (gs) => {
  if (location.value !== 'all' && !gs.some((g) => g.id === location.value)) location.value = 'all'
  const open = openRow.value
  if (open !== null && !gs.some((g) => g.entries.some((e) => e.key === open))) {
    openRow.value = null
  }
})

const query = computed(() => (search.value ?? '').trim().toLowerCase())
const narrowing = computed(() => !!query.value || status.value !== 'all')
const filtering = computed(() => narrowing.value || location.value !== 'all')

// The field shows "Filter: All"; the menu keeps the fuller "All locations".
const locationShort = computed(() =>
  location.value === 'all'
    ? 'All'
    : (groups.value.find((g) => g.id === location.value)?.label ?? 'All'),
)
const sortLabel = computed(() => SORT_OPTIONS.find((o) => o.value === sort.value)?.label ?? '')

const locationOptions = computed(() => [
  { value: 'all', label: 'All locations' },
  ...groups.value.map((g) => ({ value: g.id, label: g.label })),
])

const inLocation = computed(() =>
  groups.value.filter((g) => location.value === 'all' || g.id === location.value),
)

const chips = computed(() => {
  const pool = inLocation.value
    .flatMap((g) => g.entries)
    .filter((e) => e.status !== 'empty' && matchesSearch(e, query.value))
  const defs: { id: StatusFilter; label: string; dot: string }[] = [
    { id: 'all', label: 'All', dot: 'offline' },
    { id: 'active', label: 'Authenticating', dot: 'active' },
    { id: 'online', label: 'Online', dot: 'online' },
    { id: 'offline', label: 'Offline', dot: 'offline' },
    { id: 'unlinked', label: 'Unknown', dot: 'unlinked' },
    { id: 'attention', label: 'Attention', dot: 'attention' },
  ]
  return defs.map((d) => ({
    ...d,
    count: pool.filter((e) => matchesStatus(e, d.id, now.value)).length,
  }))
})

const views = computed(() => {
  const shown = new Set(inLocation.value.map((g) => g.id))
  return groups.value.map((group) => {
    const rows = group.entries
      .filter((e) => matchesSearch(e, query.value) && matchesStatus(e, status.value, now.value))
      .sort(SORTERS[sort.value])
    return {
      group,
      rows,
      visible: shown.has(group.id) && (!narrowing.value || rows.length > 0),
      // A filtered view opens every matching group, or the matches would be
      // hidden behind a fold the user never opened.
      open: narrowing.value || isGroupOpen(openGroups, group.id),
      limit: showAll[group.id] ? rows.length : ROW_LIMITS[cardView.value][narrowing.value ? 1 : 0],
    }
  })
})

const totalLine = computed(() => {
  const total = groups.value.reduce(
    (n, g) => n + g.entries.filter((e) => e.status !== 'empty').length,
    0,
  )
  const parts = [plural(total, 'card')]
  if (props.racks.length) parts.push(plural(props.racks.length, 'rack'))
  parts.push(plural(props.readers.length, 'reader'))
  return parts.join(' · ')
})

// First-run checklist. Offered to a station that looks new once the state
// replayed on load has landed, kept until its last step is done or it is
// hidden, and never shown again after that (a view preference of this
// machine). A station set up before this version is settled without a look.
const SETUP_DONE_KEY = 'tba.setupDone'
const SETUP_SETTLE_MS = 3000
const appLink = inject(APP_LINK, null)
const setupDone = ref(readStored(SETUP_DONE_KEY) === 'true')
const setupOffered = ref(false)
const setupSettled = ref(false)
const setupTimer = setTimeout(() => (setupSettled.value = true), SETUP_SETTLE_MS)
onUnmounted(() => clearTimeout(setupTimer))

const setupFacts = computed<SetupFacts>(() => {
  const entries = groups.value.flatMap((g) => g.entries)
  return {
    hostSet: (appLink?.host.value ?? '').trim() !== '',
    ident: appLink?.ident.value ?? '',
    connected: appLink?.connected.value ?? false,
    refused: appLink?.refused.value ?? false,
    hardware: props.readers.length + props.racks.filter((r) => r.connected).length,
    cardsConfigured: Object.keys(props.cards).length,
    cardsInserted: entries.filter((e) => e.number && e.status !== 'absent').length,
    cardsUnknown: entries.filter((e) => e.status === 'unlinked' && e.iccid).length,
    cardsOnline: entries.filter((e) => e.status === 'online' || e.status === 'active').length,
  }
})
const setupList = computed(() => setupSteps(setupFacts.value))
const setupShown = computed(() => appLink !== null && setupOffered.value && !setupDone.value)

function finishSetup(message?: string): void {
  setupDone.value = true
  writeStored(SETUP_DONE_KEY, 'true')
  if (message) notifySuccess(message, TOAST_SHORT)
}

watch([setupSettled, setupFacts], () => {
  if (!setupSettled.value || setupDone.value || appLink === null) return
  if (!setupOffered.value) {
    if (looksNew(setupFacts.value)) setupOffered.value = true
    else finishSetup()
    return
  }
  if (setupComplete(setupList.value)) finishSetup('Setup complete: a card is online')
})

function copyFix(command: string): void {
  copyToClipboard(command)
    .then(() => notifySuccess('Command copied', TOAST_SHORT))
    .catch((error: unknown) => notifyError('Could not copy the command', error))
}

function resetFilters(): void {
  search.value = ''
  status.value = 'all'
  location.value = 'all'
}

// Add card dialog
const addOpen = ref(false)
const adding = ref(false)
const addNumber = ref('')
const addName = ref('')
const addIccid = ref('')

const addNumberError = computed(() => newCardNumberError(addNumber.value.trim(), props.cards))

const unknownOptions = computed(() => [
  { value: '', label: '— none —' },
  ...groups.value
    .flatMap((g) => g.entries)
    .filter((e) => e.status === 'unlinked' && e.iccid)
    .map((e) => ({ value: e.iccid, label: `${e.place} · ${e.iccid}` })),
])

function openAddDialog(): void {
  addNumber.value = ''
  addName.value = ''
  addIccid.value = ''
  addOpen.value = true
}

async function saveNewCard(): Promise<void> {
  const number = addNumber.value.trim()
  if (adding.value || newCardNumberError(number, props.cards)) return
  adding.value = true
  let saved: boolean
  try {
    // Only the form-owned fields; the backend keeps the rest.
    saved = await props.save(number, { name: addName.value.trim(), iccid: addIccid.value })
  } finally {
    adding.value = false
  }
  if (!saved) return
  addOpen.value = false
  notifySuccess(`Card ${number} saved`, TOAST_SHORT)
}
</script>
