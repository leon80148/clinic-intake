# Clinic AI Pre-Visit Intake — 診所 AI 診前問卷與回饋系統

[![CI](https://github.com/leon80148/clinic-intake/actions/workflows/ci.yml/badge.svg)](https://github.com/leon80148/clinic-intake/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
![Rust](https://img.shields.io/badge/Rust-Axum%200.7-orange.svg)
![Vue 3](https://img.shields.io/badge/Frontend-Vue%203%20%2B%20Vite-42b883.svg)
![PostgreSQL](https://img.shields.io/badge/Database-PostgreSQL%2016-336791.svg)

一套**輕量、安全、可離線部署、HIS 無關（HIS-agnostic）** 的開源診所診前問卷系統（Rust Axum + PostgreSQL + Vue 3）。  
病人在候診室用手機掃描 QR Code 約 2 分鐘填完問卷，系統自動完成紅旗症狀偵測、去識別化與結構化摘要整理，讓醫師在進診間時快速掌握重點；也可選配看診後滿意度追蹤與 Google 評論導流。

---

## 核心特色

- **開箱即用（零 HIS 也可運作）**：內建 `standalone` 模式，單靠 Docker 就能讓診所立即上線——內網看板提供 **AI 客觀摘要檢視** 與 **「一鍵複製貼入任意 HIS 病歷」**。
- **可插拔 `HisAdapter` 三模式架構**：
  - `standalone`（預設）：不依賴任何 HIS，看板直接管理當日問卷並支援手動「標記完診」。
  - `http`：透過 7 個輕量唯讀 JSON REST 端點（僅 2 個必填，其餘可安全降級）串接任何 HIS（耀聖、醫聖、方鼎、杏翔、FHIR 等），附 Python FastAPI 範例，免改 Rust 主程式。
  - `vision_pg`：原生相容展望 HIS PostgreSQL 同步表（`co01m`、`co05o`、`co05b`、`co03l` 等）與現有診間工具。
- **醫療隱私與資安防護**：
  - **雙埠隔離**：病人手機端 `:5410` 與職員內網看版 `:5411` 實體拆埠與分包，`:5411` 會主動阻擋 Cloudflare Proxy 標頭（`CF-Connecting-IP`、`CF-Ray`，回傳 `403`）。
  - **去識別化（PHI Scrubbing）**：姓名、身分證、電話、Email 在送往 AI 模型前自動遮罩（fail-closed）；病歷身分欄位採 HMAC-SHA256 單向比對，預設 30 天自動過期清理；敏感設定於資料庫採 AES-256-GCM 加密儲存。
  - **確定性紅旗警示 + 安全降級**：胸悶痛、喘、高熱等紅旗由固定規則引擎觸發；無 AI API Key 或 AI 逾時時自動無縫降級為臨床規則問卷，絕不卡住病人。
- **簡化佈署與即時熱重載設定**：
  - `Dockerfile` 內建 Vue 3 雙前端 + Rust 多階段建置，僅需 Docker 即可完整部署。
  - 啟動自動執行冪等 SQL Migration（`AUTO_MIGRATE=true`），免手動匯入 Schema。
  - 內建互動式設定精靈 `init`（自動產生金鑰與 Argon2id 密碼雜湊），且管理者可於 `:5411` 設定頁即時更新設定與敏感金鑰（熱重載生效）並一鍵測試 HIS、AI、LINE 與 Email 連線（`test-his`、`test-ai`、`test-line`、`test-email`）。
  - 支援 Cloudflare **Quick Tunnel（免帳號 60 秒試用）** 與 **Named Tunnel（正式網域）**。

---

## 系統架構

```mermaid
flowchart LR
  Patient["病人手機掃碼"] --> Tunnel["Cloudflare Tunnel / HTTPS 反向代理"]
  Tunnel --> Port5410["病人端服務 :5410\nVue 3 App + Intake API\nFail-Closed PHI Scrubbing"]
  Staff["診所內網人員 / 醫師"] --> Port5411["內網看板 :5411\nStaff App + Admin Settings\n阻擋 CF-Connecting-IP / CF-Ray"]
  Port5410 --> DB[("PostgreSQL\nintake.* Schema")]
  Port5411 --> DB
  Port5410 --> Adapter["可插拔 HisAdapter\nstandalone | http | vision_pg"]
  Port5411 --> Adapter
  Port5410 -. "僅傳送去識別化資料\n(未設定或逾時自動降級)" .-> LLM["OpenAI 相容 LLM\nOpenAI / Gemini / Ollama"]
```

---

## 3 分鐘快速啟動（Standalone 模式）

> 僅需安裝 **Docker** 與 **Docker Compose**（若使用互動精靈 `cargo run -- init`，則需本機 Rust 工具鏈；亦可直接複製 `.env.example` 修改）。

```bash
# 1. 產生 .env 設定檔（擇一）
cp .env.example .env          # 手動編輯 INTAKE_HASH_SECRET 與密碼雜湊
# 或使用互動精靈（自動產生隨機金鑰與 Argon2id 密碼雜湊）：
cargo run -- init

# 2. 一行建置前後端並啟動 PostgreSQL + 問卷主服務（啟動時自動建表）
docker compose up -d --build
```

- 病人手機端：`http://localhost:5410`
- 診所內網看版：`http://127.0.0.1:5411`
- 免帳號產生公開掃碼 HTTPS 測試網址：`docker compose --profile quick-tunnel up -d`

---

## 文件導覽

- 新手部署與操作教學（Docker / Tunnel / AI / 內網看板）：[docs/SETUP_GUIDE.md](./docs/SETUP_GUIDE.md)
- 正式環境資安架構、外部 PostgreSQL 與維運指南：[docs/DEPLOYMENT.md](./docs/DEPLOYMENT.md)
- Generic HTTP HIS Bridge 串接規格與範例：[docs/HIS_ADAPTER_SPEC.md](./docs/HIS_ADAPTER_SPEC.md) · [examples/his_bridge_python/main.py](./examples/his_bridge_python/main.py)
- 資安設計與漏洞回報政策：[SECURITY.md](./SECURITY.md)
- 開發指南與貢獻規範：[CONTRIBUTING.md](./CONTRIBUTING.md)

---

## HIS Adapter 三模式比較

| 項目 | `standalone`（預設） | `http`（通用 REST Bridge） | `vision_pg`（展望 PG） |
|---|---|---|---|
| 外部 HIS 需求 | 無 | 自備輕量 HTTP JSON Bridge | 展望同步表 PostgreSQL |
| 病人報到方式 | 生日＋姓名一步填寫 | 掛號自動比對（含撞號消歧＋未同步降級） | 同左 |
| 摘要檢視方式 | `:5411` 內網看版點開＋一鍵複製貼上 | `:5411` 內網看版 ＋ 外接工具直讀 `intake.sessions` | 外接醫師端工具 ＋ `:5411` 看版 |
| 看診後滿意度排程 | 看板點擊「標記完診」觸發 | HIS 回傳完診時間自動觸發 ＋ 支援手動標記 | 讀取完診時間自動觸發 |
| 適用情境 | 初次導入、無工程師駐點診所 | 自行整合各家商業 HIS / FHIR | 展望系統既有環境 |

---

## 開發與測試

```bash
# Rust 格式化檢查、Clippy 與單元／整合測試
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked

# 前端型別檢查、Vitest 測試與雙套打包
cd web
pnpm install --frozen-lockfile
pnpm lint
pnpm test
pnpm build && pnpm build:staff
```

---

## 醫療免責與法規合規聲明（Disclaimer）

- 本專案為**診前資料蒐集與臨床文書輔助工具**，非屬醫療器材（SaMD）或自動化診斷／處方系統；系統產出之問卷摘要、紅旗提醒與選配之鑑別思考參考僅供具備執照之醫療人員臨床輔助參考，**不可取代醫師之專業評估與醫療決策**。
- 實際部署本系統之醫療機構須自行確保符合當地醫療法規與個人資料保護要求（如台灣《醫療法》、《個人資料保護法》或 HIPAA／GDPR 等），包括取得病人知情同意、妥善保管金鑰與存取權限、以及選擇符合規範之 AI 推論端點（高敏感環境建議採用地端模型如 Ollama 或簽署 BAA／DPA 之 API 服務）。

---

## License

本專案以 [MIT License](./LICENSE) 開源釋出。
