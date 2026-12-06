export type HisMode = 'standalone' | 'http' | 'vision_pg'

export interface PublicIntakeConfig {
  ok: true
  clinicName: string
  hisMode: HisMode
}

export type IntakeMatchMode = 'matched' | 'unmatched_fallback' | 'claimed'
export type IntakeSessionStatus =
  | 'created'
  | 'step1_submitted'
  | 'step2_ready'
  | 'completed'
  | 'summary_ready'
  | 'summary_failed'
export type IntakeStep2Source = 'ai_personalized' | 'ai_symptom_only' | 'rule_fallback' | 'skipped'

export interface IntakeHomeMeasurements {
  systolicBp?: number | null
  diastolicBp?: number | null
  bloodGlucose?: number | null
  glucoseTiming?: 'fasting' | 'postprandial' | 'random' | null
  temperatureC?: number | null
  weightKg?: number | null
  skipped?: boolean
}

export interface IntakeMedicationStatus {
  adherence: 'regular' | 'occasional_miss' | 'stopped_or_reduced' | 'no_chronic_meds'
  hasSideEffects: boolean
  sideEffectNote?: string
  hasExternalVisitOrOtc: boolean
  externalVisitOrOtcNote?: string
}

export interface IntakeSafetyBackground {
  hasAllergies: 'no' | 'yes' | 'unknown'
  allergyNote?: string
  pregnancyOrLactation: 'no' | 'yes' | 'na'
}

export interface IntakeStep1Data {
  visitPurposes: string[]
  symptoms: string[]
  symptomDuration: string
  chiefComplaintNote?: string
  homeMeasurements: IntakeHomeMeasurements
  medicationStatus: IntakeMedicationStatus
  topQuestionForDoctor?: string
  safetyBackground: IntakeSafetyBackground
  lifestyleChanges: string[]
}

export interface IntakeStep2Question {
  id: string
  prompt: string
  type: 'single_choice' | 'multi_choice'
  options: string[]
  allowText?: boolean
}

export interface IntakeStep2Answer {
  questionId: string
  selectedOptions: string[]
  freeText?: string
}

export interface IdentifyRequest {
  birthDate: string
  identifier: string
  consentAccepted: boolean
  consentVersion: string
}

export interface IdentifyResponse {
  ok: true
  sessionId: string
  mode: IntakeMatchMode
  requiresNameConfirm: boolean
  maskedName?: string
  requiresNameInput: boolean
  requiresDisambiguation: boolean
  disambiguationHint?: 'name' | 'id_last4'
  expandSafetyBackground: boolean
}

export interface ConfirmIdentityRequest {
  confirmed?: boolean
  supplementalIdentifier?: string
  fallbackName?: string
}

export interface Step1SubmitResponse {
  ok: true
  status: IntakeSessionStatus
  step2Source: IntakeStep2Source
  questions: IntakeStep2Question[]
}

export interface Step2SubmitRequest {
  answers: IntakeStep2Answer[]
  skipped?: boolean
}

export interface Step2SubmitResponse {
  ok: true
  status: IntakeSessionStatus
}

export interface SessionRestoreResponse {
  ok: true
  session: {
    id: string
    mode: IntakeMatchMode
    status: IntakeSessionStatus
    confirmedIdentity: boolean
    requiresNameConfirm: boolean
    maskedName?: string
    requiresNameInput: boolean
    expandSafetyBackground: boolean
    step1: IntakeStep1Data | null
    step2Questions: IntakeStep2Question[]
    step2Answers: IntakeStep2Answer[]
  }
}

export function buildPatientConsentText(clinicName: string, hisMode: HisMode): string {
  const safeClinic = clinicName.trim() || '本診所'
  const hisClause =
    hisMode === 'standalone'
      ? ''
      : '身分核對成功後，系統可參考您在本診所最近三次門診的診斷與處方。'
  return `本問卷協助${safeClinic}醫師了解您這次的症狀與居家狀況。${hisClause}問卷資料經去識別化後，由系統協助提出補充問題並整理給醫師參考，不作為醫療診斷。問卷資料將於 30 天後自動刪除。您也可以略過問卷，等候叫號看診。`
}

export const INTAKE_PATIENT_CONSENT_TEXT = buildPatientConsentText('本診所', 'standalone')

export const VISIT_PURPOSE_OPTIONS = [
  '身體不適／新症狀',
  '慢性病回診領藥',
  '看檢查或抽血報告',
  '成人健檢／疫苗',
  '其他諮詢',
] as const

export const SYMPTOM_CHIP_OPTIONS = [
  '發燒',
  '咳嗽',
  '流鼻水／鼻塞',
  '喉嚨痛',
  '頭暈',
  '頭痛',
  '胸悶痛',
  '喘',
  '腹痛',
  '腹瀉／噁心',
  '關節／肌肉痛',
  '皮膚紅疹／癢',
  '失眠／疲倦',
  '其他不適',
] as const

export const SYMPTOM_DURATION_OPTIONS = [
  '無特別不適',
  '今天剛開始',
  '2–3 天',
  '4–7 天',
  '1–4 週',
  '1 個月以上',
] as const

export const LIFESTYLE_CHANGE_OPTIONS = [
  '皆無明顯變化',
  '睡眠變差',
  '食慾明顯變化',
  '近期壓力較大',
  '抽菸／飲酒增加',
  '運動量減少',
] as const

export interface FeedbackPrefillResponse {
  ok: true
  enabled: boolean
  alreadyOptedIn: boolean
  lineBound: boolean
  maskedPhone: string | null
  smsAvailable?: boolean
  hidePhoneWhenNoSms?: boolean
  clinicLineOaUrl?: string
}

export interface FeedbackOptInRequest {
  consentAccepted: boolean
  useOnFilePhone?: boolean
  phone?: string
}

export interface FeedbackPageInfo {
  ok: true
  clinicName: string
  visitDate: string
  status: string
  alreadyRated: boolean
  rating: number | null
  routedTo: 'google_cta' | 'internal_with_link' | null
  expired: boolean
  optedOut: boolean
  googleReviewUrl: string
}

export interface FeedbackSubmitResponse {
  ok: true
  rating: number
  routedTo: 'google_cta' | 'internal_with_link'
  googleReviewUrl: string
}
