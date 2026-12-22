//! Generic tool form. Every `Kind::Pure` tool renders from its `fields`
//! declaration, so porting a tool never means writing UI.
//!
//! The design's "Tool Patterns" sheet reduces all 86 tools to four body shapes,
//! and each `FieldKind` maps onto one of them:
//!
//! * **Line** — a labelled pill input. `Text` and `Number`.
//! * **Document** — a labelled full-height mono editor. `TextArea`.
//! * **Segmented** — one pill border with adjoining cells, the checked one
//!   filled with the accent. `Bool`, and a `Select` short enough to fit on a
//!   row (`SEG_MAX` options).
//! * **Radio list** — a wrapped set of dot-and-label choices, for a `Select`
//!   with too many options to segment.
use crate::i18n;
use crate::reference;
use crate::tool_text;
use gpui::{
    ClipboardItem, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px,
};
use rp_devtools::{Args, Field, FieldKind, Kind, Tool, ValueRow};
use rp_ui::button::{Button, IconButton, Size, Tone, check_box};
use rp_ui::icon::icon_tinted;
use rp_ui::input::TextInput;
use rp_ui::input::{Editor, Syntax};
use rp_ui::layout::card;
use rp_ui::theme::{self, FONT_BODY, FONT_HEADING, FONT_MONO, Theme};
use rp_ui::tokens::{control, radius, size, space, text};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Above this many options a segmented control stops being readable and the
/// choice becomes a radio list instead.
const SEG_MAX: usize = 4;

/// The registry's key for a field that *filters* the output rather than being an
/// operand of it. Drives both the search-box shape and [`ToolPane::is_reference`],
/// so the two cannot disagree about which fields those are.
const FILTER_KEY: &str = "query";

/// A yes-or-no field that means "do it now": the RSA tool, which takes seconds and
/// must not start by itself. Drawn as the button it is, not as a tick box.
const GENERATE_KEY: &str = "generate";

/// Inputs past this many bytes are worked on off the UI thread, like the tools in
/// [`rp_devtools::is_slow`]: prettifying a pasted 5 MB document is not a frame's work.
const BACKGROUND_BYTES: usize = 100_000;

/// The least height of a document field: label row, and an editor of a few lines.
const AREA_MIN_H: gpui::Pixels = px(132.);
/// The least height of the result editor inside its card.
const OUTPUT_MIN_H: gpui::Pixels = px(120.);
/// A picture result. Big enough that a phone camera reads a QR code off it.
const PICTURE_H: gpui::Pixels = px(260.);
/// The label column of a value table.
const VALUE_LABEL_W: gpui::Pixels = px(190.);

/// A single-line field gets a compact input; a `TextArea` gets the multi-line
/// editor, because pasting a JSON document into a one-line box is useless.
enum Input {
    Line(Entity<TextInput>),
    Area(Entity<Editor>),
}

impl Input {
    fn text(&self, cx: &gpui::App) -> String {
        match self {
            Input::Line(i) => i.read(cx).text().to_string(),
            Input::Area(e) => e.read(cx).text().to_string(),
        }
    }
}

pub struct ToolPane {
    tool: &'static Tool,
    /// Text/number/area fields, in declaration order.
    inputs: Vec<(&'static Field, Input)>,
    /// Select and bool fields, which have no text editor.
    choices: BTreeMap<&'static str, String>,
    /// Read-only editor so results can be selected and copied.
    output_view: Entity<Editor>,
    output: Result<String, String>,
    /// The reference page's rows, if this is a reference tool.
    ///
    /// Cached rather than re-derived in `render`: the page used to be re-parsed and
    /// re-filtered every frame, which also meant cloning every cell of a 68-row
    /// table. An `Rc` because `list()`'s item closure is `'static` and cannot borrow
    /// the pane.
    page_rows: std::rc::Rc<Vec<reference::Row>>,
    /// Row heights and scroll position for the reference page. Held here because
    /// `list()` keeps its state on the view rather than in the element.
    page_list: gpui::ListState,
    /// The args `output` was produced from.
    ///
    /// `cx.observe` fires on *any* notify from an input — a click into the field,
    /// a cursor move, a selection — not only on an edit. Re-running the tool on
    /// each of those is invisible for the 80 deterministic tools and wrong for
    /// the handful that are not: bcrypt salts randomly, so the hash changed every
    /// time you clicked anywhere in the form. Same answer for the same input, and
    /// the work is skipped as a bonus.
    computed_from: Option<Args>,
    /// The run in flight, for a slow tool or a big input. Replacing it drops the
    /// previous one, so a stale result can never land on top of a newer one.
    running: Option<gpui::Task<()>>,
    /// The output drawn as a picture, when it is one. Decoded when the output
    /// changes, never in `render`.
    picture: Option<Arc<gpui::Image>>,
    /// Which copy button was pressed a moment ago, so it can say so.
    copied: Option<SharedString>,
    /// What saving the result came to — a path, or why it failed.
    saved: Option<SharedString>,
}

impl ToolPane {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut inputs = Vec::new();
        let mut choices = BTreeMap::new();
        for f in tool.fields {
            match f.kind {
                FieldKind::Select | FieldKind::Bool => {
                    choices.insert(f.key, f.default.to_string());
                }
                FieldKind::TextArea => {
                    let editor = cx.new(|cx| {
                        let mut e = Editor::new(cx, tool_text::label(cx, f.label));
                        if !f.default.is_empty() {
                            e.set_text(f.default, cx);
                        }
                        e
                    });
                    cx.observe(&editor, |this, _, cx| {
                        this.recompute(cx);
                        cx.notify();
                    })
                    .detach();
                    inputs.push((f, Input::Area(editor)));
                }
                _ => {
                    let input = cx.new(|cx| {
                        let mut i = TextInput::new(cx, tool_text::label(cx, f.label));
                        if !f.default.is_empty() {
                            i.set_text(f.default, cx);
                        }
                        i
                    });
                    // Re-run the tool whenever any field changes.
                    cx.observe(&input, |this, _, cx| {
                        this.recompute(cx);
                        cx.notify();
                    })
                    .detach();
                    inputs.push((f, Input::Line(input)));
                }
            }
        }
        let _ = window;
        let output_view = cx.new(|cx| Editor::new(cx, "result").read_only());
        let mut pane = Self {
            tool,
            inputs,
            choices,
            output_view,
            output: Ok(String::new()),
            page_rows: std::rc::Rc::default(),
            // A screenful of overdraw, so a wheel notch does not expose blank rows
            // before the next frame fills them.
            page_list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(256.)),
            computed_from: None,
            running: None,
            picture: None,
            copied: None,
            saved: None,
        };
        pane.recompute(cx);
        pane
    }

    /// Whether this tool only *reports* something — a reference table or a cheat
    /// sheet, with at most a box to filter it.
    ///
    /// Those pages had the full form treatment: a labelled input under a heading,
    /// and the content in a panel titled "Result", as though something were being
    /// computed from what you typed. Nothing is — `http-status-codes` is a list of
    /// status codes, `regex-memo` and `git-memo` are cheat sheets. So the filter
    /// becomes a search box and the panel says what it holds.
    ///
    /// Derived from the registry rather than a hand-kept list of ids here, so a
    /// reference tool added later gets the right shape without this file knowing
    /// about it. The convention it relies on: a field keyed [`FILTER_KEY`] filters
    /// output, it is not an operand.
    fn is_reference(&self) -> bool {
        match self.tool.fields {
            [] => true,
            [only] => only.key == FILTER_KEY,
            _ => false,
        }
    }

    fn args(&self, cx: &Context<Self>) -> Args {
        let mut args = Args::new();
        for (f, input) in &self.inputs {
            args.insert(f.key.to_string(), input.text(cx));
        }
        for (k, v) in &self.choices {
            args.insert(k.to_string(), v.clone());
        }
        args
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        if self.tool.kind == Kind::Custom {
            self.finish(Err(i18n::text(cx, "no-ui-tool")), cx);
            return;
        }
        let args = self.args(cx);
        if self.computed_from.as_ref() == Some(&args) {
            return;
        }
        self.computed_from = Some(args.clone());
        self.saved = None;
        let run = self.tool.run;
        let work = move || run(&args).map_err(|e| format!("{e:#}"));
        let bytes: usize = self
            .computed_from
            .iter()
            .flat_map(|a| a.values())
            .map(String::len)
            .sum();
        if rp_devtools::is_slow(self.tool.id) || bytes > BACKGROUND_BYTES {
            self.running = Some(cx.spawn(async move |this, cx| {
                let out = cx.background_executor().spawn(async move { work() }).await;
                this.update(cx, |this, cx| {
                    this.running = None;
                    this.finish(out, cx);
                    cx.notify();
                })
                .ok();
            }));
        } else {
            self.running = None;
            self.finish(work(), cx);
        }
    }

    /// Take a result in: the text, and everything derived from it.
    fn finish(&mut self, output: Result<String, String>, cx: &mut Context<Self>) {
        self.output = output;
        // Mirror it into the read-only editor so the result can be copied.
        let shown = match &self.output {
            Ok(s) => s.clone(),
            Err(e) => e.clone(),
        };
        let json = self.output.is_ok()
            && shown.trim_start().starts_with(['{', '['])
            && serde_json::from_str::<serde_json::Value>(&shown).is_ok();
        self.picture = self
            .output
            .as_ref()
            .ok()
            .filter(|_| self.tool.category == rp_devtools::Category::Images)
            .and_then(|out| rp_devtools::svg_in(out))
            .map(|svg| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Svg,
                    svg.as_bytes().to_vec(),
                ))
            });
        self.output_view.update(cx, |v, cx| {
            v.set_syntax(if json { Syntax::Json } else { Syntax::None }, cx);
            v.set_text(shown, cx)
        });
        self.rebuild_page(cx);
    }

    /// Whether there is nothing to report yet: every text field is blank or still
    /// holds what the tool put there, and that is not enough to compute something.
    ///
    /// Opening a tool used to greet with a red "Error — text is empty", for 45 of
    /// them. Not having typed yet is not a mistake.
    fn is_idle(&self, cx: &gpui::App) -> bool {
        let nothing = match &self.output {
            Ok(out) => out.trim().is_empty(),
            Err(_) => true,
        };
        nothing
            && self.tool.kind == Kind::Pure
            && !self.inputs.is_empty()
            && self.inputs.iter().all(|(f, input)| {
                let text = input.text(cx);
                text.trim().is_empty() || text == f.default
            })
    }

    /// Whether this tool waits for its button and has not been given it yet.
    fn is_waiting(&self) -> bool {
        self.choices.get(GENERATE_KEY).is_some_and(|v| v != "true")
    }

    /// Put `text` on the clipboard and let the button that did it say so.
    fn copy(&mut self, key: SharedString, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            this.update(cx, |this, cx| {
                // Only this press: a second button may have been pressed since.
                if this.copied.as_ref() == Some(&key) {
                    this.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Write the result to a file the user picks.
    fn save(&mut self, cx: &mut Context<Self>) {
        let Ok(output) = &self.output else { return };
        // A picture is saved as the picture, without the text around it.
        let (text, ext) = match (&self.picture, rp_devtools::svg_in(output)) {
            (Some(_), Some(svg)) => (svg.to_string(), "svg"),
            _ => (output.clone(), rp_devtools::output_extension(output)),
        };
        let name = format!("{}.{ext}", self.tool.id);
        let dir = std::env::home_dir().unwrap_or_default();
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let said = match rx.await {
                Ok(Ok(Some(path))) => {
                    let shown = path.display().to_string();
                    let written = cx
                        .background_executor()
                        .spawn(async move { std::fs::write(&path, text) })
                        .await;
                    match written {
                        Ok(()) => shown,
                        Err(e) => format!("{shown}: {e}"),
                    }
                }
                Ok(Err(e)) => format!("{e:#}"),
                // Closed without choosing: nothing happened, so nothing to say.
                _ => return,
            };
            this.update(cx, |this, cx| {
                this.saved = Some(said.into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Re-derive the reference page's rows from the output and the filter box.
    ///
    /// Called from `recompute` and nowhere else, which is exactly the set of moments
    /// the page can change: the only input a reference tool has *is* its filter, and
    /// that filter is one of the args `recompute` keys on.
    fn rebuild_page(&mut self, cx: &Context<Self>) {
        if !self.is_reference() {
            return;
        }
        let Ok(text) = &self.output else {
            self.page_rows = std::rc::Rc::default();
            self.page_list.reset(0);
            return;
        };
        let blocks = reference::parse(text);
        // The tool's own filter has already narrowed the text if it has one;
        // filtering the parsed blocks as well is what keeps a hit's heading with it
        // and a matched table row under its header, which no amount of filtering
        // lines of text can do.
        let query = self
            .tool
            .fields
            .first()
            .filter(|f| f.key == FILTER_KEY)
            .and_then(|f| self.inputs.iter().find(|(g, _)| g.key == f.key))
            .map(|(_, input)| input.text(cx))
            .unwrap_or_default();
        self.page_rows = std::rc::Rc::new(reference::rows(reference::filter(&blocks, &query)));
        // `reset` and not `splice`: a filter change can rewrite the whole page, and
        // the list caches a height per row.
        self.page_list.reset(self.page_rows.len());
    }

    /// `.field > label`: the label above every control, so all 78 tool forms
    /// share one rhythm.
    fn field_label(t: Theme, label: &'static str) -> gpui::Div {
        div()
            .text_size(text::LABEL)
            .text_color(t.text_label())
            .child(label)
    }

    /// `.field` — the wrapper both the line and document shapes sit in.
    fn field(t: Theme, label: &'static str) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(Self::field_label(t, label))
    }

    /// Shapes 1 and 2: a labelled control, full height when it is a document.
    /// A filter over the output: magnifier and field, no heading above it. The
    /// same shape the emoji picker uses, because it is the same job.
    fn search_row(input: &Input, t: Theme) -> impl IntoElement + use<> {
        let field = match input {
            Input::Line(i) => i.clone().into_any_element(),
            // A filter is never a document field, but rendering one as the editor
            // is still better than rendering nothing.
            Input::Area(e) => e.clone().into_any_element(),
        };
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .child(icon_tinted("search", text::CONTROL, t.text_muted()))
            // TextInput asks for `w_full`, so it needs a flexible box of its own
            // or it sizes against the whole row.
            .child(div().flex().flex_1().min_w_0().child(field))
    }

    /// The row over a document field: its label, how much is in it, and the three
    /// things done to a whole document — paste one, load an example, clear it.
    fn area_head(
        &self,
        f: &'static Field,
        editor: &Entity<Editor>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let text = editor.read(cx).text();
        let empty = text.is_empty();
        let lines = text.lines().count().to_string();
        let chars = text.chars().count().to_string();
        let action = |name: &str, key: &str, cx: &Context<Self>| {
            Button::new(
                SharedString::from(format!("{name}-{}", f.key)),
                i18n::text(cx, key),
            )
            .tone(Tone::Ghost)
            .size(Size::Sm)
        };
        let paste = {
            let editor = editor.clone();
            action("paste", "paste", cx).render(t, move |_, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    editor.update(cx, |e, cx| e.set_text(text, cx));
                }
            })
        };
        // A field that opens filled has its example already; it is on offer again once
        // the field has been cleared or typed over.
        let sample = rp_devtools::sample(self.tool.id, f.key)
            .or_else(|| (!f.default.is_empty() && text != f.default).then_some(f.default));
        let sample = sample.map(|sample| {
            let editor = editor.clone();
            action("sample", "sample", cx).render(t, move |_, _, cx| {
                editor.update(cx, |e, cx| e.set_text(sample, cx));
            })
        });
        let clear = (!empty).then(|| {
            let editor = editor.clone();
            action("clear", "clear", cx).render(t, move |_, _, cx| {
                editor.update(cx, |e, cx| e.set_text("", cx));
            })
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S2)
            .child(
                Self::field_label(t, tool_text::label(cx, f.label))
                    .min_w_0()
                    .truncate(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(text::TINY)
                    .text_color(t.text_meta())
                    .when(!empty, |d| {
                        d.child(i18n::text_args(
                            cx,
                            "text-size",
                            &[("lines", &lines), ("chars", &chars)],
                        ))
                    }),
            )
            .child(paste)
            .children(sample)
            .children(clear)
    }

    fn field_row(
        &self,
        f: &'static Field,
        input: &Input,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        match input {
            Input::Line(i) => Self::field(t, tool_text::label(cx, f.label))
                .child(div().flex().min_w_0().child(i.clone())),
            Input::Area(e) => div()
                .flex()
                .flex_col()
                .gap(space::S1)
                // Grows into whatever the window has to spare, and never under a
                // few readable lines — past that the form scrolls.
                .flex_grow_1()
                .flex_shrink_0()
                .flex_basis(AREA_MIN_H)
                .child(self.area_head(f, e, t, cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .font_family(FONT_MONO)
                        .child(e.clone()),
                ),
        }
    }

    /// Shape 3, `.seg` / `.seg-opt`: adjoining cells inside one pill-shaped
    /// border, the checked cell filled with the accent and the ground as ink.
    fn segmented(
        &self,
        f: &'static Field,
        options: &[&'static str],
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let current = self.choices.get(f.key).cloned().unwrap_or_default();
        let mut seg = div()
            .flex()
            .items_center()
            .h(control::MD)
            .p(space::S1 * 0.5)
            .rounded(radius::PILL)
            .border_1()
            .border_color(t.divider);
        for &opt in options {
            let active = current == opt;
            seg = seg.child(
                div()
                    .id(SharedString::from(format!("{}-{}", f.key, opt)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h_full()
                    .px(space::S3)
                    .rounded(radius::PILL)
                    .text_size(text::SMALL)
                    // A segmented control never wraps; a cell whose label does
                    // not fit ellipsizes so the track keeps its shape.
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .text_color(if active {
                        t.on_accent()
                    } else {
                        t.text_muted()
                    })
                    .when(active, |d| d.bg(t.accent))
                    .when(!active, |d| d.hover(|s| s.bg(t.hover()).text_color(t.text)))
                    .child(option_label(opt, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choices.insert(f.key, opt.to_string());
                        this.recompute(cx);
                        cx.notify();
                    })),
            );
        }
        seg
    }

    /// Shape 4, `.radio`: a dot and a label per option, for a choice set too
    /// wide to segment.
    fn radio_list(
        &self,
        f: &'static Field,
        options: &[&'static str],
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let current = self.choices.get(f.key).cloned().unwrap_or_default();
        let mut list = div().flex().flex_wrap().gap_x(space::S4).gap_y(space::S2);
        for &opt in options {
            let active = current == opt;
            list = list.child(
                div()
                    .id(SharedString::from(format!("{}-{}", f.key, opt)))
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .text_size(text::SMALL)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .text_color(if active { t.text } else { t.text_muted() })
                    .hover(|s| s.text_color(t.text))
                    .child(
                        // The ring, with the accent filling its centre when
                        // checked — a nested pill, not a checkmark glyph.
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(space::S4)
                            .flex_none()
                            .rounded(radius::PILL)
                            .border_1()
                            .border_color(if active { t.accent } else { t.divider })
                            .child(
                                div()
                                    .size(space::S2)
                                    .rounded(radius::PILL)
                                    .when(active, |d| d.bg(t.accent)),
                            ),
                    )
                    .child(option_label(opt, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choices.insert(f.key, opt.to_string());
                        this.recompute(cx);
                        cx.notify();
                    })),
            );
        }
        list
    }

    /// Shape 5, `.checkbox`: a box and its label, for the one case where the
    /// choice is yes-or-no.
    ///
    /// Was a `false | true` segmented pill, which made the reader compare two
    /// words to learn one bit — and stacked nine of them down the page for the
    /// chmod calculator, whose nine bits are a 3×3 matrix. That tool now has its
    /// own panel; every other boolean field is at least a tick now.
    fn checkbox_row(
        &self,
        f: &'static Field,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let checked = self.choices.get(f.key).is_some_and(|v| v == "true");
        div()
            .id(f.key)
            .flex()
            .items_center()
            .gap(space::S2)
            .h(control::MD)
            .text_size(text::CONTROL)
            .cursor_pointer()
            .text_color(if checked { t.text } else { t.text_muted() })
            .hover(|s| s.text_color(t.text))
            .child(check_box(t, checked))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(tool_text::label(cx, f.label)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let next = if checked { "false" } else { "true" };
                this.choices.insert(f.key, next.to_string());
                this.recompute(cx);
                cx.notify();
            }))
    }

    fn choice_row(&self, f: &'static Field, t: Theme, cx: &mut Context<Self>) -> gpui::Div {
        if f.kind == FieldKind::Bool {
            // The label belongs beside the box, so this shape brings its own row
            // rather than going through `field`. Wrapped so every arm here still
            // hands back a plain `Div`.
            return div().flex().child(self.checkbox_row(f, t, cx));
        }
        let options: Vec<&'static str> = f.options.to_vec();
        let control = if options.len() <= SEG_MAX {
            self.segmented(f, &options, t, cx)
        } else {
            self.radio_list(f, &options, t, cx)
        };
        // A row wrapper, so the pill keeps its content width instead of being
        // stretched by the column it sits in.
        Self::field(t, tool_text::label(cx, f.label)).child(div().flex().child(control))
    }

    /// A small copy button that turns into a tick for a moment.
    fn copy_button(
        &self,
        key: SharedString,
        value: String,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let glyph = if self.copied.as_ref() == Some(&key) {
            "check"
        } else {
            "copy"
        };
        IconButton::new(key.clone(), glyph)
            .render(
                t,
                cx.listener(move |this, _, _, cx| this.copy(key.clone(), value.clone(), cx)),
            )
            .into_any_element()
    }

    /// The result as a table: label, value, copy.
    ///
    /// A tool returns one string, so the labels live in the text — which is right
    /// for reading and wrong for copying: whoever wants the SHA-256 wants the
    /// digest, not the line it stands on and not the eleven others.
    /// `rp_devtools::value_rows` decides which outputs are such a table.
    fn value_table(
        &self,
        rows: Vec<ValueRow<'_>>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut out = Vec::with_capacity(rows.len());
        for (i, row) in rows.into_iter().enumerate() {
            out.push(match row {
                ValueRow::Heading(label) => div()
                    .when(i > 0, |d| d.pt(space::S3))
                    .text_size(text::LABEL)
                    .text_color(t.text_meta())
                    .child(SharedString::from(label.to_string()))
                    .into_any_element(),
                ValueRow::Note(line) => div()
                    .py(space::S1)
                    .text_size(text::SMALL)
                    .text_color(t.text_muted())
                    .child(SharedString::from(line.to_string()))
                    .into_any_element(),
                ValueRow::Value { label, value } => {
                    // `section` puts a reason in brackets where a value would be.
                    let reason = value.starts_with('(') && value.ends_with(')');
                    let blank = value.is_empty();
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .min_w_0()
                        .min_h(control::MD)
                        .border_b_1()
                        .border_color(t.divider)
                        .child(
                            div()
                                .w(VALUE_LABEL_W)
                                .flex_none()
                                .text_size(text::SMALL)
                                .text_color(t.text_muted())
                                .child(SharedString::from(label.to_string())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .py(space::S1)
                                .font_family(FONT_MONO)
                                .text_size(text::SMALL)
                                .text_color(if blank {
                                    t.text_disabled()
                                } else if reason {
                                    t.text_muted()
                                } else {
                                    t.text
                                })
                                .child(SharedString::from(if blank {
                                    "—".to_string()
                                } else {
                                    value.to_string()
                                })),
                        )
                        .when(!blank && !reason, |d| {
                            d.child(self.copy_button(
                                format!("copy-{i}").into(),
                                value.to_string(),
                                t,
                                cx,
                            ))
                        })
                        .into_any_element()
                }
            });
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .children(out)
            .into_any_element()
    }

    /// One copyable row per labelled panel, over a result that is shown as text
    /// because at least one of its panels is longer than a line.
    fn copyable_rows(&self, t: Theme, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let Ok(output) = &self.output else {
            return Vec::new();
        };
        let parts = rp_devtools::split_sections(output);
        if parts.len() < 2 {
            return Vec::new();
        }
        let mut chips = Vec::with_capacity(parts.len());
        for (i, (label, value)) in parts.into_iter().enumerate() {
            // The parser deliberately does not trim; the copy does.
            let value = value.trim().to_string();
            if value.is_empty() || label.is_empty() {
                continue;
            }
            let key = SharedString::from(format!("copy-section-{i}"));
            let done = self.copied.as_ref() == Some(&key);
            chips.push(
                Button::new(key.clone(), SharedString::from(label.to_string()))
                    .icon(if done { "check" } else { "copy" })
                    .tone(Tone::Quiet)
                    .size(Size::Sm)
                    .render(
                        t,
                        cx.listener(move |this, _, _, cx| {
                            this.copy(key.clone(), value.clone(), cx)
                        }),
                    )
                    .into_any_element(),
            );
        }
        if chips.is_empty() {
            return chips;
        }
        vec![
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap(space::S2)
                .children(chips)
                .into_any_element(),
        ]
    }

    /// A reference page, set as structured text.
    ///
    /// A `list()` and not a scrolling `div`: these pages are read, not computed, and
    /// one of them — `port-info-search` — is a 68-row table whose 277 cells were all
    /// laid out every frame. `list()` asks only for the rows on screen and brings
    /// its own scrolling. Row heights differ (a heading, a paragraph and a table row
    /// are not the same height), which is why this is `list()` rather than the
    /// `uniform_list` the tools sidebar uses.
    fn reference_page(&self, t: Theme, empty: String) -> gpui::AnyElement {
        if self.page_rows.is_empty() {
            return div()
                .text_size(text::BODY)
                .text_color(t.text_muted())
                .child(empty)
                .into_any_element();
        }
        let rows = self.page_rows.clone();
        gpui::list(self.page_list.clone(), move |ix, _window, _cx| {
            match rows.get(ix) {
                Some(row) => reference::row(t, row),
                // The list's count comes from `page_rows`, so this cannot happen —
                // and a render path is the wrong place to prove it with a panic.
                None => div().into_any_element(),
            }
        })
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    /// Result or error, in a card with a copy affordance. An error is styled as
    /// one, so a failure never reads as output — and "nothing entered yet" as
    /// neither.
    fn result_panel(&self, t: Theme, cx: &mut Context<Self>) -> gpui::Div {
        let busy = self.running.is_some();
        let waiting = self.is_waiting();
        let idle = !busy && (waiting || self.is_idle(cx));
        let failed = !busy && !idle && self.output.is_err();
        let ink = if failed { t.danger() } else { t.text_muted() };
        let title = match (failed, self.is_reference()) {
            (true, _) => i18n::text(cx, "error"),
            (false, true) => i18n::text(cx, "reference"),
            (false, false) => i18n::text(cx, "result"),
        };
        let has_result = !idle && !busy && self.output.is_ok();
        let head = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(space::S2)
            .min_h(control::SM)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap(space::S1)
                    .text_color(ink)
                    .when(failed, |d| d.child(icon_tinted("alert", text::SMALL, ink)))
                    .child(
                        div()
                            .flex_none()
                            .text_size(text::H6)
                            .font_family(FONT_HEADING)
                            .child(title),
                    ),
            )
            // The tools that draw something at random are the only ones where the
            // same input is worth running twice.
            .when(
                rp_devtools::is_random(self.tool.id) && !busy && (waiting || !idle),
                |d| {
                    d.child(
                        Button::new(
                            "again",
                            i18n::text(
                                cx,
                                if waiting {
                                    "generate"
                                } else {
                                    "generate-again"
                                },
                            ),
                        )
                        .tone(if waiting { Tone::Primary } else { Tone::Quiet })
                        .size(Size::Sm)
                        .render(
                            t,
                            cx.listener(|this, _, _, cx| {
                                if let Some(go) = this.choices.get_mut(GENERATE_KEY) {
                                    *go = "true".to_string();
                                }
                                this.computed_from = None;
                                this.recompute(cx);
                                cx.notify();
                            }),
                        ),
                    )
                },
            )
            .when(has_result, |d| {
                d.child(
                    Button::new("save-result", i18n::text(cx, "save-as"))
                        .icon("save")
                        .tone(Tone::Ghost)
                        .size(Size::Sm)
                        .render(t, cx.listener(|this, _, _, cx| this.save(cx))),
                )
            })
            .when(!idle && !busy, |d| {
                let done = self.copied.as_deref() == Some("copy-result");
                d.child(
                    Button::new(
                        "copy-result",
                        i18n::text(cx, if done { "copied" } else { "copy-all" }),
                    )
                    .icon(if done { "check" } else { "copy" })
                    .tone(Tone::Ghost)
                    .size(Size::Sm)
                    .render(
                        t,
                        cx.listener(|this, _, _, cx| {
                            let text = match &this.output {
                                Ok(s) => s.clone(),
                                Err(e) => e.clone(),
                            };
                            this.copy("copy-result".into(), text, cx);
                        }),
                    ),
                )
            });

        let panel = card(t)
            .flex_shrink_0()
            .when(failed, |d| d.bg(t.danger_wash()))
            .child(head)
            .when_some(self.saved.clone(), |d, said| {
                d.child(
                    div()
                        .flex_none()
                        .truncate()
                        .text_size(text::SMALL)
                        .text_color(t.text_meta())
                        .child(said),
                )
            });
        if idle || busy {
            let line = match (busy, waiting) {
                (true, _) => "computing",
                (false, true) => "tool-waiting",
                (false, false) => "tool-idle",
            };
            return panel.min_h(size::CARD_MIN_H).child(
                div()
                    .text_size(text::BODY)
                    .text_color(t.text_muted())
                    .child(i18n::text(cx, line)),
            );
        }
        if failed {
            let message = self.output.as_ref().err().cloned().unwrap_or_default();
            return panel.child(
                div()
                    .text_size(text::BODY)
                    .text_color(t.text)
                    .child(SharedString::from(message)),
            );
        }
        if let Some(rows) = self
            .output
            .as_ref()
            .ok()
            .and_then(|out| rp_devtools::value_rows(self.tool.id, out))
        {
            return panel.child(self.value_table(rows, t, cx));
        }
        panel
            .flex_grow_1()
            .when_some(self.picture.clone(), |d, picture| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .h(PICTURE_H)
                        .child(gpui::img(picture).h_full().id("picture")),
                )
            })
            .children(self.copyable_rows(t, cx))
            .child(
                div()
                    .flex()
                    .flex_grow_1()
                    .flex_shrink_0()
                    .flex_basis(OUTPUT_MIN_H)
                    .min_h_0()
                    .overflow_hidden()
                    .font_family(FONT_MONO)
                    .child(self.output_view.clone()),
            )
    }
}

/// What an option is called on its button. An option may be the empty string —
/// "no separator" — and a blank cell cannot be read.
fn option_label(opt: &'static str, cx: &gpui::App) -> SharedString {
    if opt.trim().is_empty() {
        i18n::text(cx, "option-none").into()
    } else {
        tool_text::label(cx, opt).into()
    }
}

impl Render for ToolPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::theme(cx);
        let mut rows = Vec::new();
        // Fields render in declaration order, so text and choice rows have to
        // be interleaved rather than grouped.
        for f in self.tool.fields {
            if f.key == GENERATE_KEY {
                continue;
            }
            match f.kind {
                FieldKind::Select | FieldKind::Bool => {
                    rows.push(self.choice_row(f, t, cx).into_any_element())
                }
                _ => {
                    if let Some((_, input)) = self.inputs.iter().find(|(g, _)| g.key == f.key) {
                        // A filter is a search box, not an operand under a
                        // heading: the label already says "search…", so repeating
                        // it above the field was chrome twice over.
                        if f.key == FILTER_KEY {
                            rows.push(Self::search_row(input, t).into_any_element());
                        } else {
                            rows.push(self.field_row(f, input, t, cx).into_any_element());
                        }
                    }
                }
            }
        }

        let head = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(space::S1)
            .child(
                div()
                    .text_size(text::H4)
                    .font_family(FONT_HEADING)
                    .text_color(t.text)
                    .child(tool_text::name(cx, self.tool)),
            )
            .child(
                div()
                    .text_size(text::BODY)
                    .line_height(text::BODY_LINE)
                    .text_color(t.text_muted())
                    .child(tool_text::description(cx, self.tool)),
            );
        let pane = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .text_color(t.text)
            .font_family(FONT_BODY)
            .overflow_hidden();

        // A reference page is text to read, so it is set as one: headings,
        // prose, code and tables, in a list that brings its own scrolling. Only
        // computed output goes in the result card, where "Result" and a copy
        // button mean something.
        if self.is_reference() && self.output.is_ok() {
            return pane
                .p(space::S6)
                .gap(space::S4)
                .child(head)
                .children(rows)
                .child(self.reference_page(t, i18n::text(cx, "nothing-matches-page")))
                .into_any_element();
        }
        // The form scrolls as a whole. It used to be clipped instead: a tool with
        // more fields than the window is tall — list converter, QR code, encrypt —
        // had fields nobody could reach.
        pane.child(
            div()
                .id("tool-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_h_full()
                        .w_full()
                        .gap(space::S4)
                        .p(space::S6)
                        .child(head)
                        .children(rows)
                        .child(self.result_panel(t, cx)),
                ),
        )
        .into_any_element()
    }
}
