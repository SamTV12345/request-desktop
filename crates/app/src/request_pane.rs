//! One request: its name, method, URL and tabs, Send, and the response.
use crate::auth_form::AuthForm;
use crate::i18n;
use gpui::{
    Context, Entity, IntoElement, ParentElement, Rgba, SharedString, Styled, Window, div,
    prelude::*,
};
use rp_core::edit::{self, Format};
use rp_core::interp::Vars;
use rp_core::{Auth, Body, MultipartField, Request, Response, bru, exec, httpfile, pretty};
use rp_ui::button::{Button, IconButton, Size, Tone, seg_option, seg_track};
use rp_ui::icon::icon_tinted;
use rp_ui::input::{Editor, Syntax, TextInput};
use rp_ui::layout::card;
use rp_ui::theme::{
    self, FONT_BODY, FONT_HEADING, FONT_MONO, Theme, alpha, method_color, status_color,
};
use rp_ui::tokens::{control, radius, size, space, text};
use std::sync::OnceLock;

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// reqwest needs a tokio reactor; gpui's executors are not one. One runtime for
/// the process, driven from gpui's background thread pool.
///
/// `pub(crate)` so the updater shares it. A second runtime for the update check
/// would be a second thread pool for two HTTP requests a session.
pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Runtime::new().expect("tokio runtime"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Body,
    Headers,
    Auth,
    Params,
    /// The request as the file will hold it.
    Raw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseTab {
    Pretty,
    Raw,
    Headers,
    /// Only for a request that states assertions.
    Checks,
}

/// A body kind's label, and an empty body of it.
type BodyKind = (&'static str, fn() -> Body);

/// The body kinds on offer.
const BODY_KINDS: [BodyKind; 8] = [
    ("body-none", || Body::None),
    ("body-json", || Body::Json(String::new())),
    ("body-text", || Body::Text(String::new())),
    ("body-xml", || Body::Xml(String::new())),
    ("body-form", || Body::Form(Vec::new())),
    ("body-multipart", || Body::MultipartForm(Vec::new())),
    ("body-graphql", || Body::GraphQl {
        query: String::new(),
        variables: String::new(),
    }),
    ("body-file", || Body::File {
        path: String::new(),
        content_type: String::new(),
    }),
];

fn body_label(body: &Body) -> &'static str {
    BODY_KINDS
        .iter()
        .find(|(_, make)| std::mem::discriminant(&make()) == std::mem::discriminant(body))
        // SPARQL is read and sent, but not something to pick from a list.
        .map_or("body-sparql", |(label, _)| label)
}

/// Where a request came from, as far as sending and saving it care.
pub struct Origin {
    pub format: Format,
    /// The directory relative paths in the request mean: that of its file, not
    /// wherever the process happens to have been started.
    pub base_dir: Option<std::path::PathBuf>,
    /// The file's name, for the Raw tab.
    pub file: SharedString,
    /// What `auth: inherit` stands for here.
    pub inherited: Auth,
}

pub struct RequestPane {
    /// The request without the edits still sitting in the inputs; see [`Self::edited`].
    /// Its body says which *kind* is selected, the text is the editor's.
    request: Request,
    origin: Origin,
    /// Where the `Authorization` header was before the Auth tab took it over.
    auth_at: Option<usize>,
    name: Entity<TextInput>,
    url: Entity<TextInput>,
    headers: Entity<Editor>,
    params: Entity<Editor>,
    auth: Entity<AuthForm>,
    body: Entity<Editor>,
    raw: Entity<Editor>,
    /// Read-only, but focusable and selectable — that is what makes the
    /// response copyable.
    response_view: Entity<Editor>,
    tab: Tab,
    response_tab: ResponseTab,
    /// The methods are shown for picking.
    picking_method: bool,
    /// The body kinds are shown for picking.
    picking_body: bool,
    /// What was in the body before "None" was picked, so picking wrongly costs
    /// nothing.
    dropped_body: Option<String>,
    /// Why Beautify did nothing.
    body_error: Option<String>,
    vars: Vars,
    response: Option<Result<Response, String>>,
    /// What became of a `>> file` redirect.
    note: Option<String>,
    checks: Vec<exec::AssertResult>,
    sending: bool,
}

impl RequestPane {
    pub fn new(mut request: Request, vars: Vars, origin: Origin, cx: &mut Context<Self>) -> Self {
        let auth_at = match origin.format {
            Format::Http => edit::lift_auth(&mut request),
            Format::Bru => {
                // Bruno states the parameters twice, in the URL and in a block. The
                // block is the one that also knows the disabled ones.
                if !request.query.is_empty()
                    && let Some((base, _)) = request.url.split_once('?')
                {
                    request.url = base.to_string();
                }
                None
            }
        };

        let name = cx.new(|cx| {
            let mut i = TextInput::new(cx, i18n::text(cx, "request-name"));
            i.set_text(request.name.clone(), cx);
            i
        });
        let url = cx.new(|cx| {
            let mut i = TextInput::new(cx, "https://example.com/api").highlight_vars();
            i.set_text(request.url.clone(), cx);
            i
        });
        for input in [&name, &url] {
            cx.observe(input, |this, _, cx| {
                this.refresh_raw(cx);
                cx.notify();
            })
            .detach();
        }

        let editor = |text: String, hint: SharedString, cx: &mut Context<Self>| {
            let editor = cx.new(|cx| {
                let mut e = Editor::new(cx, hint).line_numbers();
                e.set_syntax(Syntax::Vars, cx);
                e.set_text(text, cx);
                e
            });
            cx.observe(&editor, |_, _, cx| cx.notify()).detach();
            editor
        };
        let headers = editor(render_headers(&request), "Name: value".into(), cx);
        let params = editor(
            httpfile::query_items(&request).join("\n"),
            "name=value".into(),
            cx,
        );
        let body = editor(
            render_body(&request),
            i18n::text(cx, "body-placeholder").into(),
            cx,
        );
        cx.observe(&body, |this, body, cx| {
            this.body_error = None;
            // Typing into a request without a body gives it one, of the kind a
            // `.http` file without a Content-Type would be read as.
            if matches!(this.request.body, Body::None) {
                let kind = match body.read(cx).text().trim_start().chars().next() {
                    Some('{' | '[') => Body::Json(String::new()),
                    Some(_) => Body::Text(String::new()),
                    None => return,
                };
                this.pick_body(kind, cx);
            }
        })
        .detach();
        let auth = cx.new(|cx| AuthForm::new(&request.auth, origin.format, cx));
        cx.observe(&auth, |_, _, cx| cx.notify()).detach();
        let raw = cx.new(|cx| Editor::new(cx, "").read_only().line_numbers());
        raw.update(cx, |e, cx| e.set_syntax(Syntax::Vars, cx));

        let response_view = cx.new(|cx| {
            Editor::new(cx, i18n::text(cx, "empty-response"))
                .read_only()
                .line_numbers()
        });

        let this = Self {
            request,
            origin,
            auth_at,
            name,
            url,
            headers,
            params,
            auth,
            body,
            raw,
            response_view,
            tab: Tab::Body,
            response_tab: ResponseTab::Pretty,
            picking_method: false,
            picking_body: false,
            dropped_body: None,
            body_error: None,
            vars,
            response: None,
            note: None,
            checks: Vec::new(),
            sending: false,
        };
        this.colour_body(cx);
        this
    }

    pub fn last_response(&self) -> Option<&Response> {
        self.response.as_ref().and_then(|r| r.as_ref().ok())
    }

    pub fn script(&self) -> Option<&str> {
        self.request.post_response_script.as_deref()
    }

    pub fn set_vars(&mut self, vars: Vars) {
        self.vars = vars;
    }

    /// The request with the pane's edits applied, for sending.
    pub fn edited(&self, cx: &gpui::App) -> Request {
        let format = self.origin.format;
        let mut req = self.request.clone();
        let name = self.name.read(cx).text().trim();
        if !name.is_empty() {
            req.name = name.to_string();
        }
        req.headers = parse_headers(self.headers.read(cx).text());
        apply_params(
            &mut req,
            self.url.read(cx).text().trim(),
            self.params.read(cx).text(),
            format,
        );
        let mut body = req.clone();
        apply_body(&mut body, self.body.read(cx).text());
        edit::set_body(&mut req, body.body, format);
        edit::set_auth(&mut req, self.auth.read(cx).auth(cx), format);
        req
    }

    /// The same, as the file it came from can hold it.
    pub fn for_file(&self, cx: &gpui::App) -> Request {
        let mut req = self.edited(cx);
        if self.origin.format == Format::Http {
            edit::lower_auth(&mut req, self.auth_at);
        }
        req
    }

    fn refresh_raw(&mut self, cx: &mut Context<Self>) {
        if self.tab != Tab::Raw {
            return;
        }
        let req = self.for_file(cx);
        let text = match self.origin.format {
            Format::Http => httpfile::serialize(&[req]),
            Format::Bru => bru::serialize(&req),
        };
        self.raw.update(cx, |e, cx| e.set_text(text, cx));
    }

    /// Select a body kind. The text stays; only what it is read as changes.
    fn pick_body(&mut self, kind: Body, cx: &mut Context<Self>) {
        self.picking_body = false;
        self.body_error = None;
        let headers = parse_headers(self.headers.read(cx).text());
        self.request.headers = headers.clone();
        let none = matches!(kind, Body::None);
        edit::set_body(&mut self.request, kind, self.origin.format);
        // The old kind's Content-Type went with it, so the Headers tab must agree.
        if self.request.headers.len() != headers.len() {
            let text = render_headers(&self.request);
            self.headers.update(cx, |e, cx| e.set_text(text, cx));
        }
        let text = self.body.read(cx).text().to_string();
        if none {
            self.dropped_body = Some(text)
                .filter(|s| !s.is_empty())
                .or(self.dropped_body.take());
            self.body.update(cx, |e, cx| e.set_text("", cx));
        } else if text.is_empty()
            && let Some(back) = self.dropped_body.take()
        {
            self.body.update(cx, |e, cx| e.set_text(back, cx));
        }
        self.colour_body(cx);
        cx.notify();
    }

    fn colour_body(&self, cx: &mut Context<Self>) {
        let syntax = match self.request.body {
            Body::Json(_) => Syntax::Json,
            _ => Syntax::Vars,
        };
        self.body.update(cx, |e, cx| e.set_syntax(syntax, cx));
    }

    fn beautify(&mut self, cx: &mut Context<Self>) {
        let text = self.body.read(cx).text().to_string();
        match pretty::json(&text) {
            // Setting the text puts the cursor back to the start, so not for nothing.
            Ok(out) if out == text => {}
            Ok(out) => self.body.update(cx, |e, cx| e.set_text(out, cx)),
            Err(e) => self.body_error = Some(e),
        }
        cx.notify();
    }

    /// Put the response into its view, the way the selected tab shows it.
    fn show_response(&mut self, cx: &mut Context<Self>) {
        let (shown, syntax) = match &self.response {
            None => (String::new(), Syntax::None),
            // The view does not wrap, and an error has to be readable to its end.
            Some(Err(e)) => (e.replace(". ", ".\n"), Syntax::None),
            Some(Ok(res)) => match self.response_tab {
                ResponseTab::Pretty => pretty_body(res),
                ResponseTab::Raw => (
                    String::from_utf8_lossy(&res.body).into_owned(),
                    Syntax::None,
                ),
                ResponseTab::Headers => (response_headers(res), Syntax::None),
                ResponseTab::Checks => (render_checks(&self.checks), Syntax::None),
            },
        };
        self.response_view.update(cx, |v, cx| {
            v.set_syntax(syntax, cx);
            v.set_text(shown, cx);
        });
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        self.sending = true;
        self.response = None;
        cx.notify();

        let mut req = self.edited(cx);
        if matches!(req.auth, Auth::Inherit) {
            req.auth = self.origin.inherited.clone();
        }
        let vars = self.vars.clone();
        let base = self.origin.base_dir.clone();
        if let Some(base) = &base {
            resolve_paths(&mut req, base);
        }

        cx.spawn(async move |this, cx| {
            let (result, note, checks) = cx
                .background_executor()
                .spawn(async move {
                    let sent = runtime()
                        .block_on(exec::send(&req, &vars))
                        .map_err(|e| format!("{e:#}"));
                    // The `>> file` redirect, carried out here: once per send by
                    // construction, and on the background thread, where writing a
                    // response of any size belongs. Reported either way — a write
                    // that silently did not happen is worse than none at all.
                    let note = match (&sent, &base) {
                        (Ok(res), Some(base)) => {
                            match exec::write_redirect(&req, &res.body, base) {
                                Ok(Some(path)) => Some(format!(
                                    "wrote {} bytes to {}",
                                    res.body.len(),
                                    path.display()
                                )),
                                Ok(None) => None,
                                Err(e) => Some(format!("{e:#}")),
                            }
                        }
                        _ => None,
                    };
                    let checks = match &sent {
                        Ok(res) => exec::run_asserts(res, &req.asserts),
                        Err(_) => Vec::new(),
                    };
                    (sent, note, checks)
                })
                .await;
            this.update(cx, |this, cx| {
                this.sending = false;
                this.note = note;
                this.checks = checks;
                this.response = Some(result);
                this.show_response(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The method, filled in its own colour — GET green, DELETE red — so it reads at
    /// a glance. Pressing it opens the row to pick from.
    ///
    /// One pill and not a segment of all seven: that took more than half the row and
    /// left the URL, which is the thing being typed, about twenty characters.
    fn method_control(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let method = self.request.method.to_ascii_uppercase();
        div()
            .id("method")
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S2)
            .h(control::MD)
            .px(space::S4)
            .rounded(radius::PILL)
            .bg(method_color(t, &method))
            .text_color(t.on_accent())
            .font_family(FONT_MONO)
            .text_size(text::CONTROL)
            .cursor_pointer()
            .child(method)
            .child(icon_tinted("chevron_down", text::TINY, t.on_accent()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.picking_method = !this.picking_method;
                cx.notify();
            }))
    }

    fn method_picker(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.request.method.to_ascii_uppercase();
        let cells = METHODS.iter().map(|m| {
            let active = current == **m;
            seg_option(t, active)
                .id(*m)
                // `bg` after `seg_option`'s, which is what makes this an override
                // rather than a second fill.
                .when(active, |d| {
                    d.bg(method_color(t, m)).text_color(t.on_accent())
                })
                .child(*m)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request.method = (*m).to_string();
                    this.picking_method = false;
                    this.refresh_raw(cx);
                    cx.notify();
                }))
        });
        let cells: Vec<_> = cells.collect();
        div().flex().flex_none().child(seg_track(t).children(cells))
    }

    fn toolbar(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let sending = self.sending;
        let send_ink = if sending {
            t.text_disabled()
        } else {
            t.on_accent()
        };
        div()
            .flex()
            .items_center()
            .flex_none()
            .gap(space::S2)
            .child(self.method_control(t, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    // A URL box squeezed to a sliver is useless; below this the
                    // row breaks rather than shrinking further.
                    .min_w(size::URL_MIN)
                    .overflow_hidden()
                    // TextInput draws its own frame; nothing added around it.
                    .child(self.url.clone()),
            )
            .child(
                div()
                    .id("send")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::S1)
                    .h(control::MD)
                    .px(space::S4)
                    .rounded(radius::PILL)
                    .font_family(FONT_BODY)
                    .text_size(text::CONTROL)
                    .bg(if sending { t.hover() } else { t.accent })
                    .text_color(send_ink)
                    // In flight the button is inert: no pointer, no hover wash.
                    .when(!sending, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(t.accent_ramp.s400))
                            .active(|s| s.bg(t.accent_ramp.s600))
                    })
                    .child(icon_tinted("send", text::CONTROL, send_ink))
                    .child(if sending {
                        i18n::text(cx, "sending")
                    } else {
                        i18n::text(cx, "send")
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
            )
    }

    /// One pill in a card's tab row: a wash when selected, plain text when not.
    /// Quieter than `seg_option`, because the row is navigation and the one filled
    /// thing above it is the method.
    fn pill(t: Theme, active: bool) -> gpui::Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S1)
            .h(control::SM)
            .px(space::S3)
            .rounded(radius::PILL)
            .text_size(text::SMALL)
            .cursor_pointer()
            .when(active, |d| {
                d.bg(t.accent_wash_strong()).text_color(t.accent_ramp.s700)
            })
            .when(!active, |d| {
                d.text_color(t.text_muted())
                    .hover(|s| s.bg(t.hover()).text_color(t.text))
            })
    }

    fn request_editor(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = |editor: &Entity<Editor>| {
            let lines = editor.read(cx).text().lines().map(str::trim);
            lines
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .count()
        };
        let raw = format!("{} · {}", i18n::text(cx, "raw"), self.origin.file);
        let tabs = [
            (Tab::Body, "tab-body", i18n::text(cx, "body"), 0),
            (
                Tab::Headers,
                "tab-headers",
                i18n::text(cx, "headers"),
                count(&self.headers),
            ),
            (Tab::Auth, "tab-auth", i18n::text(cx, "auth"), 0),
            (
                Tab::Params,
                "tab-params",
                i18n::text(cx, "params"),
                count(&self.params),
            ),
            (Tab::Raw, "tab-raw", raw, 0),
        ]
        .map(|(tab, id, label, n)| {
            Self::pill(t, self.tab == tab)
                .id(id)
                .child(label)
                .when(n > 0, |d| {
                    d.child(
                        div()
                            .text_size(text::TINY)
                            .text_color(t.text_meta())
                            .child(SharedString::from(n.to_string())),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    this.refresh_raw(cx);
                    cx.notify();
                }))
        });

        let on_body = self.tab == Tab::Body;
        let json = matches!(self.request.body, Body::Json(_));
        let kind = Self::pill(t, false)
            .id("body-kind")
            .child(i18n::text(cx, body_label(&self.request.body)))
            .child(icon_tinted("chevron_down", text::TINY, t.text_muted()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.picking_body = !this.picking_body;
                cx.notify();
            }));
        let beautify = Button::new("beautify", i18n::text(cx, "beautify"))
            .tone(Tone::Ghost)
            .size(Size::Sm)
            .render(t, cx.listener(|this, _, _, cx| this.beautify(cx)));

        let kinds = (on_body && self.picking_body).then(|| {
            let current = body_label(&self.request.body);
            let kinds = BODY_KINDS.map(|(label, make)| {
                Self::pill(t, current == label)
                    .id(label)
                    .child(i18n::text(cx, label))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_body(make(), cx)))
            });
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap(space::S1)
                .children(kinds)
        });

        // Only the selected editor is mounted, so the others keep their state but
        // cost no layout.
        let editor = match self.tab {
            Tab::Body => self.body.clone().into_any_element(),
            Tab::Headers => self.headers.clone().into_any_element(),
            Tab::Auth => self.auth.clone().into_any_element(),
            Tab::Params => self.params.clone().into_any_element(),
            Tab::Raw => self.raw.clone().into_any_element(),
        };
        card(t)
            .flex_1()
            // A floor, not a height: the request and response cards share what
            // is left after the toolbar, and on a short window they shrink
            // rather than pushing each other out of the pane.
            .min_h(size::CARD_MIN_H)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .flex_wrap()
                    .gap(space::S1)
                    .children(tabs)
                    .child(div().flex_1())
                    .when(on_body, |d| d.child(kind).when(json, |d| d.child(beautify))),
            )
            .children(kinds)
            .when_some(self.body_error.clone().filter(|_| on_body), |d, why| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(text::SMALL)
                        .text_color(t.danger())
                        .child(i18n::text_args(cx, "not-json", &[("why", &why)])),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(editor),
            )
    }

    /// `.tag` — a pill with a tint of its own ink, for the status code or the
    /// failure marker.
    fn badge(ink: Rgba, icon: Option<&'static str>, label: SharedString) -> gpui::Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S1)
            .px(space::S2)
            .py(space::S1)
            .rounded(radius::PILL)
            .bg(alpha(ink, 0.16))
            .font_family(FONT_BODY)
            .text_size(text::TINY)
            .text_color(ink)
            .when_some(icon, |d, name| d.child(icon_tinted(name, text::TINY, ink)))
            .child(label)
    }

    fn response_header(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut row = div()
            .flex()
            .items_center()
            // Status, timing and size are separate chips: they may wrap onto a
            // second line rather than run out of the card.
            .flex_wrap()
            .gap(space::S3)
            .child(label_h6(t, i18n::text(cx, "response")));
        match &self.response {
            None => {
                let note = if self.sending {
                    i18n::text(cx, "sending-lower")
                } else {
                    i18n::text(cx, "no-request-sent")
                };
                row = row
                    .child(icon_tinted("clock", text::TINY, t.text_meta()))
                    .child(
                        div()
                            .text_size(text::SMALL)
                            .text_color(t.text_meta())
                            .child(note),
                    );
            }
            Some(Err(_)) => {
                row = row.child(Self::badge(
                    t.danger(),
                    Some("alert"),
                    i18n::text(cx, "send-error").into(),
                ));
            }
            Some(Ok(res)) => {
                let ink = status_color(t, res.status);
                row = row
                    .child(Self::badge(
                        ink,
                        None,
                        format!("{} {}", res.status, res.status_text).into(),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S3)
                            // Timing and size are digits: mono so they do not
                            // jitter as they change.
                            .font_family(FONT_MONO)
                            .text_size(text::TINY)
                            .text_color(t.text_meta())
                            .child(SharedString::from(format!("{} ms", res.duration_ms)))
                            .child(SharedString::from(human_size(res.size_bytes))),
                    )
                    .child(div().flex_1())
                    .children(self.response_tabs(t, cx))
                    .child(IconButton::new("copy-response", "copy").render(
                        t,
                        cx.listener(|this, _, _, cx| {
                            let shown = this.response_view.read(cx).text().to_string();
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(shown));
                        }),
                    ));
            }
        }
        row
    }

    fn response_tabs(&self, t: Theme, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let passed = self.checks.iter().filter(|c| c.passed).count();
        let mut tabs = vec![
            (
                ResponseTab::Pretty,
                "response-pretty",
                i18n::text(cx, "pretty"),
            ),
            (ResponseTab::Raw, "response-raw", i18n::text(cx, "raw")),
            (
                ResponseTab::Headers,
                "response-headers",
                i18n::text(cx, "headers"),
            ),
        ];
        if !self.checks.is_empty() {
            let label = format!(
                "{} {passed}/{}",
                i18n::text(cx, "checks"),
                self.checks.len()
            );
            tabs.push((ResponseTab::Checks, "response-checks", label));
        }
        tabs.into_iter()
            .map(|(tab, id, label)| {
                let failing = tab == ResponseTab::Checks && passed < self.checks.len();
                Self::pill(t, self.response_tab == tab)
                    .id(id)
                    .when(failing, |d| d.text_color(t.danger()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.response_tab = tab;
                        this.show_response(cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn response_section(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        card(t)
            .flex_1()
            .min_h(size::CARD_MIN_H)
            .child(self.response_header(t, cx))
            .when_some(self.note.clone(), |d, note| {
                d.child(
                    div()
                        .flex_none()
                        .truncate()
                        .text_size(text::SMALL)
                        .text_color(t.text_meta())
                        .child(note),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    // Alignment carries meaning in a response body.
                    .font_family(FONT_MONO)
                    .child(self.response_view.clone()),
            )
    }
}

/// `h6` as the system defines it, without `section_label`'s sidebar padding —
/// these labels sit inline inside a card that already has its own.
fn label_h6(t: Theme, label: impl Into<SharedString>) -> gpui::Div {
    let label = label.into();
    div()
        .flex_none()
        .font_family(FONT_HEADING)
        .text_size(text::H6)
        .text_color(t.text_muted())
        .child(label)
}

// ------------------------------------------------------------------ text <-> model

fn render_headers(req: &Request) -> String {
    req.headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One `name=value` per line, plus whatever was typed behind a `?` in the URL box:
/// pasting a whole URL is how most requests start.
fn apply_params(req: &mut Request, url: &str, params: &str, format: Format) {
    let (base, typed) = url.split_once('?').unwrap_or((url, ""));
    let listed = params
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    let items: Vec<&str> = typed
        .split('&')
        .filter(|s| !s.is_empty())
        .chain(listed)
        .collect();
    httpfile::set_query_items(req, items.iter().copied());
    req.url = base.to_string();
    if format == Format::Bru {
        let enabled: Vec<&str> = items.into_iter().filter(|i| !i.starts_with('~')).collect();
        if !enabled.is_empty() {
            req.url = format!("{base}?{}", enabled.join("&"));
        }
    }
}

/// Make the files a request uploads relative to its own file.
fn resolve_paths(req: &mut Request, base: &std::path::Path) {
    let resolve = |path: &mut String| {
        // A path that starts with a variable may well turn out absolute.
        if !path.is_empty() && !path.starts_with("{{") {
            *path = base.join(&*path).to_string_lossy().into_owned();
        }
    };
    match &mut req.body {
        Body::File { path, .. } => resolve(path),
        Body::MultipartForm(fields) => fields
            .iter_mut()
            .filter_map(|f| f.file_path.as_mut())
            .for_each(resolve),
        _ => {}
    }
}

/// `Name: value` per line. `#` comments and blank lines are ignored.
fn parse_headers(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once(':') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn render_body(req: &Request) -> String {
    match &req.body {
        Body::None => String::new(),
        Body::Json(s) | Body::Text(s) | Body::Xml(s) | Body::Sparql(s) => s.clone(),
        Body::GraphQl { query, variables } => format!("{query}\n\n---variables---\n{variables}"),
        Body::Form(f) => f
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n"),
        Body::MultipartForm(f) => f
            .iter()
            .map(|m| match &m.file_path {
                Some(p) => format!("{}=@{p}", m.name),
                None => format!("{}={}", m.name, m.value),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Body::File { path, .. } => format!("< {path}"),
    }
}

/// Write the edited text back into the body, preserving its variant.
fn apply_body(req: &mut Request, text: &str) {
    req.body = match &req.body {
        Body::None if text.trim().is_empty() => Body::None,
        // A body typed into an empty request is treated as text; choosing JSON
        // for it would guess at a Content-Type the user did not ask for.
        Body::None => Body::Text(text.to_string()),
        Body::Json(_) => Body::Json(text.to_string()),
        Body::Text(_) => Body::Text(text.to_string()),
        Body::Xml(_) => Body::Xml(text.to_string()),
        Body::Sparql(_) => Body::Sparql(text.to_string()),
        Body::GraphQl { .. } => match text.split_once("\n\n---variables---\n") {
            Some((q, v)) => Body::GraphQl {
                query: q.to_string(),
                variables: v.trim().to_string(),
            },
            None => Body::GraphQl {
                query: text.to_string(),
                variables: String::new(),
            },
        },
        Body::Form(_) => Body::Form(parse_kv_lines(text)),
        Body::MultipartForm(_) => Body::MultipartForm(
            parse_kv_lines(text)
                .into_iter()
                .map(|(name, value)| match value.strip_prefix('@') {
                    Some(path) => MultipartField {
                        name,
                        value: String::new(),
                        file_path: Some(path.to_string()),
                        content_type: None,
                    },
                    None => MultipartField {
                        name,
                        value,
                        file_path: None,
                        content_type: None,
                    },
                })
                .collect(),
        ),
        Body::File { content_type, .. } => Body::File {
            path: text.trim().trim_start_matches('<').trim().to_string(),
            content_type: content_type.clone(),
        },
    };
}

fn parse_kv_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            l.split_once('=')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

fn response_headers(res: &Response) -> String {
    res.headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The body re-indented when it is JSON, and as it came when it is not.
fn pretty_body(res: &Response) -> (String, Syntax) {
    let body = String::from_utf8_lossy(&res.body);
    match pretty::json(&body) {
        Ok(json) => (json, Syntax::Json),
        Err(_) => (body.into_owned(), Syntax::None),
    }
}

fn render_checks(checks: &[exec::AssertResult]) -> String {
    checks
        .iter()
        .map(|c| match c.passed {
            true => format!("✓ {}", c.expr),
            false => format!("✗ {}\n    {}", c.expr, c.detail),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_size(bytes: usize) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

impl Render for RequestPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::theme(cx);
        div()
            .flex()
            .flex_col()
            .gap(space::S4)
            .size_full()
            .p(space::S4)
            .bg(t.bg)
            .font_family(FONT_BODY)
            .text_size(text::BODY)
            .line_height(text::BODY_LINE)
            .text_color(t.text)
            .overflow_hidden()
            .child(div().flex().flex_none().child(self.name.clone()))
            .child(self.toolbar(t, cx))
            .when(self.picking_method, |d| d.child(self.method_picker(t, cx)))
            .child(self.request_editor(t, cx))
            .child(self.response_section(t, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req_with(body: Body) -> Request {
        Request {
            body,
            ..Default::default()
        }
    }

    #[test]
    fn headers_round_trip_through_the_editor_text() {
        let r = Request {
            headers: vec![
                ("Accept".into(), "application/json".into()),
                ("X-Trace".into(), "abc".into()),
            ],
            query: vec![("page".into(), "1".into())],
            ..Default::default()
        };
        let text = render_headers(&r);
        assert_eq!(parse_headers(&text), r.headers);
    }

    #[test]
    fn header_editing_tolerates_junk_lines() {
        let parsed = parse_headers("Accept: a\n\n# note\nnocolon\n  X-Pad : b \n");
        assert_eq!(
            parsed,
            [
                ("Accept".to_string(), "a".to_string()),
                ("X-Pad".to_string(), "b".to_string())
            ]
        );
    }

    #[test]
    fn body_editing_preserves_the_variant() {
        for original in [
            Body::Json("{}".into()),
            Body::Text("x".into()),
            Body::Xml("<a/>".into()),
            Body::Sparql("SELECT".into()),
        ] {
            let mut r = req_with(original.clone());
            apply_body(&mut r, "edited");
            assert_eq!(
                std::mem::discriminant(&r.body),
                std::mem::discriminant(&original),
                "variant changed for {original:?}"
            );
        }
    }

    #[test]
    fn graphql_body_splits_query_from_variables() {
        let r = req_with(Body::GraphQl {
            query: "query { me }".into(),
            variables: "{\"a\":1}".into(),
        });
        let text = render_body(&r);
        let mut back = r.clone();
        apply_body(&mut back, &text);
        assert_eq!(back.body, r.body);

        // Without the separator everything is the query, not a parse error.
        let mut back = r.clone();
        apply_body(&mut back, "query { only }");
        assert_eq!(
            back.body,
            Body::GraphQl {
                query: "query { only }".into(),
                variables: String::new()
            }
        );
    }

    #[test]
    fn form_and_multipart_bodies_round_trip() {
        let form = req_with(Body::Form(vec![
            ("a".into(), "1".into()),
            ("b".into(), "2".into()),
        ]));
        let mut back = form.clone();
        apply_body(&mut back, &render_body(&form));
        assert_eq!(back.body, form.body);

        let multi = req_with(Body::MultipartForm(vec![
            MultipartField {
                name: "field".into(),
                value: "v".into(),
                file_path: None,
                content_type: None,
            },
            MultipartField {
                name: "upload".into(),
                value: String::new(),
                file_path: Some("./a.bin".into()),
                content_type: None,
            },
        ]));
        let mut back = multi.clone();
        apply_body(&mut back, &render_body(&multi));
        assert_eq!(back.body, multi.body);
    }

    #[test]
    fn an_empty_body_stays_empty_but_typing_creates_text() {
        let mut r = req_with(Body::None);
        apply_body(&mut r, "   ");
        assert_eq!(r.body, Body::None);
        apply_body(&mut r, "hello");
        assert_eq!(r.body, Body::Text("hello".into()));
    }

    #[test]
    fn a_file_body_is_not_clobbered_by_its_own_display_text() {
        let original = Body::File {
            path: "./p.json".into(),
            content_type: "application/json".into(),
        };
        let mut r = req_with(original.clone());
        let shown = render_body(&r);
        apply_body(&mut r, &shown);
        assert_eq!(r.body, original);
    }

    #[test]
    fn a_file_body_can_be_pointed_at_another_file() {
        let mut r = req_with(Body::File {
            path: "./a.json".into(),
            content_type: "application/json".into(),
        });
        apply_body(&mut r, "< ./b.json");
        assert!(matches!(&r.body, Body::File { path, content_type }
            if path == "./b.json" && content_type == "application/json"));
    }

    #[test]
    fn params_come_from_the_list_and_from_a_pasted_url() {
        let mut r = Request::default();
        apply_params(
            &mut r,
            "https://x.test/?a=1",
            "b=2\n# off\n~c=3\nd",
            Format::Http,
        );
        assert_eq!(r.url, "https://x.test/");
        assert_eq!(httpfile::query_items(&r), ["a=1", "b=2", "~c=3", "d"]);
        // Bruno repeats the enabled ones in the URL.
        apply_params(&mut r, "https://x.test/", "b=2\n~c=3", Format::Bru);
        assert_eq!(r.url, "https://x.test/?b=2");
        assert_eq!(r.query.len(), 2);
    }

    #[test]
    fn uploads_are_relative_to_the_file_the_request_is_in() {
        let base = std::path::Path::new("base");
        for (path, want) in [
            ("a.json", base.join("a.json").to_string_lossy().into_owned()),
            ("{{dir}}/a.json", "{{dir}}/a.json".to_string()),
        ] {
            let mut r = req_with(Body::File {
                path: path.into(),
                content_type: String::new(),
            });
            resolve_paths(&mut r, base);
            assert!(matches!(&r.body, Body::File { path, .. } if *path == want));
        }
    }

    #[test]
    fn every_body_kind_has_its_own_label() {
        let mut seen: Vec<_> = BODY_KINDS
            .iter()
            .map(|(_, make)| body_label(&make()))
            .collect();
        seen.push(body_label(&Body::Sparql(String::new())));
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), BODY_KINDS.len() + 1);
    }

    #[test]
    fn a_response_is_pretty_when_it_is_json_and_survives_binary() {
        let res = Response {
            status: 200,
            status_text: "OK".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: br#"{"b":1,"a":2}"#.to_vec(),
            duration_ms: 5,
            size_bytes: 13,
        };
        assert_eq!(response_headers(&res), "content-type: application/json");
        let (shown, syntax) = pretty_body(&res);
        assert_eq!(shown, "{\n  \"b\": 1,\n  \"a\": 2\n}");
        assert_eq!(syntax, Syntax::Json);

        let binary = Response {
            body: vec![0xff, 0x00, 0xfe],
            ..res
        };
        // Must not panic on non-UTF-8 payloads.
        let (shown, syntax) = pretty_body(&binary);
        assert!(!shown.is_empty());
        assert_eq!(syntax, Syntax::None);
    }
}
