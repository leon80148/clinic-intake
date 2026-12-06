import type { HisMode, IntakeSessionStatus, IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question } from '../types/intake'

export type StaffRole = 'frontdesk' | 'admin'
export type StaffAuthMode = 'cookie' | 'trusted_proxy'
export type { HisMode }

export class StaffApiError extends Error {
  status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = 'StaffApiError'
    this.status = status
  }
}

export function staffUrl(path: string): string {
  const normalized = path.startsWith('/') ? path.slice(1) : path
  if (typeof window === 'undefined') return `/${normalized}`
  const pathname = window.location.pathname || '/'
  const baseDir = pathname.endsWith('/')
    ? pathname
    : pathname.slice(0, pathname.lastIndexOf('/') + 1) || '/'
  return `${baseDir}${normalized}`
}

export interface StaffMeResponse {
  ok: true
  role: StaffRole
  authMode?: StaffAuthMode
  actorId?: string | null
  feedbackEnabled: boolean
  publicBaseUrl?: string
  clinicName?: string
  hisMode?: HisMode
}

export interface StaffRedFlag {
  code: string
  label: string
  source: string
  matchedExcerpt: string
  ruleVersion: string
}

export interface StaffBoardPatient {
  kcstmr: string
  queueNo: string
  maskedName: string
  fullName: string
  visitStatus: 'waiting' | 'in_consult' | 'finished' | 'other'
  visitStatusRaw: string
  regTime: string
  consultStartTime: string | null
  consultEndTime: string | null
  room: string | null
  sessionId: string | null
  intakeStatus: IntakeSessionStatus | null
  redFlags: StaffRedFlag[]
  chiefComplaintPreview: string | null
  doctorViewed: boolean
  lineBound: boolean | null
}

export interface UnmatchedBoardSession {
  sessionId: string
  maskedName: string
  status: IntakeSessionStatus
  redFlags: StaffRedFlag[]
  chiefComplaintPreview: string | null
  hasSummary?: boolean
  doctorViewed?: boolean
  feedbackStatus?: string | null
  updatedAt: string
}

export interface StaffBoardResponse {
  ok: true
  visitDate: string
  hisMode?: HisMode
  stats: {
    totalRegistered: number
    filledCount: number
    waitingUnfilledCount: number
    redFlagCount: number
    unmatchedCount: number
  }
  patients: StaffBoardPatient[]
  unmatchedSessions: UnmatchedBoardSession[]
}

export interface IntakeObjectiveSummary {
  chiefComplaintSummary: string
  homeMeasurementsSummary: string
  medicationAndChangesSummary: string
  patientTopQuestion?: string | null
  historyContextBullets: string[]
  historyGapsToAsk: string[]
  subjectiveDraftText: string
}

export interface StaffSessionDetail {
  sessionId: string
  visitDate: string
  kcstmr: string | null
  matchMode: string
  maskedName: string
  status: IntakeSessionStatus
  redFlags: StaffRedFlag[]
  step1: IntakeStep1Data | null
  step2Source: string | null
  step2Questions: IntakeStep2Question[]
  step2Answers: IntakeStep2Answer[]
  summary: IntakeObjectiveSummary | null
  copyableText: string
  doctorViewedAt: string | null
  feedbackStatus: string | null
  createdAt: string
  updatedAt: string
}

export interface HisHealthCheck {
  ok: boolean
  mode: HisMode | string
  detail: string
}

export interface ConsultDurationStats {
  count: number
  medianMinutes: number | null
  p75Minutes: number | null
  avgMinutes: number | null
}

export interface IntakeMetrics {
  fromDate: string
  toDate: string
  totalVisits: number
  sessionsCreated: number
  matchedOrClaimedSessions: number
  step1SubmittedCount: number
  completedCount: number
  summaryReadyBeforeViewCount: number
  doctorViewedCount: number
  subjectiveCopiedCount: number
  redFlagSessionsCount: number
  avgFillSeconds: number | null
  waitingMedianMinutes: number | null
  withIntakeConsult: ConsultDurationStats
  withoutIntakeConsult: ConsultDurationStats
}

export interface FeedbackRequestItem {
  id: string
  sessionId: string | null
  visitDate: string
  kcstmr: string | null
  maskedName: string | null
  hasPhone: boolean
  channelUsed: string | null
  status: string
  visitEndedAt: string | null
  sendAfter: string | null
  sentAt: string | null
  sendError: string | null
  rating: number | null
  comment: string | null
  ratedAt: string | null
  routedTo: string | null
  googleClickedAt: string | null
  emailSentAt: string | null
  handleStatus: 'open' | 'in_progress' | 'resolved'
  handleNote: string | null
  handledAt: string | null
  createdAt: string
  updatedAt: string
}

export interface FeedbackStats {
  totalRequests: number
  sentCount: number
  ratedCount: number
  avgRating: number | null
  fiveStarCount: number
  lowStarCount: number
  openLowStarCount: number
  lineSentCount: number
  smsSentCount: number
  googleClickCount: number
  starDistribution: [number, number, number, number, number]
}

export interface LineQuotaInfo {
  type?: string | null
  value?: number | null
  used?: number | null
  remaining?: number | null
  consumptionRate?: number | null
  resetDate?: string | null
}

export interface StaffFeedbackResponse {
  ok: true
  stats: FeedbackStats
  items: FeedbackRequestItem[]
  lineQuota: LineQuotaInfo | null
}

export interface EditableSettings {
  clinicName: string
  feedbackEnabled: boolean
  googleReviewUrl: string
  feedbackDelayMinutes: number
  feedbackSendWindow: string
  feedbackMinDaysBetween: number
  feedbackAlertTo: string
  clinicLineOaUrl: string
  hidePhoneWhenNoSms: boolean
  retentionDays: number
  includeCompletedRegistrations: boolean
  publicBaseUrl: string
  staffBaseUrl: string
  ddxAutoEnabled: boolean
  aiProvider: string
  aiBaseUrl: string
  aiModel: string
  aiSummaryModel: string
  aiStep2TimeoutMs: number
  aiSummaryTimeoutMs: number
  lineGatewayBaseUrl: string
  smtpHost: string
  smtpPort: number
  smtpUser: string
  smtpFrom: string
  smsProvider: string
  smsApiUrl: string
  smsUser: string
}

export type SecretSource = 'db' | 'env' | 'unset'

export interface SecretSources {
  aiApiKey: SecretSource
  smtpPassword: SecretSource
  lineGatewayApiKey: SecretSource
  smsPassword: SecretSource
  smsBearerToken: SecretSource
}

export type SecretPatchAction =
  | { action: 'keep' }
  | { action: 'clear' }
  | { action: 'set'; value: string }

export interface SecretsPatch {
  aiApiKey?: SecretPatchAction
  smtpPassword?: SecretPatchAction
  lineGatewayApiKey?: SecretPatchAction
  smsPassword?: SecretPatchAction
  smsBearerToken?: SecretPatchAction
}

export interface IntegrationStatus {
  hisMode: HisMode | string
  hisBridgeConfigured: boolean
  aiConfigured: boolean
  aiModel: string
  aiSummaryModel: string
  ddxAutoEnabled: boolean
  lineGatewayConfigured: boolean
  smtpConfigured: boolean
  smsConfigured: boolean
  smsProvider: string
  usingCustomFrontdeskPassword: boolean
  usingCustomAdminPassword: boolean
}

export interface StaffSettingsResponse {
  ok: true
  settings: EditableSettings
  secretSources?: SecretSources
  status: IntegrationStatus
}

async function requestJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(staffUrl(url), { credentials: 'include', ...init })
  let data: ({ ok?: boolean; error?: string } & T) | null = null
  try {
    data = (await res.json()) as { ok?: boolean; error?: string } & T
  } catch {
    data = null
  }
  if (!res.ok || !data || data.ok === false) {
    throw new StaffApiError(data?.error || `HTTP ${res.status}`, res.status)
  }
  return data
}

export async function apiStaffMe(): Promise<StaffMeResponse | null> {
  const res = await fetch(staffUrl('/api/staff/me'), { credentials: 'include' })
  if (!res.ok) return null
  return (await res.json()) as StaffMeResponse
}

export async function apiStaffLogin(
  role: StaffRole,
  password: string
): Promise<{
  ok: true
  role: StaffRole
  authMode?: StaffAuthMode
  feedbackEnabled: boolean
  publicBaseUrl?: string
  clinicName?: string
  hisMode?: HisMode
}> {
  return requestJson('/api/staff/login', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ role, password }),
  })
}

export async function apiStaffLogout(): Promise<void> {
  await fetch(staffUrl('/api/staff/logout'), { method: 'POST', credentials: 'include' })
}

export async function apiStaffBoard(date?: string): Promise<StaffBoardResponse> {
  const qs = date ? `?date=${encodeURIComponent(date)}` : ''
  return requestJson<StaffBoardResponse>(`/api/staff/board${qs}`)
}

export async function apiStaffMetrics(
  from?: string,
  to?: string
): Promise<{ ok: true; metrics: IntakeMetrics }> {
  const params = new URLSearchParams()
  if (from) params.set('from', from)
  if (to) params.set('to', to)
  const qs = params.toString() ? `?${params.toString()}` : ''
  return requestJson(`/api/staff/metrics${qs}`)
}

export async function apiStaffFeedback(params?: {
  status?: string
  rating?: string
}): Promise<StaffFeedbackResponse> {
  const qs = new URLSearchParams()
  if (params?.status) qs.set('status', params.status)
  if (params?.rating) qs.set('rating', params.rating)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  return requestJson<StaffFeedbackResponse>(`/api/staff/feedback${suffix}`)
}

export async function apiUpdateFeedbackHandling(
  id: string,
  handleStatus: 'open' | 'in_progress' | 'resolved',
  handleNote: string
): Promise<{ ok: true; item: FeedbackRequestItem }> {
  return requestJson(`/api/staff/feedback/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ handleStatus, handleNote }),
  })
}

export async function apiStaffGetSettings(): Promise<StaffSettingsResponse> {
  return requestJson<StaffSettingsResponse>('/api/staff/settings')
}

export async function apiStaffSaveSettings(
  settings: EditableSettings & { secrets?: SecretsPatch }
): Promise<{ ok: true; settings: EditableSettings; secretSources?: SecretSources }> {
  return requestJson('/api/staff/settings', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(settings),
  })
}

export async function apiStaffTestAi(): Promise<{ ok: true; model?: string; latencyMs?: number }> {
  return requestJson('/api/staff/settings/test-ai', { method: 'POST' })
}

export async function apiStaffChangePassword(
  role: StaffRole,
  newPassword: string
): Promise<{ ok: true }> {
  return requestJson('/api/staff/settings/password', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ role, newPassword }),
  })
}

export async function apiStaffTestEmail(): Promise<{ ok: true; sentTo: string[] }> {
  return requestJson('/api/staff/settings/test-email', { method: 'POST' })
}

export async function apiStaffTestLine(): Promise<{ ok: true; quota: LineQuotaInfo | null }> {
  return requestJson('/api/staff/settings/test-line', { method: 'POST' })
}

export async function apiStaffTestHis(): Promise<HisHealthCheck> {
  const res = await fetch(staffUrl('/api/staff/settings/test-his'), {
    method: 'POST',
    credentials: 'include',
  })
  return (await res.json()) as HisHealthCheck
}

export async function apiStaffSessionDetail(
  sessionId: string
): Promise<{ ok: true; detail: StaffSessionDetail }> {
  return requestJson(`/api/staff/sessions/${encodeURIComponent(sessionId)}`)
}

export async function apiStaffMarkCopied(sessionId: string): Promise<{ ok: true }> {
  return requestJson(`/api/staff/sessions/${encodeURIComponent(sessionId)}/copied`, {
    method: 'POST',
  })
}

export async function apiStaffMarkFinished(
  sessionId: string
): Promise<{ ok: true; scheduled: boolean }> {
  return requestJson(`/api/staff/sessions/${encodeURIComponent(sessionId)}/mark-finished`, {
    method: 'POST',
  })
}
