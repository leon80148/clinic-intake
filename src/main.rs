use std::io::Read;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::net::TcpListener;
use tracing::{error, info, warn};

use clinic_intake::ai::llm_client::{DynamicLlmClient, LlmClient};
use clinic_intake::cli_init::run_init_wizard;
use clinic_intake::config::ServerConfig;
use clinic_intake::db::migrations::run_migrations;
use clinic_intake::db::pg_store::PostgresIntakeStore;
use clinic_intake::db::{FeedbackDataStore, IntakeDataStore, SettingsStore, StaffDataStore};
use clinic_intake::feedback::line_gateway::{DynamicLineGatewayClient, LineGatewayClient};
use clinic_intake::feedback::mailer::{DynamicSmtpMailer, FeedbackMailer};
use clinic_intake::feedback::sms::{DynamicSmsSender, SmsSender};
use clinic_intake::feedback::worker::run_feedback_tick;
use clinic_intake::his::http_bridge::HttpHisAdapter;
use clinic_intake::his::standalone::StandaloneHisAdapter;
use clinic_intake::his::vision_pg::VisionPgHisAdapter;
use clinic_intake::his::{HisAdapter, HisMode};
use clinic_intake::rematch::run_delayed_rematch_pass_with_feedback;
use clinic_intake::routes::{build_router, AppState};
use clinic_intake::settings::RuntimeSettings;
use clinic_intake::staff::auth::hash_password;
use clinic_intake::staff::routes::{build_staff_router, StaffAppState};

fn maybe_run_cli_subcommand() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next()?;
    if cmd == "init" {
        let rest: Vec<String> = args.collect();
        return Some(run_init_wizard(&rest));
    }
    if cmd != "hash-password" {
        return None;
    }

    let plain = match args.next() {
        Some(p) => p,
        None => {
            eprintln!("請輸入密碼並按 Enter（Windows 可接 Ctrl+Z + Enter）：");
            let mut buf = String::new();
            if std::io::stdin().read_to_string(&mut buf).is_err() {
                eprintln!("讀取密碼失敗");
                return Some(1);
            }
            buf.trim().to_string()
        }
    };

    match hash_password(&plain) {
        Ok(hash) => {
            println!("{hash}");
            Some(0)
        }
        Err(err) => {
            eprintln!("錯誤：{err}");
            Some(1)
        }
    }
}

#[tokio::main]
async fn main() {
    if let Some(code) = maybe_run_cli_subcommand() {
        std::process::exit(code);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "clinic_intake=info,tower_http=info".into()),
        )
        .init();

    let config = match ServerConfig::from_env() {
        Ok(c) => c,
        Err(err) => {
            error!("configuration error: {err}");
            std::process::exit(1);
        }
    };

    let pool = match PostgresIntakeStore::connect_pool(&config.pg).await {
        Ok(p) => p,
        Err(err) => {
            error!("database connection failed: {err}");
            std::process::exit(1);
        }
    };

    if config.auto_migrate {
        if let Err(err) = run_migrations(&pool).await {
            error!("auto migration failed: {err}");
            std::process::exit(1);
        }
    }

    let his_adapter: Arc<dyn HisAdapter> = match config.his.adapter {
        HisMode::Standalone => Arc::new(StandaloneHisAdapter),
        HisMode::Http => Arc::new(HttpHisAdapter::new(
            config.his.bridge_base_url.clone(),
            config.his.bridge_api_key.clone(),
            config.his.bridge_timeout_ms,
        )),
        HisMode::VisionPg => Arc::new(VisionPgHisAdapter::new(pool.clone())),
    };
    let store = Arc::new(PostgresIntakeStore::from_pool_and_his(
        pool,
        Arc::clone(&his_adapter),
    ));

    let feedback_store: Option<Arc<dyn FeedbackDataStore>> =
        Some(Arc::clone(&store) as Arc<dyn FeedbackDataStore>);
    let settings_store: Arc<dyn SettingsStore> = Arc::clone(&store) as Arc<dyn SettingsStore>;

    let mut rt_init = RuntimeSettings::from_config(&config);
    match settings_store.load_settings().await {
        Ok(map) if !map.is_empty() => {
            rt_init.apply_db_map_with_secret(&map, &config.hash_secret);
            info!("loaded {} setting override(s) from database", map.len());
        }
        Ok(_) => {}
        Err(err) => warn!("could not load runtime settings from DB: {err}"),
    }
    let runtime_settings = Arc::new(RwLock::new(rt_init));

    let llm: Arc<dyn LlmClient> = Arc::new(DynamicLlmClient::new(
        config.ai.clone(),
        Arc::clone(&runtime_settings),
        false,
    ));
    let summary_llm: Arc<dyn LlmClient> = Arc::new(DynamicLlmClient::new(
        config.ai.clone(),
        Arc::clone(&runtime_settings),
        true,
    ));

    {
        let ddx_store = Arc::clone(&store);
        let ddx_llm = Arc::clone(&summary_llm);
        let ddx_rt = Arc::clone(&runtime_settings);
        let base_ai_cfg = config.ai.clone();
        let initial_ddx = ddx_rt
            .read()
            .expect("runtime settings lock")
            .effective_ddx_auto_enabled();
        tokio::spawn(async move {
            loop {
                let (enabled, timeout) = {
                    let rt = ddx_rt.read().expect("runtime settings lock");
                    (
                        rt.effective_ddx_auto_enabled(),
                        rt.effective_ai_config(&base_ai_cfg).summary_timeout_ms,
                    )
                };
                if enabled {
                    match clinic_intake::ai::ddx::run_once(
                        ddx_store.as_ref(),
                        ddx_llm.as_ref(),
                        timeout,
                    )
                    .await
                    {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(_) => {
                            error!("background differential job could not be saved or claimed")
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        if initial_ddx {
            info!("automatic physician differential references enabled");
        }
    }

    // Startup catch-up + daily 24h retention cleanup (default 30 days)
    let cleanup_store = Arc::clone(&store);
    tokio::spawn(async move {
        loop {
            match cleanup_store.cleanup_expired_sessions().await {
                Ok(deleted) => info!("retention cleanup removed {deleted} expired sessions"),
                Err(err) => error!("retention cleanup failed: {err}"),
            }
            tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
        }
    });

    let line_client: Arc<dyn LineGatewayClient> = Arc::new(DynamicLineGatewayClient::new(
        config.feedback.clone(),
        Arc::clone(&runtime_settings),
    ));
    let sms_sender: Arc<dyn SmsSender> = Arc::new(DynamicSmsSender::new(
        config.feedback.clone(),
        Arc::clone(&runtime_settings),
    ));
    let sms_configured = sms_sender.is_configured();
    let mailer: Arc<dyn FeedbackMailer> = Arc::new(DynamicSmtpMailer::new(
        config.feedback.clone(),
        Arc::clone(&runtime_settings),
    ));

    if his_adapter.supports_registration_lookup() {
        // Background delayed re-matcher: every 30s re-check today's unmatched_fallback sessions
        // against newly synced HIS registrations
        let rematch_store = Arc::clone(&store);
        let rematch_fb = feedback_store.clone();
        let rematch_secret = config.hash_secret.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                match run_delayed_rematch_pass_with_feedback(
                    rematch_store.as_ref(),
                    rematch_fb.as_deref(),
                    &rematch_secret,
                    chrono::Utc::now(),
                    "periodic_30s",
                )
                .await
                {
                    Ok(claimed) if claimed > 0 => {
                        info!("delayed rematch bound {claimed} unmatched session(s)");
                    }
                    Ok(_) => {}
                    Err(err) => error!("delayed rematch pass failed: {err}"),
                }
            }
        });
    }

    {
        let base_fb_cfg = config.feedback.clone();
        let fb_rt = Arc::clone(&runtime_settings);
        let fb_store = Arc::clone(&store);
        let fb_line = Arc::clone(&line_client);
        let fb_sms = Arc::clone(&sms_sender);
        tokio::spawn(async move {
            loop {
                let effective_cfg = fb_rt
                    .read()
                    .expect("runtime settings lock")
                    .effective_feedback_config(&base_fb_cfg);
                if effective_cfg.enabled {
                    if let Err(err) = run_feedback_tick(
                        &effective_cfg,
                        fb_store.as_ref(),
                        fb_line.as_ref(),
                        fb_sms.as_ref(),
                        chrono::Utc::now(),
                    )
                    .await
                    {
                        error!("feedback worker tick failed: {err}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        if runtime_settings
            .read()
            .expect("runtime settings lock")
            .editable
            .feedback_enabled
        {
            info!("post-visit feedback worker enabled");
        }
    }

    let web_dist = PathBuf::from(&config.web_dist_dir);
    let addr: SocketAddr = format!("{}:{}", config.host, config.port)
        .parse()
        .expect("valid bind address");

    let staff_enabled = config.staff.enabled;
    let staff_bind = config.staff.bind.clone();
    let staff_dist = PathBuf::from(&config.staff.web_dist_dir);
    if staff_enabled {
        if !config.staff.trusted_proxy_secret.is_empty() {
            info!(
                "staff_auth={}",
                if config.staff.trusted_proxy_only {
                    "trusted_proxy_only"
                } else {
                    "trusted_proxy+cookie"
                }
            );
        } else {
            let rt_guard = runtime_settings.read().expect("runtime settings lock");
            if rt_guard
                .effective_password_hash(
                    clinic_intake::staff::auth::StaffRole::Frontdesk,
                    &config.staff,
                )
                .trim()
                .is_empty()
                && rt_guard
                    .effective_password_hash(
                        clinic_intake::staff::auth::StaffRole::Admin,
                        &config.staff,
                    )
                    .trim()
                    .is_empty()
            {
                warn!("STAFF_ENABLED=true but no staff password hashes are configured; staff login will reject all attempts");
            }
        }
    }

    let staff_state = if staff_enabled {
        Some(StaffAppState::with_runtime_his_and_llm(
            config.clone(),
            Arc::clone(&store) as Arc<dyn StaffDataStore>,
            Arc::clone(&store) as Arc<dyn IntakeDataStore>,
            Arc::clone(&his_adapter),
            feedback_store.clone(),
            Some(settings_store),
            Some(Arc::clone(&line_client)),
            Arc::clone(&mailer),
            Arc::clone(&runtime_settings),
            sms_configured,
            Some(Arc::clone(&llm)),
        ))
    } else {
        None
    };

    let startup_his_mode = his_adapter.mode().as_str();
    let startup_ai_ready = llm.is_configured();
    let startup_clinic = runtime_settings
        .read()
        .expect("runtime settings lock")
        .editable
        .clinic_name
        .clone();

    let state = AppState::with_runtime(
        config,
        store,
        llm,
        summary_llm,
        feedback_store,
        line_client,
        mailer,
        runtime_settings,
        sms_configured,
    );
    let app = build_router(state, Some(&web_dist));

    let listener = TcpListener::bind(addr)
        .await
        .expect("failed to bind TCP listener");
    info!(
        "clinic-intake ready | clinic={} | his_mode={} | ai={} | patient_http=http://{addr}",
        startup_clinic,
        startup_his_mode,
        if startup_ai_ready {
            "enabled"
        } else {
            "deterministic_only"
        }
    );

    if let Some(s_state) = staff_state {
        let staff_addr: SocketAddr = staff_bind
            .parse()
            .expect("valid STAFF_BIND socket address (e.g. 127.0.0.1:5411)");
        let staff_app = build_staff_router(s_state, Some(&staff_dist));
        let staff_listener = TcpListener::bind(staff_addr)
            .await
            .expect("failed to bind staff TCP listener");
        info!("clinic-intake LAN staff dashboard listening on http://{staff_addr}");

        tokio::select! {
            res = axum::serve(listener, app) => {
                if let Err(err) = res {
                    error!("patient server error: {err}");
                    std::process::exit(1);
                }
            }
            res = axum::serve(staff_listener, staff_app) => {
                if let Err(err) = res {
                    error!("staff server error: {err}");
                    std::process::exit(1);
                }
            }
        }
    } else if let Err(err) = axum::serve(listener, app).await {
        error!("server error: {err}");
        std::process::exit(1);
    }
}
