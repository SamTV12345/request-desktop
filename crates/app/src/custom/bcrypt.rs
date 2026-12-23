//! bcrypt: hash a string, and check a string against a hash.
//!
//! The generic form could technically run this tool — it is `fields in -> text
//! out` like the other 77 — and it was wrong in two ways that no amount of
//! tuning the form could fix:
//!
//! 1. **bcrypt salts randomly.** The form re-runs its tool whenever an input
//!    notifies, which includes clicking into a field, so the hash changed while
//!    you were only looking at it. `ToolPane` no longer recomputes for identical
//!    input, which stops the flicker everywhere; here the hash is produced by an
//!    explicit press instead, because a *new* hash for the same password is a
//!    thing you ask for, not something that should happen behind your back.
//! 2. **A comparison is a verdict, not prose.** The form can only emit one
//!    string, so the answer arrived as the line `Compare string with hash: No`
//!    inside a text area — with "No" also covering "that is not a bcrypt hash".
//!    Here it is a badge, and a malformed hash says so.
use super::{Button, Note, NoteKind, Tone, tool_header};
use crate::i18n;
use gpui::{
    AppContext, ClipboardItem, Context, Entity, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, prelude::*,
};
use rp_devtools::tools::crypto::{bcrypt_hash_with_rounds, bcrypt_verify};
use rp_ui::icon::icon_tinted;
use rp_ui::input::TextInput;
use rp_ui::layout::{card, section_label};
use rp_ui::theme::{self, FONT_MONO, Theme};
use rp_ui::tokens::{control, radius, size, space, text};

/// What the comparison can say. `Malformed` is its own answer: reporting an
/// input that is not a bcrypt hash as "does not match" sends you looking for the
/// wrong problem — a typo in the password rather than in the hash.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Verdict {
    /// Nothing to compare yet.
    Idle,
    /// The comparison is running; at cost 15 it takes seconds.
    Checking,
    Matches,
    Differs,
    Malformed,
}

/// The comparison, as a verdict rather than a "Yes"/"No" line.
///
/// Pure over the two strings, so every case is testable without a window —
/// which is the only way to test anything in this pane.
fn compare(candidate: &str, hash: &str) -> Verdict {
    let hash = hash.trim();
    if hash.is_empty() {
        return Verdict::Idle;
    }
    match bcrypt_verify(candidate, hash) {
        Ok(true) => Verdict::Matches,
        Ok(false) => Verdict::Differs,
        Err(_) => Verdict::Malformed,
    }
}

/// How many rounds the field is asking for. Empty or nonsense reads as the
/// bcryptjs default rather than refusing to hash at all.
fn is_cut(text: &str) -> bool {
    text.len() > 72
}

fn rounds_of(field: &str) -> i64 {
    field.trim().parse().unwrap_or(10)
}

pub struct Pane {
    text: Entity<TextInput>,
    rounds: Entity<TextInput>,
    /// The last hash produced, or the reason there is none. Held rather than
    /// recomputed, because recomputing it would produce a different hash.
    hash: Result<String, String>,
    candidate: Entity<TextInput>,
    against: Entity<TextInput>,
    /// What the two compare fields held when `verdict` was asked for. An input
    /// also notifies for a blinking cursor, and that is no new question.
    asked: (String, String),
    verdict: Verdict,
    hashing: bool,
    status: SharedString,
    failed: bool,
}

impl Pane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| TextInput::new(cx, i18n::text(cx, "string-to-hash")));
        let rounds = cx.new(|cx| {
            let mut i = TextInput::new(cx, "10");
            i.set_text("10", cx);
            i
        });
        let candidate = cx.new(|cx| TextInput::new(cx, i18n::text(cx, "string-to-check")));
        let against = cx.new(|cx| TextInput::new(cx, "$2b$10$…"));
        // Only the comparison follows the typing: `bcrypt_verify` is
        // deterministic and reads its cost from the hash, so it is honest to run
        // live. The hash deliberately does not.
        for input in [&candidate, &against] {
            cx.observe(input, |this, _, cx| this.compare_now(cx))
                .detach();
        }
        Self {
            text,
            rounds,
            hash: Err(String::new()),
            candidate,
            against,
            asked: Default::default(),
            verdict: Verdict::Idle,
            hashing: false,
            status: i18n::text(cx, "press-hash-status").into(),
            failed: false,
        }
    }

    fn hash_now(&mut self, cx: &mut Context<Self>) {
        let text = self.text.read(cx).text().to_string();
        let rounds = rounds_of(self.rounds.read(cx).text());
        self.hashing = true;
        self.status = i18n::text(cx, "bcrypt-hashing").into();
        self.failed = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let cut = is_cut(&text);
            let hash = cx
                .background_spawn(async move { bcrypt_hash_with_rounds(&text, rounds) })
                .await;
            this.update(cx, |this, cx| this.hashed(hash, rounds, cut, cx))
                .ok();
        })
        .detach();
    }

    fn hashed(
        &mut self,
        hash: anyhow::Result<String>,
        rounds: i64,
        cut: bool,
        cx: &mut Context<Self>,
    ) {
        self.hashing = false;
        match hash {
            Ok(hash) => {
                self.hash = Ok(hash);
                self.status = i18n::text_args(
                    cx,
                    "bcrypt-hashed",
                    &[("rounds", &rounds.clamp(4, 31).to_string())],
                )
                .into();
                if cut {
                    self.status =
                        format!("{} {}", self.status, i18n::text(cx, "bcrypt-cut")).into();
                }
                self.failed = cut;
            }
            Err(e) => {
                let e = format!("{e:#}");
                self.hash = Err(e.clone());
                self.status = e.into();
                self.failed = true;
            }
        }
        cx.notify();
    }

    /// Compare off the main thread, and only when one of the fields changed.
    ///
    /// This used to run in `render`: with an everyday cost-12 hash every blink of
    /// the cursor stood still for a quarter of a second.
    fn compare_now(&mut self, cx: &mut Context<Self>) {
        let now = (
            self.candidate.read(cx).text().to_string(),
            self.against.read(cx).text().to_string(),
        );
        if now == self.asked {
            return;
        }
        self.asked = now.clone();
        self.verdict = if now.1.trim().is_empty() {
            Verdict::Idle
        } else {
            Verdict::Checking
        };
        cx.notify();
        if self.verdict == Verdict::Idle {
            return;
        }
        cx.spawn(async move |this, cx| {
            // Typing on makes this answer stale; do not even start on it.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let current = this.read_with(cx, |this, _| this.asked == now);
            if !current.unwrap_or(false) {
                return;
            }
            let (now, verdict) = cx
                .background_spawn(async move {
                    let verdict = compare(&now.0, &now.1);
                    (now, verdict)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.asked == now {
                    this.verdict = verdict;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy_hash(&mut self, cx: &mut Context<Self>) {
        let Ok(hash) = &self.hash else {
            self.status = i18n::text(cx, "nothing-to-copy-hash").into();
            self.failed = true;
            cx.notify();
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(hash.clone()));
        self.status = i18n::text(cx, "copied-hash").into();
        self.failed = false;
        cx.notify();
    }

    /// `label` above a field, the rhythm the generic form uses.
    fn field(t: Theme, label: String, input: impl IntoElement) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .min_w_0()
            .child(
                div()
                    .text_size(text::LABEL)
                    .text_color(t.text_label())
                    .child(label),
            )
            .child(input)
    }
}

/// The verdict badge: the colour carries the answer, the icon repeats it for
/// anyone who cannot use the colour, and the words repeat it again.
fn badge(t: Theme, verdict: &Verdict, cx: &gpui::App) -> gpui::Div {
    let (label, icon, ink, bg) = match verdict {
        Verdict::Idle => ("waiting-hash", "clock", t.text_muted(), t.tag_neutral().0),
        Verdict::Checking => (
            "bcrypt-checking",
            "clock",
            t.text_muted(),
            t.tag_neutral().0,
        ),
        Verdict::Matches => ("bcrypt-matches", "check", t.success(), t.success_wash()),
        Verdict::Differs => ("bcrypt-differs", "close", t.danger(), t.danger_wash()),
        Verdict::Malformed => ("bcrypt-malformed", "alert", t.warning(), t.warning_wash()),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S2)
        .h(control::MD)
        .px(space::S4)
        .rounded(radius::PILL)
        .border_1()
        .border_color(ink)
        .bg(bg)
        .text_size(text::CONTROL)
        .text_color(ink)
        .child(icon_tinted(icon, text::CONTROL, ink))
        .child(i18n::text(cx, label))
}

impl Render for Pane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::theme(cx);
        let verdict = self.verdict.clone();
        let hashed = self.hash.is_ok();
        let shown: SharedString = match &self.hash {
            Ok(h) => h.clone().into(),
            Err(_) => "—".into(),
        };

        div()
            .flex()
            .flex_col()
            .gap(space::S4)
            .size_full()
            .p(space::S4)
            .overflow_hidden()
            .child(tool_header(t, "bcrypt", cx))
            // ---- hash
            .child(
                card(t)
                    .flex()
                    .flex_col()
                    .gap(space::S3)
                    .min_h(size::CARD_MIN_H)
                    .child(section_label(t, i18n::text(cx, "hash")).px_0().pt_0())
                    .child(
                        // The two fields sit side by side until the pane is too
                        // narrow, then they stack instead of squeezing.
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(space::S3)
                            .child(
                                Self::field(t, i18n::text(cx, "bcrypt-string"), self.text.clone())
                                    .flex_1()
                                    .min_w(size::URL_MIN),
                            )
                            .child(
                                Self::field(
                                    t,
                                    i18n::text(cx, "bcrypt-rounds"),
                                    self.rounds.clone(),
                                )
                                .flex_none()
                                .w(size::METHOD),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(space::S2)
                            .child(
                                Button::new("bcrypt-hash", i18n::text(cx, "hash"))
                                    .icon("play")
                                    .enabled(!self.hashing)
                                    .tone(Tone::Primary)
                                    .render(t, cx.listener(|this, _, _, cx| this.hash_now(cx))),
                            )
                            .child(
                                Button::new("bcrypt-copy", i18n::text(cx, "copy"))
                                    .icon("copy")
                                    .enabled(hashed)
                                    .render(t, cx.listener(|this, _, _, cx| this.copy_hash(cx))),
                            ),
                    )
                    // The hash itself, in mono and selectable-width rather than a
                    // text area: it is one line and it is the answer.
                    .child(
                        div()
                            .id("bcrypt-hash-value")
                            .w_full()
                            .min_w_0()
                            .overflow_x_scroll()
                            .px(space::S3)
                            .py(space::S2)
                            .rounded(radius::MD)
                            .bg(t.bg)
                            .font_family(FONT_MONO)
                            .text_size(text::CONTROL)
                            .text_color(if hashed { t.text } else { t.text_disabled() })
                            .child(shown),
                    ),
            )
            // ---- compare
            .child(
                card(t)
                    .flex()
                    .flex_col()
                    .gap(space::S3)
                    .min_h(size::CARD_MIN_H)
                    .child(
                        section_label(t, i18n::text(cx, "bcrypt-compare"))
                            .px_0()
                            .pt_0(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(space::S3)
                            .child(
                                Self::field(
                                    t,
                                    i18n::text(cx, "bcrypt-string"),
                                    self.candidate.clone(),
                                )
                                .flex_1()
                                .min_w(size::URL_MIN),
                            )
                            .child(
                                Self::field(t, i18n::text(cx, "bcrypt-hash"), self.against.clone())
                                    .flex_1()
                                    .min_w(size::URL_MIN),
                            ),
                    )
                    .child(badge(t, &verdict, cx)),
            )
            .child(
                Note::new(self.status.clone())
                    .kind(if self.failed {
                        NoteKind::Bad
                    } else {
                        NoteKind::Info
                    })
                    .render(t),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verdict_tells_a_wrong_password_apart_from_a_broken_hash() {
        let hash = bcrypt_hash_with_rounds("secret", 4).expect("hash");
        assert_eq!(compare("secret", &hash), Verdict::Matches);
        assert_eq!(compare("Secret", &hash), Verdict::Differs);
        // Surrounding whitespace is what pasting a hash actually produces.
        assert_eq!(compare("secret", &format!("  {hash}\n")), Verdict::Matches);
        // An empty password against a real hash is a genuine mismatch, not idle.
        assert_eq!(compare("", &hash), Verdict::Differs);

        // Nothing to compare against yet.
        assert_eq!(compare("", ""), Verdict::Idle);
        assert_eq!(compare("secret", "   "), Verdict::Idle);

        // The case the old text output got wrong: not a bcrypt hash at all.
        assert_eq!(compare("secret", "not-a-hash"), Verdict::Malformed);
        assert_eq!(compare("secret", "$2b$10$too-short"), Verdict::Malformed);
    }

    /// The same string hashed twice must differ, which is exactly why the hash is
    /// produced on a press and never on a render.
    #[test]
    fn what_is_cut_off_does_not_count() {
        let long = "ä".repeat(36);
        assert!(!is_cut(&long));
        let longer = format!("{long}!");
        assert!(is_cut(&longer));
        let hash = bcrypt_hash_with_rounds(&longer, 4).expect("hash");
        assert_eq!(compare(&format!("{long}?"), &hash), Verdict::Matches);
    }

    #[test]
    fn hashing_is_random_so_it_must_never_be_a_render_side_effect() {
        let a = bcrypt_hash_with_rounds("secret", 4).expect("hash");
        let b = bcrypt_hash_with_rounds("secret", 4).expect("hash");
        assert_ne!(a, b, "bcrypt salts randomly");
        assert_eq!(compare("secret", &a), Verdict::Matches);
        assert_eq!(compare("secret", &b), Verdict::Matches);
    }

    #[test]
    fn the_rounds_field_falls_back_instead_of_refusing() {
        assert_eq!(rounds_of("4"), 4);
        assert_eq!(rounds_of(" 12 "), 12);
        assert_eq!(rounds_of(""), 10);
        assert_eq!(rounds_of("lots"), 10);
        // Out of range is the hasher's business, and it reports it.
        assert_eq!(rounds_of("31"), 31);
        assert!(bcrypt_hash_with_rounds("x", 31).is_err());
        // Below the floor is clamped up, as bcryptjs does, rather than refused.
        assert!(bcrypt_hash_with_rounds("x", 1).is_ok());
    }
}
