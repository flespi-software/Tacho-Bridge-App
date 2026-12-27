<template>
  <!-- First-run checklist: what is left before a card is online, each step
       following the live state of the station. -->
  <section class="cb-setup" aria-label="Setup">
    <div class="cb-setup__head">
      <span class="cb-setup__title">Getting started</span>
      <span class="cb-setup__progress">{{ progress }}</span>
      <q-space />
      <button type="button" class="cb-reset" @click="emit('hide')">Hide</button>
    </div>
    <ol class="cb-setup__steps">
      <li
        v-for="(step, index) in steps"
        :key="step.id"
        class="cb-setup__step"
        :class="`cb-setup__step--${step.state}`"
        :aria-current="step.state === 'current' ? 'step' : undefined"
      >
        <span class="cb-setup__mark">
          <q-icon v-if="step.state === 'done'" name="mdi-check" size="14px" />
          <template v-else>{{ index + 1 }}</template>
        </span>
        <span class="cb-setup__main">
          <span class="cb-setup__name">{{ step.title }}</span>
          <span v-if="step.state === 'current'" class="cb-setup__hint">{{ step.hint }}</span>
          <span v-if="step.state === 'current' && step.settings">
            <button type="button" class="cb-reset" @click="emit('settings')">Open Settings</button>
          </span>
        </span>
      </li>
    </ol>
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { setupProgress, type SetupStep } from './setupSteps'

const props = defineProps<{ steps: SetupStep[] }>()

const emit = defineEmits<{
  (e: 'hide'): void
  (e: 'settings'): void
}>()

const progress = computed(() => setupProgress(props.steps))
</script>
