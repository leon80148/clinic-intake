#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;

    use once_cell::sync::Lazy;
    use tracing::{error, info};
    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    use crate::config::ServerConfig;
    use crate::server::{init_logging, run_server};

    struct ServiceLaunchContext {
        service_name: String,
        env_file: Option<PathBuf>,
    }

    static SERVICE_CTX: Lazy<Mutex<Option<ServiceLaunchContext>>> = Lazy::new(|| Mutex::new(None));

    define_windows_service!(ffi_service_main, my_service_main);

    fn my_service_main(_arguments: Vec<OsString>) {
        if let Err(err) = run_service_inner() {
            error!("Windows service exited with error: {err}");
        }
    }

    fn run_service_inner() -> Result<(), String> {
        let ctx = SERVICE_CTX
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or(ServiceLaunchContext {
                service_name: "VitalsBridgeIntake".to_string(),
                env_file: None,
            });

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

        let event_handler = move |control_event| -> ServiceControlHandlerResult {
            match control_event {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    let _ = shutdown_tx.send(true);
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            }
        };

        let status_handle = service_control_handler::register(&ctx.service_name, event_handler)
            .map_err(|e| format!("register SCM handler for {}: {e}", ctx.service_name))?;

        let report_state = |state: ServiceState, exit_code: ServiceExitCode, wait_hint_ms: u64| {
            let controls = if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            };
            let _ = status_handle.set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: state,
                controls_accepted: controls,
                exit_code,
                checkpoint: 0,
                wait_hint: Duration::from_millis(wait_hint_ms),
                process_id: None,
            });
        };

        report_state(
            ServiceState::StartPending,
            ServiceExitCode::Win32(0),
            10_000,
        );

        let config = match ServerConfig::from_env_file(ctx.env_file.as_deref()) {
            Ok(c) => c,
            Err(err) => {
                report_state(
                    ServiceState::Stopped,
                    ServiceExitCode::ServiceSpecific(1),
                    0,
                );
                return Err(format!("configuration error: {err}"));
            }
        };

        init_logging(&config.log_file, false);
        info!(
            "starting Windows service {} (backend={})",
            ctx.service_name,
            config.db_backend.as_str()
        );

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("build tokio runtime: {e}"))?;

        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let status_handle_ready = status_handle;
        std::thread::spawn(move || {
            if ready_rx.blocking_recv().is_ok() {
                let _ = status_handle_ready.set_service_status(ServiceStatus {
                    service_type: ServiceType::OWN_PROCESS,
                    current_state: ServiceState::Running,
                    controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                    exit_code: ServiceExitCode::Win32(0),
                    checkpoint: 0,
                    wait_hint: Duration::ZERO,
                    process_id: None,
                });
            }
        });

        let run_res = rt.block_on(run_server(config, Some(ready_tx), shutdown_rx));
        match run_res {
            Ok(()) => {
                report_state(ServiceState::Stopped, ServiceExitCode::Win32(0), 0);
                Ok(())
            }
            Err(err) => {
                error!("clinic-intake service failure: {err}");
                report_state(
                    ServiceState::Stopped,
                    ServiceExitCode::ServiceSpecific(1),
                    0,
                );
                Err(err)
            }
        }
    }

    pub fn run_windows_service(
        service_name: &str,
        env_file: Option<PathBuf>,
    ) -> Result<(), String> {
        {
            let mut guard = SERVICE_CTX.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(ServiceLaunchContext {
                service_name: service_name.to_string(),
                env_file,
            });
        }
        service_dispatcher::start(service_name, ffi_service_main)
            .map_err(|e| format!("start SCM service dispatcher for {service_name}: {e}"))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    pub fn run_windows_service(
        _service_name: &str,
        _env_file: Option<PathBuf>,
    ) -> Result<(), String> {
        Err("Windows service mode is only supported on Windows".to_string())
    }
}

pub use imp::run_windows_service;
