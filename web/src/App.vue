<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import type { HisMode, IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question } from './types/intake'
import IdentifyStep from './components/IdentifyStep.vue'
import Step1Form from './components/Step1Form.vue'
import Step2Form from './components/Step2Form.vue'
import DoneStep from './components/DoneStep.vue'
import FeedbackPage from './components/FeedbackPage.vue'
import { apiGetPublicConfig, apiRestoreSession, apiSubmitStep1, apiSubmitStep2 } from './api/intake-api'

type Stage = 'identify' | 'step1' | 'step2' | 'done'

const feedbackToken = computed(() => {
  const m = window.location.pathname.match(/^\/f\/([A-Za-z0-9_-]+)\/?$/)
  return m ? m[1] : null
})

const clinicName = ref('本診所')
const hisMode = ref<HisMode>('standalone')
const stage = ref<Stage>('identify')
const expandSafetyBackground = ref(true)
const step2Questions = ref<IntakeStep2Question[]>([])
const loading = ref(false)
const errorMsg = ref('')

onMounted(async () => {
  const pub = await apiGetPublicConfig()
  if (pub?.ok) {
    if (pub.clinicName) clinicName.value = pub.clinicName
    if (pub.hisMode) hisMode.value = pub.hisMode
    document.title = feedbackToken.value
      ? `${clinicName.value}｜看診回饋`
      : `${clinicName.value}｜看診前快速問卷`
  }

  if (feedbackToken.value) return
  try {
    const restored = await apiRestoreSession()
    if (!restored?.ok) return
    const s = restored.session
    expandSafetyBackground.value = s.expandSafetyBackground
    if (s.status === 'completed' || s.status === 'summary_ready' || s.status === 'summary_failed') {
      stage.value = 'done'
    } else if (s.status === 'step2_ready' && s.step2Questions.length > 0) {
      step2Questions.value = s.step2Questions
      stage.value = 'step2'
    } else if (s.confirmedIdentity) {
      stage.value = 'step1'
    }
  } catch {
    // Fresh session
  }
})

function onIdentityReady(payload: { mode: string; expandSafetyBackground: boolean }) {
  expandSafetyBackground.value = payload.expandSafetyBackground
  errorMsg.value = ''
  stage.value = 'step1'
}

async function onSubmitStep1(data: IntakeStep1Data) {
  errorMsg.value = ''
  loading.value = true
  try {
    const res = await apiSubmitStep1(data)
    step2Questions.value = res.questions
    stage.value = 'step2'
    window.scrollTo({ top: 0, behavior: 'smooth' })
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : '送出失敗，請重試'
  } finally {
    loading.value = false
  }
}

async function onSubmitStep2(payload: { answers: IntakeStep2Answer[]; skipped: boolean }) {
  errorMsg.value = ''
  loading.value = true
  try {
    await apiSubmitStep2(payload)
    stage.value = 'done'
    window.scrollTo({ top: 0, behavior: 'smooth' })
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : '送出失敗，請重試'
  } finally {
    loading.value = false
  }
}

function onRestart() {
  stage.value = 'identify'
  step2Questions.value = []
  errorMsg.value = ''
}
</script>

<template>
  <main class="page-shell">
    <header class="clinic-header">
      <h1>{{ clinicName }}｜{{ feedbackToken ? '看診回饋' : '診前候診問卷' }}</h1>
      <p v-if="!feedbackToken">約 2 分鐘，讓醫師進診間更快了解您的狀況</p>
    </header>

    <FeedbackPage v-if="feedbackToken" :token="feedbackToken" />

    <template v-else>
      <nav class="progress-bar" aria-label="填寫進度">
        <div
          class="progress-step"
          :class="{ active: stage === 'identify', done: stage !== 'identify' }"
        >
          1. 核對身分
        </div>
        <div
          class="progress-step"
          :class="{ active: stage === 'step1', done: stage === 'step2' || stage === 'done' }"
        >
          2. 今日狀況
        </div>
        <div
          class="progress-step"
          :class="{ active: stage === 'step2', done: stage === 'done' }"
        >
          3. 補充確認
        </div>
      </nav>

      <div v-if="errorMsg" class="error-banner" role="alert">{{ errorMsg }}</div>

      <IdentifyStep
        v-if="stage === 'identify'"
        :clinic-name="clinicName"
        :his-mode="hisMode"
        @ready="onIdentityReady"
      />
      <Step1Form
        v-else-if="stage === 'step1'"
        :expand-safety-background="expandSafetyBackground"
        :loading="loading"
        @submit="onSubmitStep1"
      />
      <Step2Form
        v-else-if="stage === 'step2'"
        :questions="step2Questions"
        :loading="loading"
        @submit="onSubmitStep2"
      />
      <DoneStep v-else :clinic-name="clinicName" @restart="onRestart" />
    </template>
  </main>
</template>
