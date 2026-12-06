<script setup lang="ts">
import { computed, ref } from 'vue'
import type { StaffBoardPatient, StaffBoardResponse } from './staff-api'

const props = defineProps<{
  board: StaffBoardResponse | null
  loading: boolean
  error: string
  showFullName: boolean
  autoRefresh: boolean
  feedbackEnabled?: boolean
}>()

const emit = defineEmits<{
  (e: 'refresh'): void
  (e: 'toggle-full-name'): void
  (e: 'toggle-auto-refresh'): void
  (e: 'open-session', sessionId: string): void
}>()

const isStandalone = computed(() => props.board?.hisMode === 'standalone')

type FilterMode = 'all' | 'waiting_unfilled' | 'step1_only' | 'red_flags'
const filterMode = ref<FilterMode>('all')
const keyword = ref('')

const standaloneStats = computed(() => {
  const list = props.board?.unmatchedSessions ?? []
  return {
    total: list.length,
    summaryReady: list.filter((u) => u.hasSummary || u.status === 'summary_ready').length,
    redFlags: list.filter((u) => u.redFlags.length > 0).length,
    viewed: list.filter((u) => u.doctorViewed).length,
  }
})

const filteredStandaloneSessions = computed(() => {
  const list = props.board?.unmatchedSessions ?? []
  const kw = keyword.value.trim().toLowerCase()
  return list.filter((u) => {
    if (filterMode.value === 'red_flags' && u.redFlags.length === 0) return false
    if (filterMode.value === 'waiting_unfilled' && u.doctorViewed) return false
    if (filterMode.value === 'step1_only' && u.status !== 'step1_submitted' && u.status !== 'step2_ready') {
      return false
    }
    if (kw) {
      const hay = [u.maskedName, u.chiefComplaintPreview ?? '', u.status].join(' ').toLowerCase()
      if (!hay.includes(kw)) return false
    }
    return true
  })
})

const coveragePct = computed(() => {
  const total = props.board?.stats.totalRegistered ?? 0
  if (total === 0) return '0%'
  const filled = props.board?.stats.filledCount ?? 0
  return `${Math.round((filled / total) * 100)}%`
})

const filteredPatients = computed<StaffBoardPatient[]>(() => {
  const list = props.board?.patients ?? []
  const kw = keyword.value.trim().toLowerCase()
  return list.filter((p) => {
    if (filterMode.value === 'waiting_unfilled') {
      if (!(p.visitStatus === 'waiting' && p.intakeStatus === null)) return false
    } else if (filterMode.value === 'step1_only') {
      if (p.intakeStatus !== 'step1_submitted' && p.intakeStatus !== 'step2_ready') return false
    } else if (filterMode.value === 'red_flags') {
      if (p.redFlags.length === 0) return false
    }
    if (kw) {
      const hay = [
        p.kcstmr,
        p.queueNo,
        p.maskedName,
        props.showFullName ? p.fullName : '',
        p.chiefComplaintPreview ?? '',
      ]
        .join(' ')
        .toLowerCase()
      if (!hay.includes(kw)) return false
    }
    return true
  })
})

function visitStatusText(p: StaffBoardPatient): { label: string; cls: string } {
  switch (p.visitStatus) {
    case 'waiting':
      return { label: '候診中', cls: 'badge-warn' }
    case 'in_consult':
      return { label: '看診中', cls: 'badge-info' }
    case 'finished':
      return { label: '已完診', cls: 'badge-ok' }
    default:
      return { label: p.visitStatusRaw || '其他', cls: 'badge-muted' }
  }
}

function intakeStatusText(status: StaffBoardPatient['intakeStatus']): { label: string; cls: string } {
  switch (status) {
    case 'summary_ready':
      return { label: '摘要就緒', cls: 'badge-ok' }
    case 'completed':
      return { label: '已完成', cls: 'badge-ok' }
    case 'step2_ready':
    case 'step1_submitted':
      return { label: '僅第 1 頁', cls: 'badge-warn' }
    case 'summary_failed':
      return { label: '摘要失敗', cls: 'badge-danger' }
    case 'created':
      return { label: '填寫中', cls: 'badge-info' }
    default:
      return { label: '未填寫', cls: 'badge-muted' }
  }
}
</script>

<template>
  <div>
    <div v-if="error" class="error-box">{{ error }}</div>

    <div
      v-if="board && board.stats.redFlagCount > 0"
      class="alert-red-flag"
      data-testid="red-flag-banner"
    >
      <span>
        ⚠️ 紅旗警訊病人 {{ board.stats.redFlagCount }} 位，請優先評估
      </span>
      <button type="button" class="btn" @click="filterMode = 'red_flags'">
        只看紅旗
      </button>
    </div>

    <div class="kpi-grid" v-if="board && !isStandalone">
      <div class="kpi-card">
        <div class="kpi-label">今日掛號人次</div>
        <div class="kpi-value">{{ board.stats.totalRegistered }}</div>
        <div class="kpi-sub">基準日 {{ board.visitDate }}</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">問卷已填／覆蓋率</div>
        <div class="kpi-value">{{ board.stats.filledCount }}（{{ coveragePct }}）</div>
        <div class="kpi-sub">含第 1 頁完成</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">候診中尚未填寫</div>
        <div class="kpi-value" style="color: var(--warn)">
          {{ board.stats.waitingUnfilledCount }}
        </div>
        <div class="kpi-sub">待提醒掃碼</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">紅旗警訊件數</div>
        <div
          class="kpi-value"
          :style="{ color: board.stats.redFlagCount > 0 ? 'var(--danger)' : 'var(--primary-dark)' }"
        >
          {{ board.stats.redFlagCount }}
        </div>
        <div class="kpi-sub">高風險症狀規則</div>
      </div>
    </div>

    <div class="kpi-grid" v-else-if="board && isStandalone" data-testid="standalone-kpi-grid">
      <div class="kpi-card">
        <div class="kpi-label">今日問卷件數</div>
        <div class="kpi-value">{{ standaloneStats.total }}</div>
        <div class="kpi-sub">{{ board.visitDate }}</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">AI 摘要已就緒</div>
        <div class="kpi-value">{{ standaloneStats.summaryReady }}</div>
        <div class="kpi-sub">可複製貼入 HIS</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">尚未檢視</div>
        <div class="kpi-value" style="color: var(--warn)">
          {{ standaloneStats.total - standaloneStats.viewed }}
        </div>
        <div class="kpi-sub">已檢視 {{ standaloneStats.viewed }} 件</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">紅旗警訊件數</div>
        <div
          class="kpi-value"
          :style="{ color: standaloneStats.redFlags > 0 ? 'var(--danger)' : 'var(--primary-dark)' }"
        >
          {{ standaloneStats.redFlags }}
        </div>
        <div class="kpi-sub">高風險症狀規則</div>
      </div>
    </div>

    <section class="panel" v-if="isStandalone" data-testid="standalone-board-panel">
      <div class="toolbar">
        <div class="pill-group">
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'all' }"
            @click="filterMode = 'all'"
          >
            全部問卷 ({{ standaloneStats.total }})
          </button>
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'waiting_unfilled' }"
            @click="filterMode = 'waiting_unfilled'"
          >
            尚未檢視 ({{ standaloneStats.total - standaloneStats.viewed }})
          </button>
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'red_flags' }"
            @click="filterMode = 'red_flags'"
          >
            紅旗警示 ({{ standaloneStats.redFlags }})
          </button>
        </div>

        <div style="display: flex; gap: 8px; flex-wrap: wrap; align-items: center">
          <input v-model="keyword" type="search" class="input" placeholder="搜尋姓名／主訴" />
          <button type="button" class="btn" @click="emit('toggle-auto-refresh')">
            {{ autoRefresh ? '自動更新中 (10s)' : '已暫停自動更新' }}
          </button>
          <button type="button" class="btn btn-primary" :disabled="loading" @click="emit('refresh')">
            {{ loading ? '更新中…' : '立即更新' }}
          </button>
        </div>
      </div>

      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>姓名</th>
              <th>問卷狀態</th>
              <th>主訴摘要／紅旗</th>
              <th>更新時間</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="filteredStandaloneSessions.length === 0">
              <td colspan="5" style="text-align: center; color: var(--muted); padding: 24px">
                尚無問卷資料，請讓病人掃描「問卷 QR Code」填寫
              </td>
            </tr>
            <tr
              v-for="u in filteredStandaloneSessions"
              :key="u.sessionId"
              :data-testid="`standalone-row-${u.sessionId}`"
            >
              <td><strong>{{ u.maskedName }}</strong></td>
              <td>
                <span class="badge" :class="intakeStatusText(u.status).cls">
                  {{ intakeStatusText(u.status).label }}
                </span>
                <span v-if="u.doctorViewed" class="badge badge-info" style="margin-left: 4px">
                  已檢視
                </span>
              </td>
              <td>
                <div v-if="u.redFlags.length > 0" style="margin-bottom: 4px">
                  <span
                    v-for="rf in u.redFlags"
                    :key="rf.code"
                    class="badge badge-danger"
                    style="margin-right: 4px"
                  >
                    🔴 {{ rf.label }}
                  </span>
                </div>
                <span style="color: var(--muted)">{{ u.chiefComplaintPreview || '—' }}</span>
              </td>
              <td>{{ new Date(u.updatedAt).toLocaleTimeString('zh-TW', { hour12: false }) }}</td>
              <td>
                <button
                  type="button"
                  class="btn btn-primary"
                  style="padding: 4px 10px"
                  :data-testid="`open-session-${u.sessionId}`"
                  @click="emit('open-session', u.sessionId)"
                >
                  查看與複製摘要
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>

    <section class="panel" v-else>
      <div class="toolbar">
        <div class="pill-group">
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'all' }"
            data-testid="filter-all"
            @click="filterMode = 'all'"
          >
            全部 ({{ board?.patients.length ?? 0 }})
          </button>
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'waiting_unfilled' }"
            data-testid="filter-waiting-unfilled"
            @click="filterMode = 'waiting_unfilled'"
          >
            候診未填 ({{ board?.stats.waitingUnfilledCount ?? 0 }})
          </button>
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'step1_only' }"
            @click="filterMode = 'step1_only'"
          >
            僅第 1 頁
          </button>
          <button
            type="button"
            class="pill-btn"
            :class="{ active: filterMode === 'red_flags' }"
            data-testid="filter-red-flags"
            @click="filterMode = 'red_flags'"
          >
            紅旗警示
          </button>
        </div>

        <div style="display: flex; gap: 8px; flex-wrap: wrap; align-items: center">
          <input
            v-model="keyword"
            type="search"
            class="input"
            placeholder="搜尋病歷號／姓名／主訴"
          />
          <button type="button" class="btn" @click="emit('toggle-full-name')">
            {{ showFullName ? '遮蔽姓名' : '顯示全名' }}
          </button>
          <button type="button" class="btn" @click="emit('toggle-auto-refresh')">
            {{ autoRefresh ? '自動更新中 (10s)' : '已暫停自動更新' }}
          </button>
          <button type="button" class="btn btn-primary" :disabled="loading" @click="emit('refresh')">
            {{ loading ? '更新中…' : '立即更新' }}
          </button>
        </div>
      </div>

      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>序號</th>
              <th>病歷號</th>
              <th>姓名</th>
              <th>掛號時間</th>
              <th>看診狀態</th>
              <th>問卷狀態</th>
              <th>主訴摘要／紅旗</th>
              <th>LINE</th>
              <th>摘要</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="filteredPatients.length === 0">
              <td colspan="9" style="text-align: center; color: var(--muted); padding: 24px">
                目前篩選條件下無掛號資料
              </td>
            </tr>
            <tr
              v-for="p in filteredPatients"
              :key="`${p.kcstmr}-${p.queueNo}`"
              :data-testid="`board-row-${p.kcstmr}`"
            >
              <td>{{ p.queueNo || '—' }}</td>
              <td><code>{{ p.kcstmr }}</code></td>
              <td><strong>{{ showFullName ? p.fullName : p.maskedName }}</strong></td>
              <td>{{ p.regTime || '—' }}</td>
              <td>
                <span class="badge" :class="visitStatusText(p).cls">
                  {{ visitStatusText(p).label }}
                </span>
              </td>
              <td>
                <span class="badge" :class="intakeStatusText(p.intakeStatus).cls">
                  {{ intakeStatusText(p.intakeStatus).label }}
                </span>
                <span v-if="p.doctorViewed" class="badge badge-info" style="margin-left: 4px">
                  醫師已看
                </span>
              </td>
              <td>
                <div v-if="p.redFlags.length > 0" style="margin-bottom: 4px">
                  <span
                    v-for="rf in p.redFlags"
                    :key="rf.code"
                    class="badge badge-danger"
                    style="margin-right: 4px"
                  >
                    🔴 {{ rf.label }}
                  </span>
                </div>
                <span style="color: var(--muted)">
                  {{ p.chiefComplaintPreview || '—' }}
                </span>
              </td>
              <td>
                <span v-if="p.lineBound === true" class="badge badge-ok">已綁定</span>
                <span v-else-if="p.lineBound === false" class="badge badge-muted">未綁定</span>
                <span v-else style="color: var(--muted)">—</span>
              </td>
              <td>
                <button
                  v-if="p.sessionId"
                  type="button"
                  class="btn"
                  style="padding: 4px 10px"
                  @click="emit('open-session', p.sessionId)"
                >
                  查看摘要
                </button>
                <span v-else style="color: var(--muted)">—</span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>

    <section
      v-if="board && !isStandalone && board.unmatchedSessions.length > 0"
      class="panel"
      data-testid="unmatched-panel"
    >
      <h3 style="margin: 0 0 10px; font-size: 15px; color: var(--primary-dark)">
        未配對掛號問卷（{{ board.unmatchedSessions.length }} 件）
      </h3>
      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>姓名（遮罩）</th>
              <th>問卷狀態</th>
              <th>主訴／紅旗</th>
              <th>更新時間</th>
              <th>摘要</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="u in board.unmatchedSessions" :key="u.sessionId">
              <td>{{ u.maskedName }}</td>
              <td>{{ intakeStatusText(u.status).label }}</td>
              <td>
                <span
                  v-for="rf in u.redFlags"
                  :key="rf.code"
                  class="badge badge-danger"
                  style="margin-right: 4px"
                >
                  🔴 {{ rf.label }}
                </span>
                {{ u.chiefComplaintPreview || '—' }}
              </td>
              <td>{{ new Date(u.updatedAt).toLocaleTimeString('zh-TW', { hour12: false }) }}</td>
              <td>
                <button
                  type="button"
                  class="btn"
                  style="padding: 4px 10px"
                  @click="emit('open-session', u.sessionId)"
                >
                  查看摘要
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>
  </div>
</template>
