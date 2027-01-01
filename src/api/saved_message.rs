//! Projection of a message already present in the local session. No I/O.

use super::{media_caption, photo_caption_of, Message};
use serde_json::{json, Value};

/// A live event can arrive twice, or after history already supplied the recall.
/// Keeping the first snapshot prevents wrapping the recall notice as its own text.
pub(crate) fn snapshot_for_recall(msg: &Message) -> Option<String> {
    if matches!(msg.kind.as_str(), "chat.undo" | "recall") {
        return None;
    }
    let media = msg
        .attachment
        .as_ref()
        .filter(|att| matches!(att.kind.as_str(), "image" | "video" | "gif"));
    let text = if media.is_some() {
        photo_caption_of(msg)
    } else if msg.text.trim().is_empty() {
        msg.attachment
            .as_ref()
            .map(|a| a.title.clone())
            .unwrap_or_default()
    } else {
        msg.text.clone()
    };
    let mut kind = msg.kind.as_str();
    // Some live messages have already been decoded, with no JSON payload left.
    let content = if !matches!(msg.raw.trim(), "" | "null" | "{}") {
        Value::String(msg.raw.clone())
    } else if let Some((id, category)) = msg.sticker {
        kind = "chat.sticker";
        json!({"sticker": {"id": id, "catId": category}})
    } else if let Some(att) = media {
        kind = match att.kind.as_str() {
            "gif" => "chat.gif",
            "video" => "chat.video.msg",
            _ if kind == "chat.doodle" => kind,
            _ => "chat.photo",
        };
        let href = if att.href.is_empty() {
            &att.url
        } else {
            &att.href
        };
        json!({"href": href, "thumb": att.thumb, "title": text})
    } else {
        Value::Null
    };
    Some(
        json!({
            "recalled": true,
            "orig_type": kind,
            "orig_text": text,
            "orig_content": content,
        })
        .to_string(),
    )
}

/// Both the chat bubble and the history panel open saved media in the viewer.
/// A local path, credentials, custom port or unrelated host is never a media URL.
pub(crate) fn allowed_url(source: &str) -> bool {
    reqwest::Url::parse(source.trim()).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url
                .host_str()
                .is_some_and(zalo_core::qr::is_zalo_cookie_host)
    })
}

pub(crate) fn display_text(raw: &str) -> Option<String> {
    let text = media_caption::clean(raw.trim());
    if matches!(
        text.as_ref(),
        "" | "Tin nhắn đã được thu hồi" | "Message recalled"
    ) || super::looks_like_raw_json(&text)
        || super::is_e2ee_ciphertext(&text)
    {
        return None;
    }
    Some(text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_events_leave_the_first_content_alone() {
        for kind in ["chat.undo", "recall"] {
            let msg = Message {
                kind: kind.into(),
                raw: json!({"orig_text": "Nội dung ban đầu"}).to_string(),
                ..Default::default()
            };
            assert!(snapshot_for_recall(&msg).is_none());
        }
    }

    #[test]
    fn decoded_sticker_and_photo_do_not_need_raw_json() {
        let mut msg = Message {
            sticker: Some((42, 9)),
            ..Default::default()
        };
        let snapshot = |msg: &Message| -> Value {
            serde_json::from_str(&snapshot_for_recall(msg).unwrap()).unwrap()
        };
        let saved = snapshot(&msg);
        assert_eq!(saved["orig_type"], "chat.sticker");
        assert_eq!(saved["orig_content"]["sticker"]["id"], 42);
        msg.sticker = None;
        msg.attachment = Some(super::super::Attachment {
            kind: "image".into(),
            title: "content://media/external/images/media/6018".into(),
            detail: "Cuối tuần".into(),
            href: "https://photo-stal.zdn.vn/a.jpg".into(),
            ..Default::default()
        });
        let saved = snapshot(&msg);
        assert_eq!(saved["orig_text"], "Cuối tuần");
        assert_eq!(saved["orig_type"], "chat.photo");
        assert_eq!(
            saved["orig_content"]["href"],
            "https://photo-stal.zdn.vn/a.jpg"
        );
    }

    #[test]
    fn history_accepts_both_snapshot_formats_and_ignores_foreign_urls() {
        let photo = json!({
            "title": "content://media/external/images/media/6018",
            "description": "Ảnh gia đình",
            "href": "https://photo-stal.zdn.vn/a.jpg",
            "params": {"hd": "https://photo-stal.zdn.vn/hd.jpg"},
            "thumb": "file:///C:/temp/other.jpg"
        });
        for original in [photo.clone(), Value::String(photo.to_string())] {
            let raw = json!({"orig_type": "chat.photo", "orig_content": original});
            let (text, _, _, _, _, url, thumb, video) = super::super::extract_captured_payload(
                "chat.undo",
                "Tin nhắn đã được thu hồi",
                &raw.to_string(),
            );
            assert_eq!(text, "Ảnh gia đình");
            assert_eq!(url, "https://photo-stal.zdn.vn/hd.jpg");
            assert_eq!(thumb, url);
            assert!(!video);
        }
        let raw = json!({"orig_type": "chat.recommended", "orig_content": {
            "title": "Trang web", "href": "https://example.org/video",
            "thumb": "https://photo-stal.zdn.vn/link.jpg",
        }});
        let (text, _, _, _, _, url, thumb, _) =
            super::super::extract_captured_payload("recall", "Message recalled", &raw.to_string());
        assert_eq!(text, "Trang web");
        assert!(url.is_empty() && thumb.is_empty());
    }

    #[test]
    fn history_media_uses_only_expected_sources() {
        assert!(allowed_url("https://photo-stal.zdn.vn/a?x=2"));
        for url in [
            "file:///C:/temp/a",
            "https://zdn.vn.example.org/a",
            "https://user@zdn.vn/a",
            "https://photo-stal.zdn.vn:444/a",
            "http://localhost/a",
        ] {
            assert!(!allowed_url(url));
        }
        assert!(display_text(r#"{"internal":"metadata"}"#).is_none());
        assert!(display_text("Message recalled").is_none());
    }
}
