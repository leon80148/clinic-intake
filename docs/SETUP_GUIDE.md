# 診所部署與設定教學指南

本專案採用「**單一容器＋內建自動 Migration＋可插拔 HIS Adapter**」架構，從個人試用到診所正式上線都只需要修改一個 `.env` 檔。

---

## 第一步：選擇您的使用情境

| 模式 (`HIS_ADAPTER`) | 適用對象 | 需準備什麼 |
|---|---|---|
| **`standalone`（預設）** | 不接任何 HIS、先快速上線、或診所櫃台獨立作業 | 只需 Docker（內建 PostgreSQL） |
| **`http`** | 想整合耀聖 / 醫聖 / 方鼎 / 杏翔 / FHIR / 自建資料庫 | 上述環境 ＋ 一支輕量 REST Bridge（見 [HIS_ADAPTER_SPEC.md](./HIS_ADAPTER_SPEC.md)） |
| **`vision_pg`** | 已將展望 HIS 同步至 PostgreSQL（`co01m`/`co05t`/`co03l`） | 既有展望同步 PG 連線資訊 |

---

## 第二步：一分鐘產生 `.env` 設定檔

先建置或直接透過內建設定精靈產生 `.env`（會自動產生隨機 HMAC 金鑰並自動雜湊櫃台／管理者密碼）：

```bash
# 本機有 Rust 環境：
cargo run -- init

# 若要手動編輯：
cp .env.example .env
```

> Docker Compose 提醒：`.env` 中若包含 `$argon2id$...` 密碼雜湊，**必須用單引號 `'...'` 包起來**，例如 `STAFF_ADMIN_PASSWORD_HASH='$argon2id$...'`，否則 `$` 會被 Docker Compose 當成空變數。內建的 `init` 指令已會自動幫您加好單引號。

啟動基礎服務（`Dockerfile` 會自動建置前後端，內建 PostgreSQL 會自動建立 Schema，無需本機安裝 Node 或手動 `psql`）：
```bash
docker compose up -d --build
```

啟動後可在本機開啟：
- 病人手機問卷：`http://localhost:5410`
- **內網診所看板**：`http://127.0.0.1:5411`（可查看與一鍵複製問卷摘要、列印 QR Code 立牌、調整診所名稱與設定）

---

## 第三步：讓病人手機連得上（Cloudflare Tunnel 簡化方案）

手機掃 QR Code 必須連線到診所伺服器。依您目前階段選擇最省事的一種：

### 方案 A：免帳號 60 秒試用（Quick Tunnel）
不需網域、不用註冊 Cloudflare 帳號，只要加上 `--profile quick-tunnel`：
```bash
docker compose --profile quick-tunnel up -d
docker logs clinic-intake-quick-tunnel
```
從 log 找到 `https://xxxxx.trycloudflare.com` 臨時網址，填入 `.env` 的 `PUBLIC_BASE_URL` 並重啟 `clinic-intake`，即可直接列印 QR Code 讓手機實測！

### 方案 B：診所正式上線（Cloudflare Named Tunnel）
只要 4 個步驟取得永久 HTTPS 網址（例如 `https://intake.yourclinic.example`）：
1. 登入 [Cloudflare Zero Trust Dashboard](https://one.dash.cloudflare.com/) → **Networks → Tunnels → Create a tunnel**（選 Cloudflared）。
2. 取得並複製那一長串 **Tunnel Token**，貼進 `.env` 的 `CLOUDFLARE_TUNNEL_TOKEN=...`。
3. 在 Cloudflare Public Hostname 設定：
   - Subdomain / Domain：`intake.yourclinic.example`
   - Service Type：`HTTP`
   - Service URL：`clinic-intake:5410`
   > **安全提醒：絕對不要將 `:5411`（內網看版）加入 Public Hostname！**
4. 修改 `.env` 的 `PUBLIC_BASE_URL=https://intake.yourclinic.example` 與 `COOKIE_SECURE=true`，執行：
   ```bash
   docker compose --profile tunnel up -d
   ```

### 方案 C：既有 Nginx / Caddy 反向代理
將對外網域反向代理至 `http://127.0.0.1:5410` 即可，勿代理 `5411`。

---

## 第四步：設定 AI 模型（選填）

未填 `AI_API_KEY` 時系統也能以**純規則確定性模式**運作（照樣有兩頁問卷、紅旗警示與結構化摘要）。填入相容 OpenAI 格式的 Key 即自動啟用個人化第 2 頁追問與精簡客觀摘要：

- **OpenAI**：`AI_BASE_URL=https://api.openai.com/v1`、`AI_MODEL=gpt-4o-mini`
- **Google Gemini (OpenAI compat)**：`AI_BASE_URL=https://generativelanguage.googleapis.com/v1beta/openai`、`AI_MODEL=gemini-2.5-flash`
- **本機 Ollama（資料不出診所）**：`AI_BASE_URL=http://host.docker.internal:11434/v1`、`AI_MODEL=qwen2.5:14b`、`AI_API_KEY=ollama`

---

## 第五步：在內網看版（`:5411`）完成日常設定

用管理者密碼登入 `http://診所內網IP:5411`：
1. 點右上角 **「問卷 QR Code」** → 直接列印 A5 櫃台立牌。
2. 點 **「候診看板」** → 在 `standalone` 模式下可直接檢視每份問卷與紅旗警示，點 **「一鍵複製病歷摘要」** 即可貼進任何 HIS 的 S 欄。
3. 點 **「設定」** → 線上修改診所名稱、AI 模型與 API 金鑰、資料保留天數、開關看診後滿意度回饋、Google 評論網址、LINE／Email／SMS 通道參數與更換密碼；敏感金鑰會以 AES-256-GCM 加密寫入資料庫（`intake.app_settings`）並即時熱重載生效，無需重啟容器，也可一鍵測試 HIS、AI、LINE 與 Email 連線。
