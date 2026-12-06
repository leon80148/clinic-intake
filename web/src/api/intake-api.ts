import type {
  ConfirmIdentityRequest,
  FeedbackOptInRequest,
  FeedbackPageInfo,
  FeedbackPrefillResponse,
  FeedbackSubmitResponse,
  IdentifyRequest,
  IdentifyResponse,
  IntakeStep1Data,
  PublicIntakeConfig,
  SessionRestoreResponse,
  Step1SubmitResponse,
  Step2SubmitRequest,
  Step2SubmitResponse,
} from '../types/intake'

async function postJson<T>(url: string, body: unknown): Promise<T> {
  const res = await fetch(url, {
    method: 'POST',
    credentials: 'include',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  const data = (await res.json()) as { ok?: boolean; error?: string } & T
  if (!res.ok || data.ok === false) {
    throw new Error(data.error || `操作失敗（HTTP ${res.status}）`)
  }
  return data
}

export async function apiGetPublicConfig(): Promise<PublicIntakeConfig | null> {
  try {
    const res = await fetch('/api/intake/public-config')
    if (!res.ok) return null
    return (await res.json()) as PublicIntakeConfig
  } catch {
    return null
  }
}

export async function apiIdentify(payload: IdentifyRequest): Promise<IdentifyResponse> {
  return postJson<IdentifyResponse>('/api/intake/identify', payload)
}

export async function apiConfirmIdentity(
  payload: ConfirmIdentityRequest
): Promise<{ ok: true; mode: string; confirmed: boolean; requiresNameInput?: boolean }> {
  return postJson('/api/intake/confirm-identity', payload)
}

export async function apiSubmitStep1(payload: IntakeStep1Data): Promise<Step1SubmitResponse> {
  return postJson<Step1SubmitResponse>('/api/intake/step1', payload)
}

export async function apiSubmitStep2(payload: Step2SubmitRequest): Promise<Step2SubmitResponse> {
  return postJson<Step2SubmitResponse>('/api/intake/step2', payload)
}

export async function apiRestoreSession(): Promise<SessionRestoreResponse | null> {
  const res = await fetch('/api/intake/session', { credentials: 'include' })
  if (!res.ok) return null
  return (await res.json()) as SessionRestoreResponse
}

export async function apiGetFeedbackPrefill(): Promise<FeedbackPrefillResponse | null> {
  const res = await fetch('/api/intake/feedback-prefill', { credentials: 'include' })
  if (!res.ok) return null
  return (await res.json()) as FeedbackPrefillResponse
}

export async function apiSubmitFeedbackOptIn(
  payload: FeedbackOptInRequest
): Promise<{ ok: true }> {
  return postJson('/api/intake/feedback-opt-in', payload)
}

export async function apiGetFeedbackPage(token: string): Promise<FeedbackPageInfo> {
  const res = await fetch(`/api/feedback/${encodeURIComponent(token)}`)
  const data = (await res.json()) as { ok?: boolean; error?: string } & Omit<FeedbackPageInfo, 'ok'>
  if (!res.ok || data.ok === false) {
    throw new Error(data.error || `連結無效（HTTP ${res.status}）`)
  }
  return data as FeedbackPageInfo
}

export async function apiSubmitFeedbackRating(
  token: string,
  rating: number,
  comment?: string
): Promise<FeedbackSubmitResponse> {
  return postJson<FeedbackSubmitResponse>(`/api/feedback/${encodeURIComponent(token)}`, {
    rating,
    comment,
  })
}

export async function apiMarkGoogleClick(token: string): Promise<void> {
  await fetch(`/api/feedback/${encodeURIComponent(token)}/google-click`, { method: 'POST' })
}

export async function apiOptOutFeedback(token: string): Promise<{ ok: true }> {
  return postJson(`/api/feedback/${encodeURIComponent(token)}/opt-out`, {})
}
