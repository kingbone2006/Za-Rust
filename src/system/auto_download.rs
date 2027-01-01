//! Tự động tải tệp mới theo hội thoại (#263-1): danh sách hội thoại đã bật
//! lưu riêng theo hồ sơ + tài khoản trong `auto-download-threads.json`
//! (mặc định OFF — chỉ hội thoại người dùng bật mới tải). Các hàm có I/O
//! chỉ được gọi từ luồng nền.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub const AUTO_DOWNLOAD_MAX_BYTES: u64 = 20 * 1024 * 1024;

const FILE_NAME: &str = "auto-download-threads.json";
const MAX_RECORD_BYTES: u64 = 128 * 1024;

fn record_path(profile_dir: &Path, uid: &str) -> Option<PathBuf> {
    if !profile_dir.is_absolute() {
        return None;
    }
    zalo_app::db::account_dir(profile_dir, uid).map(|dir| dir.join(FILE_NAME))
}

fn load_from(profile_dir: &Path, uid: &str) -> HashSet<String> {
    let Some(path) = record_path(profile_dir, uid) else {
        return HashSet::new();
    };
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return HashSet::new();
    }
    let mut raw = Vec::new();
    let read_ok = File::open(path)
        .ok()
        .and_then(|f| f.take(MAX_RECORD_BYTES + 1).read_to_end(&mut raw).ok());
    if read_ok.is_none() {
        return HashSet::new();
    }
    if raw.len() as u64 > MAX_RECORD_BYTES {
        return HashSet::new();
    }
    let tids: Vec<String> = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => return HashSet::new(),
    };
    tids.into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn save_to(profile_dir: &Path, uid: &str, tids: &HashSet<String>) -> io::Result<()> {
    let path = record_path(profile_dir, uid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid account"))?;
    let account_dir = path.parent().expect("record is in account directory");
    if !account_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "directory unavailable",
        ));
    }
    let mut sorted: Vec<String> = tids
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    sorted.sort();
    sorted.dedup();
    let raw = serde_json::to_vec(&sorted).map_err(io::Error::other)?;
    if raw.len() as u64 > MAX_RECORD_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "record too long"));
    }
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let tmp = path.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    zalo_app::vault::set_dir_mode_0700(account_dir);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = file.write_all(&raw).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&tmp, &path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Nạp danh sách hội thoại đã bật tự tải của tài khoản hiện hành (luồng nền).
pub fn load_threads(uid: &str) -> HashSet<String> {
    zalo_app::default_data_dir()
        .map(|profile| load_from(&profile, uid))
        .unwrap_or_default()
}

/// Lưu danh sách hội thoại đã bật tự tải (best-effort, luồng nền).
pub fn save_threads(uid: &str, tids: &HashSet<String>) {
    if let Ok(profile) = zalo_app::default_data_dir() {
        let _ = save_to(&profile, uid, tids);
    }
}

/// Tuần tự hoá ghi đĩa chống race khi bật/tắt liên tiếp (MED-05): mỗi lần
/// toggle lấy 1 `seq` tăng dần; bản ghi cũ hơn seq mới nhất đã biết sẽ bị bỏ
/// qua thay vì ghi đè ngược qua `rename`.
static SAVE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn next_save_seq() -> u64 {
    SAVE_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

fn save_threads_ordered_to(profile_dir: &Path, uid: &str, tids: &HashSet<String>, seq: u64) {
    let _guard = SAVE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if seq < SAVE_SEQ.load(Ordering::Acquire) {
        return;
    }
    let _ = save_to(profile_dir, uid, tids);
}

pub fn save_threads_ordered(uid: &str, threads: &HashSet<String>, seq: u64) {
    if let Ok(profile) = zalo_app::default_data_dir() {
        save_threads_ordered_to(&profile, uid, threads, seq);
    }
}

/// Tên thiết bị cấm của Windows (so khớp phần trước dấu `.` đầu tiên,
/// không phân biệt hoa thường ASCII).
fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Thêm tiền tố `_` nếu tên rơi vào danh sách cấm của Windows (`CON` → `_CON`).
fn apply_windows_reserved_prefix(name: String) -> String {
    if is_windows_reserved_name(&name) {
        format!("_{name}")
    } else {
        name
    }
}

/// Cắt theo từng `char` sao cho đồng thời ≤ 64 ký tự và ≤ 200 byte UTF-8
/// (64 emoji 4-byte = 256 byte vẫn vượt `NAME_MAX = 255` nếu chỉ đếm ký tự).
fn truncate_folder_component(s: &str) -> String {
    let mut out = String::new();
    let mut byte_len: usize = 0;
    for ch in s.chars() {
        if out.chars().count() >= 64 {
            break;
        }
        let l = ch.len_utf8();
        if byte_len + l > 200 {
            break;
        }
        byte_len += l;
        out.push(ch);
    }
    out
}

/// Tên thư mục con an toàn từ tên hội thoại: thay ký tự cấm Windows/path và
/// control bằng `-`, gộp khoảng trắng, bỏ `.` ở đầu và `.`/space ở cuối,
/// cắt ≤64 ký tự lẫn ≤200 byte UTF-8, tránh tên thiết bị cấm Windows.
/// Rỗng hoặc toàn dấu chấm → fallback id đã lọc (hoặc `"conversation"`).
pub fn sanitize_thread_folder_name(thread_name: &str, thread_id: &str) -> String {
    let mut out = String::new();
    let mut last_was_space = true;
    for ch in thread_name.chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
            continue;
        }
        last_was_space = false;
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('-');
        } else {
            out.push(ch);
        }
    }
    // Bỏ dấu `.` ở đầu (`.hidden`/`..secret` không thành thư mục ẩn trên Unix)
    // rồi cắt đồng thời theo số ký tự và độ dài byte UTF-8.
    let trimmed = out.trim().trim_start_matches('.').trim_start();
    let truncated = truncate_folder_component(trimmed);
    let cleaned = truncated
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end()
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        let filtered_raw: String = thread_id
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let filtered = truncate_folder_component(&filtered_raw);
        let filtered = filtered
            .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .trim_end();
        if filtered.is_empty() {
            "conversation".to_string()
        } else {
            apply_windows_reserved_prefix(filtered.to_string())
        }
    } else {
        apply_windows_reserved_prefix(cleaned)
    }
}

/// Thư mục tự tải của một hội thoại: `<base>/Zalux Auto/<tên đã lọc>`.
pub fn auto_download_dir_for_thread(
    base_dir: &Path,
    thread_name: &str,
    thread_id: &str,
) -> PathBuf {
    base_dir
        .join("Za-Rust Auto")
        .join(sanitize_thread_folder_name(thread_name, thread_id))
}

/// Điều kiện cứng để một tệp được xét tự tải: tin mới realtime (không replay,
/// chưa từng thấy), hội thoại không bị ẩn-khoá, đúng loại `file`, link https
/// và kích thước ≤ 20 MiB (0 = chưa rõ kích thước, caller phải probe thêm).
pub fn is_eligible_for_auto_download(
    is_replay: bool,
    already_seen: bool,
    hidden_locked: bool,
    att_kind: &str,
    url: &str,
    size_bytes: u64,
    is_mine: bool,
    app_locked: bool,
) -> bool {
    !is_replay
        && !already_seen
        && !hidden_locked
        && !is_mine
        && !app_locked
        && att_kind == "file"
        && url.trim().starts_with("https://")
        && size_bytes <= AUTO_DOWNLOAD_MAX_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zalux-auto-download-{}-{}-{}",
            std::process::id(),
            super::super::unix_ms(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn auto_download_threads_roundtrip_is_profile_and_uid_scoped_and_sorted() {
        let root = temp_dir();
        let other_profile = root.join("profiles").join("profile-2");
        for (profile, uid) in [(&root, "123"), (&root, "456"), (&other_profile, "123")] {
            fs::create_dir_all(zalo_app::db::account_dir(profile, uid).unwrap()).unwrap();
        }
        let tids: HashSet<String> = ["t2".to_string(), "t1".to_string(), "t10".to_string()]
            .into_iter()
            .collect();
        save_to(&root, "123", &tids).unwrap();
        assert_eq!(load_from(&root, "123"), tids);
        assert!(load_from(&root, "456").is_empty());
        assert!(load_from(&other_profile, "123").is_empty());

        // File lưu dạng Vec đã sort để ổn định.
        let record = record_path(&root, "123").unwrap();
        let raw: Vec<String> =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        assert_eq!(raw, vec!["t1".to_string(), "t10".to_string(), "t2".to_string()]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(record).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn auto_download_threads_rejects_dirty_uid_and_missing_account() {
        let root = temp_dir();
        let tids: HashSet<String> = ["t1".to_string()].into_iter().collect();
        for uid in ["", "../456", "a/b", "missing-account", "có dấu"] {
            assert!(save_to(&root, uid, &tids).is_err(), "uid={uid:?}");
            assert!(load_from(&root, uid).is_empty(), "uid={uid:?}");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn auto_download_threads_invalid_or_oversized_record_loads_empty() {
        let root = temp_dir();
        let account = zalo_app::db::account_dir(&root, "123").unwrap();
        fs::create_dir_all(&account).unwrap();
        let record = account.join(FILE_NAME);
        for raw in [
            b"corrupt".to_vec(),
            serde_json::to_vec(&"not-a-vec").unwrap(),
            vec![b'x'; (MAX_RECORD_BYTES + 1) as usize],
        ] {
            fs::write(&record, raw).unwrap();
            assert!(load_from(&root, "123").is_empty());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sanitize_thread_folder_name_handles_unicode_traversal_and_windows_dots() {
        // Unicode giữ nguyên, khoảng trắng gộp.
        assert_eq!(
            sanitize_thread_folder_name("Nhóm   của\tTuấn", "t1"),
            "Nhóm của Tuấn"
        );
        // Path traversal + ký tự cấm → dấu gạch trong 1 thành phần thư mục.
        let evil = sanitize_thread_folder_name("../../etc/passwd", "t1");
        assert!(!evil.contains('/'));
        assert!(!evil.contains('\\'));
        assert_ne!(evil, "..");
        assert_eq!(
            sanitize_thread_folder_name("a/b\\c:d*e?f\"g<h>i|j", "t1"),
            "a-b-c-d-e-f-g-h-i-j"
        );
        // Chấm cuối (Windows) bị cắt; toàn chấm/space → fallback id đã lọc.
        assert_eq!(sanitize_thread_folder_name("Tên nhóm...", "t1"), "Tên nhóm");
        assert_eq!(sanitize_thread_folder_name("tên ", "t1"), "tên");
        assert_eq!(sanitize_thread_folder_name("...", "123_abc-def!"), "123_abc-def");
        assert_eq!(sanitize_thread_folder_name("..", "99"), "99");
        assert_eq!(sanitize_thread_folder_name("", ""), "conversation");
        assert_eq!(sanitize_thread_folder_name("", "  "), "conversation");
        // Control char → '-'.
        assert_eq!(sanitize_thread_folder_name("a\u{1}b", "t1"), "a-b");
        // Cắt tối đa 64 ký tự (không cắt giữa ký tự Unicode).
        let long = sanitize_thread_folder_name(&"á".repeat(100), "t1");
        assert_eq!(long.chars().count(), 64);
    }

    #[test]
    fn sanitize_thread_folder_name_windows_reserved_and_byte_cap() {
        // Tên thiết bị Windows (kể cả kèm đuôi) được thêm tiền tố `_`.
        assert_eq!(sanitize_thread_folder_name("CON", "t1"), "_CON");
        assert_eq!(sanitize_thread_folder_name("nul.txt", "t1"), "_nul.txt");
        assert_eq!(sanitize_thread_folder_name("COM1", "t1"), "_COM1");
        assert_eq!(sanitize_thread_folder_name("LPT9", "t1"), "_LPT9");
        assert_eq!(sanitize_thread_folder_name("con", "t1"), "_con");
        // Nhánh fallback theo thread_id cũng áp dụng quy tắc cấm.
        assert_eq!(sanitize_thread_folder_name("", "CON"), "_CON");
        // Tên thường không bị đụng.
        assert_eq!(sanitize_thread_folder_name("CONference", "t1"), "CONference");
        // 64 emoji 4-byte = 256 byte > NAME_MAX: phải cắt theo byte ≤ 200
        // đồng thời vẫn ≤ 64 ký tự.
        let emojis = sanitize_thread_folder_name(&"🎉".repeat(64), "t1");
        assert!(emojis.len() <= 200, "len={}", emojis.len());
        assert!(emojis.chars().count() <= 64);
        assert_eq!(emojis.chars().count(), 50);
        // Dấu chấm ở đầu bị bỏ, không thành thư mục ẩn.
        assert_eq!(sanitize_thread_folder_name(".hidden", "t1"), "hidden");
        assert_eq!(sanitize_thread_folder_name("..secret", "t1"), "secret");
        // Ký tự NUL là control → thay bằng `-`.
        assert_eq!(sanitize_thread_folder_name("a\0b", "t1"), "a-b");
    }

    #[test]
    fn save_threads_ordered_older_seq_does_not_overwrite_newer() {
        let root = temp_dir();
        fs::create_dir_all(zalo_app::db::account_dir(&root, "123").unwrap()).unwrap();
        let newer: HashSet<String> = ["new-thread".to_string()].into_iter().collect();
        let older: HashSet<String> = ["old-thread".to_string()].into_iter().collect();
        let seq_new = next_save_seq();
        save_threads_ordered_to(&root, "123", &newer, seq_new);
        assert_eq!(load_from(&root, "123"), newer);
        // Bản seq cũ hơn về sau không được ghi đè bản mới.
        save_threads_ordered_to(&root, "123", &older, seq_new.saturating_sub(1));
        assert_eq!(load_from(&root, "123"), newer);
        // Seq hiện hành (bằng nhau) vẫn ghi như thường.
        let seq_next = next_save_seq();
        save_threads_ordered_to(&root, "123", &older, seq_next);
        assert_eq!(load_from(&root, "123"), older);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn auto_download_dir_for_thread_joins_sanitized_name() {
        let dir = auto_download_dir_for_thread(Path::new("/dl"), "Nhóm/A", "t1");
        assert_eq!(
            dir,
            Path::new("/dl").join("Za-Rust Auto").join("Nhóm-A")
        );
    }

    #[test]
    fn eligibility_requires_new_visible_https_file_within_20mib() {
        let ok_url = "https://f20.zdn.vn/files/a.pdf";
        // (is_replay, already_seen, hidden_locked, kind, url, size, is_mine, app_locked)
        let elig = |replay: bool,
                    seen: bool,
                    hidden: bool,
                    kind: &str,
                    url: &str,
                    size: u64,
                    mine: bool,
                    locked: bool| {
            is_eligible_for_auto_download(replay, seen, hidden, kind, url, size, mine, locked)
        };
        assert!(elig(false, false, false, "file", ok_url, AUTO_DOWNLOAD_MAX_BYTES, false, false));
        assert!(elig(false, false, false, "file", ok_url, 0, false, false));
        assert!(!elig(false, false, false, "file", ok_url, AUTO_DOWNLOAD_MAX_BYTES + 1, false, false));
        assert!(!elig(true, false, false, "file", ok_url, 100, false, false));
        assert!(!elig(false, true, false, "file", ok_url, 100, false, false));
        assert!(!elig(false, false, false, "image", ok_url, 100, false, false));
        assert!(!elig(false, false, true, "file", ok_url, 100, false, false));
        assert!(!elig(false, false, false, "file", "http://f20.zdn.vn/a.pdf", 100, false, false));
        // HIGH-07: tin của chính mình và khi App Lock khoá không bao giờ tự tải.
        assert!(!elig(false, false, false, "file", ok_url, 100, true, false));
        assert!(!elig(false, false, false, "file", ok_url, 100, false, true));
        // URL được trim trước khi kiểm tra scheme.
        assert!(elig(false, false, false, "file", "  https://f20.zdn.vn/a.pdf  ", 100, false, false));
    }
}
