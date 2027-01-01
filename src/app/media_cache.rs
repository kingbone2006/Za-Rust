//! Bộ nhớ đệm ảnh GPU bất đồng bộ (`Arc<gpui::RenderImage>`) thay thế hoàn toàn
//! cơ chế nạp ảnh tuần tự, cấp phát trực tiếp texture lên GPU cho GPUI.
//!
//! Thiết kế tách biệt 3 kho LRU độc lập để không bao giờ đuổi lẫn nhau:
//! - `AVATARS` (1024 mục): avatar hội thoại & thành viên
//! - `EMOJIS` (2400 mục): toàn bộ ô emoji Zalo + Google Noto bổ sung cắt từ sprite sheet
//! - `MEDIA` (512 mục): ảnh chat, thumbnail video, GIF, sticker tĩnh & động (multi-frame)
//!
//! Có khử trùng inflight (waiter fan-out) và backoff lỗi hợp lý, không chặn luồng UI GPUI.

mod inflight;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine as _;
use gpui::RenderImage;
use image::{Delay, Frame, RgbaImage};
use smallvec::SmallVec;

use crate::api;

const MAX_AVATAR_ENTRIES: usize = 512;
const MAX_AVATAR_BYTES: usize = 24 * 1024 * 1024; // 24 MB (Wave A: hạ trần đỉnh RAM/VRAM, LRU nóng vẫn mở tức thì)
const MAX_MEDIA_ENTRIES: usize = 64;
const MAX_MEDIA_BYTES: usize = 24 * 1024 * 1024; // 24 MB (ảnh chat + lưới GIF thumb)
/// Tier dành riêng ảnh tĩnh lẻ khi khung vật lý không cần preview 960px.
pub(crate) const COMPACT_CHAT_PREVIEW_WIDTH: u32 = 512;
const MAX_LIGHTBOX_ENTRIES: usize = 6;
const MAX_LIGHTBOX_BYTES: usize = 128 * 1024 * 1024; // 128 MiB khi Lightbox đang mở (xả sạch về 0 khi đóng)
const MAX_EMOJI_ENTRIES: usize = 1600;
const MAX_EMOJI_BYTES: usize = 12 * 1024 * 1024; // 12 MB (byte-cap là chốt chính; entries giữ trần phụ)
const MAX_CONCURRENT_EMOJI_DECODES: usize = 6;
const MAX_STICKER_ENTRIES: usize = 24;
const MAX_STICKER_BYTES: usize = 12 * 1024 * 1024; // 12 MB sticker động/tĩnh
const FAIL_BACKOFF_SECS: u64 = 10;
const FIRST_FAIL_BACKOFF_SECS: u64 = 3;
const MAX_EXPIRED_ENTRIES: usize = 2048;

fn fail_backoff_secs(retries: u32) -> u64 {
    if retries <= 1 {
        FIRST_FAIL_BACKOFF_SECS
    } else {
        FAIL_BACKOFF_SECS
    }
}

/// Làn ưu tiên tải ảnh (#268): ảnh chat/HD tối đa 8 tải đồng thời.
static CHAT_MEDIA_SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
/// Làn avatar riêng (#268): tối đa 6, không bị ảnh chat chiếm hết lượt.
static AVATAR_SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
/// Làn HD Lightbox riêng: tối đa 4, không phải xếp hàng sau thumbnail filmstrip/chat.
static LIGHTBOX_HD_SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

fn chat_media_semaphore() -> Arc<tokio::sync::Semaphore> {
    CHAT_MEDIA_SEM
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(8)))
        .clone()
}

fn avatar_semaphore() -> Arc<tokio::sync::Semaphore> {
    AVATAR_SEM
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(6)))
        .clone()
}

fn lightbox_hd_semaphore() -> Arc<tokio::sync::Semaphore> {
    LIGHTBOX_HD_SEM
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4)))
        .clone()
}

fn semaphore_for_pool(pool: Pool) -> Arc<tokio::sync::Semaphore> {
    match pool {
        Pool::Avatar => avatar_semaphore(),
        Pool::Media => chat_media_semaphore(),
        Pool::LightboxHd => lightbox_hd_semaphore(),
    }
}

/// Dữ liệu khung hình giải mã sẵn cho sticker (tĩnh = 1 khung, động sprite/GIF = N khung)
/// để UI tự điều khiển phát mượt đúng 3 lượt khi rê chuột (không phụ thuộc vòng lặp vô hạn).
pub struct StickerFrames {
    pub frames: Vec<Arc<RenderImage>>,
    pub delay_ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pool {
    Avatar,
    Media,
    LightboxHd,
}

/// Ảnh album chỉ cần vùng hiển thị tại kích thước vật lý của ô.
/// Dành tối đa nửa ngân sách media cho mỗi album để chừa chỗ ảnh khác.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AlbumThumbSize {
    width: u32,
    height: u32,
}

impl AlbumThumbSize {
    pub(crate) fn for_tile(width_px: f32, height_px: f32, album_count: usize) -> Self {
        const MIN_SIDE: f64 = 32.0;
        const MAX_SIDE: f64 = 384.0;
        const ALBUM_BUDGET_BYTES: usize = MAX_MEDIA_BYTES / 2;
        let width = f64::from(width_px.max(1.0).ceil());
        let height = f64::from(height_px.max(1.0).ceil());
        let pixels_per_tile = (ALBUM_BUDGET_BYTES / 4 / album_count.max(1)).max(1) as f64;
        let scale = (MAX_SIDE / width.max(height))
            .min((pixels_per_tile / (width * height)).sqrt())
            .min(1.0);
        // MED-10: lượng tử hoá lên bội số 32px (làm tròn lên) để kéo
        // InfoPanel/cửa sổ không tạo hàng chục cache key lệch nhau 1px.
        let quantize = |v: f64| -> u32 {
            let v = v.floor().max(1.0);
            let q = ((v + 31.0) / 32.0).floor() * 32.0;
            q.clamp(MIN_SIDE, MAX_SIDE) as u32
        };
        Self {
            width: quantize(width * scale),
            height: quantize(height * scale),
        }
    }
}

#[derive(Clone, Copy)]
enum ImageRequest {
    Legacy { width: u32, square_crop: bool },
    Album(AlbumThumbSize),
}

impl ImageRequest {
    fn width(self) -> u32 {
        match self {
            Self::Legacy { width, .. } => width,
            // LOW-03: ảnh dọc dài trong album phải lấy theo cạnh dài, nếu chỉ
            // dùng bề rộng sẽ rơi vào `-t256.jpg` chỉ rộng ~26px và bị mờ.
            Self::Album(size) => size.width.max(size.height),
        }
    }

    fn pool(self) -> Pool {
        match self {
            Self::Legacy { width, square_crop } => pool_for(width, square_crop),
            // Không đưa thumbnail album nhỏ (<=160px) vào pool avatar.
            Self::Album(_) => Pool::Media,
        }
    }

    fn key(self, src: &str, rotate_deg: u32) -> String {
        match self {
            Self::Legacy { width, square_crop } => make_key(src, width, rotate_deg, square_crop),
            Self::Album(size) => format!(
                "album:{}x{}:{}",
                size.width,
                size.height,
                make_key(src, size.width, rotate_deg, false)
            ),
        }
    }

    fn decode(self, bytes: &[u8], rotate_deg: u32) -> Option<Arc<RenderImage>> {
        match self {
            Self::Legacy { width, square_crop } => {
                decode_bytes_to_render_image_sized_inner(bytes, width, rotate_deg, square_crop)
            }
            Self::Album(size) => decode_album_thumbnail(bytes, size, rotate_deg),
        }
    }
}

fn render_image_bytes(img: &RenderImage) -> usize {
    let mut total = 0usize;
    let mut i = 0usize;
    while let Some(b) = img.as_bytes(i) {
        total = total.saturating_add(b.len());
        i += 1;
    }
    total.max(4096)
}

fn sticker_frames_bytes(sf: &StickerFrames) -> usize {
    sf.frames.iter().map(|f| render_image_bytes(f)).sum::<usize>().max(4096)
}

struct LruPool {
    cap: usize,
    max_bytes: usize,
    cur_bytes: usize,
    entries: HashMap<String, (Arc<RenderImage>, usize, u64)>,
}

impl LruPool {
    fn new(cap: usize, max_bytes: usize) -> Self {
        Self {
            cap,
            max_bytes,
            cur_bytes: 0,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str, tick: u64) -> Option<Arc<RenderImage>> {
        if let Some((img, _, last)) = self.entries.get_mut(key) {
            *last = tick;
            return Some(img.clone());
        }
        None
    }

    fn insert(
        &mut self,
        key: String,
        img: Arc<RenderImage>,
        tick: u64,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        let bytes = render_image_bytes(&img);
        if let Some((old_img, old_b, _)) = self.entries.insert(key, (img, bytes, tick)) {
            self.cur_bytes = self.cur_bytes.saturating_sub(old_b);
            dropped.push(old_img);
        }
        self.cur_bytes = self.cur_bytes.saturating_add(bytes);
        self.evict_over_limit(self.cap, self.max_bytes, dropped);
    }

    fn evict_over_limit(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        if self.entries.len() <= max_entries && self.cur_bytes <= max_bytes {
            return;
        }
        let mut ages: Vec<(u64, String)> = self
            .entries
            .iter()
            .map(|(k, (_, _, t))| (*t, k.clone()))
            .collect();
        ages.sort_unstable_by_key(|(t, _)| *t);
        for (_, old_k) in ages {
            if (self.entries.len() <= max_entries && self.cur_bytes <= max_bytes)
                || self.entries.len() <= 1
            {
                break;
            }
            if let Some((old_img, old_b, _)) = self.entries.remove(&old_k) {
                self.cur_bytes = self.cur_bytes.saturating_sub(old_b);
                dropped.push(old_img);
            }
        }
    }

    fn clear(&mut self, dropped: &mut Vec<Arc<RenderImage>>) {
        for (_, (img, _, _)) in self.entries.drain() {
            dropped.push(img);
        }
        self.cur_bytes = 0;
    }
}

struct CacheInner {
    avatars: LruPool,
    media: LruPool,
    lightbox_hd: LruPool,
    emojis: LruPool,
    stickers: HashMap<String, (Arc<StickerFrames>, usize, u64)>,
    stickers_bytes: usize,
    /// Đúng 1 GIF động đang hover trong Picker (không bao giờ nạp 30 GIF động cùng lúc làm tràn Polychrome GPU atlas).
    hover_gif: Option<(String, Arc<StickerFrames>)>,
    inflight: inflight::Inflight,
    /// Khoá prefetch HD được ảnh chính (slide hiện tại) promote — tác vụ đang chạy
    /// không bị huỷ theo `slide_gen` mà hoàn thành luôn cho ảnh chính đang chờ.
    inflight_promoted: HashSet<String>,
    /// `LIGHTBOX_GEN` hiệu lực cho từng key đang tải ở làn LightboxHd: khi mở lại
    /// Lightbox trên cùng key đang inflight, giá trị được cập nhật sang phiên mới
    /// để tác vụ cũ hoàn thành cho phiên mới thay vì bị huỷ (HIGH-06).
    inflight_lb_gen: HashMap<String, u64>,
    failed: HashMap<String, (std::time::Instant, u8)>,
    /// Khoá ảnh đã hết hạn trên máy chủ (chuẩn hoá qua `expired_key`):
    /// mọi width/biến thể chữ ký của cùng URL dùng chung 1 mục.
    expired: HashSet<String>,
}

impl CacheInner {
    fn new() -> Self {
        Self {
            avatars: LruPool::new(MAX_AVATAR_ENTRIES, MAX_AVATAR_BYTES),
            media: LruPool::new(MAX_MEDIA_ENTRIES, MAX_MEDIA_BYTES),
            lightbox_hd: LruPool::new(MAX_LIGHTBOX_ENTRIES, MAX_LIGHTBOX_BYTES),
            emojis: LruPool::new(MAX_EMOJI_ENTRIES, MAX_EMOJI_BYTES),
            stickers: HashMap::new(),
            stickers_bytes: 0,
            hover_gif: None,
            inflight: inflight::Inflight::default(),
            inflight_promoted: HashSet::new(),
            inflight_lb_gen: HashMap::new(),
            failed: HashMap::new(),
            expired: HashSet::new(),
        }
    }

    fn insert_sticker(
        &mut self,
        key: String,
        val: Arc<StickerFrames>,
        tick: u64,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        let bytes = sticker_frames_bytes(&val);
        if let Some((old_sf, old_b, _)) = self.stickers.insert(key, (val, bytes, tick)) {
            self.stickers_bytes = self.stickers_bytes.saturating_sub(old_b);
            dropped.extend(old_sf.frames.iter().cloned());
        }
        self.stickers_bytes = self.stickers_bytes.saturating_add(bytes);
        self.evict_stickers(MAX_STICKER_ENTRIES, MAX_STICKER_BYTES, dropped);
    }

    fn evict_stickers(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        if self.stickers.len() <= max_entries && self.stickers_bytes <= max_bytes {
            return;
        }
        let mut ages: Vec<(u64, String)> = self
            .stickers
            .iter()
            .map(|(k, (_, _, t))| (*t, k.clone()))
            .collect();
        ages.sort_unstable_by_key(|(t, _)| *t);
        for (_, old_k) in ages {
            if self.stickers.len() <= max_entries && self.stickers_bytes <= max_bytes {
                break;
            }
            if let Some((old_sf, old_b, _)) = self.stickers.remove(&old_k) {
                self.stickers_bytes = self.stickers_bytes.saturating_sub(old_b);
                dropped.extend(old_sf.frames.iter().cloned());
            }
        }
    }

    fn pool_mut(&mut self, pool: Pool) -> &mut LruPool {
        match pool {
            Pool::Avatar => &mut self.avatars,
            Pool::Media => &mut self.media,
            Pool::LightboxHd => &mut self.lightbox_hd,
        }
    }
}

static CACHE: OnceLock<Mutex<CacheInner>> = OnceLock::new();
static PENDING_DROPS: OnceLock<Mutex<Vec<Arc<RenderImage>>>> = OnceLock::new();
static LOGO_IMG: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
static TICK: AtomicU64 = AtomicU64::new(1);
static LIGHTBOX_GEN: AtomicU64 = AtomicU64::new(1);
static LIGHTBOX_SLIDE_GEN: AtomicU64 = AtomicU64::new(1);

/// Tăng thế hệ slide mỗi khi Lightbox chuyển sang ảnh/video khác để huỷ
/// tức thì mọi tác vụ prefetch HD thừa của các slide đã lướt qua.
pub fn bump_lightbox_slide_gen() -> u64 {
    LIGHTBOX_SLIDE_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn current_lightbox_slide_gen() -> u64 {
    LIGHTBOX_SLIDE_GEN.load(Ordering::SeqCst)
}

fn remove_inflight_key(g: &mut CacheInner, key: &str) {
    g.inflight.cancel(key);
    let _ = g.inflight_promoted.remove(key);
    let _ = g.inflight_lb_gen.remove(key);
}

/// Một tác vụ LightboxHd bị coi là stale khi phiên Lightbox hiện tại khác
/// `LIGHTBOX_GEN` hiệu lực của key (đã gồm lần promote khi mở lại — HIGH-06).
fn lightbox_task_stale(pool: Pool, current_gen: u64, effective_lb_gen: u64) -> bool {
    pool == Pool::LightboxHd && current_gen != effective_lb_gen
}
static DROPPED_BYTES_SINCE_PURGE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static BG_PURGE_INFLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Giới hạn tổng dung lượng BGRA cho 1 ảnh GIF động (tránh 1 GIF 36 frame phình 60–100 MB VRAM/RAM).
const MAX_ANIM_GIF_BYTES: usize = 16 * 1024 * 1024;

#[inline]
fn next_tick() -> u64 {
    TICK.fetch_add(1, Ordering::Relaxed)
}

fn cache() -> &'static Mutex<CacheInner> {
    CACHE.get_or_init(|| Mutex::new(CacheInner::new()))
}

fn enqueue_drops(imgs: Vec<Arc<RenderImage>>) {
    if imgs.is_empty() {
        return;
    }
    let q = PENDING_DROPS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = q.lock() {
        g.extend(imgs);
    }
}

/// Đưa một `RenderImage` ngoài cache (ví dụ khung hình video cũ) vào hàng đợi giải phóng GPU Texture Atlas.
pub fn queue_drop_image(img: Arc<RenderImage>) {
    let q = PENDING_DROPS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = q.lock() {
        g.push(img);
    }
}

/// `true` khi còn ảnh/khung hình đang chờ `flush_dropped_images` xả khỏi GPU
/// Texture Atlas (để app-level drain biết khi cửa sổ không còn render).
pub fn has_pending_drops() -> bool {
    PENDING_DROPS
        .get()
        .and_then(|q| q.lock().ok().map(|g| !g.is_empty()))
        .unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn pending_drop_count() -> usize {
    PENDING_DROPS
        .get()
        .and_then(|q| q.lock().ok().map(|g| g.len()))
        .unwrap_or(0)
}

fn flush_dropped_images_inner(window: Option<&mut gpui::Window>, cx: &mut gpui::App) -> usize {
    let Some(q) = PENDING_DROPS.get() else {
        return 0;
    };
    let batch: Vec<Arc<RenderImage>> = match q.lock() {
        Ok(mut g) if !g.is_empty() => std::mem::take(&mut *g),
        _ => return 0,
    };
    let n = batch.len();
    let mut dropped_bytes = 0usize;
    let mut win_opt = window;
    for img in batch {
        dropped_bytes = dropped_bytes.saturating_add(render_image_bytes(&img));
        if let Some(w) = win_opt.as_deref_mut() {
            cx.drop_image(img, Some(w));
        } else {
            cx.drop_image(img, None);
        }
    }
    let total_dropped = DROPPED_BYTES_SINCE_PURGE
        .fetch_add(dropped_bytes, Ordering::Relaxed)
        .saturating_add(dropped_bytes);
    if n >= 4 || total_dropped >= 32 * 1024 * 1024 {
        static LAST_PURGE: OnceLock<Mutex<std::time::Instant>> = OnceLock::new();
        let lp = LAST_PURGE.get_or_init(|| {
            Mutex::new(
                std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_secs(30))
                    .unwrap_or_else(std::time::Instant::now),
            )
        });
        if let Ok(mut g) = lp.lock() {
            if g.elapsed().as_secs() >= 15 {
                *g = std::time::Instant::now();
                DROPPED_BYTES_SINCE_PURGE.store(0, Ordering::Relaxed);
                drop(g);
                // Thu gom nhanh heap của luồng UI (không force chặn khung hình 30/120Hz)
                // và đẩy việc trả trang RAM sâu (`mi_collect(true)` + `malloc_trim`) sang nền.
                collect_ui_thread_soft();
                schedule_background_purge();
            }
        }
    }
    n
}

/// Giải phóng toàn bộ GPU Texture Atlas (`cx.drop_image`) cho các ảnh/khung hình đã bị đuổi khỏi LRU,
/// thay frame video hoặc đóng Lightbox.
pub fn flush_dropped_images(cx: &mut gpui::App) -> usize {
    flush_dropped_images_inner(None, cx)
}

/// Biến thể gọi ngay trong `Render::render` để giải phóng tức thì trên cửa sổ đang vẽ.
pub fn flush_dropped_images_in_window(window: &mut gpui::Window, cx: &mut gpui::App) -> usize {
    flush_dropped_images_inner(Some(window), cx)
}

/// Cấu hình mimalloc đúng 1 lần, gọi ngay đầu `main()` trước khi khởi tạo
/// runtime/thread: `mi_option_purge_delay = 50` ms và `mi_option_allow_thp = 0`.
/// Số enum đã kiểm chứng theo header mimalloc v3 của `libmimalloc-sys` 0.1.49
/// trong `Cargo.lock` (`mi_option_show_errors = 0` … `mi_option_purge_delay = 15`,
/// `mi_option_allow_thp = 43`, `_mi_option_last = 47` — khớp hằng số đã xuất bản
/// trong `libmimalloc-sys/extended.rs`); feature biên dịch `no_thp` là chốt THP
/// chính, `mi_option_set` ở đây chỉ là chốt dự phòng runtime + purge_delay.
pub fn configure_allocator_options() {
    static CONFIGURED: AtomicBool = AtomicBool::new(false);
    if CONFIGURED.swap(true, Ordering::AcqRel) {
        return;
    }
    const MI_OPTION_PURGE_DELAY: std::ffi::c_int = 15;
    const MI_OPTION_ALLOW_THP: std::ffi::c_int = 43;
    unsafe {
        extern "C" {
            fn mi_option_set(option: std::ffi::c_int, value: std::ffi::c_long);
        }
        mi_option_set(MI_OPTION_PURGE_DELAY, 50);
        mi_option_set(MI_OPTION_ALLOW_THP, 0);
    }
}

/// Buộc thu gom heap của luồng hiện tại (luồng UI chính khi đóng Lightbox / ẩn Tray).
pub fn collect_current_thread_force() {
    unsafe {
        extern "C" {
            fn mi_collect(force: bool);
        }
        mi_collect(true);
    }
}

/// Trả trang RAM rảnh trên mọi pool của mimalloc về OS: 4 task song song trên
/// `tokio_rt()` (barrier 4 worker để mỗi luồng thật sự chạy `mi_collect(true)`)
/// + 1 `spawn_blocking` quét blocking pool và `malloc_trim(0)` (Linux/GNU).
pub async fn purge_allocator_all_pools_async() {
    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let mut handles = Vec::with_capacity(4);
    for _ in 0..4 {
        let barrier = Arc::clone(&barrier);
        handles.push(crate::app::tokio_rt().spawn(async move {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                barrier.wait(),
            )
            .await;
            collect_current_thread_force();
        }));
    }
    for handle in handles {
        let _ = handle.await;
    }
    let _ = crate::app::tokio_rt()
        .spawn_blocking(purge_allocator_memory)
        .await;
}

fn collect_ui_thread_soft() {
    unsafe {
        extern "C" {
            fn mi_collect(force: bool);
        }
        mi_collect(false);
    }
}

fn schedule_background_purge() {
    if BG_PURGE_INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    super::spawn_bg(async move {
        purge_allocator_all_pools_async().await;
        BG_PURGE_INFLIGHT.store(false, Ordering::Release);
    });
}

/// Yêu cầu bộ cấp phát `mimalloc` (Rust) & `glibc` (SQLite/Mesa) trả ngay các trang RAM rảnh về OS.
pub fn purge_allocator_memory() {
    unsafe {
        extern "C" {
            fn mi_collect(force: bool);
        }
        mi_collect(true);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        let _ = malloc_trim(0);
    }
}

/// Xả ngay toàn bộ ảnh HD Lightbox khỏi RAM, vô hiệu hóa các tác vụ tải HD đang chạy nền
/// (`LIGHTBOX_GEN`) & xếp hàng giải phóng GPU Texture Atlas khi đóng Lightbox.
pub fn clear_lightbox_hd() {
    LIGHTBOX_GEN.fetch_add(1, Ordering::SeqCst);
    LIGHTBOX_SLIDE_GEN.fetch_add(1, Ordering::SeqCst);
    let mut dropped = Vec::new();
    if let Ok(mut g) = cache().lock() {
        g.lightbox_hd.clear(&mut dropped);
    }
    enqueue_drops(dropped);
}

/// Xả sạch ảnh HD Lightbox và hạ mềm phần cache media/filmstrip tích tụ sau khi đóng Lightbox:
/// - Vô hiệu hoá mọi tác vụ tải HD in-flight (`LIGHTBOX_GEN`) để không chèn ngược ảnh sau khi đã đóng.
/// - Giữ lại tối đa media `32 / 14 MB`, avatars `256 / 14 MB` gần nhất để quay về cửa sổ chat không chớp.
pub fn release_after_lightbox() {
    LIGHTBOX_GEN.fetch_add(1, Ordering::SeqCst);
    LIGHTBOX_SLIDE_GEN.fetch_add(1, Ordering::SeqCst);
    let mut dropped = Vec::new();
    if let Ok(mut g) = cache().lock() {
        g.lightbox_hd.clear(&mut dropped);
        g.media.evict_over_limit(32, 14 * 1024 * 1024, &mut dropped);
        g.avatars.evict_over_limit(256, 14 * 1024 * 1024, &mut dropped);
    }
    enqueue_drops(dropped);
}

/// Thu gọn RAM có chọn lọc khi app ẩn xuống khay hệ thống:
/// - Xả sạch `lightbox_hd`/`hover_gif`, hạ media `10 / 4 MB`, avatars `120 / 6 MB`,
///   stickers `6 / 2 MB`, emojis `160 / 2 MB`; phần nóng nhất đủ để mở lại không chớp.
pub fn trim_for_tray() {
    LIGHTBOX_GEN.fetch_add(1, Ordering::SeqCst);
    LIGHTBOX_SLIDE_GEN.fetch_add(1, Ordering::SeqCst);
    let mut dropped = Vec::new();
    if let Ok(mut g) = cache().lock() {
        g.lightbox_hd.clear(&mut dropped);
        g.media.evict_over_limit(10, 4 * 1024 * 1024, &mut dropped);
        g.evict_stickers(6, 2 * 1024 * 1024, &mut dropped);
        g.avatars.evict_over_limit(120, 6 * 1024 * 1024, &mut dropped);
        g.emojis.evict_over_limit(160, 2 * 1024 * 1024, &mut dropped);
        if let Some((_, sf)) = g.hover_gif.take() {
            dropped.extend(sf.frames.iter().cloned());
        }
    }
    enqueue_drops(dropped);
}

pub fn clear_cache() {
    LIGHTBOX_GEN.fetch_add(1, Ordering::SeqCst);
    LIGHTBOX_SLIDE_GEN.fetch_add(1, Ordering::SeqCst);
    let mut dropped = Vec::new();
    if let Ok(mut g) = cache().lock() {
        g.avatars.clear(&mut dropped);
        g.media.clear(&mut dropped);
        g.lightbox_hd.clear(&mut dropped);
        for (_, (sf, _, _)) in g.stickers.drain() {
            dropped.extend(sf.frames.iter().cloned());
        }
        g.stickers_bytes = 0;
        if let Some((_, sf)) = g.hover_gif.take() {
            dropped.extend(sf.frames.iter().cloned());
        }
        // Giữ lại `g.emojis` vì bộ emoji Zalo dùng chung mọi tài khoản.
        g.inflight.clear();
        g.inflight_promoted.clear();
        g.inflight_lb_gen.clear();
        g.failed.clear();
        g.expired.clear();
    }
    enqueue_drops(dropped);
}

/// Chuyển RGBA8 thành BGRA8 (định dạng nội bộ của `gpui::RenderImage`).
#[inline]
pub fn rgba_to_bgra_in_place(buf: &mut [u8]) {
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

/// Tạo `Arc<RenderImage>` từ buffer RGBA8 (tự đảo sang BGRA).
pub fn render_image_from_rgba(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return None;
    }
    rgba_to_bgra_in_place(&mut rgba);
    let img = RgbaImage::from_raw(width, height, rgba)?;
    let mut frames = SmallVec::<[Frame; 1]>::new();
    frames.push(Frame::new(img));
    Some(Arc::new(RenderImage::new(frames)))
}

/// Tạo `Arc<RenderImage>` từ khung RGB24 (từ `LiveVideoDecoder` của cuộc gọi 1-1 / nhóm).
pub fn render_image_from_rgb24(width: u32, height: u32, rgb: &[u8]) -> Option<Arc<RenderImage>> {
    let pixels = width as usize * height as usize;
    if pixels == 0 || rgb.len() < pixels * 3 {
        return None;
    }
    let mut bgra = Vec::with_capacity(pixels * 4);
    for px in rgb[..pixels * 3].chunks_exact(3) {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(255);
    }
    let img = RgbaImage::from_raw(width, height, bgra)?;
    let mut frames = SmallVec::<[Frame; 1]>::new();
    frames.push(Frame::new(img));
    Some(Arc::new(RenderImage::new(frames)))
}

/// Trần tổng số điểm ảnh khi giải mã JPEG: 64M pixel × 4 byte BGRA = 256 MiB.
/// Header `16384×16384` (bom giải nén 1 GiB) bị từ chối trước khi cấp phát.
const MAX_DECODE_PIXELS: usize = 64_000_000;

fn jpeg_dims_within_decode_budget(w: usize, h: usize) -> bool {
    // Tràn số khi nhân cũng là vượt ngân sách (phải từ chối cấp phát).
    w.checked_mul(h).is_some_and(|px| px <= MAX_DECODE_PIXELS)
}

/// Giải mã JPEG thẳng 1-pass sang BGRA bằng `zune-jpeg` SIMD (không qua
/// `image`→RGBA→đảo BGRA). Bất kỳ lỗi nào (CMYK/lạ…) → `None` để rơi về nhánh an toàn.
fn try_decode_jpeg_to_bgra(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < 3 || bytes[0] != 0xFF || bytes[1] != 0xD8 || bytes[2] != 0xFF {
        return None;
    }
    let opts = zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::BGRA);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
    dec.decode_headers().ok()?;
    let (w, h) = dec.dimensions()?;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return None;
    }
    if !jpeg_dims_within_decode_budget(w, h) {
        return None;
    }
    let bgra = dec.decode().ok()?;
    let expect = w.checked_mul(h)?.checked_mul(4)?;
    if bgra.len() != expect {
        return None;
    }
    Some((w as u32, h as u32, bgra))
}

/// Thu phóng SIMD 4 kênh (`U8x4`) bằng `fast_image_resize`; dùng chung cho cả
/// BGRA lẫn RGBA vì phép resize theo từng kênh độc lập với thứ tự kênh.
fn resize_u8x4_simd(
    src_w: u32,
    src_h: u32,
    src_bytes: &[u8],
    dst_w: u32,
    dst_h: u32,
    fast_bilinear: bool,
) -> Option<Vec<u8>> {
    use fast_image_resize::images::{Image, ImageRef};
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let need = (src_w as usize).checked_mul(src_h as usize)?.checked_mul(4)?;
    if src_bytes.len() < need {
        return None;
    }
    // MED-03: kiểm tra tràn số khi tính dung lượng buffer đích trước khi cấp phát.
    let _dst_need = (dst_w as usize)
        .checked_mul(dst_h as usize)?
        .checked_mul(4)?;
    let src = ImageRef::new(src_w, src_h, src_bytes, PixelType::U8x4).ok()?;
    let mut dst = Image::new(dst_w, dst_h, PixelType::U8x4);
    let alg = if fast_bilinear {
        ResizeAlg::Convolution(FilterType::Bilinear)
    } else {
        ResizeAlg::Convolution(FilterType::CatmullRom)
    };
    let options = ResizeOptions::new().resize_alg(alg);
    Resizer::new().resize(&src, &mut dst, &options).ok()?;
    Some(dst.into_vec())
}

/// Tạo `Arc<RenderImage>` từ buffer BGRA đã sẵn sàng (0 lần đảo kênh).
fn render_image_from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || bgra.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let img = RgbaImage::from_raw(width, height, bgra)?;
    let mut frames = SmallVec::<[Frame; 1]>::new();
    frames.push(Frame::new(img));
    Some(Arc::new(RenderImage::new(frames)))
}

/// Cắt giữa một buffer 4 kênh theo hàng (đều là 1 vòng copy, không đổi thứ tự kênh).
fn center_crop_4ch(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    x0: u32,
    y0: u32,
) -> Option<Vec<u8>> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    if x0.checked_add(dst_w)? > src_w || y0.checked_add(dst_h)? > src_h {
        return None;
    }
    let src_stride = (src_w as usize).checked_mul(4)?;
    let row_bytes = (dst_w as usize).checked_mul(4)?;
    let mut out = Vec::with_capacity(row_bytes.checked_mul(dst_h as usize)?);
    for row in 0..dst_h {
        let start = ((y0 + row) as usize)
            .checked_mul(src_stride)?
            .checked_add((x0 as usize).checked_mul(4)?)?;
        let slice = src.get(start..start + row_bytes)?;
        out.extend_from_slice(slice);
    }
    Some(out)
}

/// Ngưỡng an toàn kết cấu GPU (Vulkan maxImageDimension2D tối thiểu 4096) và trần tổng số pixel
/// (~12 triệu pixel ≈ tối đa 48 MB BGRA, giữ 100% nguyên nét cho ảnh chụp màn hình/tài liệu dài
/// và ảnh 2K/4K, chỉ scale nhẹ ảnh camera siêu nặng 16–48MP).
const MAX_ORIG_GPU_DIM: u32 = 4096;
const MAX_ORIG_PIXELS: u64 = 12_000_000;

/// Giải mã PNG/JPEG/WebP/GIF bytes thành `Arc<RenderImage>` (không downscale, giữ nguyên pixel).
pub fn decode_bytes_to_render_image(bytes: &[u8], rotate_deg: u32) -> Option<Arc<RenderImage>> {
    decode_bytes_to_render_image_sized(bytes, 0, rotate_deg)
}

/// Giải mã PNG/JPEG/WebP/GIF bytes thành `Arc<RenderImage>` trong 1 lượt duy nhất (single-pass):
/// - `target_w == 0` (Lightbox): giữ NGUYÊN 100% độ phân giải gốc (chỉ giới hạn `MAX_ORIG_GPU_DIM`
///   4096px để tránh lỗi upload texture GPU).
/// - `target_w > 0`: downscale ngay trong RAM khi ảnh gốc rộng hơn `target_w` (không bao giờ upscale),
///   dùng `Triangle` cho avatar/thumb nhỏ (`≤ 256px`, nhanh gấp ~8× Lanczos3) và `CatmullRom` cho
///   preview chat (`> 256px`, chữ sắc nét và nhanh gấp ~4× Lanczos3).
pub fn decode_bytes_to_render_image_sized(
    bytes: &[u8],
    target_w: u32,
    rotate_deg: u32,
) -> Option<Arc<RenderImage>> {
    decode_bytes_to_render_image_sized_inner(bytes, target_w, rotate_deg, false)
}

/// Giải mã ảnh đại diện thành hình vuông 1:1 (cắt giữa nếu ảnh gốc không vuông) trước khi thu nhỏ
/// về `target_w × target_w`. Trong GPUI, `overflow_hidden` chỉ cắt hình chữ nhật còn `ObjectFit::Cover`
/// căn góc trên-trái nên ảnh không vuông với `rounded_full()` sẽ bị mất bo góc dưới/phải và lệch khung.
pub fn decode_avatar_bytes_to_render_image_sized(
    bytes: &[u8],
    target_w: u32,
) -> Option<Arc<RenderImage>> {
    decode_bytes_to_render_image_sized_inner(bytes, target_w, 0, true)
}

fn center_crop_rgba_to_square(rgba: RgbaImage) -> RgbaImage {
    let (w, h) = rgba.dimensions();
    if w == h || w == 0 || h == 0 {
        return rgba;
    }
    let side = w.min(h);
    let x = (w - side) / 2;
    let y = (h - side) / 2;
    image::imageops::crop_imm(&rgba, x, y, side, side).to_image()
}

fn decode_bytes_to_render_image_sized_inner(
    bytes: &[u8],
    target_w: u32,
    rotate_deg: u32,
    square_crop: bool,
) -> Option<Arc<RenderImage>> {
    if rotate_deg % 360 == 0 && bytes.len() >= 6 && (&bytes[..6] == b"GIF89a" || &bytes[..6] == b"GIF87a") {
        use image::AnimationDecoder as _;
        if let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)) {
            let is_thumb = target_w > 0 && target_w <= 256;
            if is_thumb {
                // Ảnh thu nhỏ GIF trong lưới chọn (Picker): chỉ giải mã ĐÚNG 1 khung tĩnh (frame 0)
                // để tránh nạp ~480 texture cùng lúc làm tràn GPU Polychrome atlas gây giật toàn giao diện!
                // Animation động chỉ chạy riêng cho ĐÚNG 1 ô đang rê chuột qua `request_gif_hover_frames`.
                if let Some(first) = dec.into_frames().flatten().next() {
                    let mut rgba = first.into_buffer();
                    if square_crop {
                        rgba = center_crop_rgba_to_square(rgba);
                    }
                    if rgba.width() > target_w {
                        let nw = target_w;
                        let nh = ((rgba.height() as u64 * nw as u64) / (rgba.width().max(1) as u64))
                            .max(1) as u32;
                        rgba = image::imageops::resize(
                            &rgba,
                            nw,
                            nh,
                            image::imageops::FilterType::Triangle,
                        );
                    }
                    rgba_to_bgra_in_place(rgba.as_mut());
                    let mut frames = SmallVec::<[Frame; 1]>::new();
                    frames.push(Frame::new(rgba));
                    return Some(Arc::new(RenderImage::new(frames)));
                }
            } else {
                // Giới hạn cả cạnh tối đa lẫn tổng dung lượng toàn bộ khung GIF động (≤ 16 MB BGRA)
                // để 1 ảnh GIF 36 frame không bao giờ phình 50–100 MB VRAM/RAM hay đuổi sạch Pool::Media.
                let gif_max_dim = if target_w > 0 { target_w.min(480) } else { 540 };
                let raw_frames: Vec<Frame> = dec.into_frames().flatten().take(36).collect();
                let frame_count = raw_frames.len().max(1);
                let max_bytes_per_frame = (MAX_ANIM_GIF_BYTES / frame_count).max(64 * 1024);
                let max_pixels_per_frame = (max_bytes_per_frame / 4) as f64;
                let mut frames = SmallVec::<[Frame; 1]>::new();
                for f in raw_frames {
                    let delay = f.delay();
                    let mut rgba = f.into_buffer();
                    let (rw, rh) = (rgba.width().max(1), rgba.height().max(1));
                    let max_side = rw.max(rh);
                    let mut scale = if max_side > gif_max_dim {
                        gif_max_dim as f64 / max_side as f64
                    } else {
                        1.0
                    };
                    let pixels = (rw as f64) * (rh as f64);
                    if pixels * scale * scale > max_pixels_per_frame {
                        scale = scale.min((max_pixels_per_frame / pixels).sqrt());
                    }
                    if scale < 0.999 {
                        let nw = ((rw as f64) * scale).round().max(1.0) as u32;
                        let nh = ((rh as f64) * scale).round().max(1.0) as u32;
                        rgba = image::imageops::resize(
                            &rgba,
                            nw,
                            nh,
                            image::imageops::FilterType::Triangle,
                        );
                    }
                    rgba_to_bgra_in_place(rgba.as_mut());
                    frames.push(Frame::from_parts(rgba, 0, 0, delay));
                }
                if !frames.is_empty() {
                    return Some(Arc::new(RenderImage::new(frames)));
                }
            }
        }
    }
    // Nhánh JPEG siêu nhanh: giải mã thẳng BGRA 1-pass (chỉ khi không xoay,
    // không phải GIF — GIF đã xử lý ở trên). Lỗi bất kỳ bước nào → rơi xuống
    // nhánh `image::load_from_memory` an toàn bên dưới.
    if rotate_deg % 360 == 0 {
        if let Some((mut iw, mut ih, mut bgra)) = try_decode_jpeg_to_bgra(bytes) {
            if square_crop && iw != ih {
                let side = iw.min(ih);
                let x = (iw - side) / 2;
                let y = (ih - side) / 2;
                if let Some(cropped) = center_crop_4ch(&bgra, iw, ih, side, side, x, y) {
                    bgra = cropped;
                    iw = side;
                    ih = side;
                }
            }
            // Kích thước đích theo đúng công thức của nhánh scalar hiện có.
            let (out_w, out_h, need_resize, fast_bilinear) = if target_w == 0 {
                let pixels = (iw as u64).saturating_mul(ih as u64);
                if pixels > MAX_ORIG_PIXELS || iw > MAX_ORIG_GPU_DIM || ih > MAX_ORIG_GPU_DIM {
                    let scale_px = if pixels > MAX_ORIG_PIXELS {
                        (MAX_ORIG_PIXELS as f64 / pixels as f64).sqrt()
                    } else {
                        1.0
                    };
                    let scale_dim =
                        (MAX_ORIG_GPU_DIM as f64 / (iw.max(ih).max(1) as f64)).min(1.0);
                    let scale = scale_px.min(scale_dim);
                    let nw = ((iw as f64) * scale).round().max(1.0) as u32;
                    let nh = ((ih as f64) * scale).round().max(1.0) as u32;
                    (nw, nh, true, false)
                } else {
                    (iw, ih, false, false)
                }
            } else {
                let max_h = (target_w.saturating_mul(3)).clamp(target_w, MAX_ORIG_GPU_DIM);
                if iw > target_w || ih > max_h {
                    // Giữ tỉ lệ như `DynamicImage::resize(target_w, max_h)`:
                    // ratio = min(target_w/iw, max_h/ih), làm tròn gần nhất.
                    let ratio = (f64::from(target_w) / f64::from(iw))
                        .min(f64::from(max_h) / f64::from(ih));
                    let nw = ((f64::from(iw) * ratio).round() as u32).max(1);
                    let nh = ((f64::from(ih) * ratio).round() as u32).max(1);
                    (nw, nh, true, target_w <= 256)
                } else {
                    (iw, ih, false, false)
                }
            };
            let resized_ok = if need_resize {
                match resize_u8x4_simd(iw, ih, &bgra, out_w, out_h, fast_bilinear) {
                    Some(resized) => {
                        bgra = resized;
                        true
                    }
                    None => false,
                }
            } else {
                true
            };
            if resized_ok {
                if let Some(img) = render_image_from_bgra(out_w, out_h, bgra) {
                    return Some(img);
                }
            }
            // Resize SIMD/call tạo ảnh thất bại → rơi xuống nhánh scalar an toàn.
        }
    }
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let dyn_img = match rotate_deg % 360 {
        90 => dyn_img.rotate90(),
        180 => dyn_img.rotate180(),
        270 => dyn_img.rotate270(),
        _ => dyn_img,
    };
    let dyn_img = if square_crop {
        let (iw, ih) = (dyn_img.width(), dyn_img.height());
        if iw != ih && iw > 0 && ih > 0 {
            let side = iw.min(ih);
            let x = (iw - side) / 2;
            let y = (ih - side) / 2;
            dyn_img.crop_imm(x, y, side, side)
        } else {
            dyn_img
        }
    } else {
        dyn_img
    };
    let (iw, ih) = (dyn_img.width(), dyn_img.height());
    // Tính kích thước đích + cờ resize trước, rồi ưu tiên SIMD trên buffer RGBA;
    // thất bại mới fallback `dyn_img.resize` scalar đúng như trước.
    let (out_w, out_h, need_resize, fast_bilinear): (u32, u32, bool, bool) = if target_w == 0 {
        let pixels = (iw as u64).saturating_mul(ih as u64);
        if pixels > MAX_ORIG_PIXELS || iw > MAX_ORIG_GPU_DIM || ih > MAX_ORIG_GPU_DIM {
            let scale_px = if pixels > MAX_ORIG_PIXELS {
                (MAX_ORIG_PIXELS as f64 / pixels as f64).sqrt()
            } else {
                1.0
            };
            let scale_dim = (MAX_ORIG_GPU_DIM as f64 / (iw.max(ih).max(1) as f64)).min(1.0);
            let scale = scale_px.min(scale_dim);
            let nw = ((iw as f64) * scale).round().max(1.0) as u32;
            let nh = ((ih as f64) * scale).round().max(1.0) as u32;
            (nw, nh, true, false)
        } else {
            (iw, ih, false, false)
        }
    } else {
        // Preview chat / thumbnail: giới hạn cả chiều ngang lẫn chiều cao (tránh ảnh chụp màn hình
        // siêu dài vd 800x12000 vượt giới hạn texture GPU 4096px hoặc chiếm 30+ MB RAM cho 1 preview).
        let max_h = (target_w.saturating_mul(3)).clamp(target_w, MAX_ORIG_GPU_DIM);
        if iw > target_w || ih > max_h {
            let ratio =
                (f64::from(target_w) / f64::from(iw)).min(f64::from(max_h) / f64::from(ih));
            let nw = ((f64::from(iw) * ratio).round() as u32).max(1);
            let nh = ((f64::from(ih) * ratio).round() as u32).max(1);
            (nw, nh, true, target_w <= 256)
        } else {
            (iw, ih, false, false)
        }
    };
    let rgba = dyn_img.to_rgba8();
    if need_resize {
        if let Some(resized) = resize_u8x4_simd(iw, ih, rgba.as_raw(), out_w, out_h, fast_bilinear)
        {
            return render_image_from_rgba(out_w, out_h, resized);
        }
        let filter = if fast_bilinear {
            image::imageops::FilterType::Triangle
        } else {
            image::imageops::FilterType::CatmullRom
        };
        let resized_img = dyn_img.resize(out_w, out_h, filter);
        let rgba2 = resized_img.to_rgba8();
        let (w, h) = rgba2.dimensions();
        return render_image_from_rgba(w, h, rgba2.into_raw());
    }
    let (w, h) = rgba.dimensions();
    render_image_from_rgba(w, h, rgba.into_raw())
}

/// Cắt vùng giữa đúng kiểu GPUI ObjectFit::Cover, chỉ dành cho ô album.
/// Dùng kích thước thực sau giải mã/xoay; không phụ thuộc metadata của tin nhắn.
/// Không đổi ảnh gốc Lightbox hoặc khoá ảnh preview thường.
fn decode_album_thumbnail(
    bytes: &[u8],
    size: AlbumThumbSize,
    rotate_deg: u32,
) -> Option<Arc<RenderImage>> {
    // Nhánh JPEG không xoay: giải mã thẳng BGRA + cắt giữa Cover + resize SIMD.
    if rotate_deg % 360 == 0 {
        if let Some((iw, ih, bgra)) = try_decode_jpeg_to_bgra(bytes) {
            if iw > 0 && ih > 0 && size.width > 0 && size.height > 0 {
                let (crop_width, crop_height) = if u64::from(iw) * u64::from(size.height)
                    > u64::from(ih) * u64::from(size.width)
                {
                    (
                        (u64::from(ih) * u64::from(size.width) / u64::from(size.height)).max(1)
                            as u32,
                        ih,
                    )
                } else {
                    (
                        iw,
                        (u64::from(iw) * u64::from(size.height) / u64::from(size.width)).max(1)
                            as u32,
                    )
                };
                let cropped = if crop_width < iw || crop_height < ih {
                    center_crop_4ch(
                        &bgra,
                        iw,
                        ih,
                        crop_width,
                        crop_height,
                        (iw - crop_width) / 2,
                        (ih - crop_height) / 2,
                    )
                } else {
                    Some(bgra)
                };
                if let Some(cropped) = cropped {
                    if crop_width > size.width || crop_height > size.height {
                        if let Some(resized) = resize_u8x4_simd(
                            crop_width,
                            crop_height,
                            &cropped,
                            size.width,
                            size.height,
                            true,
                        ) {
                            return render_image_from_bgra(size.width, size.height, resized);
                        }
                        // SIMD thất bại: rơi xuống nhánh scalar phía dưới.
                    } else {
                        return render_image_from_bgra(crop_width, crop_height, cropped);
                    }
                }
            }
        }
    }
    let image = image::load_from_memory(bytes).ok()?;
    let image = match rotate_deg % 360 {
        90 => image.rotate90(),
        180 => image.rotate180(),
        270 => image.rotate270(),
        _ => image,
    };
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return None;
    }
    let (crop_width, crop_height) =
        if u64::from(width) * u64::from(size.height) > u64::from(height) * u64::from(size.width) {
            (
                (u64::from(height) * u64::from(size.width) / u64::from(size.height)).max(1) as u32,
                height,
            )
        } else {
            (
                width,
                (u64::from(width) * u64::from(size.height) / u64::from(size.width)).max(1) as u32,
            )
        };
    let image = if crop_width < width || crop_height < height {
        image.crop_imm(
            (width - crop_width) / 2,
            (height - crop_height) / 2,
            crop_width,
            crop_height,
        )
    } else {
        image
    };
    let rgba = image.to_rgba8();
    if crop_width > size.width || crop_height > size.height {
        if let Some(resized) = resize_u8x4_simd(
            crop_width,
            crop_height,
            rgba.as_raw(),
            size.width,
            size.height,
            true,
        ) {
            return render_image_from_rgba(size.width, size.height, resized);
        }
        let resized_img = image.resize(
            size.width,
            size.height,
            image::imageops::FilterType::Triangle,
        );
        let rgba2 = resized_img.to_rgba8();
        return render_image_from_rgba(rgba2.width(), rgba2.height(), rgba2.into_raw());
    }
    render_image_from_rgba(rgba.width(), rgba.height(), rgba.into_raw())
}

/// Viền đệm trong suốt (px) bọc quanh mỗi khung hình sticker để triệt tiêu lỗi tràn
/// texture atlas (bilinear bleed tạo vạch dọc/ngang 1px) trên shader `gpui-pre-wgpu`.
const STICKER_ATLAS_PAD: u32 = 2;

fn pad_bgra_transparent(src: &RgbaImage, pad: u32) -> RgbaImage {
    if pad == 0 {
        return src.clone();
    }
    let (w, h) = src.dimensions();
    let nw = w + pad * 2;
    let nh = h + pad * 2;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    let src_raw = src.as_raw();
    let row_bytes = (w as usize) * 4;
    let dst_stride = (nw as usize) * 4;
    let x_off = (pad as usize) * 4;
    for y in 0..(h as usize) {
        let s0 = y * row_bytes;
        let d0 = (y + pad as usize) * dst_stride + x_off;
        out[d0..d0 + row_bytes].copy_from_slice(&src_raw[s0..s0 + row_bytes]);
    }
    RgbaImage::from_raw(nw, nh, out).unwrap_or_else(|| src.clone())
}

/// Cắt sprite sheet sticker ngang thành nhiều `Frame` để GPUI tự chạy animation.
pub fn decode_sprite_sticker(
    bytes: &[u8],
    total_frames: usize,
    duration_ms: u32,
) -> Option<Arc<RenderImage>> {
    if total_frames <= 1 {
        return decode_bytes_to_render_image(bytes, 0);
    }
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (full_w, full_h) = rgba.dimensions();
    let frame_w = full_w / (total_frames as u32).max(1);
    if frame_w == 0 || full_h == 0 {
        return decode_bytes_to_render_image(bytes, 0);
    }
    let per_frame_ms = (duration_ms / total_frames as u32).clamp(40, 250);
    let delay = Delay::from_numer_denom_ms(per_frame_ms, 1);
    let mut frames = SmallVec::<[Frame; 1]>::with_capacity(total_frames);
    for idx in 0..total_frames {
        let x0 = idx as u32 * frame_w;
        let sub = image::imageops::crop_imm(&rgba, x0, 0, frame_w, full_h).to_image();
        let mut raw = sub.into_raw();
        rgba_to_bgra_in_place(&mut raw);
        if let Some(bgra_img) = RgbaImage::from_raw(frame_w, full_h, raw) {
            let padded = pad_bgra_transparent(&bgra_img, STICKER_ATLAS_PAD);
            frames.push(Frame::from_parts(padded, 0, 0, delay));
        }
    }
    if frames.is_empty() {
        None
    } else {
        Some(Arc::new(RenderImage::new(frames)))
    }
}

/// Logo Zalux nhúng sẵn dạng `Arc<RenderImage>`.
pub fn zalux_logo() -> Option<Arc<RenderImage>> {
    LOGO_IMG
        .get_or_init(|| decode_bytes_to_render_image(include_bytes!("../../assets/Za-Rust.png"), 0))
        .clone()
}

const MAX_FAILED_ENTRIES: usize = 512;

fn record_failed(failed: &mut HashMap<String, (std::time::Instant, u8)>, key: String) {
    if failed.len() >= MAX_FAILED_ENTRIES && !failed.contains_key(&key) {
        failed.retain(|_, (ts, _)| ts.elapsed().as_secs() < FAIL_BACKOFF_SECS);
        if failed.len() >= MAX_FAILED_ENTRIES {
            let mut entries: Vec<(String, std::time::Instant)> =
                failed.iter().map(|(k, (ts, _))| (k.clone(), *ts)).collect();
            entries.sort_by_key(|(_, ts)| *ts);
            let drop_n = entries.len() / 2;
            for (k, _) in entries.into_iter().take(drop_n) {
                failed.remove(&k);
            }
        }
    }
    let retries = failed.get(&key).map(|(_, n)| *n).unwrap_or(0);
    failed.insert(key, (std::time::Instant::now(), retries.saturating_add(1)));
}

fn pool_for(width: u32, square_crop: bool) -> Pool {
    if width == 0 {
        Pool::LightboxHd
    } else if square_crop || width <= 160 {
        Pool::Avatar
    } else {
        Pool::Media
    }
}

/// Tra nhanh ảnh đã có sẵn trong RAM cache theo key `(src, width, rotate_deg)`.
pub fn get_cached(src: &str, width: u32, rotate_deg: u32) -> Option<Arc<RenderImage>> {
    get_cached_inner(
        src,
        ImageRequest::Legacy {
            width,
            square_crop: false,
        },
        rotate_deg,
    )
}

/// Tra nhanh ảnh đại diện (đã cắt vuông 1:1) trong RAM cache.
pub fn get_cached_avatar(src: &str, width: u32) -> Option<Arc<RenderImage>> {
    get_cached_inner(
        src,
        ImageRequest::Legacy {
            width,
            square_crop: true,
        },
        0,
    )
}

pub(crate) fn get_cached_album_thumbnail(
    src: &str,
    size: AlbumThumbSize,
    rotate_deg: u32,
) -> Option<Arc<RenderImage>> {
    get_cached_inner(src, ImageRequest::Album(size), rotate_deg)
}

fn decode_base64_lenient(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
        return Some(b);
    }
    let clean: String = trimmed.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(&clean)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean))
        .ok()
}

fn get_cached_inner(src: &str, request: ImageRequest, rotate_deg: u32) -> Option<Arc<RenderImage>> {
    if src.is_empty() {
        return None;
    }
    let key = request.key(src, rotate_deg);
    let pool = request.pool();
    let t = next_tick();
    let mut in_backoff = false;
    if let Ok(mut g) = cache().lock() {
        if let Some(img) = g.pool_mut(pool).get(&key, t) {
            return Some(img);
        }
        if let Some((ts, retries)) = g.failed.get(&key) {
            if ts.elapsed().as_secs() < fail_backoff_secs(u32::from(*retries)) {
                in_backoff = true;
            }
        }
    }
    // Album data URI cũng có thể rất lớn: luôn giải mã nền,
    // không thay đổi đường xử lý QR/avatar hiện tại.
    let ImageRequest::Legacy { width, square_crop } = request else {
        return None;
    };
    // Với `data:image/...` (như QR login) giải mã đồng bộ 1 lần rồi cache ngay;
    // nếu dữ liệu hỏng thì ghi negative-cache để không lặp lại decode trên UI mỗi frame.
    if let Some(rest) = src.strip_prefix("data:image/") {
        if in_backoff {
            return None;
        }
        if let Some((_, b64)) = rest.split_once(";base64,") {
            if let Some(bytes) = decode_base64_lenient(b64) {
                let decoded = if square_crop {
                    decode_avatar_bytes_to_render_image_sized(&bytes, width)
                } else {
                    decode_bytes_to_render_image(&bytes, rotate_deg)
                };
                if let Some(img) = decoded {
                    let mut dropped = Vec::new();
                    if let Ok(mut g) = cache().lock() {
                        g.failed.remove(&key);
                        g.pool_mut(pool).insert(key, img.clone(), t, &mut dropped);
                    }
                    enqueue_drops(dropped);
                    return Some(img);
                }
            }
        }
        if let Ok(mut g) = cache().lock() {
            record_failed(&mut g.failed, key);
        }
    }
    None
}

/// Khoá hết hạn chuẩn hoá: URL http(s) quy về `api::img_cache_key(clean, 0)`
/// nên bản gốc/960/512/160 và mọi chữ ký tạm dùng chung 1 khoá hết hạn.
fn expired_key(src: &str) -> String {
    let clean = src.trim();
    if clean.starts_with("http://") || clean.starts_with("https://") {
        api::img_cache_key(clean, 0)
    } else {
        clean.to_string()
    }
}

fn mark_expired(expired: &mut HashSet<String>, key: String) {
    if expired.len() >= MAX_EXPIRED_ENTRIES {
        expired.clear();
    }
    expired.insert(key);
}

/// `true` khi ảnh/video của `src` đã được xác nhận hết hạn trên máy chủ Zalo.
pub fn is_expired(src: &str) -> bool {
    if src.trim().is_empty() {
        return false;
    }
    let key = expired_key(src);
    cache()
        .lock()
        .ok()
        .map(|g| g.expired.contains(&key))
        .unwrap_or(false)
}

pub(crate) fn set_video_expired(url: &str, expired: bool) -> bool {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return false;
    }
    let key = expired_key(url);
    let Ok(mut cache) = cache().lock() else {
        return false;
    };
    if expired {
        if cache.expired.contains(&key) {
            return false;
        }
        mark_expired(&mut cache.expired, key);
        true
    } else {
        cache.expired.remove(&key)
    }
}

/// Thử lại mọi kích thước của đúng tệp, kể cả khi URL được ký lại.
/// Các ảnh dùng chung đường dẫn CDN nhưng khác id vẫn giữ thời gian chờ.
pub fn clear_failed_for(src: &str) {
    let clean = src.trim();
    if clean.is_empty() {
        return;
    }
    let remote = clean.starts_with("http://") || clean.starts_with("https://");
    let key = expired_key(clean);
    // make_key đặt kích thước sau dấu '#' với URL và trước ':' với tệp cục bộ.
    let suffix = if remote {
        format!(":{}", key.strip_suffix("#orig").unwrap_or(&key))
    } else {
        format!(":{key}")
    };
    if let Ok(mut g) = cache().lock() {
        g.failed.retain(|failed, _| {
            let asset = if remote {
                failed.rsplit_once('#').map_or(failed.as_str(), |(url, _)| url)
            } else {
                failed.as_str()
            };
            !asset.ends_with(&suffix)
        });
    }
}

/// Kiểm tra nhanh xem khoá ảnh đang nằm trong khoảng thời gian backoff lỗi hay không
/// (tránh tạo `oneshot` + `cx.spawn` vô ích trên luồng UI khi URL vừa lỗi).
pub fn is_in_fail_backoff(src: &str, width: u32, rotate_deg: u32, square_crop: bool) -> bool {
    src.is_empty() || is_key_in_fail_backoff(&make_key(src, width, rotate_deg, square_crop))
}

pub(crate) fn is_album_thumb_in_fail_backoff(
    src: &str,
    size: AlbumThumbSize,
    rotate_deg: u32,
) -> bool {
    src.is_empty() || is_key_in_fail_backoff(&ImageRequest::Album(size).key(src, rotate_deg))
}

fn is_key_in_fail_backoff(key: &str) -> bool {
    cache()
        .lock()
        .ok()
        .and_then(|g| {
            g.failed
                .get(key)
                .map(|(ts, retries)| {
                    ts.elapsed().as_secs() < fail_backoff_secs(u32::from(*retries))
                })
        })
        .unwrap_or(false)
}

/// Kiểm tra nhanh xem khoá ô emoji đang nằm trong khoảng thời gian backoff lỗi hay không.
pub fn is_emoji_in_fail_backoff(pos: &str) -> bool {
    if pos.trim().is_empty() {
        return true;
    }
    let key = format!("emoji:{pos}");
    cache()
        .lock()
        .ok()
        .and_then(|g| g.failed.get(&key).map(|(ts, _)| ts.elapsed().as_secs() < FAIL_BACKOFF_SECS))
        .unwrap_or(false)
}

/// Đảm bảo ảnh được tải bất đồng bộ trên Tokio pool; trả `Some` nếu đã nằm trong RAM,
/// hoặc đăng ký `on_ready` (gọi khi xong; nếu key đang inflight vẫn không tải trùng).
pub fn request_image(
    src: String,
    width: u32,
    rotate_deg: u32,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    request_image_inner(
        src,
        ImageRequest::Legacy {
            width,
            square_crop: false,
        },
        rotate_deg,
        None,
        on_ready,
    )
}

/// Prefetch HD cho slide kề / filmstrip hover: tự huỷ khi `slide_gen` đã cũ
/// (người dùng đã nhảy sang slide khác), trừ khi key được ảnh chính promote.
pub fn request_image_prefetch(
    src: String,
    width: u32,
    rotate_deg: u32,
    slide_gen: u64,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    request_image_inner(
        src,
        ImageRequest::Legacy {
            width,
            square_crop: false,
        },
        rotate_deg,
        Some(slide_gen),
        on_ready,
    )
}

/// Đảm bảo ảnh đại diện được tải & cắt vuông 1:1 bất đồng bộ trên Tokio pool.
pub fn request_avatar_image(
    src: String,
    width: u32,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    request_image_inner(
        src,
        ImageRequest::Legacy {
            width,
            square_crop: true,
        },
        0,
        None,
        on_ready,
    )
}

pub(crate) fn request_album_thumbnail(
    src: String,
    size: AlbumThumbSize,
    rotate_deg: u32,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    request_image_inner(src, ImageRequest::Album(size), rotate_deg, None, on_ready)
}

fn request_image_inner(
    src: String,
    request: ImageRequest,
    rotate_deg: u32,
    cancel_slide_gen: Option<u64>,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    if src.is_empty() {
        return None;
    }
    let pool = request.pool();
    if let Some(hit) = get_cached_inner(&src, request, rotate_deg) {
        return Some(hit);
    }
    let key = request.key(&src, rotate_deg);
    let exp_key = expired_key(&src);
    let lb_gen = LIGHTBOX_GEN.load(Ordering::SeqCst);
    let t = next_tick();
    let ticket = {
        let mut g = cache().lock().ok()?;
        if let Some(hit) = g.pool_mut(pool).get(&key, t) {
            return Some(hit);
        }
        if g.expired.contains(&exp_key) {
            return None;
        }
        if let Some((ts, retries)) = g.failed.get(&key) {
            if ts.elapsed().as_secs() < fail_backoff_secs(u32::from(*retries)) {
                return None;
            }
        }
        if g.inflight.contains_key(&key) {
            // Ảnh chính cần gấp (cancel_slide_gen=None) vừa tới đúng key một tác vụ
            // prefetch cũ đang tải dở: promote để tác vụ đó hoàn thành luôn thay vì
            // bị huỷ theo slide_gen — 0 công việc lặp lại.
            if cancel_slide_gen.is_none() {
                g.inflight_promoted.insert(key.clone());
                // HIGH-06: mở lại Lightbox trên key đang tải dở từ phiên trước —
                // cập nhật `LIGHTBOX_GEN` hiệu lực để tác vụ cũ giải cứu cho
                // phiên mới, không bị huỷ ở các điểm chốt.
                if pool == Pool::LightboxHd {
                    g.inflight_lb_gen
                        .insert(key.clone(), LIGHTBOX_GEN.load(Ordering::SeqCst));
                }
            }
            if let Some(waiters) = g.inflight.waiters(&key) {
                if cancel_slide_gen.is_none() {
                    // Ảnh chính luôn được giữ waiter: tối đa 3, quá thì thay phần tử cuối.
                    if waiters.len() < 3 {
                        waiters.push(Box::new(on_ready));
                    } else if let Some(last) = waiters.last_mut() {
                        *last = Box::new(on_ready);
                    }
                } else if waiters.len() < 2 {
                    // Đang tải sẵn: chỉ giữ tối đa 2 waiter tránh tích tụ theo frame.
                    waiters.push(Box::new(on_ready));
                }
            }
            return None;
        }
        if pool == Pool::LightboxHd {
            g.inflight_lb_gen.insert(key.clone(), lb_gen);
        }
        g.inflight.start(key.clone(), Box::new(on_ready))
    };

    let src_bg = src.clone();
    let key_bg = key.clone();
    let exp_key_bg = exp_key.clone();
    super::spawn_bg(async move {
        // Huỷ nguyên tử dưới lock khi Lightbox đã đóng, hoặc prefetch thuộc slide
        // đã lướt qua — trừ khi ảnh chính vừa promote key này (tránh TOCTOU).
        let cancel_if_stale = || -> bool {
            let slide_moved = cancel_slide_gen
                .is_some_and(|sg| LIGHTBOX_SLIDE_GEN.load(Ordering::SeqCst) != sg);
            if let Ok(mut g) = cache().lock() {
                // After a cache clear, this key may already belong to another session.
                if !g.inflight.current(&key_bg, ticket) {
                    return true;
                }
                // HIGH-06: so với `LIGHTBOX_GEN` hiệu lực mới nhất của key dưới
                // lock (có thể đã được promote khi Lightbox mở lại).
                let effective_lb_gen = g.inflight_lb_gen.get(&key_bg).copied().unwrap_or(lb_gen);
                let lb_closed =
                    lightbox_task_stale(pool, LIGHTBOX_GEN.load(Ordering::SeqCst), effective_lb_gen);
                if !lb_closed && !slide_moved {
                    return false;
                }
                if !lb_closed && g.inflight_promoted.contains(&key_bg) {
                    return false;
                }
                remove_inflight_key(&mut g, &key_bg);
                return true;
            }
            // Không lấy được lock: fallback so với `lb_gen` chụp tại lúc tạo tác vụ.
            slide_moved
                || lightbox_task_stale(pool, LIGHTBOX_GEN.load(Ordering::SeqCst), lb_gen)
        };
        // Điểm chốt 1: thoát sớm trước khi xếp hàng semaphore.
        if cancel_if_stale() {
            return;
        }
        // Làn ưu tiên (#268): avatar 6 / media 8 / lightbox HD 4 permits, giữ permit
        // xuyên suốt tải mạng + giải mã để không bão hoà đồng thời.
        let _permit = semaphore_for_pool(pool).acquire_owned().await.ok();
        // Điểm chốt 2: ngay sau khi nhận permit (trước tải mạng).
        if cancel_if_stale() {
            return;
        }
        let fetch_result = fetch_raw_bytes_result(&src_bg, request.width()).await;
        // Điểm chốt 3: sau tải mạng (trước giải mã CPU) — bỏ qua giải mã HD thừa.
        if cancel_if_stale() {
            return;
        }
        let (decoded, fetch_expired) = match fetch_result {
            api::PhotoFetchResult::Expired => (None, true),
            api::PhotoFetchResult::Ok(b) => {
                let decoded = tokio::task::spawn_blocking(move || {
                    request.decode(&b, rotate_deg)
                })
                .await
                .ok()
                .flatten();
                (decoded, false)
            }
            api::PhotoFetchResult::Failed => (None, false),
        };
        let mut dropped = Vec::new();
        let waiters = if let Ok(mut g) = cache().lock() {
            let Some(ws) = g.inflight.finish(&key_bg, ticket) else {
                return;
            };
            // Điểm chốt 4: kiểm tra promoted trực tiếp dưới lock (tránh deadlock
            // re-lock trong `is_cancelled()`).
            let promoted = g.inflight_promoted.remove(&key_bg);
            let effective_lb_gen = g.inflight_lb_gen.remove(&key_bg).unwrap_or(lb_gen);
            let lb_closed =
                lightbox_task_stale(pool, LIGHTBOX_GEN.load(Ordering::SeqCst), effective_lb_gen);
            let slide_cancelled = cancel_slide_gen
                .is_some_and(|sg| LIGHTBOX_SLIDE_GEN.load(Ordering::SeqCst) != sg);
            if lb_closed || (slide_cancelled && !promoted) {
                // Đã đóng Lightbox / slide đã lướt qua: thả ngay `decoded` thay vì
                // chèn ngược 12–48 MB vào cache và đuổi ảnh đang xem.
                Vec::new()
            } else if fetch_expired {
                mark_expired(&mut g.expired, exp_key_bg.clone());
                g.failed.remove(&key_bg);
                // Gọi waiter đúng 1 lần để UI chuyển ngay sang trạng thái hết hạn.
                ws
            } else if let Some(img) = decoded {
                g.expired.remove(&exp_key_bg);
                g.failed.remove(&key_bg);
                g.pool_mut(pool)
                    .insert(key_bg.clone(), img, next_tick(), &mut dropped);
                ws
            } else {
                record_failed(&mut g.failed, key_bg.clone());
                if matches!(pool, Pool::LightboxHd | Pool::Media) {
                    ws
                } else {
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        enqueue_drops(dropped);
        for cb in waiters {
            cb(key_bg.clone());
        }
    });
    None
}

/// Tra nhanh ô emoji đã có trong RAM cache (không chạm đĩa / không giải mã trên luồng UI).
pub fn get_cached_emoji_cell(pos: &str) -> Option<Arc<RenderImage>> {
    if pos.trim().is_empty() {
        return None;
    }
    let key = format!("emoji:{pos}");
    let t = next_tick();
    cache().lock().ok()?.emojis.get(&key, t)
}

/// Yêu cầu giải mã ô emoji Zalo bất đồng bộ (không chặn luồng UI GPUI khi mở picker 1000+ emoji).
pub fn request_emoji_cell(
    pos: String,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    if pos.trim().is_empty() {
        return None;
    }
    if let Some(hit) = get_cached_emoji_cell(&pos) {
        return Some(hit);
    }
    let key = format!("emoji:{pos}");
    let ticket = {
        let mut g = cache().lock().ok()?;
        if let Some(hit) = g.emojis.get(&key, next_tick()) {
            return Some(hit);
        }
        if let Some((ts, _)) = g.failed.get(&key) {
            if ts.elapsed().as_secs() < FAIL_BACKOFF_SECS {
                return None;
            }
        }
        if let Some(waiters) = g.inflight.waiters(&key) {
            if waiters.len() < 2 {
                waiters.push(Box::new(on_ready));
            }
            return None;
        }
        g.inflight.start(key.clone(), Box::new(on_ready))
    };
    let key_bg = key.clone();
    super::spawn_bg(async move {
        static EMOJI_SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
        let sem = EMOJI_SEM.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_EMOJI_DECODES));
        let _permit = sem.acquire().await.ok();
        let decoded = tokio::task::spawn_blocking(move || {
            let png = api::emoji_cell_png_for_pos(&pos)?;
            decode_bytes_to_render_image_sized(&png, 64, 0)
        })
        .await
        .ok()
        .flatten();
        drop(_permit);
        let mut dropped = Vec::new();
        let waiters = if let Ok(mut g) = cache().lock() {
            let Some(ws) = g.inflight.finish(&key_bg, ticket) else {
                return;
            };
            if let Some(img) = decoded {
                g.failed.remove(&key_bg);
                g.emojis
                    .insert(key_bg.clone(), img, next_tick(), &mut dropped);
                ws
            } else {
                record_failed(&mut g.failed, key_bg.clone());
                Vec::new()
            }
        } else {
            Vec::new()
        };
        enqueue_drops(dropped);
        for cb in waiters {
            cb(key_bg.clone());
        }
    });
    None
}

/// Giảm bão hoà màu (~86%) nhưng giữ nguyên 100% chi tiết, khối 3D, nét mắt/miệng và độ mượt
/// gốc của emoji Zalo cho nút thả cảm xúc nhanh:
/// - Giữ lại 14% sắc màu gốc để icon tự nhiên, không bị xám chết hay méo nét.
/// - Chế độ Tối: nâng nhẹ gamma (`0.84`) giúp các emoji tông đậm (tim đỏ, like xanh) vẫn rõ nét
///   trên nút tròn tối mà không làm mờ chi tiết mắt/miệng.
/// - Chế độ Sáng: giữ nguyên dải sáng gốc (`gamma = 1.0`), chỉ giảm bão hoà để phân biệt tức thì
///   với cảm xúc đã thả có màu rực rỡ.
pub(crate) fn desaturate_emoji_rgba_in_place(rgba: &mut [u8], is_dark: bool) {
    const KEEP_SAT: f32 = 0.14;
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        let r = px[0] as f32 / 255.0;
        let g = px[1] as f32 / 255.0;
        let b = px[2] as f32 / 255.0;
        let gray = 0.299 * r + 0.587 * g + 0.114 * b;
        let mut nr = gray + (r - gray) * KEEP_SAT;
        let mut ng = gray + (g - gray) * KEEP_SAT;
        let mut nb = gray + (b - gray) * KEEP_SAT;
        if is_dark {
            nr = nr.clamp(0.0, 1.0).powf(0.84);
            ng = ng.clamp(0.0, 1.0).powf(0.84);
            nb = nb.clamp(0.0, 1.0).powf(0.84);
        }
        px[0] = (nr.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[1] = (ng.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[2] = (nb.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

fn decode_monochrome_emoji_png(png: &[u8], target_max: u32, is_dark: bool) -> Option<Arc<RenderImage>> {
    let img = image::load_from_memory(png).ok()?;
    let scaled = if target_max > 0 && (img.width() > target_max || img.height() > target_max) {
        img.resize(target_max, target_max, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let rgba = scaled.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    desaturate_emoji_rgba_in_place(&mut raw, is_dark);
    render_image_from_rgba(w, h, raw)
}

fn monochrome_emoji_key(pos: &str, is_dark: bool) -> String {
    format!("emoji-desat:{}:{pos}", if is_dark { "d" } else { "l" })
}

/// Tra nhanh bản đơn sắc (Tối/Sáng) của ô emoji đã có trong RAM cache.
pub fn get_cached_monochrome_emoji_cell(pos: &str, is_dark: bool) -> Option<Arc<RenderImage>> {
    if pos.trim().is_empty() {
        return None;
    }
    let key = monochrome_emoji_key(pos, is_dark);
    let t = next_tick();
    cache().lock().ok()?.emojis.get(&key, t)
}

/// Yêu cầu giải mã bản đơn sắc (trắng bạc trên nền tối / xám đá trên nền sáng) của ô emoji Zalo
/// bất đồng bộ để nút thả cảm xúc nhanh hiển thị đúng biểu tượng mặc định mà không gây nhầm đã thả.
pub fn request_monochrome_emoji_cell(
    pos: String,
    is_dark: bool,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    if pos.trim().is_empty() {
        return None;
    }
    if let Some(hit) = get_cached_monochrome_emoji_cell(&pos, is_dark) {
        return Some(hit);
    }
    let key = monochrome_emoji_key(&pos, is_dark);
    let ticket = {
        let mut g = cache().lock().ok()?;
        if let Some(hit) = g.emojis.get(&key, next_tick()) {
            return Some(hit);
        }
        if let Some((ts, _)) = g.failed.get(&key) {
            if ts.elapsed().as_secs() < FAIL_BACKOFF_SECS {
                return None;
            }
        }
        if let Some(waiters) = g.inflight.waiters(&key) {
            if waiters.len() < 2 {
                waiters.push(Box::new(on_ready));
            }
            return None;
        }
        g.inflight.start(key.clone(), Box::new(on_ready))
    };
    let key_bg = key.clone();
    super::spawn_bg(async move {
        static MONO_EMOJI_SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
        let sem = MONO_EMOJI_SEM.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_EMOJI_DECODES));
        let _permit = sem.acquire().await.ok();
        let decoded = tokio::task::spawn_blocking(move || {
            let png = api::emoji_cell_png_for_pos(&pos)?;
            decode_monochrome_emoji_png(&png, 64, is_dark)
        })
        .await
        .ok()
        .flatten();
        drop(_permit);
        let mut dropped = Vec::new();
        let waiters = if let Ok(mut g) = cache().lock() {
            let Some(ws) = g.inflight.finish(&key_bg, ticket) else {
                return;
            };
            if let Some(img) = decoded {
                g.failed.remove(&key_bg);
                g.emojis
                    .insert(key_bg.clone(), img, next_tick(), &mut dropped);
                ws
            } else {
                record_failed(&mut g.failed, key_bg.clone());
                Vec::new()
            }
        } else {
            Vec::new()
        };
        enqueue_drops(dropped);
        for cb in waiters {
            cb(key_bg.clone());
        }
    });
    None
}

/// Lấy ảnh ô emoji Zalo theo chuỗi `pos` dạng CSS phần trăm (vd `"12.00% 45.00%"`),
/// dùng `api::emoji_cell_png_for_pos` theo đúng bảng lưới `EMOJI_SPRITE_META`.
pub fn emoji_cell_image(pos: &str) -> Option<Arc<RenderImage>> {
    if pos.trim().is_empty() {
        return None;
    }
    let key = format!("emoji:{pos}");
    let t = next_tick();
    if let Ok(mut g) = cache().lock() {
        if let Some(img) = g.emojis.get(&key, t) {
            return Some(img);
        }
    }
    let png = api::emoji_cell_png_for_pos(pos)?;
    let img = decode_bytes_to_render_image_sized(&png, 48, 0)?;
    let mut dropped = Vec::new();
    if let Ok(mut g) = cache().lock() {
        g.emojis.insert(key, img.clone(), t, &mut dropped);
    }
    enqueue_drops(dropped);
    Some(img)
}

/// Giải mã các khung hình riêng lẻ của ĐÚNG 1 GIF đang rê chuột (single-frame-at-a-time)
/// để phát mượt khi hover mà không bao giờ làm tràn GPUI Polychrome GPU texture atlas.
pub fn request_gif_hover_frames(
    src: String,
    target_w: u32,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<StickerFrames>> {
    if src.trim().is_empty() {
        return None;
    }
    let key = format!("gifhover:{target_w}:{src}");
    let ticket = {
        let mut g = cache().lock().ok()?;
        if let Some((ref k, ref sf)) = g.hover_gif {
            if k == &key {
                return Some(sf.clone());
            }
        }
        if let Some((ts, _)) = g.failed.get(&key) {
            if ts.elapsed().as_secs() < FAIL_BACKOFF_SECS {
                return None;
            }
        }
        if let Some(waiters) = g.inflight.waiters(&key) {
            if waiters.len() < 2 {
                waiters.push(Box::new(on_ready));
            }
            return None;
        }
        g.inflight.start(key.clone(), Box::new(on_ready))
    };
    let key_bg = key.clone();
    super::spawn_bg(async move {
        let bytes = fetch_raw_bytes(&src, target_w).await;
        let decoded = match bytes {
            Some(b) => tokio::task::spawn_blocking(move || {
                if b.len() < 6 || (&b[..6] != b"GIF89a" && &b[..6] != b"GIF87a") {
                    return None;
                }
                use image::AnimationDecoder as _;
                let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&b)).ok()?;
                let raw_frames: Vec<Frame> = dec.into_frames().flatten().take(36).collect();
                if raw_frames.len() <= 1 {
                    return None;
                }
                let step = if raw_frames.len() > 16 {
                    (raw_frames.len() / 16).max(2)
                } else {
                    1
                };
                let mut delay_ms = 80u32;
                let mut out_frames = Vec::with_capacity(16);
                for (idx, f) in raw_frames.into_iter().enumerate() {
                    if step > 1 && idx % step != 0 {
                        continue;
                    }
                    if out_frames.is_empty() {
                        let (num, den) = f.delay().numer_denom_ms();
                        let d = if den > 0 { num / den } else { num };
                        delay_ms = (d.max(40).saturating_mul(step as u32)).clamp(50, 220);
                    }
                    let mut rgba = f.into_buffer();
                    if target_w > 0 && rgba.width() > target_w {
                        let nw = target_w;
                        let nh = ((rgba.height() as u64 * nw as u64) / (rgba.width().max(1) as u64))
                            .max(1) as u32;
                        rgba = image::imageops::resize(
                            &rgba,
                            nw,
                            nh,
                            image::imageops::FilterType::Triangle,
                        );
                    }
                    rgba_to_bgra_in_place(rgba.as_mut());
                    let mut sv = SmallVec::<[Frame; 1]>::new();
                    sv.push(Frame::new(rgba));
                    out_frames.push(Arc::new(RenderImage::new(sv)));
                    if out_frames.len() >= 18 {
                        break;
                    }
                }
                if out_frames.len() > 1 {
                    Some(Arc::new(StickerFrames {
                        frames: out_frames,
                        delay_ms,
                    }))
                } else {
                    None
                }
            })
            .await
            .ok()
            .flatten(),
            None => None,
        };
        let mut dropped = Vec::new();
        let waiters = if let Ok(mut g) = cache().lock() {
            let Some(ws) = g.inflight.finish(&key_bg, ticket) else {
                return;
            };
            if let Some(sf) = decoded {
                g.failed.remove(&key_bg);
                if let Some((_, old_sf)) = g.hover_gif.replace((key_bg.clone(), sf)) {
                    dropped.extend(old_sf.frames.iter().cloned());
                }
            } else {
                g.failed.insert(key_bg.clone(), (std::time::Instant::now(), 1));
            }
            ws
        } else {
            Vec::new()
        };
        enqueue_drops(dropped);
        for cb in waiters {
            cb(key_bg.clone());
        }
    });
    None
}

/// Xoá GIF hover khỏi slot khi rời chuột hoặc đóng Picker để trả VRAM ngay.
pub fn clear_gif_hover_frames() {
    let mut dropped = Vec::new();
    if let Ok(mut g) = cache().lock() {
        if let Some((_, sf)) = g.hover_gif.take() {
            dropped.extend(sf.frames.iter().cloned());
        }
    }
    enqueue_drops(dropped);
}

/// Giải mã sprite sheet ngang hoặc ảnh GIF/WebP/PNG thành danh sách từng khung hình độc lập `StickerFrames`.
fn decode_sticker_frames_from_sprite(bytes: &[u8], total_frames: usize) -> Option<Arc<StickerFrames>> {
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (full_w, full_h) = rgba.dimensions();
    let count = total_frames.max(1);
    let frame_w = full_w / (count as u32).max(1);
    if frame_w == 0 || full_h == 0 {
        return None;
    }
    let mut frames = Vec::with_capacity(count);
    for idx in 0..count {
        let x0 = idx as u32 * frame_w;
        let sub = image::imageops::crop_imm(&rgba, x0, 0, frame_w, full_h).to_image();
        let mut raw = sub.into_raw();
        rgba_to_bgra_in_place(&mut raw);
        if let Some(bgra_img) = RgbaImage::from_raw(frame_w, full_h, raw) {
            let padded = pad_bgra_transparent(&bgra_img, STICKER_ATLAS_PAD);
            let mut sv = SmallVec::<[Frame; 1]>::new();
            sv.push(Frame::new(padded));
            frames.push(Arc::new(RenderImage::new(sv)));
        }
    }
    if frames.is_empty() {
        return None;
    }
    let delay_ms = (1000 / (count as u32).clamp(6, 15)).clamp(65, 120);
    Some(Arc::new(StickerFrames { frames, delay_ms }))
}

fn decode_sticker_frames_from_bytes(bytes: &[u8]) -> Option<Arc<StickerFrames>> {
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF89a" || &bytes[..6] == b"GIF87a") {
        use image::AnimationDecoder as _;
        if let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)) {
            let mut frames = Vec::new();
            let mut delay_ms = 85u32;
            for mut f in dec.into_frames().flatten().take(48) {
                let (num, den) = f.delay().numer_denom_ms();
                if num > 0 && den > 0 {
                    delay_ms = (num / den).clamp(45, 220);
                }
                let buf = f.buffer_mut();
                rgba_to_bgra_in_place(buf.as_mut());
                let padded = pad_bgra_transparent(buf, STICKER_ATLAS_PAD);
                let mut sv = SmallVec::<[Frame; 1]>::new();
                sv.push(Frame::new(padded));
                frames.push(Arc::new(RenderImage::new(sv)));
            }
            if !frames.is_empty() {
                return Some(Arc::new(StickerFrames { frames, delay_ms }));
            }
        }
    }
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    rgba_to_bgra_in_place(&mut raw);
    let bgra_img = RgbaImage::from_raw(w, h, raw)?;
    let padded = pad_bgra_transparent(&bgra_img, STICKER_ATLAS_PAD);
    let mut sv = SmallVec::<[Frame; 1]>::new();
    sv.push(Frame::new(padded));
    let single = Arc::new(RenderImage::new(sv));
    Some(Arc::new(StickerFrames {
        frames: vec![single],
        delay_ms: 90,
    }))
}

/// Tra nhanh bộ khung hình sticker đã có sẵn trong RAM.
pub fn get_cached_sticker_frames(sticker_id: i64, size: u32) -> Option<Arc<StickerFrames>> {
    if sticker_id <= 0 {
        return None;
    }
    let key = format!("sticker-frames:{sticker_id}:{size}");
    let t = next_tick();
    let mut g = cache().lock().ok()?;
    if let Some((sf, _, last)) = g.stickers.get_mut(&key) {
        *last = t;
        return Some(sf.clone());
    }
    None
}

pub(crate) fn sticker_is_loading(sticker_id: i64, size: u32) -> bool {
    let key = format!("sticker-frames:{sticker_id}:{size}");
    cache().lock().is_ok_and(|state| state.inflight.contains_key(&key))
}

/// Yêu cầu tải sticker dạng từng khung hình (`StickerFrames`) bất đồng bộ:
/// - Ưu tiên sprite sheet động trực tiếp (`api::sticker_sprite_raw_bytes`, không qua base64)
/// - Fallback sticker WebP/PNG/GIF cỡ chuẩn `130`
/// - Tự động thử lại tối đa 2 lần sau 2.2s nếu lỗi mạng thoáng qua (không bao giờ kẹt chờ hover!).
pub fn request_sticker_frames(
    sticker_id: i64,
    size: u32,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<StickerFrames>> {
    if sticker_id <= 0 {
        return None;
    }
    let key = format!("sticker-frames:{sticker_id}:{size}");
    let t = next_tick();
    let ticket = {
        let mut g = cache().lock().ok()?;
        if let Some((hit, _, last)) = g.stickers.get_mut(&key) {
            *last = t;
            return Some(hit.clone());
        }
        if let Some((ts, retries)) = g.failed.get(&key) {
            let wait_secs = if *retries > 2 { FAIL_BACKOFF_SECS } else { 2 };
            if ts.elapsed().as_secs() < wait_secs {
                return None;
            }
        }
        if let Some(waiters) = g.inflight.waiters(&key) {
            if waiters.len() < 4 {
                waiters.push(Box::new(on_ready));
            }
            return None;
        }
        g.inflight.start(key.clone(), Box::new(on_ready))
    };
    let key_bg = key.clone();
    super::spawn_bg(async move {
        let mut decoded: Option<Arc<StickerFrames>> = None;
        if let Some((bytes, frames)) = api::sticker_sprite_raw_bytes(sticker_id).await {
            if frames > 1 {
                decoded = tokio::task::spawn_blocking(move || {
                    decode_sticker_frames_from_sprite(&bytes, frames as usize)
                })
                .await
                .ok()
                .flatten();
            }
        }
        if decoded.is_none() {
            let cdn_size = if matches!(size, 100 | 130 | 240) { size } else { 130 };
            let url = api::sticker_url(sticker_id, cdn_size);
            if let Some(bytes) = fetch_raw_bytes(&url, cdn_size).await {
                decoded = tokio::task::spawn_blocking(move || decode_sticker_frames_from_bytes(&bytes))
                    .await
                    .ok()
                    .flatten();
            }
        }
        let mut dropped = Vec::new();
        let (waiters, retry_needed) = if let Ok(mut g) = cache().lock() {
            let Some(ws) = g.inflight.finish(&key_bg, ticket) else {
                return;
            };
            if let Some(sf) = decoded {
                g.failed.remove(&key_bg);
                g.insert_sticker(key_bg.clone(), sf, next_tick(), &mut dropped);
                (ws, false)
            } else {
                let retries = g.failed.get(&key_bg).map(|(_, n)| *n).unwrap_or(0);
                let next_r = retries.saturating_add(1);
                g.failed
                    .insert(key_bg.clone(), (std::time::Instant::now(), next_r));
                (ws, next_r <= 2)
            }
        } else {
            (Vec::new(), false)
        };
        enqueue_drops(dropped);
        if retry_needed {
            // Đợi 2.2s rồi đánh thức UI tự retry tải lại sticker mà không cần người dùng rê chuột!
            tokio::time::sleep(std::time::Duration::from_millis(2200)).await;
        }
        for cb in waiters {
            cb(key_bg.clone());
        }
    });
    None
}

/// Yêu cầu tải sticker (tự nhận diện sticker động qua `api::sticker_sprite_meta`).
pub fn request_sticker(
    sticker_id: i64,
    size: u32,
    on_ready: impl FnOnce(String) + Send + 'static,
) -> Option<Arc<RenderImage>> {
    if sticker_id <= 0 {
        return None;
    }
    let key = format!("sticker:{sticker_id}:{size}");
    let t = next_tick();
    let ticket = {
        let mut g = cache().lock().ok()?;
        if let Some(hit) = g.media.get(&key, t) {
            return Some(hit);
        }
        if let Some((ts, _)) = g.failed.get(&key) {
            if ts.elapsed().as_secs() < FAIL_BACKOFF_SECS {
                return None;
            }
        }
        if let Some(waiters) = g.inflight.waiters(&key) {
            if waiters.len() < 2 {
                waiters.push(Box::new(on_ready));
            }
            return None;
        }
        g.inflight.start(key.clone(), Box::new(on_ready))
    };
    let key_bg = key.clone();
    super::spawn_bg(async move {
        let mut decoded: Option<Arc<RenderImage>> = None;
        if let Some(meta) = api::sticker_sprite_meta(sticker_id).await {
            if meta.frames > 1 && !meta.uri.is_empty() {
                if let Some(bytes) = fetch_raw_bytes(&meta.uri, 0).await {
                    let frames = meta.frames as usize;
                    let duration_ms = (meta.frames * 90).clamp(400, 2400);
                    decoded = tokio::task::spawn_blocking(move || {
                        decode_sprite_sticker(&bytes, frames, duration_ms)
                    })
                    .await
                    .ok()
                    .flatten();
                }
            }
        }
        if decoded.is_none() {
            // Luôn chuẩn hoá về size 130 (cỡ gốc CDN Zalo) để tránh HTTP 200 5-byte rỗng với sticker GIF (vd. eid=5).
            let cdn_size = if matches!(size, 100 | 130 | 240) { size } else { 130 };
            let url = api::sticker_url(sticker_id, cdn_size);
            if let Some(bytes) = fetch_raw_bytes(&url, cdn_size).await {
                decoded =
                    tokio::task::spawn_blocking(move || decode_bytes_to_render_image(&bytes, 0))
                        .await
                        .ok()
                        .flatten();
            }
        }
        let mut dropped = Vec::new();
        let waiters = if let Ok(mut g) = cache().lock() {
            let Some(ws) = g.inflight.finish(&key_bg, ticket) else {
                return;
            };
            if let Some(img) = decoded {
                g.failed.remove(&key_bg);
                g.media
                    .insert(key_bg.clone(), img, next_tick(), &mut dropped);
                ws
            } else {
                record_failed(&mut g.failed, key_bg.clone());
                Vec::new()
            }
        } else {
            Vec::new()
        };
        enqueue_drops(dropped);
        for cb in waiters {
            cb(key_bg.clone());
        }
    });
    None
}

async fn fetch_raw_bytes_result(src: &str, width: u32) -> api::PhotoFetchResult {
    if let Some(rest) = src.strip_prefix("data:image/") {
        if let Some((_, b64)) = rest.split_once(";base64,") {
            return match decode_base64_lenient(b64) {
                Some(bytes) => api::PhotoFetchResult::Ok(bytes),
                None => api::PhotoFetchResult::Failed,
            };
        }
        return api::PhotoFetchResult::Failed;
    }
    if src.starts_with("http://")
        || src.starts_with("https://")
        || src.starts_with("zasset://")
        || src.starts_with("/zasset/")
    {
        return api::photo_thumb_fetch(src, width).await;
    }
    let path = src.strip_prefix("file://").unwrap_or(src);
    match tokio::fs::read(path).await {
        Ok(bytes) => api::PhotoFetchResult::Ok(bytes),
        Err(_) => api::PhotoFetchResult::Failed,
    }
}

async fn fetch_raw_bytes(src: &str, width: u32) -> Option<Vec<u8>> {
    match fetch_raw_bytes_result(src, width).await {
        api::PhotoFetchResult::Ok(bytes) => Some(bytes),
        api::PhotoFetchResult::Expired | api::PhotoFetchResult::Failed => None,
    }
}

fn make_key(src: &str, width: u32, rotate_deg: u32, square_crop: bool) -> String {
    // Dùng `api::img_cache_key` để bỏ tham số chữ ký tạm (`?t=`, `?key=`, `?sig=`),
    // đồng thời tách rõ avatar 128px (`sq128:`) với avatar HD 256px (`sq256:`) và `#orig`.
    let norm = if src.starts_with("http://") || src.starts_with("https://") {
        api::img_cache_key(src, width)
    } else {
        let bucket = api::img_bucket(width);
        format!("{bucket}:{src}")
    };
    if square_crop {
        let sq_tier = if width <= 160 { 128 } else { 256 };
        format!("sq{sq_tier}:{}:{norm}", rotate_deg % 360)
    } else if width == COMPACT_CHAT_PREVIEW_WIDTH {
        // Không chia sẻ bucket "s" với preview 360/480px: tránh cache nhỏ hơn
        // chiếm chỗ ảnh chat cần đủ pixel vật lý.
        format!("chat512:{}:{norm}", rotate_deg % 360)
    } else {
        format!("{}:{norm}", rotate_deg % 360)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fail_backoff_is_tiered_short_then_full() {
        assert_eq!(fail_backoff_secs(0), FIRST_FAIL_BACKOFF_SECS);
        assert_eq!(fail_backoff_secs(1), FIRST_FAIL_BACKOFF_SECS);
        assert_eq!(fail_backoff_secs(2), FAIL_BACKOFF_SECS);
        assert_eq!(fail_backoff_secs(100), FAIL_BACKOFF_SECS);
        assert_eq!(FIRST_FAIL_BACKOFF_SECS, 3);
        assert_eq!(FAIL_BACKOFF_SECS, 10);
    }

    #[test]
    fn semaphore_pools_are_separate_lanes() {
        // Cả 3 làn Avatar/Media/LightboxHd dùng semaphore tách biệt nhau.
        assert!(Arc::ptr_eq(
            &semaphore_for_pool(Pool::Avatar),
            &avatar_semaphore()
        ));
        assert!(Arc::ptr_eq(
            &semaphore_for_pool(Pool::Media),
            &chat_media_semaphore()
        ));
        assert!(Arc::ptr_eq(
            &semaphore_for_pool(Pool::LightboxHd),
            &lightbox_hd_semaphore()
        ));
        assert!(!Arc::ptr_eq(
            &avatar_semaphore(),
            &chat_media_semaphore()
        ));
        assert!(!Arc::ptr_eq(
            &chat_media_semaphore(),
            &lightbox_hd_semaphore()
        ));
        assert!(!Arc::ptr_eq(
            &avatar_semaphore(),
            &lightbox_hd_semaphore()
        ));
        assert!(avatar_semaphore().available_permits() <= 6);
        assert!(chat_media_semaphore().available_permits() <= 8);
        assert!(lightbox_hd_semaphore().available_permits() <= 4);
    }

    #[test]
    fn expired_key_normalizes_signed_query_variants() {
        let signed = "https://cdn.example.test/photo.jpg?key=abc&t=123&id=42&sig=xyz";
        let resigned = "https://cdn.example.test/photo.jpg?id=42&token=zzz&expires=9";
        assert_eq!(expired_key(signed), expired_key(resigned));
        assert_eq!(expired_key(signed), api::img_cache_key(signed, 0));
        // Khoá hết hạn không phụ thuộc width đích (luôn bucket orig).
        assert_eq!(
            expired_key("https://cdn.example.test/photo.jpg?id=42"),
            "https://cdn.example.test/photo.jpg?id=42#orig"
        );
        // Nguồn không phải http(s): chỉ trim.
        assert_eq!(expired_key("  data:image/png;base64,AA  "), "data:image/png;base64,AA");
        assert_eq!(expired_key("/local/a.jpg"), "/local/a.jpg");
    }

    #[test]
    fn mark_expired_caps_and_clears_at_limit() {
        let mut set: HashSet<String> = HashSet::new();
        mark_expired(&mut set, "k0".into());
        assert!(set.contains("k0"));
        for i in 1..MAX_EXPIRED_ENTRIES {
            set.insert(format!("k{i}"));
        }
        assert_eq!(set.len(), MAX_EXPIRED_ENTRIES);
        mark_expired(&mut set, "overflow".into());
        assert_eq!(set.len(), 1);
        assert!(set.contains("overflow"));
    }

    #[test]
    fn video_expiration_applies_only_to_the_remote_movie() {
        let movie = "https://video.example.test/m1.mp4?sig=old";
        let renewed = "https://video.example.test/m1.mp4?sig=new";
        assert!(!set_video_expired("local/movie.mp4", true));
        assert!(set_video_expired(movie, true));
        assert!(is_expired(renewed));
        assert!(!set_video_expired(renewed, true));
        assert!(!is_expired("https://video.example.test/m1.jpg"));
        assert!(set_video_expired(renewed, false));
        assert!(!is_expired(movie));
    }

    #[test]
    fn is_expired_and_clear_failed_for_roundtrip() {
        let uniq = format!("{}-{}", std::process::id(), next_tick());
        let src = format!("https://cdn.example.test/exp-{uniq}.jpg?key=aaa&id=7");
        let resigned = format!("https://cdn.example.test/exp-{uniq}.jpg?id=7&sig=bbb");
        assert!(!is_expired(&src));
        assert!(!is_expired("   "));
        let failed_key = make_key(&src, 0, 0, false);
        let failed_key_signed = make_key(&resigned, 960, 0, false);
        {
            let mut g = cache().lock().unwrap();
            mark_expired(&mut g.expired, expired_key(&src));
            g.failed
                .insert(failed_key.clone(), (std::time::Instant::now(), 1));
            g.failed.insert(
                failed_key_signed.clone(),
                (std::time::Instant::now(), 1),
            );
        }
        // Biến thể chữ ký khác vẫn nhận diện hết hạn.
        assert!(is_expired(&resigned));
        clear_failed_for(&src);
        {
            let g = cache().lock().unwrap();
            assert!(!g.failed.contains_key(&failed_key));
            assert!(!g.failed.contains_key(&failed_key_signed));
        }
        // Dọn khoá test khỏi cache toàn cục.
        if let Ok(mut g) = cache().lock() {
            g.expired.remove(&expired_key(&src));
        }
        assert!(!is_expired(&src));
    }

    #[test]
    fn retry_keeps_backoff_for_other_media_on_the_same_endpoint() {
        let base = format!("https://cdn.example.test/asset-{}", next_tick());
        let first = format!("{base}?id=12&sig=old");
        let second = format!("{base}?id=123&sig=old");
        let thumb = ImageRequest::Album(AlbumThumbSize { width: 96, height: 128 });
        let retry = [
            make_key(&first, 512, 90, false),
            make_key(&first, 0, 0, false),
            thumb.key(&first, 0),
        ];
        let other = make_key(&second, 512, 90, false);
        {
            let mut g = cache().lock().unwrap();
            for key in &retry {
                record_failed(&mut g.failed, key.clone());
            }
            record_failed(&mut g.failed, other.clone());
        }
        clear_failed_for(&format!("{base}?sig=new&id=12"));
        let mut g = cache().lock().unwrap();
        let preserved = g.failed.remove(&other).is_some();
        let cleared = retry.iter().all(|key| !g.failed.contains_key(key));
        drop(g);
        assert!(preserved && cleared);
    }

    fn encode_test_png(rgba: &RgbaImage) -> Vec<u8> {
        use image::ImageEncoder as _;
        let (w, h) = rgba.dimensions();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut png,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::NoFilter,
        )
        .write_image(rgba.as_raw(), w, h, image::ExtendedColorType::Rgba8)
        .unwrap();
        png
    }

    #[test]
    fn album_thumbnail_budget_keeps_portrait_albums_in_media_lru() {
        let portrait = encode_test_png(&RgbaImage::from_pixel(
            1080,
            2400,
            image::Rgba([20, 40, 60, 255]),
        ));

        // Mô phỏng cache cũ 480px: mỗi thumbnail chiếm khoảng 1,95 MiB.
        // LRU tính ngân sách riêng cho từng URL dù fixture dùng lại Arc.
        let old = decode_bytes_to_render_image_sized(&portrait, 480, 0).unwrap();
        assert!(render_image_bytes(&old) > 1_900_000);
        let mut old_pool = LruPool::new(MAX_MEDIA_ENTRIES, MAX_MEDIA_BYTES);
        let mut dropped = Vec::new();
        for i in 0..19 {
            old_pool.insert(format!("old:{i}"), old.clone(), i, &mut dropped);
        }
        assert!(!dropped.is_empty());
        assert!(old_pool.entries.len() < 19);

        for count in [19, 20] {
            for scale in [1.0, 2.0, 4.0] {
                // Album rộng 368px: 19 ảnh có 4 ô lớn, 20 ảnh có 2 ô lớn.
                let large_count = if count == 19 { 4 } else { 2 };
                let large = AlbumThumbSize::for_tile(183.0 * scale, 156.0 * scale, count);
                let small = AlbumThumbSize::for_tile(122.0 * scale, 124.0 * scale, count);
                let large = decode_album_thumbnail(&portrait, large, 0).unwrap();
                let small = decode_album_thumbnail(&portrait, small, 0).unwrap();

                let mut pool = LruPool::new(MAX_MEDIA_ENTRIES, MAX_MEDIA_BYTES);
                let mut dropped = Vec::new();
                // Chừa chỗ ảnh tin nhắn lân cận; không chỉ thử cache rỗng.
                let nearby = render_image_from_rgba(1024, 1024, vec![0; 4 * 1024 * 1024]).unwrap();
                pool.insert("nearby".into(), nearby, 0, &mut dropped);
                for i in 0..count {
                    let img = if i < large_count { &large } else { &small };
                    pool.insert(
                        format!("album:{i}"),
                        img.clone(),
                        (i + 1) as u64,
                        &mut dropped,
                    );
                }
                assert!(pool.cur_bytes <= MAX_MEDIA_BYTES / 2 + 4 * 1024 * 1024);
                assert!(
                    dropped.is_empty(),
                    "unexpected eviction at count={count}, scale={scale}"
                );
                assert_eq!(pool.entries.len(), count + 1);
                // Mỗi lượt render lại phải trúng cache, không tạo vòng lặp miss/decode.
                for repaint in 0..3 {
                    for i in 0..count {
                        assert!(pool
                            .get(&format!("album:{i}"), (100 + repaint * count + i) as u64)
                            .is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn album_thumbnail_crop_is_bounded_centered_rotation_aware_and_never_upscales() {
        let mut portrait = RgbaImage::new(100, 200);
        for (x, y, pixel) in portrait.enumerate_pixels_mut() {
            *pixel = if (50..150).contains(&y) {
                image::Rgba([200, x as u8, 15, 255])
            } else {
                image::Rgba([10, 20, 220, 255])
            };
        }
        let png = encode_test_png(&portrait);
        // MED-10: 80px lượng tử hoá lên bội số 32px → 96px.
        let square = AlbumThumbSize::for_tile(80.0, 80.0, 2);
        assert_eq!((square.width, square.height), (96, 96));
        let img = decode_album_thumbnail(&png, square, 0).unwrap();
        assert_eq!(img.size(0).width.0 as u32, 96);
        assert_eq!(img.size(0).height.0 as u32, 96);
        let pixels = img.as_bytes(0).unwrap();
        // GPUI Cover căn giữa ô: giữ dải ở giữa, không ảnh hưởng ảnh gốc.
        assert!(pixels.chunks_exact(4).all(|px| px[2] > 180 && px[0] < 25));
        let rotated = decode_album_thumbnail(&png, square, 90).unwrap();
        assert!(rotated
            .as_bytes(0)
            .unwrap()
            .chunks_exact(4)
            .all(|px| px[2] > 180 && px[0] < 25));

        // MED-10: chiều cao 80px → 96px sau lượng tử hoá 32px.
        let wide = AlbumThumbSize::for_tile(160.0, 80.0, 2);
        assert_eq!((wide.width, wide.height), (160, 96));
        let img = decode_album_thumbnail(&png, wide, 90).unwrap();
        assert_eq!(img.size(0).width.0 as u32, 160);
        assert_eq!(img.size(0).height.0 as u32, 96);

        let tiny = encode_test_png(&RgbaImage::from_pixel(8, 16, image::Rgba([7, 8, 9, 255])));
        let img = decode_album_thumbnail(&tiny, square, 0).unwrap();
        assert_eq!(img.size(0).width.0 as u32, 8);
        assert_eq!(img.size(0).height.0 as u32, 8);
        assert!(decode_album_thumbnail(b"not an image", square, 0).is_none());

        let original = decode_bytes_to_render_image(&png, 0).unwrap();
        assert_eq!(original.size(0).width.0 as u32, 100);
        assert_eq!(original.size(0).height.0 as u32, 200);
    }

    #[test]
    fn album_thumb_size_quantized_to_32px_steps() {
        // MED-10: lệch 1px khi kéo panel rơi vào cùng bậc 32px → cùng cache key.
        let a = AlbumThumbSize::for_tile(122.0, 124.0, 20);
        let b = AlbumThumbSize::for_tile(123.0, 125.0, 20);
        let c = AlbumThumbSize::for_tile(127.0, 128.0, 20);
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!((a.width, a.height), (128, 128));
        assert_eq!(a.width % 32, 0);
        assert_eq!(a.height % 32, 0);
        // Bước kế (129px) nhảy sang bậc 160px.
        let d = AlbumThumbSize::for_tile(129.0, 124.0, 20);
        assert_ne!(a, d);
        // Cực tiểu/không vượt trần dù tile siêu nhỏ/lớn.
        let tiny = AlbumThumbSize::for_tile(1.0, 1.0, 2);
        assert_eq!((tiny.width, tiny.height), (32, 32));
        let huge = AlbumThumbSize::for_tile(4000.0, 4000.0, 2);
        assert!(huge.width <= 384 && huge.height <= 384);
        assert_eq!(huge.width % 32, 0);
        // LOW-03: request width của album lấy cạnh dài (ảnh dọc không mờ).
        let tall = AlbumThumbSize {
            width: 32,
            height: 384,
        };
        assert_eq!(ImageRequest::Album(tall).width(), 384);
    }

    #[test]
    fn album_thumbnail_keys_keep_crop_sizes_rotation_and_media_pools_separate() {
        let url = "https://photo-stal.zadn.vn/image.jpg?key=old";
        let a = AlbumThumbSize::for_tile(122.0, 124.0, 20);
        let b = AlbumThumbSize::for_tile(244.0, 248.0, 20);
        let c = AlbumThumbSize::for_tile(122.0, 174.0, 20);
        let request = ImageRequest::Album(a);
        let key = request.key(url, 0);
        assert_eq!(request.pool(), Pool::Media);
        assert_ne!(key, ImageRequest::Album(b).key(url, 0));
        assert_ne!(key, ImageRequest::Album(c).key(url, 0));
        assert_ne!(key, request.key(url, 90));
        assert_ne!(key, make_key(url, 480, 0, false));
        assert_ne!(key, make_key(url, 0, 0, false));
        assert_eq!(
            key,
            request.key("https://photo-stal.zadn.vn/image.jpg?key=new", 0)
        );
    }

    #[test]
    fn decode_sized_caps_very_tall_screenshot_height() {
        // Ảnh dọc siêu dài (400x6000) khi preview ở width=960 phải bị giới hạn chiều cao ≤ 2880px
        // thay vì giữ nguyên 6000px vượt giới hạn GPU texture 4096px.
        let img = RgbaImage::from_pixel(400, 6000, image::Rgba([20, 40, 60, 255]));
        let mut png = Vec::new();
        {
            use image::ImageEncoder as _;
            let enc = image::codecs::png::PngEncoder::new_with_quality(
                &mut png,
                image::codecs::png::CompressionType::Fast,
                image::codecs::png::FilterType::NoFilter,
            );
            enc.write_image(&img, 400, 6000, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        let rendered = decode_bytes_to_render_image_sized(&png, 960, 0).expect("decode tall png");
        let sz = rendered.size(0);
        assert!(sz.width.0 as u32 <= 960);
        assert!(sz.height.0 as u32 <= 2880);
    }

    #[test]
    fn info_archive_thumb_width_160_routes_to_avatar_pool() {
        assert!(matches!(pool_for(160, false), Pool::Avatar));
        assert!(matches!(pool_for(0, false), Pool::LightboxHd));
        assert!(matches!(pool_for(480, false), Pool::Media));
    }

    #[test]
    fn release_after_lightbox_bumps_gen_and_caps_pools() {
        let gen_before = LIGHTBOX_GEN.load(Ordering::SeqCst);
        release_after_lightbox();
        let gen_after = LIGHTBOX_GEN.load(Ordering::SeqCst);
        assert!(gen_after > gen_before);
        let g = cache().lock().unwrap();
        assert_eq!(g.lightbox_hd.entries.len(), 0);
        assert!(g.media.entries.len() <= 32);
        assert!(g.media.cur_bytes <= 14 * 1024 * 1024 || g.media.entries.len() <= 1);
        assert!(g.avatars.entries.len() <= 256);
        assert!(g.avatars.cur_bytes <= 14 * 1024 * 1024 || g.avatars.entries.len() <= 1);
    }

    #[test]
    fn lightbox_reopen_promote_rescues_inflight_task() {
        // Mô phỏng: tác vụ phiên 1 đang tải key X (lb_gen cũ), đóng Lightbox
        // (`release_after_lightbox`), mở lại và promote key X sang phiên mới.
        let key = "rescue-lightbox-key";
        let gen_before = LIGHTBOX_GEN.load(Ordering::SeqCst);
        {
            let mut g = cache().lock().unwrap();
            g.inflight_lb_gen.insert(key.to_string(), gen_before);
        }
        release_after_lightbox();
        let gen_after = LIGHTBOX_GEN.load(Ordering::SeqCst);
        assert!(gen_after > gen_before);
        // Chưa promote: tác vụ cũ bị coi là stale ở phiên mới.
        assert!(lightbox_task_stale(Pool::LightboxHd, gen_after, gen_before));
        // Promote khi mở lại: cập nhật gen hiệu lực -> không còn stale.
        {
            let mut g = cache().lock().unwrap();
            g.inflight_lb_gen
                .insert(key.to_string(), LIGHTBOX_GEN.load(Ordering::SeqCst));
            let effective = g.inflight_lb_gen.get(key).copied().unwrap_or(gen_before);
            assert_eq!(effective, gen_after);
            assert!(!lightbox_task_stale(Pool::LightboxHd, gen_after, effective));
            assert!(!lightbox_task_stale(Pool::Media, gen_after, gen_before));
            remove_inflight_key(&mut g, key);
            assert!(!g.inflight_lb_gen.contains_key(key));
        }
    }

    #[test]
    fn jpeg_direct_bgra_decode_matches_reference_channel_order() {
        use image::ImageEncoder as _;
        // Màu không đối xứng R=220,G=40,B=15: nếu đảo nhầm R↔B test phải bắt được.
        let rgb = image::RgbImage::from_pixel(16, 16, image::Rgb([220, 40, 15]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .write_image(&rgb, 16, 16, image::ExtendedColorType::Rgb8)
            .unwrap();
        let (w, h, bgra) = try_decode_jpeg_to_bgra(&jpeg).expect("zune-jpeg decode BGRA");
        assert_eq!((w, h), (16, 16));
        assert_eq!(bgra.len(), 16 * 16 * 4);
        let (b, g, r, a) = (bgra[0], bgra[1], bgra[2], bgra[3]);
        assert!(b < 40, "kênh B phải nhỏ (~15), got B={b}");
        assert!(g >= 30 && g <= 55, "kênh G phải ~40, got G={g}");
        assert!(r > 190, "kênh R phải lớn (~220), got R={r}");
        assert_eq!(a, 255);
    }

    #[test]
    fn resize_u8x4_simd_preserves_dimensions_and_color() {
        let src_px = [200u8, 40, 15, 255];
        let mut src = Vec::with_capacity(200 * 100 * 4);
        for _ in 0..200 * 100 {
            src.extend_from_slice(&src_px);
        }
        for fast in [true, false] {
            let out = resize_u8x4_simd(200, 100, &src, 50, 25, fast)
                .expect("resize_u8x4_simd phải thành công");
            assert_eq!(out.len(), 50 * 25 * 4, "fast_bilinear={fast}");
            for px in out.chunks_exact(4) {
                assert!((i32::from(px[0]) - 200).abs() <= 2, "R lệch: {px:?}");
                assert!((i32::from(px[1]) - 40).abs() <= 2, "G lệch: {px:?}");
                assert!((i32::from(px[2]) - 15).abs() <= 2, "B lệch: {px:?}");
                assert_eq!(px[3], 255);
            }
        }
    }

    #[test]
    fn jpeg_decode_budget_rejects_oversized_pixel_counts() {
        // 64M pixel × 4 byte = 256 MiB là trần; đúng trần vẫn qua, vượt là chối.
        assert!(jpeg_dims_within_decode_budget(8000, 8000));
        assert!(jpeg_dims_within_decode_budget(16, 16));
        assert!(!jpeg_dims_within_decode_budget(8001, 8000));
        assert!(!jpeg_dims_within_decode_budget(16384, 16384));
        assert!(!jpeg_dims_within_decode_budget(usize::MAX, 2));
        // Giải mã thật từ chối ảnh vượt trần qua cùng helper (header lạ → None).
        let mut fake = vec![0xFF, 0xD8, 0xFF, 0xE0];
        fake.extend_from_slice(&[0u8; 32]);
        assert!(try_decode_jpeg_to_bgra(&fake).is_none());
    }

    #[test]
    fn resize_u8x4_simd_rejects_zero_and_short_buffers() {
        let src = vec![7u8; 4 * 4 * 4];
        assert!(resize_u8x4_simd(0, 0, &src, 2, 2, true).is_none());
        assert!(resize_u8x4_simd(4, 4, &src, 0, 0, true).is_none());
        // Buffer nguồn thiếu byte so với khai báo kích thước.
        assert!(resize_u8x4_simd(4, 4, &src[..8], 2, 2, true).is_none());
        // Buffer đích tràn số khi nhân kích thước.
        assert!(resize_u8x4_simd(1, 1, &[0u8; 4], u32::MAX, u32::MAX, true).is_none());
    }

    #[test]
    fn lightbox_slide_gen_bumps_and_cancels_stale_prefetch_semantics() {
        let before = current_lightbox_slide_gen();
        let bumped = bump_lightbox_slide_gen();
        assert!(bumped > before);
        assert_eq!(current_lightbox_slide_gen(), bumped);
        assert_eq!(MAX_LIGHTBOX_ENTRIES, 6);
        assert_eq!(MAX_LIGHTBOX_BYTES, 128 * 1024 * 1024);
        release_after_lightbox();
        let g = cache().lock().unwrap();
        assert_eq!(g.lightbox_hd.entries.len(), 0);
        assert_eq!(g.lightbox_hd.cur_bytes, 0);
    }

    #[test]
    fn trim_for_tray_caps_pools_and_clears_lightbox_and_hover() {
        trim_for_tray();
        let g = cache().lock().unwrap();
        assert_eq!(g.lightbox_hd.entries.len(), 0);
        assert!(g.hover_gif.is_none());
        assert!(g.media.entries.len() <= 10);
        assert!(g.media.cur_bytes <= 4 * 1024 * 1024 || g.media.entries.len() <= 1);
        assert!(g.avatars.entries.len() <= 120);
        assert!(g.avatars.cur_bytes <= 6 * 1024 * 1024 || g.avatars.entries.len() <= 1);
        assert!(g.stickers.len() <= 6);
        assert!(g.stickers_bytes <= 2 * 1024 * 1024 || g.stickers.len() <= 1);
        assert!(g.emojis.entries.len() <= 160);
        assert!(g.emojis.cur_bytes <= 2 * 1024 * 1024 || g.emojis.entries.len() <= 1);
    }

    #[test]
    fn has_pending_drops_reflects_queue() {
        let before = pending_drop_count();
        let img = render_image_from_rgba(2, 2, vec![0u8; 16]).expect("tiny image");
        queue_drop_image(img);
        assert!(has_pending_drops());
        assert!(pending_drop_count() >= before + 1);
    }

    #[test]
    fn animated_gif_total_bytes_stays_within_budget() {
        let mut gif_bytes = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            for i in 0..24u8 {
                let rgba = RgbaImage::from_pixel(640, 640, image::Rgba([i.wrapping_mul(10), 80, 160, 255]));
                let frame = Frame::from_parts(rgba, 0, 0, Delay::from_numer_denom_ms(60, 1));
                enc.encode_frame(frame).unwrap();
            }
        }
        let rendered = decode_bytes_to_render_image_sized(&gif_bytes, 0, 0).expect("decode gif");
        let total = render_image_bytes(&rendered);
        assert!(
            total <= MAX_ANIM_GIF_BYTES + 2 * 1024 * 1024,
            "animated GIF bytes ({total}) exceeded budget ({MAX_ANIM_GIF_BYTES})"
        );
    }

    #[test]
    fn decode_avatar_center_crops_portrait_and_landscape_to_square() {
        use image::ImageEncoder as _;

        // Portrait 200x400: top 100px black, middle 200px red, bottom 100px blue.
        let mut portrait = RgbaImage::new(200, 400);
        for y in 0..400u32 {
            let px = if y < 100 {
                image::Rgba([0, 0, 0, 255])
            } else if y < 300 {
                image::Rgba([220, 40, 30, 255])
            } else {
                image::Rgba([20, 60, 220, 255])
            };
            for x in 0..200u32 {
                portrait.put_pixel(x, y, px);
            }
        }
        let mut png_p = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut png_p,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::NoFilter,
        )
        .write_image(&portrait, 200, 400, image::ExtendedColorType::Rgba8)
        .unwrap();

        let av_p = decode_avatar_bytes_to_render_image_sized(&png_p, 128).expect("decode portrait avatar");
        let sz_p = av_p.size(0);
        assert_eq!(sz_p.width.0 as u32, 128);
        assert_eq!(sz_p.height.0 as u32, 128);
        // Center pixel in BGRA must be the middle red band (R=220 -> byte[2], B=30 -> byte[0]).
        let bytes = av_p.as_bytes(0).expect("bgra bytes");
        let center_off = ((64 * 128) + 64) * 4;
        assert!(bytes[center_off + 2] > 180, "expected red channel from center crop");
        assert!(bytes[center_off] < 80, "expected low blue channel from center crop");

        // Landscape 400x200 must also become 128x128 square.
        let landscape = RgbaImage::from_pixel(400, 200, image::Rgba([40, 180, 90, 255]));
        let mut png_l = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut png_l,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::NoFilter,
        )
        .write_image(&landscape, 400, 200, image::ExtendedColorType::Rgba8)
        .unwrap();

        let av_l = decode_avatar_bytes_to_render_image_sized(&png_l, 128).expect("decode landscape avatar");
        let sz_l = av_l.size(0);
        assert_eq!(sz_l.width.0 as u32, 128);
        assert_eq!(sz_l.height.0 as u32, 128);
    }

    #[test]
    fn avatar_256_routes_to_avatar_pool_and_distinct_key_from_128() {
        assert_eq!(pool_for(128, true), Pool::Avatar);
        assert_eq!(pool_for(256, true), Pool::Avatar);
        assert_eq!(pool_for(256, false), Pool::Media);
        assert_eq!(pool_for(0, false), Pool::LightboxHd);

        let url = "https://s240-ava-talk.zadn.vn/a/b/c.jpg?t=123";
        let k128 = make_key(url, 128, 0, true);
        let k256 = make_key(url, 256, 0, true);
        assert_ne!(k128, k256);
    }

    #[test]
    fn desaturated_emoji_preserves_original_details_and_reduces_chroma() {
        // 4 pixel: trong suốt, mắt nâu đậm, tim đỏ, mặt cười vàng.
        let sample = vec![
            255, 0, 0, 0,
            60, 30, 15, 255,
            232, 42, 56, 255,
            255, 215, 65, 255,
        ];

        let mut dark = sample.clone();
        desaturate_emoji_rgba_in_place(&mut dark, true);
        assert_eq!(&dark[0..4], &[0, 0, 0, 0], "pixel trong suốt giữ nguyên");
        // Giảm bão hoà mạnh: chênh lệch kênh R-B của mặt vàng từ 190 xuống <= 35.
        let face_chroma = dark[12].abs_diff(dark[14]);
        assert!(face_chroma <= 35, "bão hoà mặt vàng phải giảm mạnh, got {face_chroma}");
        // Giữ trọn tương phản tự nhiên: mắt tối < tim đỏ < mặt vàng.
        assert!(dark[4] < dark[8] && dark[8] < dark[12]);
        assert!(dark[12].saturating_sub(dark[4]) >= 140, "giữ rõ chi tiết mắt/mặt");

        let mut light = sample;
        desaturate_emoji_rgba_in_place(&mut light, false);
        assert_eq!(&light[0..4], &[0, 0, 0, 0]);
        assert!(light[4] < light[8] && light[8] < light[12]);
        // Chế độ tối nâng nhẹ gamma cho tim đỏ so với chế độ sáng.
        assert!(dark[8] > light[8]);
    }

    #[test]
    fn compact_chat_preview_has_distinct_cache_key() {
        let url = "https://photo.example.zadn.vn/chat/test.png?t=1";
        let signed_again = "https://photo.example.zadn.vn/chat/test.png?t=2";
        let compact = make_key(url, COMPACT_CHAT_PREVIEW_WIDTH, 0, false);
        for width in [0, 128, 360, 480, 560, 960] {
            assert_ne!(compact, make_key(url, width, 0, false));
        }
        assert_eq!(
            compact,
            make_key(signed_again, COMPACT_CHAT_PREVIEW_WIDTH, 0, false),
        );
        assert_ne!(
            compact,
            make_key(url, COMPACT_CHAT_PREVIEW_WIDTH, 90, false)
        );
        assert_ne!(compact, make_key(url, COMPACT_CHAT_PREVIEW_WIDTH, 0, true));
        assert_eq!(pool_for(COMPACT_CHAT_PREVIEW_WIDTH, false), Pool::Media);
        // Cả file nội bộ và URL dùng đúng tier riêng.
        assert_ne!(
            make_key("/fake/photo.png", COMPACT_CHAT_PREVIEW_WIDTH, 0, false),
            make_key("/fake/photo.png", 480, 0, false),
        );
    }

    /// So sánh lạnh/ấm một chu kỳ chuyển qua 5 hội thoại độc lập, mỗi hội thoại
    /// có 2 ảnh dọc. Dùng đúng request_image, đọc file local và LRU thật;
    /// không kết nối CDN hoặc tài khoản. Chạy riêng vì cache là global.
    #[test]
    #[ignore = "benchmark độc lập: cargo test benchmark_standalone_photo_revisits -- --ignored --nocapture --test-threads=1"]
    fn benchmark_standalone_photo_revisits() {
        use image::ImageEncoder as _;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let root = std::env::temp_dir().join(format!(
            "zalux-photo-bench-{}-{}",
            std::process::id(),
            next_tick(),
        ));
        std::fs::create_dir_all(&root).unwrap();
        let image = RgbaImage::from_fn(1080, 2400, |x, y| {
            image::Rgba([
                ((x + 3 * y) % 251) as u8,
                ((2 * x + y) % 241) as u8,
                ((x / 11 + y / 13) % 239) as u8,
                255,
            ])
        });
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut png,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Sub,
        )
        .write_image(&image, 1080, 2400, image::ExtendedColorType::Rgba8)
        .unwrap();
        let sources: Vec<String> = (0..10)
            .map(|i| {
                let path = root.join(format!("photo-{i}.png"));
                std::fs::write(&path, &png).unwrap();
                path.to_string_lossy().into_owned()
            })
            .collect();

        for width in [960, COMPACT_CHAT_PREVIEW_WIDTH] {
            // Có 3 lượt độc lập để giảm ảnh hưởng warm-up của OS/file cache.
            for run in 0..3 {
                clear_cache();
                let mut results = Vec::new();
                for cycle in 0..2 {
                    let start = Instant::now();
                    let mut hits = 0;
                    let mut max_entries = 0;
                    let mut max_bytes = 0;
                    let mut decoded_dims = (0, 0);
                    for group in sources.chunks(2) {
                        let (tx, rx) = mpsc::channel();
                        let mut pending = 0;
                        for src in group {
                            let done = tx.clone();
                            if request_image(src.clone(), width, 0, move |_| {
                                let _ = done.send(());
                            })
                            .is_some()
                            {
                                hits += 1;
                            } else {
                                pending += 1;
                            }
                        }
                        drop(tx);
                        for _ in 0..pending {
                            rx.recv_timeout(Duration::from_secs(30)).unwrap();
                        }
                        for src in group {
                            // Hai ảnh đang hiển thị phải nằm trong cache sau tải.
                            let cached =
                                get_cached(src, width, 0).expect("visible thumbnail ready");
                            let sz = cached.size(0);
                            assert!(sz.width.0 == width as i32 && sz.height.0 > 0);
                            decoded_dims = (sz.width.0, sz.height.0);
                        }
                        {
                            let g = cache().lock().unwrap();
                            max_entries = max_entries.max(g.media.entries.len());
                            max_bytes = max_bytes.max(g.media.cur_bytes);
                        }
                        // Benchmark headless không upload GPU; giải phóng các Arc đã evict.
                        if let Some(q) = PENDING_DROPS.get() {
                            q.lock().unwrap().clear();
                        }
                    }
                    let elapsed = start.elapsed().as_secs_f64() * 1e3;
                    eprintln!("preview={width} run={run} cycle={cycle} hits={hits}/10 ms={elapsed:.2} entries={max_entries} bytes={max_bytes} dims={}x{}", decoded_dims.0, decoded_dims.1);
                    results.push(hits);
                }
                if width == 960 {
                    assert_eq!(results[1], 0);
                } else {
                    assert_eq!(results[1], 10);
                }
            }
        }
        // Hai ảnh decode thực ở hai tier; mô phỏng downscale về cùng khung
        // vật lý (tỉ lệ gốc 1080/2400, Cover không cần crop). Đây là phép so
        // pixel phần mềm, không phải screenshot GPUI/GPU.
        let old = decode_bytes_to_render_image_sized(&png, 960, 0).unwrap();
        let compact =
            decode_bytes_to_render_image_sized(&png, COMPACT_CHAT_PREVIEW_WIDTH, 0).unwrap();
        let display_sample = |decoded: &RenderImage, w, h| {
            let sz = decoded.size(0);
            let rgba = RgbaImage::from_raw(
                sz.width.0 as u32,
                sz.height.0 as u32,
                decoded.as_bytes(0).unwrap().to_vec(),
            )
            .unwrap();
            image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle)
        };
        for (w, h) in [(252, 560), (504, 1120)] {
            let old_display = display_sample(&old, w, h);
            let compact_display = display_sample(&compact, w, h);
            let mae = old_display
                .pixels()
                .zip(compact_display.pixels())
                .map(|(a, b)| (0..3).map(|c| u64::from(a[c].abs_diff(b[c]))).sum::<u64>())
                .sum::<u64>() as f64
                / f64::from(w * h * 3);
            eprintln!("software display {w}x{h}: mean channel delta={mae:.4}/255");
        }
        clear_cache();
        if let Some(q) = PENDING_DROPS.get() {
            q.lock().unwrap().clear();
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
