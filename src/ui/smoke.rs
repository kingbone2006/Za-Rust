//! A single offline GPUI frame using the same media controls as a chat.
//! Avoid constructing an AppStore here, since it reads the active profile.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{ensure, Result};
use gpui::prelude::*;
use gpui::{div, App, AssetSource, AsyncApp, QuitMode, Window, WindowOptions};

use super::icons::{icon_path, IconKind, ZaRustAssets};
use super::media_frame::{tile, Placeholder};
use super::{bubbles, theme, zoom::px};
use crate::i18n::Lang;

struct MediaPreview {
    rendered: bool,
}

impl Render for MediaPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.rendered = true;
        let mut rows = div().flex().flex_col();
        for (video, palette) in [
            (false, theme::light_palette()),
            (true, theme::dark_palette()),
        ] {
            let mut row = div().flex().gap(px(8.0)).bg(palette.surface2);
            for state in [
                Placeholder::Loading,
                Placeholder::Missing,
                Placeholder::Failed,
            ] {
                row = row.child(tile(
                    Err(state),
                    video,
                    216.0,
                    150.0,
                    8.0,
                    palette,
                    Lang::Vi,
                ));
            }
            rows = rows
                .child(row)
                .child(bubbles::recall_label(palette, Lang::Vi, 14.0));
        }
        rows
    }
}

pub(crate) fn run() -> Result<()> {
    let icon = image::load_from_memory(include_bytes!("../../assets/Za-Rust.png"))?.to_rgba8();
    ensure!(
        icon.width() == icon.height() && icon.width() >= 256,
        "invalid ZR icon"
    );
    for kind in [IconKind::Loading, IconKind::Clock, IconKind::Refresh] {
        ensure!(
            ZaRustAssets
                .load(icon_path(kind))?
                .is_some_and(|data| !data.is_empty()),
            "missing {kind:?} asset"
        );
    }

    let passed = Rc::new(Cell::new(false));
    let result = passed.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(ZaRustAssets)
        .run(move |cx: &mut App| {
            let options = WindowOptions {
                show: false,
                focus: false,
                icon: Some(Arc::new(icon)),
                ..Default::default()
            };
            let open = cx.open_window(options, |_, cx| {
                cx.new(|_| MediaPreview { rendered: false })
            });
            cx.spawn(async move |cx: &mut AsyncApp| {
                // GPUI performs its first layout and paint before open_window resolves.
                let rendered = match open.await {
                    Ok(handle) => handle.update(cx, |view, _, _| view.rendered),
                    Err(err) => Err(err),
                };
                match rendered {
                    Ok(did_render) => result.set(did_render),
                    Err(err) => eprintln!("GPUI: {err:#}"),
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    ensure!(passed.get(), "GPUI did not render the media preview");
    Ok(())
}
