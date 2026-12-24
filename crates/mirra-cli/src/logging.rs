use std::io;
use std::sync::{Arc, Mutex};

pub(crate) fn show_windows_startup_error_dialog(sanitized_err: &str) {
    #[cfg(target_os = "windows")]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let lang = mirra_core::MirraConfig::load_or_default()
            .language
            .resolve();
        let title = lang
            .pick(
                "Mirra — Không thể mở giao diện đồ họa\0",
                "Mirra — Unable to Open Graphics UI\0",
            )
            .encode_utf16()
            .collect::<Vec<u16>>();
        let body = match lang {
            mirra_core::ResolvedLanguage::Vi => format!(
                "Mirra không thể khởi tạo giao diện Control Hub trên máy này.\n\nChi tiết: {sanitized_err}\n\nHãy mở PowerShell và chạy `mirra doctor` để kiểm tra GPU/driver hoặc dùng chế độ dòng lệnh.\0"
            ),
            mirra_core::ResolvedLanguage::En => format!(
                "Mirra could not initialize the Control Hub graphics UI on this PC.\n\nDetails: {sanitized_err}\n\nOpen PowerShell and run `mirra doctor` to check GPU/drivers or use CLI mode.\0"
            ),
        }
        .encode_utf16()
        .collect::<Vec<u16>>();
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR::from_raw(body.as_ptr()),
                PCWSTR::from_raw(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = sanitized_err;
    }
}

/// Bounded local diagnostic log writer (`%LOCALAPPDATA%\Mirra\logs\mirra.log`, rotated at 2 MiB)
/// that tees tracing output to both `stderr` and disk so double-clicked GUI sessions retain
/// millisecond hot-swap & Wi-Fi diagnostics without unbounded log growth.
#[derive(Clone)]
pub(crate) struct GuiLogMakeWriter {
    file: Option<Arc<Mutex<std::fs::File>>>,
}

impl GuiLogMakeWriter {
    pub(crate) fn open_default() -> Self {
        const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
        let dir = mirra_core::platform_paths::app_data_dir().join("logs");
        if std::fs::create_dir_all(&dir).is_err() {
            return Self { file: None };
        }
        let log_path = dir.join("mirra.log");
        if let Ok(meta) = std::fs::metadata(&log_path) {
            if meta.len() >= MAX_LOG_BYTES {
                let prev = dir.join("mirra.log.prev");
                let _ = std::fs::remove_file(&prev);
                let _ = std::fs::rename(&log_path, &prev);
            }
        }
        let opened = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok()
            .map(|f| Arc::new(Mutex::new(f)));
        Self { file: opened }
    }
}

pub(crate) struct GuiLogWriter {
    file: Option<Arc<Mutex<std::fs::File>>>,
}

impl io::Write for GuiLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Some(ref f) = self.file {
            if let Ok(mut guard) = f.lock() {
                let _ = guard.write_all(buf);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Some(ref f) = self.file {
            if let Ok(mut guard) = f.lock() {
                let _ = guard.flush();
            }
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for GuiLogMakeWriter {
    type Writer = GuiLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        GuiLogWriter {
            file: self.file.clone(),
        }
    }
}
