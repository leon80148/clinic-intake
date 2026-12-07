use std::io::Read;
use std::path::PathBuf;

use tracing::error;

use clinic_intake::cli_init::run_init_wizard;
use clinic_intake::config::{DbBackend, ServerConfig};
use clinic_intake::db::sqlite_store::backup_sqlite_file;
use clinic_intake::server::{init_logging, run_server};
use clinic_intake::staff::auth::hash_password;
use clinic_intake::win_service::run_windows_service;

const VERSION: &str = env!("CARGO_PKG_VERSION");

enum CliAction {
    RunForeground {
        env_file: Option<PathBuf>,
    },
    RunService {
        service_name: String,
        env_file: Option<PathBuf>,
    },
    Backup {
        db_path: Option<PathBuf>,
        env_file: Option<PathBuf>,
        out_path: PathBuf,
    },
    Exit(i32),
}

fn take_flag_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    if let Some(val) = args[*i].strip_prefix(&format!("{flag}=")) {
        return Ok(val.to_string());
    }
    if *i + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *i += 1;
    Ok(args[*i].clone())
}

fn parse_cli(args: &[String]) -> Result<CliAction, String> {
    if let Some(first) = args.first().map(String::as_str) {
        match first {
            "--version" | "-V" | "version" => {
                println!("clinic-intake v{VERSION}");
                return Ok(CliAction::Exit(0));
            }
            "init" => {
                return Ok(CliAction::Exit(run_init_wizard(&args[1..])));
            }
            "hash-password" => {
                let plain = match args.get(1) {
                    Some(p) => p.clone(),
                    None => {
                        eprintln!("請輸入密碼並按 Enter（Windows 可接 Ctrl+Z + Enter）：");
                        let mut buf = String::new();
                        if std::io::stdin().read_to_string(&mut buf).is_err() {
                            eprintln!("讀取密碼失敗");
                            return Ok(CliAction::Exit(1));
                        }
                        buf.trim().to_string()
                    }
                };
                return match hash_password(&plain) {
                    Ok(hash) => {
                        println!("{hash}");
                        Ok(CliAction::Exit(0))
                    }
                    Err(err) => {
                        eprintln!("錯誤：{err}");
                        Ok(CliAction::Exit(1))
                    }
                };
            }
            "backup" => {
                let mut db_path: Option<PathBuf> = None;
                let mut env_file: Option<PathBuf> = None;
                let mut out_path: Option<PathBuf> = None;
                let mut i = 1;
                while i < args.len() {
                    let arg = &args[i];
                    if arg == "--db" || arg.starts_with("--db=") {
                        db_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--db")?));
                    } else if arg == "--env-file" || arg.starts_with("--env-file=") {
                        env_file =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--env-file")?));
                    } else if arg == "--out" || arg.starts_with("--out=") {
                        out_path = Some(PathBuf::from(take_flag_value(args, &mut i, "--out")?));
                    } else if arg == "-h" || arg == "--help" {
                        println!(
                            "Usage: clinic-intake backup [--db <src.db> | --env-file <intake.env>] --out <dest.db>"
                        );
                        return Ok(CliAction::Exit(0));
                    } else {
                        return Err(format!("unknown backup argument: {arg}"));
                    }
                    i += 1;
                }
                let out_path =
                    out_path.ok_or_else(|| "backup requires --out <dest.db>".to_string())?;
                return Ok(CliAction::Backup {
                    db_path,
                    env_file,
                    out_path,
                });
            }
            "service" => {
                if args.get(1).map(String::as_str) != Some("run") {
                    return Err(
                        "Usage: clinic-intake service run [--name <ServiceName>] [--env-file <intake.env>]"
                            .to_string(),
                    );
                }
                let mut service_name = "VitalsBridgeIntake".to_string();
                let mut env_file: Option<PathBuf> = None;
                let mut i = 2;
                while i < args.len() {
                    let arg = &args[i];
                    if arg == "--name" || arg.starts_with("--name=") {
                        service_name = take_flag_value(args, &mut i, "--name")?;
                    } else if arg == "--env-file" || arg.starts_with("--env-file=") {
                        env_file =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--env-file")?));
                    } else {
                        return Err(format!("unknown service argument: {arg}"));
                    }
                    i += 1;
                }
                return Ok(CliAction::RunService {
                    service_name,
                    env_file,
                });
            }
            _ => {}
        }
    }

    let mut env_file: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--env-file" || arg.starts_with("--env-file=") {
            env_file = Some(PathBuf::from(take_flag_value(args, &mut i, "--env-file")?));
        } else if arg == "-h" || arg == "--help" {
            println!(
                "clinic-intake v{VERSION}\n\n\
                 Usage:\n  \
                   clinic-intake [--env-file <intake.env>]\n  \
                   clinic-intake service run [--name <ServiceName>] [--env-file <intake.env>]\n  \
                   clinic-intake backup [--db <src.db> | --env-file <intake.env>] --out <dest.db>\n  \
                   clinic-intake init [flags]\n  \
                   clinic-intake hash-password [password]\n  \
                   clinic-intake --version"
            );
            return Ok(CliAction::Exit(0));
        } else {
            return Err(format!("unknown argument: {arg}"));
        }
        i += 1;
    }

    Ok(CliAction::RunForeground { env_file })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = match parse_cli(&args) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    };

    match action {
        CliAction::Exit(code) => std::process::exit(code),
        CliAction::RunService {
            service_name,
            env_file,
        } => {
            if let Err(err) = run_windows_service(&service_name, env_file) {
                eprintln!("service error: {err}");
                std::process::exit(1);
            }
        }
        CliAction::Backup {
            db_path,
            env_file,
            out_path,
        } => {
            let src = match db_path {
                Some(p) => p,
                None => {
                    match ServerConfig::from_env_file(env_file.as_deref()) {
                        Ok(cfg) => {
                            if cfg.db_backend != DbBackend::Sqlite {
                                eprintln!("backup command requires DB_BACKEND=sqlite (or pass --db <src.db>)");
                                std::process::exit(1);
                            }
                            PathBuf::from(cfg.sqlite_path)
                        }
                        Err(err) => {
                            eprintln!("configuration error: {err}");
                            std::process::exit(1);
                        }
                    }
                }
            };
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            if let Err(err) = rt.block_on(backup_sqlite_file(&src, &out_path)) {
                eprintln!("backup failed: {err}");
                std::process::exit(1);
            }
            println!("backup verified: {}", out_path.display());
        }
        CliAction::RunForeground { env_file } => {
            let config = match ServerConfig::from_env_file(env_file.as_deref()) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("configuration error: {err}");
                    std::process::exit(1);
                }
            };
            init_logging(&config.log_file, true);

            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            rt.spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                let _ = shutdown_tx.send(true);
            });

            if let Err(err) = rt.block_on(run_server(config, None, shutdown_rx)) {
                error!("{err}");
                std::process::exit(1);
            }
        }
    }
}
