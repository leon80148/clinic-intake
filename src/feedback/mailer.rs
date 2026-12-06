use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use lettre::message::header::ContentType;
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::config::FeedbackConfig;
use crate::settings::RuntimeSettings;

/// 院內負評通知郵件資料（結構上刻意不包含病人手機號碼，防止外洩或寫入信件紀錄）
#[derive(Debug, Clone)]
pub struct FeedbackAlertEmail {
    pub rating: i16,
    pub comment: Option<String>,
    pub visit_date: String,
    pub masked_name: Option<String>,
    pub kcstmr: Option<String>,
    pub staff_link: String,
}

pub fn format_alert_email(clinic_name: &str, alert: &FeedbackAlertEmail) -> (String, String) {
    let subject = format!(
        "[{clinic_name}看診回饋通知] 收到 {} 星評價（{}）",
        alert.rating, alert.visit_date
    );
    let patient_label = alert
        .masked_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("未提供");
    let chart_label = alert
        .kcstmr
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("未配對");
    let comment_text = alert
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("（病人未填寫文字意見）");

    let body = format!(
        "{clinic_name} 看診後回饋通知（院內處理用）\n\
         ========================================\n\
         評分：{} / 5 星\n\
         看診日期：{}\n\
         病人：{patient_label}（病歷號：{chart_label}）\n\
         意見內容：\n\
         {comment_text}\n\
         ========================================\n\
         請於診所內網開啟回饋管理看板追蹤處理：\n\
         {}\n",
        alert.rating, alert.visit_date, alert.staff_link
    );

    (subject, body)
}

#[async_trait]
pub trait FeedbackMailer: Send + Sync {
    fn is_configured(&self) -> bool;
    fn has_smtp_credentials(&self) -> bool {
        self.is_configured()
    }
    async fn send_low_rating_alert(&self, alert: &FeedbackAlertEmail) -> Result<(), String>;
    async fn send_with_overrides(
        &self,
        _clinic_name: &str,
        _recipients: &[String],
        alert: &FeedbackAlertEmail,
    ) -> Result<(), String> {
        self.send_low_rating_alert(alert).await
    }
}

pub struct NoopFeedbackMailer;

#[async_trait]
impl FeedbackMailer for NoopFeedbackMailer {
    fn is_configured(&self) -> bool {
        false
    }

    async fn send_low_rating_alert(&self, _alert: &FeedbackAlertEmail) -> Result<(), String> {
        Ok(())
    }
}

pub struct GmailSmtpMailer {
    clinic_name: String,
    smtp_host: String,
    smtp_port: u16,
    smtp_user: String,
    smtp_password: String,
    smtp_from: String,
    alert_to: Vec<String>,
}

impl GmailSmtpMailer {
    pub fn from_config(cfg: &FeedbackConfig) -> Self {
        Self {
            clinic_name: cfg.clinic_name.clone(),
            smtp_host: cfg.smtp_host.clone(),
            smtp_port: cfg.smtp_port,
            smtp_user: cfg.smtp_user.clone(),
            smtp_password: cfg.smtp_password.clone(),
            smtp_from: cfg.smtp_from.clone(),
            alert_to: cfg.alert_to.clone(),
        }
    }

    async fn send_email_list(
        &self,
        clinic_name: &str,
        recipients: &[String],
        alert: &FeedbackAlertEmail,
    ) -> Result<(), String> {
        if !self.has_smtp_credentials() {
            return Err("尚未設定 Gmail SMTP 帳密".into());
        }
        if recipients.is_empty() {
            return Err("尚未設定收件信箱".into());
        }

        let (subject, body) = format_alert_email(clinic_name, alert);
        let from_addr = if self.smtp_from.is_empty() {
            &self.smtp_user
        } else {
            &self.smtp_from
        };
        let from_mailbox: Mailbox = from_addr
            .parse()
            .map_err(|e| format!("invalid SMTP_FROM address: {e}"))?;

        let creds = Credentials::new(self.smtp_user.clone(), self.smtp_password.clone());
        let transport = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&self.smtp_host)
            .map_err(|e| format!("SMTP relay setup failed: {e}"))?
            .port(self.smtp_port)
            .credentials(creds)
            .build();

        for recipient in recipients {
            let to_mailbox: Mailbox = recipient
                .parse()
                .map_err(|e| format!("invalid recipient '{recipient}': {e}"))?;
            let email = Message::builder()
                .from(from_mailbox.clone())
                .to(to_mailbox)
                .subject(&subject)
                .header(ContentType::TEXT_PLAIN)
                .body(body.clone())
                .map_err(|e| format!("email build failed: {e}"))?;

            transport
                .send(email)
                .await
                .map_err(|e| format!("SMTP send failed: {e}"))?;
        }

        Ok(())
    }
}

#[async_trait]
impl FeedbackMailer for GmailSmtpMailer {
    fn is_configured(&self) -> bool {
        self.has_smtp_credentials() && !self.alert_to.is_empty()
    }

    fn has_smtp_credentials(&self) -> bool {
        !self.smtp_host.is_empty() && !self.smtp_user.is_empty() && !self.smtp_password.is_empty()
    }

    async fn send_low_rating_alert(&self, alert: &FeedbackAlertEmail) -> Result<(), String> {
        self.send_email_list(&self.clinic_name, &self.alert_to, alert)
            .await
    }

    async fn send_with_overrides(
        &self,
        clinic_name: &str,
        recipients: &[String],
        alert: &FeedbackAlertEmail,
    ) -> Result<(), String> {
        let target = if recipients.is_empty() {
            &self.alert_to
        } else {
            recipients
        };
        self.send_email_list(clinic_name, target, alert).await
    }
}

pub struct DynamicSmtpMailer {
    base_config: FeedbackConfig,
    runtime_settings: Arc<RwLock<RuntimeSettings>>,
}

impl DynamicSmtpMailer {
    pub fn new(
        base_config: FeedbackConfig,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
    ) -> Self {
        Self {
            base_config,
            runtime_settings,
        }
    }

    fn current_mailer(&self) -> GmailSmtpMailer {
        let cfg = self
            .runtime_settings
            .read()
            .map(|rt| rt.effective_feedback_config(&self.base_config))
            .unwrap_or_else(|_| self.base_config.clone());
        GmailSmtpMailer::from_config(&cfg)
    }
}

#[async_trait]
impl FeedbackMailer for DynamicSmtpMailer {
    fn is_configured(&self) -> bool {
        self.current_mailer().is_configured()
    }

    fn has_smtp_credentials(&self) -> bool {
        self.current_mailer().has_smtp_credentials()
    }

    async fn send_low_rating_alert(&self, alert: &FeedbackAlertEmail) -> Result<(), String> {
        self.current_mailer().send_low_rating_alert(alert).await
    }

    async fn send_with_overrides(
        &self,
        clinic_name: &str,
        recipients: &[String],
        alert: &FeedbackAlertEmail,
    ) -> Result<(), String> {
        self.current_mailer()
            .send_with_overrides(clinic_name, recipients, alert)
            .await
    }
}
