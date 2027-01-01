#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placeholder {
    Loading,
    Missing,
    Failed,
    NoPoster,
    Unavailable,
}

pub fn image_frame<T>(
    source: &str,
    image: Option<T>,
    expired: impl FnOnce() -> bool,
    failed: impl FnOnce() -> bool,
) -> Result<T, Placeholder> {
    image.ok_or_else(|| {
        if source.trim().is_empty() {
            Placeholder::Unavailable
        } else if expired() {
            Placeholder::Missing
        } else if failed() {
            Placeholder::Failed
        } else {
            Placeholder::Loading
        }
    })
}

pub fn resolve<T>(
    preview: &str,
    full: &str,
    video: bool,
    expired: impl Fn(&str) -> bool,
    mut request: impl FnMut(&str) -> Result<T, Placeholder>,
) -> Result<T, Placeholder> {
    if video {
        if full.is_empty() {
            return Err(Placeholder::Unavailable);
        }
        if expired(full) {
            return Err(Placeholder::Missing);
        }
        if preview.is_empty() || preview == full {
            return Err(Placeholder::NoPoster);
        }
        return match request(preview) {
            Err(Placeholder::Missing | Placeholder::Failed) => Err(Placeholder::NoPoster),
            other => other,
        };
    }

    let source = if preview.is_empty() { full } else { preview };
    if source.is_empty() {
        return Err(Placeholder::Unavailable);
    }
    match request(source) {
        Err(Placeholder::Missing) if !full.is_empty() && full != source => request(full),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::{image_frame, resolve, Placeholder::*};

    #[test]
    fn original_has_precedence_over_stale_failures() {
        assert_eq!(
            image_frame("photo", Some(1), || unreachable!(), || unreachable!()),
            Ok(1)
        );
        assert_eq!(
            image_frame::<()>(" ", None, || unreachable!(), || unreachable!()),
            Err(Unavailable)
        );
    }

    #[test]
    fn cached_thumbnail_does_not_hide_the_originals_status() {
        for (expired, failed, expected) in [
            (true, true, Missing),
            (false, true, Failed),
            (false, false, Loading),
        ] {
            let full = image_frame("full", None, || expired, || failed);
            let status = full.as_ref().err().copied();
            assert_eq!(full.ok().or(Some("preview")), Some("preview"));
            assert_eq!(status, Some(expected));
        }
    }

    #[test]
    fn photo_uses_original_only_when_preview_is_gone() {
        let mut calls = Vec::new();
        for state in [Err(Loading), Err(Failed), Ok(1), Err(Missing)] {
            let result = resolve(
                "thumb",
                "full",
                false,
                |_| false,
                |src| {
                    calls.push(src.to_owned());
                    if src == "full" {
                        Ok(2)
                    } else {
                        state
                    }
                },
            );
            if state == Err(Missing) {
                assert_eq!(result, Ok(2));
                assert_eq!(calls, ["thumb", "full"]);
            } else {
                assert_eq!(result, state);
                assert_eq!(calls, ["thumb"]);
            }
            calls.clear();
        }
    }

    #[test]
    fn no_spinner_for_empty_sources_or_gone_images() {
        assert_eq!(
            resolve::<()>("", "", false, |_| false, |_| unreachable!()),
            Err(Unavailable)
        );
        assert_eq!(
            resolve::<()>("a", "a", false, |_| false, |_| Err(Missing)),
            Err(Missing)
        );
        assert_eq!(
            resolve::<()>("a", "b", false, |_| false, |_| Err(Missing)),
            Err(Missing)
        );
        assert_eq!(
            resolve::<()>(
                "a",
                "b",
                false,
                |_| false,
                |url| {
                    if url == "a" {
                        Err(Missing)
                    } else {
                        Err(Loading)
                    }
                }
            ),
            Err(Loading)
        );
    }

    #[test]
    fn video_never_decodes_the_movie_as_an_image() {
        for preview in ["", "film"] {
            assert_eq!(
                resolve::<()>(preview, "film", true, |_| false, |_| unreachable!()),
                Err(NoPoster)
            );
        }
        for status in [Err(Failed), Err(Missing)] {
            assert_eq!(
                resolve::<()>("poster", "film", true, |_| false, |_| status),
                Err(NoPoster)
            );
        }
        assert_eq!(
            resolve::<()>("poster", "film", true, |_| true, |_| unreachable!()),
            Err(Missing)
        );
        assert_eq!(
            resolve::<()>("poster", "film", true, |_| false, |_| Err(Loading)),
            Err(Loading)
        );
        assert_eq!(resolve("poster", "film", true, |_| false, |_| Ok(1)), Ok(1));
    }
}
