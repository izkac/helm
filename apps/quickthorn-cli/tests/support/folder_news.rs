//! Waiting for the system's own reports about freshly made files.

/// Windows and macOS report new files a moment late, so a session opened at
/// once sees its folder change under it. Captures and sizes taken before that
/// are then refused or marked old, as they should be.
pub fn let_folder_news_pass() {
    if cfg!(not(target_os = "linux")) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
