<script setup lang="ts">
import { onMounted, ref } from 'vue'
import {
  apiStaffFeedback,
  apiUpdateFeedbackHandling,
  type FeedbackRequestItem,
  type FeedbackStats,
  type LineQuotaInfo,
} from './staff-api'

const loading = ref(false)
const error = ref('')
const items = ref<FeedbackRequestItem[]>([])
const stats = ref<FeedbackStats | null>(null)
const lineQuota = ref<LineQuotaInfo | null>(null)

const filterStatus = ref('all')
const filterRating = ref('')
const editingId = ref<string | null>(null)
const editHandleStatus = ref<'open' | 'in_progress' | 'resolved'>('open')
const editHandleNote = ref('')
const savingId = ref<string | null>(null)

async function load() {
  loading.value = true
  error.value = ''
  try {
    const res = await apiStaffFeedback({
      status: filterStatus.value !== 'all' ? filterStatus.value : undefined,
      rating: filterRating.value || undefined,
    })
    items.value = res.items
    stats.value = res.stats
    lineQuota.value = res.lineQuota
  } catch (err) {
    error.value = err instanceof Error ? err.message : '無法讀取回饋資料'
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  void load()
})

function startEdit(item: FeedbackRequestItem) {
  editingId.value = item.id
  editHandleStatus.value = item.handleStatus
  editHandleNote.value = item.handleNote ?? ''
}

async function saveEdit(id: string) {
  savingId.value = id
  try {
    const res = await apiUpdateFeedbackHandling(id, editHandleStatus.value, editHandleNote.value)
    const idx = items.value.findIndex((i) => i.id === id)
    if (idx !== -1) {
      items.value[idx] = res.item
    }
    editingId.value = null
    void load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : '更新失敗'
  } finally {
    savingId.value = null
  }
}

function handleLabel(s: string): { label: string; cls: string } {
  switch (s) {
    case 'resolved':
      return { label: '已結案', cls: 'badge-ok' }
    case 'in_progress':
      return { label: '處理中', cls: 'badge-warn' }
    default:
      return { label: '待處理', cls: 'badge-danger' }
  }
}
</script>

<template>
  <div>
    <div v-if="error" class="error-box">{{ error }}</div>

    <div class="kpi-grid" v-if="stats">
      <div class="kpi-card">
        <div class="kpi-label">平均星數／已評分數</div>
        <div class="kpi-value">
          {{ stats.avgRating !== null ? `${stats.avgRating.toFixed(2)} ★` : '—' }}
        </div>
        <div class="kpi-sub">已評 {{ stats.ratedCount }} / 已送 {{ stats.sentCount }} 則</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">5 星評價／Google 點擊</div>
        <div class="kpi-value" style="color: var(--ok)">{{ stats.fiveStarCount }}</div>
        <div class="kpi-sub">前往 Google 點擊 {{ stats.googleClickCount }} 次</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">待處理 1–4 星回饋</div>
        <div
          class="kpi-value"
          :style="{ color: stats.openLowStarCount > 0 ? 'var(--danger)' : 'var(--primary-dark)' }"
        >
          {{ stats.openLowStarCount }}
        </div>
        <div class="kpi-sub">累計低星共 {{ stats.lowStarCount }} 件</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">傳訊管道／LINE 剩餘額度</div>
        <div class="kpi-value">LINE {{ stats.lineSentCount }} / 簡訊 {{ stats.smsSentCount }}</div>
        <div class="kpi-sub">
          {{ lineQuota?.remaining != null ? `LINE 本月剩餘 ${lineQuota.remaining} 則` : 'LINE 配額未查詢' }}
        </div>
      </div>
    </div>

    <section class="panel">
      <div class="toolbar">
        <div style="display: flex; gap: 8px; flex-wrap: wrap; align-items: center">
          <select v-model="filterStatus" class="select" @change="load">
            <option value="all">全部狀態</option>
            <option value="rated">已評分</option>
            <option value="sent">已發送待評</option>
            <option value="scheduled">排程中</option>
            <option value="waiting_visit">候診中</option>
            <option value="failed">發送失敗</option>
            <option value="opted_out">已退訂</option>
          </select>
          <select v-model="filterRating" class="select" @change="load">
            <option value="">全部星數</option>
            <option value="5">5 星</option>
            <option value="4">4 星</option>
            <option value="3">3 星</option>
            <option value="2">2 星</option>
            <option value="1">1 星</option>
          </select>
        </div>

        <button type="button" class="btn btn-primary" :disabled="loading" @click="load">
          {{ loading ? '載入中…' : '重新整理' }}
        </button>
      </div>

      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>看診日</th>
              <th>病人／病歷號</th>
              <th>管道／狀態</th>
              <th>星數</th>
              <th>意見內容</th>
              <th>處理狀態</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="items.length === 0">
              <td colspan="7" style="text-align: center; color: var(--muted); padding: 24px">
                尚無符合條件的回饋紀錄
              </td>
            </tr>
            <tr v-for="item in items" :key="item.id">
              <td>{{ item.visitDate }}</td>
              <td>
                <div>{{ item.maskedName || '未填' }}</div>
                <code v-if="item.kcstmr">{{ item.kcstmr }}</code>
              </td>
              <td>
                <span class="badge badge-info" style="margin-right: 4px">
                  {{ item.channelUsed === 'line' ? 'LINE' : item.channelUsed === 'sms' ? '簡訊' : '待定' }}
                </span>
                <span class="badge badge-muted">{{ item.status }}</span>
                <div v-if="item.sendError" style="color: var(--danger); font-size: 12px">
                  {{ item.sendError }}
                </div>
              </td>
              <td>
                <strong v-if="item.rating" style="font-size: 16px">
                  {{ item.rating }} ★
                </strong>
                <span v-else style="color: var(--muted)">—</span>
              </td>
              <td style="max-width: 320px">
                <div>{{ item.comment || '—' }}</div>
                <div v-if="item.handleNote" style="font-size: 12px; color: var(--primary-dark); margin-top: 4px">
                  備註：{{ item.handleNote }}
                </div>
              </td>
              <td>
                <template v-if="item.rating && item.rating <= 4">
                  <span class="badge" :class="handleLabel(item.handleStatus).cls">
                    {{ handleLabel(item.handleStatus).label }}
                  </span>
                </template>
                <span v-else-if="item.rating === 5" class="badge badge-ok">
                  {{ item.googleClickedAt ? '已點擊 Google' : '已導引 Google' }}
                </span>
                <span v-else style="color: var(--muted)">—</span>
              </td>
              <td>
                <div v-if="editingId === item.id" style="display: flex; flex-direction: column; gap: 6px; min-width: 190px">
                  <select v-model="editHandleStatus" class="select">
                    <option value="open">待處理</option>
                    <option value="in_progress">處理中</option>
                    <option value="resolved">已結案</option>
                  </select>
                  <input
                    v-model="editHandleNote"
                    type="text"
                    class="input"
                    placeholder="內部處理備註"
                  />
                  <div style="display: flex; gap: 6px">
                    <button
                      type="button"
                      class="btn btn-primary"
                      :disabled="savingId === item.id"
                      @click="saveEdit(item.id)"
                    >
                      儲存
                    </button>
                    <button type="button" class="btn" @click="editingId = null">取消</button>
                  </div>
                </div>
                <button
                  v-else-if="item.rating && item.rating <= 4"
                  type="button"
                  class="btn"
                  @click="startEdit(item)"
                >
                  更新處理
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>
  </div>
</template>
