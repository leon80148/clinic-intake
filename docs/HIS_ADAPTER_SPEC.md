# Generic HTTP HIS Bridge 規格 (`HIS_ADAPTER=http`)

若您的診所使用耀聖、醫聖、方鼎、杏翔、雲端 WebVision、FHIR 或自建 HIS，無需修改本系統 Rust 原始碼，只要用任何語言（Python / Node.js / C# / Go）寫一支輕量唯讀 REST API 服務實作以下端點，並於 `.env` 設定：

```env
HIS_ADAPTER=http
HIS_BRIDGE_BASE_URL=http://127.0.0.1:5500
HIS_BRIDGE_API_KEY=your-shared-secret
HIS_BRIDGE_TIMEOUT_MS=3000
```

> 完整可執行參考實作見：[examples/his_bridge_python/main.py](../examples/his_bridge_python/main.py)

---

## 認證方式

若設定了 `HIS_BRIDGE_API_KEY`，Rust 核心會在每個請求帶上 HTTP Header：
```http
Authorization: Bearer <HIS_BRIDGE_API_KEY>
```
**強烈建議僅將 Bridge 綁定於內網（`127.0.0.1` 或 LAN IP），絕不對外網公開。**

---

## 端點一覽與降級規則

所有端點皆為唯讀 `GET`，預設 timeout 為 3000ms。若某個進階端點尚未實作，只要回傳 `404` 或 `501`，本系統會安全降級而不影響問卷主流程。

### 1. `GET /v1/health`（必填）
供「設定 → 測試 HIS 連線」檢查。
```json
{ "ok": true, "detail": "已連線至 XX HIS Bridge" }
```

### 2. `GET /v1/patients/match`（身分比對，必填）
Query 參數：
- `date`: `YYYY-MM-DD`
- `birth`: `YYYY-MM-DD`（西元）
- `birthRoc`: `YYYMMDD`（民國 7 碼）
- `method`: `id_last4` | `name`
- `value`: 使用者輸入並正規化後的字串
- `includeCompleted`: `true` | `false`

回應（最多回傳 5 筆）：
```json
{
  "patients": [
    {
      "patientKey": "P000123",
      "patientName": "王小明",
      "gender": "男",
      "birthDate": "1980-03-15",
      "idLast4": "6789"
    }
  ]
}
```
> 若提供 `birthDate`（`YYYY-MM-DD`），後端會自動轉成 `birthRoc` 供延遲補配對使用，您不必自行換算民國年。

### 3. `GET /v1/patients/today?date=YYYY-MM-DD`（選填，延遲補配對）
回傳今日所有已掛號／預約病人列表，格式同 `/v1/patients/match` 的 `patients` 陣列。

### 4. `GET /v1/queue/today?date=YYYY-MM-DD`（內網看版名單）
回應：
```json
{
  "queue": [
    {
      "patientKey": "P000123",
      "queueNo": "0001",
      "fullName": "王小明",
      "visitStatus": "waiting",
      "visitStatusRaw": "候診中",
      "regTime": "09:05",
      "consultStartTime": null,
      "consultEndTime": null,
      "room": "診間1"
    }
  ]
}
```
`visitStatus` 建議值：`waiting` | `in_consult` | `finished` | `other`。

### 5. `GET /v1/patients/{patientKey}/context?before=YYYY-MM-DD`（選填，個人化 AI 追問與手機預帶）
回傳病人的去識別化前病史與手機號碼（系統在送往 AI 前仍會再次執行 PHI Scrubbing）：
```json
{
  "name": "王小明",
  "mobile": "0912345678",
  "history": {
    "ageYears": 46,
    "gender": "男",
    "visitCountLast12Months": 3,
    "lastVisitDaysAgo": 28,
    "recentDiagnoses": ["Essential hypertension"],
    "activeMedications": ["Amlodipine 5mg QD"],
    "abnormalLabHints": []
  },
  "recentVisits": [
    {
      "diagnoses": ["Essential hypertension"],
      "medications": ["Amlodipine 5mg QD"]
    }
  ]
}
```

### 6. `GET /v1/visits/ended?date=YYYY-MM-DD&patientKey=...`（選填，完診自動排程回饋）
```json
{ "endedAt": "2026-12-07T01:26:30Z" }
```

### 7. `GET /v1/metrics/visits?from=YYYY-MM-DD&to=YYYY-MM-DD`（選填，成效指標看診時長對照）
```json
{
  "totalVisits": 120,
  "waitingMedianMinutes": 11.5,
  "visits": [
    { "date": "2026-12-07", "patientKey": "P000123", "consultMinutes": 4.2 }
  ]
}
```
系統會自動將 `visits` 與有填問卷的 `patientKey` 交叉比對並計算中位數、P75 與平均值。
