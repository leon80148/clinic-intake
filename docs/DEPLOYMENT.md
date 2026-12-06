# Clinic AI Pre-Visit Intake — 正式環境部署與維運指南

本文件說明如何於診所正式環境部署、隔離與維運 `clinic-intake`。若您剛開始導入或試用，請先參考 [SETUP_GUIDE.md](./SETUP_GUIDE.md)。

---

## 1. 安全架構原則

- **雙埠實體隔離**：病人端服務（預設 `PORT=5410`）與職員內網看板（預設 `STAFF_BIND=127.0.0.1:5411`）分屬兩個獨立的 Axum Router 與 TCP Listener。
- **絕對禁止對外暴露 `:5411`**：職員內網看板除綁定內網／本機外，程式層也會主動阻擋帶有任何 Cloudflare Proxy 標頭（`CF-Connecting-IP`、`CF-Ray`）的請求並回傳 `403 Forbidden`。
- **禁止與高權限院內病歷 API 共用行程**：外網 Tunnel 僅允許連向病人端 `:5410`，且透過 Docker Network 將 `cloudflared` 隔離於 edge 網路，使其無法直接觸及資料庫。
- **最小權限落地**：所有問卷與回饋資料僅存放於診所自己的 PostgreSQL `intake.*` Schema，不存放於任何外部雲端資料庫。

---

## 2. PostgreSQL 初始化與最小權限帳號

### 自動建表（預設）
當 `.env` 設定 `AUTO_MIGRATE=true` 時，伺服器啟動會自動依序執行 `sql/001` ～ `sql/004` 的冪等 Migration（適用於 Docker Compose 內建資料庫或已授權建表的獨立 PostgreSQL）。

### 手動建表（連接既有無建表權限的外部 PostgreSQL）
若由 DBA 管理資料庫，請依序執行：
```bash
psql -h <PG_HOST> -U postgres -d <PG_DATABASE> -f sql/001_init_intake_schema.sql
psql -h <PG_HOST> -U postgres -d <PG_DATABASE> -f sql/002_feedback.sql
psql -h <PG_HOST> -U postgres -d <PG_DATABASE> -f sql/003_app_settings.sql
psql -h <PG_HOST> -U postgres -d <PG_DATABASE> -f sql/004_his_agnostic.sql
```
並參考 `sql/001`、`sql/002`、`sql/003` 檔案底部的註解，為應用帳號 `intake_app` 授予 `intake.*` 最小權限（若使用 `vision_pg` 模式，僅授予展望同步表唯讀 `SELECT` 權限）。

---

## 3. 環境變數與憑證設定

使用內建互動精靈產生 `.env`，或複製 `.env.example` 手動設定：

```bash
cargo run -- init
```

關鍵項目檢查清單：
- `INTAKE_HASH_SECRET`：至少 32 字元隨機金鑰（建議 `openssl rand -hex 32`）。用於身份比對 HMAC-SHA256 雜湊與資料庫內設定加密（AES-256-GCM）。若同時整合外部醫師端認領 API，兩端須使用相同密鑰。
- `PG_*`：PostgreSQL 連線資訊；建議在正式環境使用最小權限的 `intake_app` 帳號。
- `AI_API_KEY`：OpenAI 相容介面金鑰；留空時系統會自動以確定性題庫與結構化摘要安全運行。
- **內網職員看板（建議啟用）**：
  - 使用執行檔產生 Argon2id 密碼雜湊：`clinic-intake hash-password`
  - 於 `.env` 設定 `STAFF_ENABLED=true`、`STAFF_BIND=0.0.0.0:5411`（或指定內網網卡 IP），並將產生的 `$argon2id$...` 雜湊以單引號 `'...'` 包住後填入 `STAFF_FRONTDESK_PASSWORD_HASH` 與 `STAFF_ADMIN_PASSWORD_HASH`。
  - **防火牆規則**：僅允許診所內網網段存取 TCP `5411`，**絕對不要**將 `5411` 加入 Cloudflare Tunnel 或對外反向代理。
- **看診後回饋管理（選用）**：
  - `FEEDBACK_ENABLED=true`、`PUBLIC_BASE_URL=https://intake.yourclinic.example`、`GOOGLE_REVIEW_URL=https://search.google.com/local/writereview?placeid=<PLACE_ID>`。
  - **LINE 優先推播**：填入 `LINE_GATEWAY_BASE_URL` 與 `LINE_GATEWAY_API_KEY`。
  - **簡訊備援**：設定 `SMS_PROVIDER=mitake`（或 `webhook`）與對應認證欄位。
  - **1–4 星院內 Email 通知**：建議使用 SMTP（例如 Gmail 應用程式密碼），填入 `SMTP_HOST`、`SMTP_PORT`、`SMTP_USER`、`SMTP_PASSWORD`、`FEEDBACK_ALERT_TO`。
- **即時動態設定與熱重載（Hot-Reload）**：
  - 管理者可直接在 `:5411` 內網看板「設定」分頁線上修改診所資訊、AI 模型／端點、保留天數、回饋參數及各通道金鑰（AI Key、SMTP 密碼、LINE Gateway Key、SMS 憑證）。
  - 所有設定寫入 PostgreSQL `intake.app_settings`（敏感金鑰以 `INTAKE_HASH_SECRET` 衍生金鑰進行 AES-256-GCM 加密儲存），儲存後立即生效於執行中的 LLM / LINE / SMTP / SMS 客戶端，無須重啟容器。

---

## 4. 建置與啟動

### 方案 A：Docker Compose（推薦）

`Dockerfile` 內建多階段建置（自動編譯 Vue 3 雙前端與 Rust Release 執行檔）：

```bash
# 啟動核心服務（PostgreSQL + clinic-intake）
docker compose up -d --build

# 若使用 Cloudflare Named Tunnel（需先填入 CLOUDFLARE_TUNNEL_TOKEN）
docker compose --profile tunnel up -d --build
```

### 方案 B：原生執行檔部署

```bash
# 1. 建置行動版前端（web/dist）與內網職員看板（web/dist-staff）
cd web && pnpm install --frozen-lockfile && pnpm build && pnpm build:staff && cd ..

# 2. 執行測試並建置 Rust 正式執行檔
cargo test --locked
cargo build --release --locked

# 3. 啟動（Linux / macOS）
./target/release/clinic-intake

# 3. 啟動（Windows PowerShell）
.\scripts\start-intake-server.ps1
```

驗證健康檢查：
```bash
curl http://127.0.0.1:5410/health
# 若啟用內網看板：
curl http://127.0.0.1:5411/health
```

---

## 5. Cloudflare Tunnel 設定

1. **Docker Named Tunnel（建議）**：於 Cloudflare Zero Trust 建立 Tunnel 後將 Token 填入 `.env` 的 `CLOUDFLARE_TUNNEL_TOKEN`，在 Public Hostname 將 `intake.yourclinic.example` 指向 `http://clinic-intake:5410`（勿設定 `5411`），啟動 `--profile tunnel`。
2. **主機既有 `cloudflared`**：可參考 [cloudflared-ingress-snippet.yml](./cloudflared-ingress-snippet.yml)，僅將問卷子網域導向 `http://127.0.0.1:5410`。
3. 建議於 Cloudflare WAF 針對問卷網域設定服務地區存取原則（例如僅允許診所所在國家／地區 IP），並保持免登入讓病人掃碼即可填寫。

---

## 6. 緊急停用（Break-Glass）

1. 立即停止服務（`docker compose down` 或停止 `clinic-intake` 行程），或於 Cloudflare Tunnel 移除對外 Public Hostname 並撤下櫃台 QR Code。
2. 既有 `intake.sessions` 將於 `INTAKE_RETENTION_DAYS`（預設 30 天，背景任務自動清理）到期後自動清除；稽核軌跡保留於 `intake.audit_logs`。
