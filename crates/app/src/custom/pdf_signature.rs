//! The signatures in a PDF: pick or drop a file, read off who signed it and
//! whether it was changed since.
//!
//! All of the checking is `rp_devtools`' own [`pdf_signatures`]; this panel only
//! says it, and always says with it what was *not* checked. A green badge that
//! left that out would be read as "this is genuine", which nobody here knows.
use super::{Button, MetaRow, Note, NoteKind, Tone, tool_header};
use crate::i18n;
use gpui::{
    Context, ExternalPaths, IntoElement, ParentElement, PathPromptOptions, SharedString, Styled,
    Window, div, prelude::*,
};
use rp_devtools::tools::crypto::{PdfSignature, Verdict, pdf_signatures};
use rp_ui::icon::icon_tinted;
use rp_ui::layout::card;
use rp_ui::theme::{self, FONT_HEADING, Theme};
use rp_ui::tokens::{radius, space, text};
use std::path::PathBuf;

/// A signed document can be a large scan, but not this large by accident.
const MAX_BYTES: u64 = 256 * 1024 * 1024;

struct Loaded {
    name: String,
    signatures: Vec<PdfSignature>,
}

pub struct Pane {
    loaded: Option<Loaded>,
    error: Option<SharedString>,
    busy: bool,
}

impl Pane {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            loaded: None,
            error: None,
            busy: false,
        }
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let outcome = rx.await;
            this.update(cx, |this, cx| match outcome {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.load(path, cx);
                    }
                }
                Ok(Err(e)) => {
                    this.error = Some(format!("{e:#}").into());
                    cx.notify();
                }
                // Closed without choosing: what is on screen still holds.
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.loaded = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { read(&path) })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(loaded) => this.loaded = Some(loaded),
                    Err(e) => this.error = Some(format!("{e:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn read(path: &std::path::Path) -> anyhow::Result<Loaded> {
    use anyhow::Context as _;
    let name = path.display().to_string();
    let size = std::fs::metadata(path).context(name.clone())?.len();
    if size > MAX_BYTES {
        anyhow::bail!("{name}: larger than {} MiB", MAX_BYTES / 1024 / 1024);
    }
    let bytes = std::fs::read(path).context(name.clone())?;
    Ok(Loaded {
        name: path
            .file_name()
            .map_or(name, |n| n.to_string_lossy().into_owned()),
        signatures: pdf_signatures(&bytes)?,
    })
}

fn signature_card(t: Theme, s: &PdfSignature, cx: &gpui::App) -> gpui::Div {
    let (key, icon, ink, bg) = match &s.verdict {
        Verdict::Intact => ("pdf-intact", "check", t.success(), t.success_wash()),
        Verdict::Altered => ("pdf-altered", "alert", t.danger(), t.danger_wash()),
        Verdict::Forged => ("pdf-forged", "alert", t.danger(), t.danger_wash()),
        Verdict::Unchecked(_) => ("pdf-unchecked", "alert", t.warning(), t.warning_wash()),
    };
    let row = |key: &str, value: &str| {
        (!value.is_empty()).then(|| MetaRow::new(i18n::text(cx, key), value.to_string()).render(t))
    };
    let who = if s.signer.is_empty() {
        i18n::text(cx, "pdf-unknown-signer")
    } else {
        s.signer.clone()
    };
    let issuer = if s.self_signed {
        format!("{} ({})", s.issuer, i18n::text(cx, "pdf-self-signed"))
    } else {
        s.issuer.clone()
    };
    let validity = if s.valid_from.is_empty() {
        String::new()
    } else {
        format!("{} – {}", s.valid_from, s.valid_until)
    };
    let verified = !matches!(s.verdict, Verdict::Unchecked(_));
    card(t)
        .flex_none()
        .gap(space::S2)
        .child(
            div()
                .font_family(FONT_HEADING)
                .text_size(text::H5)
                .text_color(t.text)
                .child(SharedString::from(who)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .px(space::S3)
                .py(space::S2)
                .rounded(radius::MD)
                .bg(bg)
                .text_size(text::CONTROL)
                .text_color(ink)
                .child(icon_tinted(icon, text::CONTROL, ink))
                .child(div().flex_1().min_w_0().child(i18n::text(cx, key))),
        )
        .when_some(
            match &s.verdict {
                Verdict::Unchecked(why) => Some(why.clone()),
                _ => None,
            },
            |d, why| {
                d.child(
                    div()
                        .text_size(text::SMALL)
                        .text_color(t.text_muted())
                        .child(SharedString::from(why)),
                )
            },
        )
        .when(verified && !s.whole_file, |d| {
            d.child(
                div()
                    .text_size(text::SMALL)
                    .text_color(t.warning())
                    .child(i18n::text(cx, "pdf-added-later")),
            )
        })
        .children(s.signed_at.as_deref().and_then(|at| {
            row(
                "pdf-signed-at",
                &format!("{at} ({})", i18n::text(cx, "pdf-own-clock")),
            )
        }))
        .children(row("pdf-issuer", &issuer))
        .children(row("pdf-validity", &validity))
        .children(row("pdf-serial", &s.serial))
        .children(row("pdf-algorithm", &s.algorithm))
}

impl Render for Pane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::theme(cx);
        let drop = card(t)
            .id("pdf-drop")
            .flex_none()
            .border_2()
            .border_dashed()
            .border_color(t.accent_wash_strong())
            .bg(t.accent_wash())
            .on_drop(
                cx.listener(|this, paths: &ExternalPaths, _, cx| match paths.paths() {
                    [one] => this.load(one.clone(), cx),
                    _ => {
                        this.error = Some(i18n::text(cx, "pdf-one-file").into());
                        cx.notify();
                    }
                }),
            )
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_color(t.accent).bg(t.accent_wash_strong())
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space::S3)
                    .child(icon_tinted("file", text::H5, t.accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(text::SMALL)
                            .text_color(t.text_muted())
                            .child(match &self.loaded {
                                Some(loaded) => loaded.name.clone(),
                                None => i18n::text(cx, "pdf-drop"),
                            }),
                    )
                    .child(
                        Button::new("pick-pdf", i18n::text(cx, "choose-file"))
                            .icon("folder")
                            .tone(Tone::Primary)
                            .enabled(!self.busy)
                            .render(t, cx.listener(|this, _, _, cx| this.pick(cx))),
                    ),
            );
        let signatures = self.loaded.as_ref().map(|l| l.signatures.as_slice());

        div()
            .id("pdf-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap(space::S4)
                    .p(space::S4)
                    .child(tool_header(t, "pdf-signature-checker", cx))
                    .child(drop)
                    .when_some(self.error.clone(), |d, e| {
                        d.child(Note::new(e).kind(NoteKind::Bad).render(t))
                    })
                    .when(self.busy, |d| {
                        d.child(Note::new(i18n::text(cx, "computing")).render(t))
                    })
                    .when(signatures.is_some_and(<[_]>::is_empty), |d| {
                        d.child(Note::new(i18n::text(cx, "pdf-none")).render(t))
                    })
                    // Over the verdicts, where it is read before them, and as a
                    // plain block: this is the sentence that must never be cut.
                    .child(
                        div()
                            .w_full()
                            .text_size(text::SMALL)
                            .text_color(t.text_muted())
                            .child(i18n::text(cx, "pdf-not-checked")),
                    )
                    .children(
                        signatures
                            .into_iter()
                            .flatten()
                            .map(|s| signature_card(t, s, cx)),
                    ),
            )
    }
}
