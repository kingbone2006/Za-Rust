mod status;

use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, img, radians, svg, Animation, AnimationExt, AnyElement, App, Entity, Hsla, ImageSource,
    ObjectFit, RenderImage, Transformation, Window,
};

use super::common::{request_album_thumb_for_store, request_image_for_store};
use super::icons::{icon, icon_path, IconKind};
use super::theme::Palette;
use super::zoom::px;
use crate::app::{chat_actions, media_cache, AppStore, LightboxItem};
use crate::i18n::{t, Lang};
pub(super) use status::Placeholder;

#[derive(Clone, Copy)]
pub(super) enum Size {
    Width(u32),
    Album(media_cache::AlbumThumbSize),
}

pub(super) type Frame = Result<Arc<RenderImage>, Placeholder>;

pub(super) fn request(
    store: &Entity<AppStore>,
    item: &LightboxItem,
    size: Size,
    rotation: u32,
    cx: &mut App,
) -> Frame {
    status::resolve(
        item.thumb.trim(),
        item.url.trim(),
        item.video,
        media_cache::is_expired,
        |source| {
            let image = match size {
                Size::Width(width) => request_image_for_store(store, source, width, rotation, cx),
                Size::Album(tile) => {
                    request_album_thumb_for_store(store, source, tile, rotation, cx)
                }
            };
            if let Some(image) = image {
                return Ok(image);
            }
            if media_cache::is_expired(source) {
                return Err(Placeholder::Missing);
            }
            let failed = match size {
                Size::Width(width) => {
                    media_cache::is_in_fail_backoff(source, width, rotation, false)
                }
                Size::Album(tile) => {
                    media_cache::is_album_thumb_in_fail_backoff(source, tile, rotation)
                }
            };
            Err(if failed {
                Placeholder::Failed
            } else {
                Placeholder::Loading
            })
        },
    )
}

pub(super) fn open_or_retry(
    store: &Entity<AppStore>,
    item: &LightboxItem,
    retry: bool,
    cx: &mut App,
) {
    if retry {
        media_cache::clear_failed_for(&item.thumb);
        media_cache::clear_failed_for(&item.url);
        store.update(cx, |state, cx| {
            state.media_cache_rev = state.media_cache_rev.wrapping_add(1);
            cx.notify();
        });
    } else if !item.url.is_empty() {
        chat_actions::open_media_lightbox(store.clone(), item.clone(), cx);
    }
}

#[derive(IntoElement)]
pub(super) struct Spinner {
    pub size: f32,
    pub color: Hsla,
}

impl RenderOnce for Spinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let arc = svg()
            .path(icon_path(IconKind::Loading))
            .size(px(self.size))
            .flex_shrink_0()
            .text_color(self.color);
        if cx.reduce_motion() || !window.is_window_active() {
            return arc.into_any_element();
        }
        arc.with_animation(
            "media-spinner",
            Animation::new(Duration::from_millis(900)).repeat(),
            |arc, phase| {
                arc.with_transformation(Transformation::rotate(radians(
                    phase * std::f32::consts::TAU,
                )))
            },
        )
        .into_any_element()
    }
}

pub(super) fn placeholder(
    state: Placeholder,
    video: bool,
    width: f32,
    height: f32,
    pal: Palette,
    lang: Lang,
) -> AnyElement {
    let small = width < 140.0 || height < 95.0;
    let tiny = width < 90.0 || height < 64.0;
    let mut body = div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .px(px(if small { 4.0 } else { 9.0 }))
        .text_center()
        .text_size(px(if small { 10.5 } else { 12.0 }))
        .line_height(px(if small { 13.0 } else { 16.0 }))
        .text_color(pal.text2);
    match state {
        Placeholder::Loading => {
            body = body.child(Spinner {
                size: if small { 21.0 } else { 30.0 },
                color: pal.accent_fg,
            });
            if !small {
                body = body.child(t(lang, "Đang tải…", "Loading…"));
            }
        }
        Placeholder::NoPoster => {}
        Placeholder::Unavailable => {
            if tiny {
                body = body.child(icon(IconKind::Image, 17.0, pal.muted));
            } else {
                body = body.child(t(lang, "Không có liên kết tải.", "No download link."));
            }
        }
        Placeholder::Missing | Placeholder::Failed => {
            let missing = state == Placeholder::Missing;
            if tiny || height >= 125.0 {
                body = body.child(icon(
                    if missing {
                        IconKind::Clock
                    } else {
                        IconKind::Refresh
                    },
                    if small { 17.0 } else { 22.0 },
                    pal.muted,
                ));
            }
            if !tiny {
                let label = match (missing, small, video) {
                    (true, true, _) => t(
                        lang,
                        "Đã hết hạn. Hãy nhờ gửi lại.",
                        "Expired. Ask to resend.",
                    ),
                    (true, false, true) => t(
                        lang,
                        "Video không còn trên máy chủ Zalo. Nếu cần, hãy nhờ họ gửi lại video.",
                        "This video is no longer on Zalo’s servers. Ask the sender to resend it.",
                    ),
                    (true, false, false) => t(
                        lang,
                        "Ảnh không còn trên máy chủ Zalo. Nếu cần, hãy nhờ họ gửi lại ảnh.",
                        "This photo is no longer on Zalo’s servers. Ask the sender to resend it.",
                    ),
                    (false, true, _) => t(lang, "Thử lại", "Retry"),
                    (false, false, _) => t(
                        lang,
                        "Chưa tải được. Bấm để thử lại.",
                        "Couldn’t load. Click to retry.",
                    ),
                };
                body = body.child(label);
            }
        }
    }
    body.into_any_element()
}

pub(super) fn tile(
    frame: Frame,
    video: bool,
    width: f32,
    height: f32,
    radius: f32,
    pal: Palette,
    lang: Lang,
) -> AnyElement {
    match frame {
        Ok(image) => img(ImageSource::Render(image))
            .w(px(width))
            .h(px(height))
            .rounded(px(radius))
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        Err(state) => div()
            .w(px(width))
            .h(px(height))
            .rounded(px(radius))
            .bg(pal.surface2)
            .child(placeholder(state, video, width, height, pal, lang))
            .into_any_element(),
    }
}
