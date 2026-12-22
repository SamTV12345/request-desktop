//! The Auth tab: which scheme, and one input per thing the scheme needs.
//!
//! Every scheme's inputs exist from the start, so trying another scheme and coming
//! back does not empty the first one.
use crate::i18n;
use gpui::{Context, Entity, IntoElement, ParentElement, SharedString, Styled, div, prelude::*};
use rp_core::edit::Format;
use rp_core::{ApiKeyPlacement, Auth, OAuth2};
use rp_ui::button::{seg_option, seg_track};
use rp_ui::input::TextInput;
use rp_ui::theme::Theme;
use rp_ui::tokens::{size, space, text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    None,
    Inherit,
    Basic,
    Bearer,
    ApiKey,
    OAuth2,
}

impl Scheme {
    fn of(auth: &Auth) -> Self {
        match auth {
            Auth::None => Self::None,
            Auth::Inherit => Self::Inherit,
            Auth::Basic { .. } => Self::Basic,
            Auth::Bearer { .. } => Self::Bearer,
            Auth::ApiKey { .. } => Self::ApiKey,
            Auth::OAuth2(_) => Self::OAuth2,
        }
    }

    /// The schemes a file format can hold. A `.http` file has headers and nothing
    /// else, so there is no collection to inherit from and no place for OAuth2.
    fn offered(format: Format) -> &'static [Self] {
        match format {
            Format::Http => &[Self::None, Self::Basic, Self::Bearer, Self::ApiKey],
            Format::Bru => &[
                Self::None,
                Self::Inherit,
                Self::Basic,
                Self::Bearer,
                Self::ApiKey,
                Self::OAuth2,
            ],
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::None => "auth-none",
            Self::Inherit => "auth-inherit",
            Self::Basic => "auth-basic",
            Self::Bearer => "auth-bearer",
            Self::ApiKey => "auth-apikey",
            Self::OAuth2 => "auth-oauth2",
        }
    }

    /// Which of [`FIELDS`] belong to the scheme.
    fn fields(self) -> std::ops::Range<usize> {
        match self {
            Self::None | Self::Inherit => 0..0,
            Self::Basic => 0..2,
            Self::Bearer => 2..3,
            Self::ApiKey => 3..5,
            Self::OAuth2 => 5..12,
        }
    }
}

const FIELDS: [&str; 12] = [
    "user-name",
    "password",
    "token",
    "auth-key",
    "auth-value",
    "oauth-grant",
    "oauth-token-url",
    "oauth-auth-url",
    "oauth-client-id",
    "oauth-client-secret",
    "oauth-scope",
    "oauth-callback",
];

/// The twelve values `auth` puts into [`FIELDS`].
fn values(auth: &Auth) -> [&str; 12] {
    let mut out = [""; 12];
    match auth {
        Auth::None | Auth::Inherit => {}
        Auth::Basic { username, password } => {
            out[0] = username;
            out[1] = password;
        }
        Auth::Bearer { token } => out[2] = token,
        Auth::ApiKey { key, value, .. } => {
            out[3] = key;
            out[4] = value;
        }
        Auth::OAuth2(o) => {
            out[5] = &o.grant_type;
            out[6] = &o.access_token_url;
            out[7] = &o.authorization_url;
            out[8] = &o.client_id;
            out[9] = &o.client_secret;
            out[10] = &o.scope;
            out[11] = &o.callback_url;
        }
    }
    out
}

/// The inverse of [`values`].
fn auth_of(scheme: Scheme, placement: ApiKeyPlacement, v: [String; 12]) -> Auth {
    let [
        username,
        password,
        token,
        key,
        value,
        grant,
        token_url,
        auth_url,
        id,
        secret,
        scope,
        callback,
    ] = v;
    match scheme {
        Scheme::None => Auth::None,
        Scheme::Inherit => Auth::Inherit,
        Scheme::Basic => Auth::Basic { username, password },
        Scheme::Bearer => Auth::Bearer { token },
        Scheme::ApiKey => Auth::ApiKey {
            key,
            value,
            placement,
        },
        Scheme::OAuth2 => Auth::OAuth2(Box::new(OAuth2 {
            grant_type: grant,
            access_token_url: token_url,
            authorization_url: auth_url,
            client_id: id,
            client_secret: secret,
            scope,
            callback_url: callback,
        })),
    }
}

pub struct AuthForm {
    format: Format,
    scheme: Scheme,
    placement: ApiKeyPlacement,
    inputs: [Entity<TextInput>; 12],
}

impl AuthForm {
    pub fn new(auth: &Auth, format: Format, cx: &mut Context<Self>) -> Self {
        let values = values(auth);
        let inputs = std::array::from_fn(|i| {
            let value = match values[i] {
                // The one grant that works without a browser.
                "" if FIELDS[i] == "oauth-grant" => "client_credentials",
                v => v,
            }
            .to_string();
            let input = cx.new(|cx| {
                let mut input = TextInput::new(cx, "").highlight_vars();
                input.set_text(value, cx);
                input
            });
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        });
        Self {
            format,
            scheme: Scheme::of(auth),
            placement: match auth {
                Auth::ApiKey { placement, .. } => *placement,
                _ => ApiKeyPlacement::Header,
            },
            inputs,
        }
    }

    pub fn auth(&self, cx: &gpui::App) -> Auth {
        let values = std::array::from_fn(|i| self.inputs[i].read(cx).text().to_string());
        auth_of(self.scheme, self.placement, values)
    }

    pub fn view(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let schemes = Scheme::offered(self.format).iter().map(|&scheme| {
            seg_option(t, self.scheme == scheme)
                .id(scheme.label())
                .child(i18n::text(cx, scheme.label()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.scheme = scheme;
                    cx.notify();
                }))
        });
        let schemes = seg_track(t).children(schemes.collect::<Vec<_>>());

        let fields = self.scheme.fields().map(|i| {
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .flex_basis(size::GRID_CELL)
                .flex_grow_1()
                .min_w(size::GRID_CELL_MIN)
                .child(
                    div()
                        .text_size(text::LABEL)
                        .text_color(t.text_label())
                        .child(i18n::text(cx, FIELDS[i])),
                )
                .child(self.inputs[i].clone())
        });
        let fields: Vec<_> = fields.collect();

        let placement = (self.scheme == Scheme::ApiKey).then(|| {
            let options = [
                ("auth-in-header", ApiKeyPlacement::Header),
                ("auth-in-query", ApiKeyPlacement::Query),
            ]
            .map(|(key, placement)| {
                seg_option(t, self.placement == placement)
                    .id(key)
                    .child(i18n::text(cx, key))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.placement = placement;
                        cx.notify();
                    }))
            });
            div().flex().child(seg_track(t).children(options))
        });
        let hint = match self.scheme {
            Scheme::None => Some("auth-none-hint"),
            Scheme::Inherit => Some("auth-inherit-hint"),
            _ => None,
        }
        .map(|key| {
            div()
                .text_size(text::SMALL)
                .text_color(t.text_meta())
                .child(SharedString::from(i18n::text(cx, key)))
        });

        div()
            .id("auth-form")
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .gap(space::S3)
            .overflow_y_scroll()
            .child(div().flex().flex_none().child(schemes))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_x(space::S4)
                    .gap_y(space::S3)
                    .children(fields),
            )
            .children(placement)
            .children(hint)
    }
}

impl Render for AuthForm {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.view(rp_ui::theme::theme(cx), cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scheme_goes_through_the_form_unchanged() {
        let s = String::from;
        for auth in [
            Auth::None,
            Auth::Inherit,
            Auth::Basic {
                username: s("u"),
                password: s("p"),
            },
            Auth::Bearer { token: s("t") },
            Auth::ApiKey {
                key: s("k"),
                value: s("v"),
                placement: ApiKeyPlacement::Query,
            },
            Auth::OAuth2(Box::new(OAuth2 {
                grant_type: s("1"),
                access_token_url: s("2"),
                authorization_url: s("3"),
                client_id: s("4"),
                client_secret: s("5"),
                scope: s("6"),
                callback_url: s("7"),
            })),
        ] {
            let back = auth_of(
                Scheme::of(&auth),
                ApiKeyPlacement::Query,
                values(&auth).map(str::to_string),
            );
            assert_eq!(back, auth);
        }
    }

    #[test]
    fn an_http_file_is_only_offered_what_it_can_store() {
        let http = Scheme::offered(Format::Http);
        assert!(!http.contains(&Scheme::Inherit) && !http.contains(&Scheme::OAuth2));
    }
}
