<script setup lang="ts">
import { reactive } from 'vue'
import type { IntakeStep2Answer, IntakeStep2Question } from '../types/intake'

const props = defineProps<{
  questions: IntakeStep2Question[]
  loading: boolean
}>()

const emit = defineEmits<{
  (e: 'submit', payload: { answers: IntakeStep2Answer[]; skipped: boolean }): void
}>()

const selections = reactive<Record<string, string[]>>({})
const notes = reactive<Record<string, string>>({})

for (const q of props.questions) {
  selections[q.id] = []
  notes[q.id] = ''
}

function toggleOption(q: IntakeStep2Question, option: string) {
  const current = selections[q.id] ?? []
  if (q.type === 'single_choice') {
    selections[q.id] = [option]
    return
  }
  const idx = current.indexOf(option)
  if (idx >= 0) current.splice(idx, 1)
  else current.push(option)
  selections[q.id] = [...current]
}

function onSubmit(skipped: boolean) {
  const answers: IntakeStep2Answer[] = props.questions.map((q) => ({
    questionId: q.id,
    selectedOptions: selections[q.id] ?? [],
    freeText: (notes[q.id] ?? '').trim().slice(0, 150) || undefined,
  }))
  emit('submit', { answers, skipped })
}
</script>

<template>
  <form @submit.prevent="onSubmit(false)">
    <div class="card" style="background: var(--primary-soft); border-color: transparent">
      <div style="font-weight: 700; color: var(--primary-dark)">
        最後幾題快速點選，能幫醫師進診間更快抓到重點：
      </div>
    </div>

    <div v-for="(q, idx) in questions" :key="q.id" class="card">
      <h2>{{ idx + 1 }}. {{ q.prompt }}</h2>
      <div class="option-list">
        <button
          v-for="opt in q.options"
          :key="opt"
          type="button"
          class="option-card"
          :class="{ selected: (selections[q.id] ?? []).includes(opt) }"
          @click="toggleOption(q, opt)"
        >
          {{ opt }}
        </button>
      </div>
      <input
        v-if="q.allowText"
        v-model="notes[q.id]"
        class="text-input"
        style="margin-top: 10px"
        maxlength="150"
        placeholder="如有補充可簡短填寫（選填）"
      />
    </div>

    <button type="submit" class="btn-primary" :disabled="loading" data-testid="step2-submit">
      {{ loading ? '送出中…' : '送出問卷，完成！' }}
    </button>
    <button
      type="button"
      class="btn-secondary"
      :disabled="loading"
      data-testid="step2-skip"
      @click="onSubmit(true)"
    >
      快輪到我了，直接略過並送出
    </button>
  </form>
</template>
