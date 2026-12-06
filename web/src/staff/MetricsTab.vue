<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { apiStaffMetrics, type HisMode, type IntakeMetrics } from './staff-api'

const props = defineProps<{
  hisMode?: HisMode
}>()

const loading = ref(false)
const error = ref('')
const metrics = ref<IntakeMetrics | null>(null)
const fromDate = ref('')
const toDate = ref('')

function fmtDate(d: Date): string {
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, '0')
  const day = String(d.getDate()).padStart(2, '0')
  return `${y}-${m}-${day}`
}

async function load(days?: number) {
  if (typeof days === 'number') {
    const end = new Date()
    const start = new Date()
    start.setDate(end.getDate() - (days - 1))
    fromDate.value = fmtDate(start)
    toDate.value = fmtDate(end)
  }
  loading.value = true
  error.value = ''
  try {
    const res = await apiStaffMetrics(fromDate.value || undefined, toDate.value || undefined)
    metrics.value = res.metrics
    fromDate.value = res.metrics.fromDate
    toDate.value = res.metrics.toDate
  } catch (err) {
    error.value = err instanceof Error ? err.message : '無法讀取成效指標'
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  void load(7)
})

function pct(num: number, den: number): string {
  if (!den) return '0%'
  return `${Math.round((num / den) * 100)}%`
}

function fmtMin(val: number | null | undefined): string {
  if (val === null || val === undefined || Number.isNaN(val)) return '—'
  return `${val.toFixed(1)} 分`
}

const durationDiffText = computed(() => {
  const m = metrics.value
  if (!m) return null
  const a = m.withIntakeConsult.medianMinutes
  const b = m.withoutIntakeConsult.medianMinutes
  if (a === null || b === null) return null
  const diff = b - a
  if (Math.abs(diff) < 0.05) return '兩組中位診間時間相當'
  return diff > 0
    ? `有填問卷者診間中位時間縮短 ${diff.toFixed(1)} 分鐘（${Math.round((diff / b) * 100)}%）`
    : `有填問卷者中位時間多 ${Math.abs(diff).toFixed(1)} 分鐘（通常因主訴較複雜或主動提問）`
})
</script>

<template>
  <div>
    <section class="panel">
      <div class="toolbar">
        <div class="pill-group">
          <button type="button" class="pill-btn" @click="load(1)">今日</button>
          <button type="button" class="pill-btn" @click="load(7)">近 7 天</button>
          <button type="button" class="pill-btn" @click="load(30)">近 30 天</button>
        </div>
        <div style="display: flex; gap: 8px; align-items: center; flex-wrap: wrap">
          <input v-model="fromDate" type="date" class="input" />
          <span>至</span>
          <input v-model="toDate" type="date" class="input" />
          <button type="button" class="btn btn-primary" :disabled="loading" @click="load()">
            {{ loading ? '查詢中…' : '查詢' }}
          </button>
        </div>
      </div>

      <div v-if="error" class="error-box">{{ error }}</div>

      <div v-if="metrics">
        <div class="kpi-grid">
          <div class="kpi-card">
            <div class="kpi-label">總看診人次</div>
            <div class="kpi-value">{{ metrics.totalVisits }}</div>
            <div class="kpi-sub">{{ metrics.fromDate }} ~ {{ metrics.toDate }}</div>
          </div>
          <div class="kpi-card">
            <div class="kpi-label">問卷覆蓋率</div>
            <div class="kpi-value">
              {{ pct(metrics.step1SubmittedCount, metrics.totalVisits) }}
            </div>
            <div class="kpi-sub">送出第 1 頁 {{ metrics.step1SubmittedCount }} 份</div>
          </div>
          <div class="kpi-card">
            <div class="kpi-label">兩頁完整送出率</div>
            <div class="kpi-value">
              {{ pct(metrics.completedCount, metrics.sessionsCreated) }}
            </div>
            <div class="kpi-sub">完成 {{ metrics.completedCount }} / 建立 {{ metrics.sessionsCreated }}</div>
          </div>
          <div class="kpi-card">
            <div class="kpi-label">醫師開啟率／S 段複製率</div>
            <div class="kpi-value">
              {{ pct(metrics.doctorViewedCount, metrics.step1SubmittedCount) }} /
              {{ pct(metrics.subjectiveCopiedCount, metrics.step1SubmittedCount) }}
            </div>
            <div class="kpi-sub">
              開啟 {{ metrics.doctorViewedCount }} ・ 複製 {{ metrics.subjectiveCopiedCount }}
            </div>
          </div>
          <div class="kpi-card">
            <div class="kpi-label">看診前摘要就緒率</div>
            <div class="kpi-value">
              {{ pct(metrics.summaryReadyBeforeViewCount, metrics.doctorViewedCount) }}
            </div>
            <div class="kpi-sub">
              {{ metrics.summaryReadyBeforeViewCount }} / {{ metrics.doctorViewedCount }} 次看診
            </div>
          </div>
          <div class="kpi-card">
            <div class="kpi-label">平均填寫秒數／候診中位數</div>
            <div class="kpi-value">
              {{ metrics.avgFillSeconds ? `${Math.round(metrics.avgFillSeconds)}s` : '—' }}
            </div>
            <div class="kpi-sub">
              候診中位數 {{ fmtMin(metrics.waitingMedianMinutes) }} ・ 紅旗 {{ metrics.redFlagSessionsCount }} 件
            </div>
          </div>
        </div>

        <template v-if="props.hisMode !== 'standalone' || metrics.totalVisits > 0">
          <h3 style="margin: 8px 0 10px; color: var(--primary-dark)">
            診間看診時間對照（HIS 實測）
          </h3>
          <div
            v-if="durationDiffText"
            style="
              background: var(--primary-soft);
              color: var(--primary-dark);
              padding: 10px 14px;
              border-radius: 10px;
              font-weight: 700;
              margin-bottom: 12px;
            "
          >
            {{ durationDiffText }}
          </div>

          <div class="compare-grid">
            <div class="kpi-card">
              <div class="kpi-label">有填寫診前問卷組</div>
              <div class="kpi-value">{{ fmtMin(metrics.withIntakeConsult.medianMinutes) }}</div>
              <div class="kpi-sub">
                樣本 {{ metrics.withIntakeConsult.count }} 筆 ・ P75
                {{ fmtMin(metrics.withIntakeConsult.p75Minutes) }} ・ 平均
                {{ fmtMin(metrics.withIntakeConsult.avgMinutes) }}
              </div>
            </div>
            <div class="kpi-card">
              <div class="kpi-label">未填寫診前問卷組</div>
              <div class="kpi-value" style="color: var(--muted)">
                {{ fmtMin(metrics.withoutIntakeConsult.medianMinutes) }}
              </div>
              <div class="kpi-sub">
                樣本 {{ metrics.withoutIntakeConsult.count }} 筆 ・ P75
                {{ fmtMin(metrics.withoutIntakeConsult.p75Minutes) }} ・ 平均
                {{ fmtMin(metrics.withoutIntakeConsult.avgMinutes) }}
              </div>
            </div>
          </div>
        </template>
        <div v-else style="color: var(--muted); font-size: 13px; margin-top: 8px">
          獨立運作模式；串接診所 HIS 後將自動顯示看診覆蓋率與時長對照。
        </div>
      </div>
    </section>
  </div>
</template>
