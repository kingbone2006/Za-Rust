use std::borrow::Cow;

fn android_media_uri(token: &str) -> bool {
    let Some(path) = token.strip_prefix("content://media/") else {
        return false;
    };
    let mut segments = path.split(['?', '#']).next().unwrap_or_default().split('/');
    let (Some(volume), Some(kind), Some("media"), Some(id), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return false;
    };
    !volume.is_empty()
        && matches!(kind, "images" | "video" | "audio")
        && !id.is_empty()
        && id.bytes().all(|digit| digit.is_ascii_digit())
}

pub(crate) fn clean_field(raw: String) -> String {
    if raw.contains("content://media/") {
        clean(&raw).into_owned()
    } else {
        raw
    }
}

pub(crate) fn clean(raw: &str) -> Cow<'_, str> {
    if !raw.contains("content://media/") {
        return Cow::Borrowed(raw);
    }
    if android_media_uri(raw.trim()) && !raw.trim().contains(char::is_whitespace) {
        return Cow::Borrowed("");
    }
    let mut changed = false;
    let mut output = String::with_capacity(raw.len());
    for token in raw.split_inclusive(char::is_whitespace) {
        if android_media_uri(token.trim_end()) {
            changed = true;
        } else {
            output.push_str(token);
        }
    }
    if changed {
        Cow::Owned(output.trim().to_owned())
    } else {
        Cow::Borrowed(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn drops_android_media_metadata_only() {
        assert_eq!(
            super::clean_field("content://media/external/video/media/99".into()),
            ""
        );
        for raw in [
            "content://media/external/images/media/6018",
            "  content://media/internal/video/media/12?original=1 ",
            "content://media/external_primary/images/media/42#item",
        ] {
            assert_eq!(clean(raw), "");
        }
        for raw in [
            "Chào bạn",
            "https://example.org/images/media/6018",
            "My content://media/test",
            "content://media/external/images/media/abc",
            "content://media/external/images/media/42/other",
        ] {
            assert_eq!(clean(raw), raw);
        }
    }

    #[test]
    fn keeps_the_caption_and_line_breaks() {
        let uri = "content://media/external/images/media/6018";
        assert_eq!(clean(&format!("Ảnh chụp\n{uri}")), "Ảnh chụp");
        assert_eq!(clean(&format!("{uri}\nẢnh kỷ niệm")), "Ảnh kỷ niệm");
        assert_eq!(
            clean(&format!("Hôm nay {uri} trời đẹp")),
            "Hôm nay trời đẹp"
        );
        assert_eq!(
            clean(&format!("Hôm nay\n{uri}\ntrời đẹp")),
            "Hôm nay\ntrời đẹp"
        );
    }
}
