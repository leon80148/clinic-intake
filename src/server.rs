use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};
use tracing::{error, info, warn};

use crate::ai::ddx::DdxJobStore;
use crate::ai::llm_client::{DynamicLlmClient, LlmClient};
use crate::config::{DbBackend, ServerConfig};
use crate::db::migrations::run_migrations;
use crate::db::pg_store::PostgresIntakeStore;
use crate::db::sqlite_migrations::run_sqlite_migrations;
use crate::db::sqlite_store::SqliteIntakeStore;
use crate::db::{FeedbackDataStore, IntakeDataStore, SettingsStore, StaffDataStore};
use crate::feedback::line_gateway::{DynamicLineGatewayClient, LineGatewayClient};
use crate::feedback::mailer::{DynamicSmtpMailer, FeedbackMailer};
use crate::feedback::sms::{DynamicSmsSender, SmsSender};
use crate::feedback::worker::run_feedback_tick;
use crate::his::http_bridge::HttpHisAdapter;
use crate::his::standalone::StandaloneHisAdapter;
use crate::his::vision_pg::VisionPgHisAdapter;
use crate::his::{HisAdapter, HisMode};
use crate::logfile::{RotatingLogFile, TeeLogMakeWriter, DEFAULT_MAX_BYTES};
use crate::rematch::run_delayed_rematch_pass_with_feedback;
use crate::routes::{build_router, AppState};
use crate::settings::RuntimeSettings;
use crate::staff::routes::{build_staff_router, StaffAppState};

pub fn init_logging(log_file: &str, write_stderr: bool) {
    let trimmed = log_file.trim();
    let rotating = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        None
    } else {
        match RotatingLogFile::open(trimmed, DEFAULT_MAX_BYTES) {
            Ok(f) => Some(f),
            Err(err) => {
                if write_stderr {
                    eprintln!("WARNING: could not open log file {trimmed}: {err}");
                }
                None
            }
        }
    };

    let make_writer = TeeLogMakeWriter::new(rotating, write_stderr);
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "clinic_intake=info,tower_http=info".into()),
        )
        .with_writer(make_writer)
        .with_ansi(false)
        .try_init();
}

struct BackendBundle {
    his_adapter: Arc<dyn HisAdapter>,
    intake_store: Arc<dyn IntakeDataStore>,
    staff_store: Arc<dyn StaffDataStore>,
    feedback_store: Arc<dyn FeedbackDataStore>,
    settings_store: Arc<dyn SettingsStore>,
    ddx_store: Arc<dyn DdxJobStore>,
}

async fn open_backend(config: &ServerConfig) -> Result<BackendBundle, String> {
    match config.db_backend {
        DbBackend::Postgres => {
            let pool = PostgresIntakeStore::connect_pool(&config.pg).await?;
            if config.auto_migrate {
                run_migrations(&pool).await?;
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
            Ok(BackendBundle {
                his_adapter,
                intake_store: Arc::clone(&store) as Arc<dyn IntakeDataStore>,
                staff_store: Arc::clone(&store) as Arc<dyn StaffDataStore>,
                feedback_store: Arc::clone(&store) as Arc<dyn FeedbackDataStore>,
                settings_store: Arc::clone(&store) as Arc<dyn SettingsStore>,
                ddx_store: store as Arc<dyn DdxJobStore>,
            })
        }
        DbBackend::Sqlite => {
            let db_path = PathBuf::from(&config.sqlite_path);
            let pool = SqliteIntakeStore::connect_pool(&db_path).await?;
            if config.auto_migrate {
                run_sqlite_migrations(&pool).await?;
            }
            let his_adapter: Arc<dyn HisAdapter> = match config.his.adapter {
                HisMode::Standalone => Arc::new(StandaloneHisAdapter),
                HisMode::Http => Arc::new(HttpHisAdapter::new(
                    config.his.bridge_base_url.clone(),
                    config.his.bridge_api_key.clone(),
                    config.his.bridge_timeout_ms,
                )),
                HisMode::VisionPg => {
                    return Err("DB_BACKEND=sqlite cannot use HIS_ADAPTER=vision_pg".into());
                }
            };
            let store = Arc::new(SqliteIntakeStore::from_pool_and_his(
                pool,
                Arc::clone(&his_adapter),
            ));
            Ok(BackendBundle {
                his_adapter,
                intake_store: Arc::clone(&store) as Arc<dyn IntakeDataStore>,
                staff_store: Arc::clone(&store) as Arc<dyn StaffDataStore>,
                feedback_store: Arc::clone(&store) as Arc<dyn FeedbackDataStore>,
                settings_store: Arc::clone(&store) as Arc<dyn SettingsStore>,
                ddx_store: store as Arc<dyn DdxJobStore>,
            })
        }
    }
}

pub async fn run_server(
    config: ServerConfig,
    ready: Option<oneshot::Sender<()>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let bundle = open_backend(&config).await?;
    let his_adapter = bundle.his_adapter;
    let intake_store = bundle.intake_store;
    let staff_store = bundle.staff_store;
    let feedback_store = Some(bundle.feedback_store);
    let settings_store = bundle.settings_store;
    let ddx_store = bundle.ddx_store;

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
        let ddx_llm = Arc::clone(&summary_llm);
        let ddx_rt = Arc::clone(&runtime_settings);
        let base_ai_cfg = config.ai.clone();
        let initial_ddx = ddx_rt
            .read()
            .expect("runtime settings lock")
            .effective_ddx_auto_enabled();
        let mut ddx_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                if *ddx_shutdown.borrow() {
                    break;
                }
                let (enabled, timeout) = {
                    let rt = ddx_rt.read().expect("runtime settings lock");
                    (
                        rt.effective_ddx_auto_enabled(),
                        rt.effective_ai_config(&base_ai_cfg).summary_timeout_ms,
                    )
                };
                if enabled {
                    match crate::ai::ddx::run_once(ddx_store.as_ref(), ddx_llm.as_ref(), timeout)
                        .await
                    {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(_) => {
                            error!("background differential job could not be saved or claimed")
                        }
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = ddx_shutdown.changed() => break,
                }
            }
        });
        if initial_ddx {
            info!("automatic physician differential references enabled");
        }
    }

    {
        let cleanup_store = Arc::clone(&intake_store);
        let mut cleanup_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                match cleanup_store.cleanup_expired_sessions().await {
                    Ok(deleted) => info!("retention cleanup removed {deleted} expired sessions"),
                    Err(err) => error!("retention cleanup failed: {err}"),
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(24 * 60 * 60)) => {}
                    _ = cleanup_shutdown.changed() => break,
                }
            }
        });
    }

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
        let rematch_store = Arc::clone(&intake_store);
        let rematch_fb = feedback_store.clone();
        let rematch_secret = config.hash_secret.clone();
        let mut rematch_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    _ = rematch_shutdown.changed() => break,
                }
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

    if let Some(ref fb_store_arc) = feedback_store {
        let base_fb_cfg = config.feedback.clone();
        let fb_rt = Arc::clone(&runtime_settings);
        let fb_store = Arc::clone(fb_store_arc);
        let fb_line = Arc::clone(&line_client);
        let fb_sms = Arc::clone(&sms_sender);
        let mut fb_shutdown = shutdown_rx.clone();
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
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    _ = fb_shutdown.changed() => break,
                }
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
        .map_err(|e| format!("invalid bind address {}:{}: {e}", config.host, config.port))?;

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
                .effective_password_hash(crate::staff::auth::StaffRole::Frontdesk, &config.staff)
                .trim()
                .is_empty()
                && rt_guard
                    .effective_password_hash(crate::staff::auth::StaffRole::Admin, &config.staff)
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
            staff_store,
            Arc::clone(&intake_store),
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

    let startup_his_mode = his_adapter.mode().as_str().to_string();
    let startup_db_backend = config.db_backend.as_str();
    let startup_ai_ready = llm.is_configured();
    let startup_clinic = runtime_settings
        .read()
        .expect("runtime settings lock")
        .editable
        .clinic_name
        .clone();

    let state = AppState::with_runtime(
        config,
        intake_store,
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
        .map_err(|e| format!("failed to bind patient TCP listener {addr}: {e}"))?;
    info!(
        "clinic-intake ready | clinic={} | db_backend={} | his_mode={} | ai={} | patient_http=http://{addr}",
        startup_clinic,
        startup_db_backend,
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
            .map_err(|e| format!("invalid STAFF_BIND {staff_bind:?}: {e}"))?;
        let staff_app = build_staff_router(s_state, Some(&staff_dist));
        let staff_listener = TcpListener::bind(staff_addr)
            .await
            .map_err(|e| format!("failed to bind staff TCP listener {staff_addr}: {e}"))?;
        info!("clinic-intake LAN staff dashboard listening on http://{staff_addr}");

        if let Some(tx) = ready {
            let _ = tx.send(());
        }

        let mut s_shutdown_patient = shutdown_rx.clone();
        let mut s_shutdown_staff = shutdown_rx.clone();

        let patient_srv = axum::serve(listener, app).with_graceful_shutdown(async move {
            while !*s_shutdown_patient.borrow() {
                if s_shutdown_patient.changed().await.is_err() {
                    break;
                }
            }
        });
        let staff_srv = axum::serve(staff_listener, staff_app).with_graceful_shutdown(async move {
            while !*s_shutdown_staff.borrow() {
                if s_shutdown_staff.changed().await.is_err() {
                    break;
                }
            }
        });

        tokio::try_join!(
            async {
                patient_srv
                    .await
                    .map_err(|e| format!("patient server error: {e}"))
            },
            async {
                staff_srv
                    .await
                    .map_err(|e| format!("staff server error: {e}"))
            },
        )?;
        return Ok(());
    }

    if let Some(tx) = ready {
        let _ = tx.send(());
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .map_err(|e| format!("patient server error: {e}"))
}
