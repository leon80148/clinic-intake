use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use once_cell::sync::Lazy;
use regex::Regex;
use tracing_subscriber::fmt::MakeWriter;

pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024;

static SECRET_KV_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?i)\b(secret|token|password|api_key|access_token|channel_secret|trusted_proxy_secret)\s*([:=])\s*([^\s,;"]+)"#,
    )
    .expect("valid secret regex")
});

static BEARER_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(bearer)\s+([A-Za-z0-9._\-+/=]+)").expect("valid bearer regex")
});

pub fn redact_line(line: &str) -> String {
    let step1 = SECRET_KV_RE.replace_all(line, "${1}${2}[REDACTED]");
    BEARER_RE
        .replace_all(&step1, "${1} [REDACTED]")
        .into_owned()
}

struct LogInner {
    file: File,
    size: u64,
}

pub struct RotatingLogFile {
    path: PathBuf,
    backup_path: PathBuf,
    max_bytes: u64,
    inner: Mutex<LogInner>,
}

impl RotatingLogFile {
    pub fn open(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Arc<Self>> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut backup_os = path.as_os_str().to_os_string();
        backup_os.push(".1");
        let backup_path = PathBuf::from(backup_os);
        let cap = if max_bytes == 0 {
            DEFAULT_MAX_BYTES
        } else {
            max_bytes
        };
        Ok(Arc::new(Self {
            path,
            backup_path,
            max_bytes: cap,
            inner: Mutex::new(LogInner { file, size }),
        }))
    }

    pub fn write_bytes(&self, data: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(data);
        let redacted = redact_line(&text);
        let bytes = redacted.as_bytes();

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.size > 0 && guard.size + (bytes.len() as u64) > self.max_bytes {
            let _ = guard.file.flush();
            let _ = fs::remove_file(&self.backup_path);
            let _ = fs::rename(&self.path, &self.backup_path);
            guard.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            guard.size = 0;
        }
        guard.file.write_all(bytes)?;
        guard.file.flush()?;
        guard.size += bytes.len() as u64;
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct TeeLogMakeWriter {
    file: Option<Arc<RotatingLogFile>>,
    write_stderr: bool,
}

impl TeeLogMakeWriter {
    pub fn new(file: Option<Arc<RotatingLogFile>>, write_stderr: bool) -> Self {
        Self { file, write_stderr }
    }
}

pub struct TeeLogWriter {
    file: Option<Arc<RotatingLogFile>>,
    write_stderr: bool,
}

impl Write for TeeLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.write_stderr {
            let text = String::from_utf8_lossy(buf);
            let redacted = redact_line(&text);
            let _ = io::stderr().write_all(redacted.as_bytes());
        }
        if let Some(ref f) = self.file {
            let _ = f.write_bytes(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.write_stderr {
            let _ = io::stderr().flush();
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for TeeLogMakeWriter {
    type Writer = TeeLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeLogWriter {
            file: self.file.clone(),
            write_stderr: self.write_stderr,
        }
    }
}
