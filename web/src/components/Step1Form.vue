<script setup lang="ts">
import { reactive, ref } from 'vue'
import {
  LIFESTYLE_CHANGE_OPTIONS,
  SYMPTOM_CHIP_OPTIONS,
  SYMPTOM_DURATION_OPTIONS,
  VISIT_PURPOSE_OPTIONS,
  type IntakeStep1Data,
} from '../types/intake'

const props = defineProps<{
  expandSafetyBackground: boolean
  loading: boolean
}>()

const emit = defineEmits<{
  (e: 'submit', data: IntakeStep1Data): void
}>()

const safetyExpanded = ref(props.expandSafetyBackground)
const vitalsSkipped = ref(false)

const form = reactive<IntakeStep1Data>({
  visitPurposes: [],
  symptoms: [],
  symptomDuration: '無特別不適',
  chiefComplaintNote: '',
  homeMeasurements: {
    systolicBp: null,
    diastolicBp: null,
    bloodGlucose: null,
    glucoseTiming: null,
    temperatureC: null,
    weightKg: null,
    skipped: false,
  },
  medicationStatus: {
    adherence: 'regular',
    hasSideEffects: false,
    sideEffectNote: '',
    hasExternalVisitOrOtc: false,
    externalVisitOrOtcNote: '',
  },
  topQuestionForDoctor: '',
  safetyBackground: {
    hasAllergies: 'no',
    allergyNote: '',
    pregnancyOrLactation: 'na',
  },
  lifestyleChanges: ['皆無明顯變化'],
})

function toggleArrayItem(arr: string[], item: string) {
  const idx = arr.indexOf(item)
  if (idx >= 0) {
    arr.splice(idx, 1)
  } else {
    arr.push(item)
  }
}

function toggleLifestyle(item: string) {
  if (item === '皆無明顯變化') {
    form.lifestyleChanges = ['皆無明顯變化']
    return
  }
  const noChangeIdx = form.lifestyleChanges.indexOf('皆無明顯變化')
  if (noChangeIdx >= 0) form.lifestyleChanges.splice(noChangeIdx, 1)
  toggleArrayItem(form.lifestyleChanges, item)
  if (form.lifestyleChanges.length === 0) form.lifestyleChanges.push('皆無明顯變化')
}

function parseOptionalNumber(val: unknown): number | null {
  if (val === '' || val === null || val === undefined) return null
  const n = Number(val)
  return Number.isFinite(n) ? n : null
}

function onSubmit() {
  const bloodGlucose = parseOptionalNumber(form.homeMeasurements.bloodGlucose)
  const payload: IntakeStep1Data = {
    visitPurposes: form.visitPurposes.length > 0 ? [...form.visitPurposes] : ['其他諮詢'],
    symptoms: [...form.symptoms],
    symptomDuration: form.symptomDuration,
    chiefComplaintNote: (form.chiefComplaintNote ?? '').trim().slice(0, 300),
    homeMeasurements: vitalsSkipped.value
      ? { skipped: true }
      : {
          systolicBp: parseOptionalNumber(form.homeMeasurements.systolicBp),
          diastolicBp: parseOptionalNumber(form.homeMeasurements.diastolicBp),
          bloodGlucose,
          glucoseTiming: bloodGlucose === null ? null : form.homeMeasurements.glucoseTiming,
          temperatureC: parseOptionalNumber(form.homeMeasurements.temperatureC),
          weightKg: parseOptionalNumber(form.homeMeasurements.weightKg),
          skipped: false,
        },
    medicationStatus: {
      adherence: form.medicationStatus.adherence,
      hasSideEffects: form.medicationStatus.hasSideEffects,
      sideEffectNote: form.medicationStatus.hasSideEffects
        ? (form.medicationStatus.sideEffectNote ?? '').trim().slice(0, 150)
        : undefined,
      hasExternalVisitOrOtc: form.medicationStatus.hasExternalVisitOrOtc,
      externalVisitOrOtcNote: form.medicationStatus.hasExternalVisitOrOtc
        ? (form.medicationStatus.externalVisitOrOtcNote ?? '').trim().slice(0, 150)
        : undefined,
    },
    topQuestionForDoctor: (form.topQuestionForDoctor ?? '').trim().slice(0, 150),
    safetyBackground: {
      hasAllergies: form.safetyBackground.hasAllergies,
      allergyNote:
        form.safetyBackground.hasAllergies === 'yes'
          ? (form.safetyBackground.allergyNote ?? '').trim().slice(0, 120)
          : undefined,
      pregnancyOrLactation: form.safetyBackground.pregnancyOrLactation,
    },
    lifestyleChanges: [...form.lifestyleChanges],
  }
  emit('submit', payload)
}
</script>

<template>
  <form @submit.prevent="onSubmit">
    <!-- 1. 就診目的與主訴 -->
    <div class="card">
      <h2>1. 今天來看診的主要目的（可複選）</h2>
      <div class="chip-grid" style="margin-bottom: 16px">
        <button
          v-for="p in VISIT_PURPOSE_OPTIONS"
          :key="p"
          type="button"
          class="chip-btn"
          :class="{ selected: form.visitPurposes.includes(p) }"
          @click="toggleArrayItem(form.visitPurposes, p)"
        >
          {{ p }}
        </button>
      </div>

      <label class="field-label">目前有哪裡不舒服？（可複選，沒有可不選）</label>
      <div class="chip-grid" style="margin-bottom: 16px">
        <button
          v-for="s in SYMPTOM_CHIP_OPTIONS"
          :key="s"
          type="button"
          class="chip-btn"
          :class="{ selected: form.symptoms.includes(s) }"
          @click="toggleArrayItem(form.symptoms, s)"
        >
          {{ s }}
        </button>
      </div>

      <label class="field-label">大概持續多久了？</label>
      <div class="chip-grid" style="margin-bottom: 14px">
        <button
          v-for="d in SYMPTOM_DURATION_OPTIONS"
          :key="d"
          type="button"
          class="chip-btn"
          :class="{ selected: form.symptomDuration === d }"
          @click="form.symptomDuration = d"
        >
          {{ d }}
        </button>
      </div>

      <label class="field-label" for="cc-note">其他補充說明（選填）</label>
      <textarea
        id="cc-note"
        v-model="form.chiefComplaintNote"
        class="textarea-input"
        rows="2"
        maxlength="300"
        placeholder="例如：晚上躺下比較容易咳、飯後胃悶..."
      />
    </div>

    <!-- 2. 居家量測 -->
    <div class="card">
      <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px">
        <h2 style="margin: 0">2. 最近在家量測（選填）</h2>
        <button
          type="button"
          class="chip-btn"
          :class="{ selected: vitalsSkipped }"
          style="min-height: 38px; padding: 6px 12px; font-size: 14px"
          @click="vitalsSkipped = !vitalsSkipped"
        >
          {{ vitalsSkipped ? '已略過（點此填寫）' : '最近沒量，先略過' }}
        </button>
      </div>

      <div v-if="!vitalsSkipped" class="vitals-grid">
        <div>
          <label class="field-hint">收縮壓（高壓 mmHg）</label>
          <input v-model="form.homeMeasurements.systolicBp" class="text-input" type="number" inputmode="numeric" placeholder="如 128" />
        </div>
        <div>
          <label class="field-hint">舒張壓（低壓 mmHg）</label>
          <input v-model="form.homeMeasurements.diastolicBp" class="text-input" type="number" inputmode="numeric" placeholder="如 82" />
        </div>
        <div>
          <label class="field-hint">血糖（mg/dL）</label>
          <input v-model="form.homeMeasurements.bloodGlucose" class="text-input" type="number" inputmode="numeric" placeholder="如 110" />
            <label v-if="parseOptionalNumber(form.homeMeasurements.bloodGlucose) !== null" class="field-hint">
              血糖量測時機
              <select v-model="form.homeMeasurements.glucoseTiming" class="text-input">
                <option :value="null">未註明</option>
                <option value="fasting">空腹</option>
                <option value="postprandial">飯後</option>
                <option value="random">隨機</option>
              </select>
            </label>
        </div>
        <div>
          <label class="field-hint">體溫（°C）</label>
          <input v-model="form.homeMeasurements.temperatureC" class="text-input" type="number" step="0.1" inputmode="decimal" placeholder="如 36.8" />
        </div>
        <div>
          <label class="field-hint">體重（kg）</label>
          <input v-model="form.homeMeasurements.weightKg" class="text-input" type="number" step="0.1" inputmode="decimal" placeholder="如 65" />
        </div>
      </div>
    </div>

    <!-- 3. 用藥狀況 -->
    <div class="card">
      <h2>3. 目前用藥與近期變化</h2>
      <div class="option-list" style="margin-bottom: 14px">
        <button
          v-for="opt in [
            { value: 'regular', label: '都有規律照時吃藥' },
            { value: 'occasional_miss', label: '偶爾會忘記吃藥' },
            { value: 'stopped_or_reduced', label: '有自己先減藥或停藥' },
            { value: 'no_chronic_meds', label: '目前沒有固定吃慢性病藥' },
          ] as const"
          :key="opt.value"
          type="button"
          class="option-card"
          :class="{ selected: form.medicationStatus.adherence === opt.value }"
          @click="form.medicationStatus.adherence = opt.value"
        >
          {{ opt.label }}
        </button>
      </div>

      <div class="chip-grid" style="margin-bottom: 10px">
        <button
          type="button"
          class="chip-btn"
          :class="{ selected: form.medicationStatus.hasSideEffects }"
          @click="form.medicationStatus.hasSideEffects = !form.medicationStatus.hasSideEffects"
        >
          吃藥後覺得有不舒服／副作用
        </button>
        <button
          type="button"
          class="chip-btn"
          :class="{ selected: form.medicationStatus.hasExternalVisitOrOtc }"
          @click="form.medicationStatus.hasExternalVisitOrOtc = !form.medicationStatus.hasExternalVisitOrOtc"
        >
          近期有去外院看診或自購成藥
        </button>
      </div>

      <input
        v-if="form.medicationStatus.hasSideEffects"
        v-model="form.medicationStatus.sideEffectNote"
        class="text-input"
        style="margin-bottom: 10px"
        placeholder="請簡短說明吃藥後哪裡不舒服"
      />
      <input
        v-if="form.medicationStatus.hasExternalVisitOrOtc"
        v-model="form.medicationStatus.externalVisitOrOtcNote"
        class="text-input"
        placeholder="請簡短說明外院就醫原因或買了什麼成藥"
      />
    </div>

    <!-- 4. 最想問醫師的一件事 -->
    <div class="card">
      <h2>4. 這次最想問醫師的一件事（選填）</h2>
      <input
        v-model="form.topQuestionForDoctor"
        class="text-input"
        maxlength="150"
        placeholder="例如：這個藥可以減量嗎？需要抽血嗎？"
        data-testid="top-question-input"
      />
    </div>

    <!-- 5. 基本安全背景（聰明折疊） -->
    <div class="card">
      <button type="button" class="section-toggle" @click="safetyExpanded = !safetyExpanded">
        <span>5. 過敏史／懷孕或哺乳</span>
        <span style="font-size: 14px; color: var(--muted)">
          {{ safetyExpanded ? '收合 ▲' : '有變更請點開 ▼' }}
        </span>
      </button>

      <div v-if="safetyExpanded" style="margin-top: 14px">
        <label class="field-label">曾對藥物或食物過敏嗎？</label>
        <div class="chip-grid" style="margin-bottom: 10px">
          <button
            v-for="opt in [
              { value: 'no', label: '沒有過敏' },
              { value: 'yes', label: '有過敏' },
              { value: 'unknown', label: '不確定' },
            ] as const"
            :key="opt.value"
            type="button"
            class="chip-btn"
            :class="{ selected: form.safetyBackground.hasAllergies === opt.value }"
            @click="form.safetyBackground.hasAllergies = opt.value"
          >
            {{ opt.label }}
          </button>
        </div>
        <input
          v-if="form.safetyBackground.hasAllergies === 'yes'"
          v-model="form.safetyBackground.allergyNote"
          class="text-input"
          style="margin-bottom: 12px"
          placeholder="請問對什麼藥或食物過敏？"
        />

        <label class="field-label">目前是否懷孕或哺乳中？</label>
        <div class="chip-grid">
          <button
            v-for="opt in [
              { value: 'na', label: '不適用／否' },
              { value: 'yes', label: '是，懷孕或哺乳中' },
            ] as const"
            :key="opt.value"
            type="button"
            class="chip-btn"
            :class="{ selected: form.safetyBackground.pregnancyOrLactation === opt.value }"
            @click="form.safetyBackground.pregnancyOrLactation = opt.value"
          >
            {{ opt.label }}
          </button>
        </div>
      </div>
    </div>

    <!-- 6. 生活習慣快選 -->
    <div class="card">
      <h2>6. 最近生活作息有明顯變化嗎？</h2>
      <div class="chip-grid">
        <button
          v-for="item in LIFESTYLE_CHANGE_OPTIONS"
          :key="item"
          type="button"
          class="chip-btn"
          :class="{ selected: form.lifestyleChanges.includes(item) }"
          @click="toggleLifestyle(item)"
        >
          {{ item }}
        </button>
      </div>
    </div>

    <button type="submit" class="btn-primary" :disabled="loading" data-testid="step1-submit">
      {{ loading ? '正在為您準備幾題補充確認…' : '下一步（最後 2–4 題快速確認）' }}
    </button>
  </form>
</template>
