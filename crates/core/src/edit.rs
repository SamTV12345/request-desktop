//! Changing a request the way an editor does.
//!
//! A parsed request carries more than its fields: a `.bru` file states its body and
//! auth mode a second time in `extra`, and a `.http` file has no auth at all, only
//! an `Authorization` header. Assigning `req.auth = …` therefore writes a file that
//! contradicts itself, so every change goes through here.
use crate::model::{ApiKeyPlacement, Auth, Body, Request};
use base64::Engine as _;

/// Which file format a request is written back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Http,
    Bru,
}

/// Bruno's name for a body, as in `body: json`.
fn body_mode(body: &Body) -> &'static str {
    match body {
        Body::None => "none",
        Body::Json(_) => "json",
        Body::Text(_) => "text",
        Body::Xml(_) => "xml",
        Body::Sparql(_) => "sparql",
        Body::Form(_) => "formUrlEncoded",
        Body::MultipartForm(_) => "multipartForm",
        Body::GraphQl { .. } => "graphql",
        Body::File { .. } => "file",
    }
}

fn body_blocks(mode: &str) -> &'static [&'static str] {
    match mode {
        "json" => &["block.body:json"],
        "text" => &["block.body:text"],
        "xml" => &["block.body:xml"],
        "sparql" => &["block.body:sparql"],
        "formUrlEncoded" => &["block.body:form-urlencoded"],
        "multipartForm" => &["block.body:multipart-form"],
        "graphql" => &["block.body:graphql", "block.body:graphql:vars"],
        "file" => &["block.body:file"],
        _ => &[],
    }
}

/// Bruno's name for an auth, as in `auth: bearer`.
fn auth_mode(auth: &Auth) -> &'static str {
    match auth {
        Auth::None => "none",
        Auth::Inherit => "inherit",
        Auth::Basic { .. } => "basic",
        Auth::Bearer { .. } => "bearer",
        Auth::ApiKey { .. } => "apikey",
        Auth::OAuth2(_) => "oauth2",
    }
}

fn is_content_type(name: &str) -> bool {
    name.eq_ignore_ascii_case("content-type")
}

/// Replace the body. A body of another *kind* also drops the old `Content-Type`,
/// which would otherwise announce JSON above a form.
pub fn set_body(req: &mut Request, body: Body, format: Format) {
    let changed = body_mode(&req.body) != body_mode(&body);
    req.body = body;
    if !changed {
        return;
    }
    req.headers.retain(|(k, _)| !is_content_type(k));
    if format == Format::Bru {
        let mode = body_mode(&req.body);
        req.extra.insert("http.body".into(), mode.into());
        let kind = if mode == "graphql" { "graphql" } else { "http" };
        req.extra.insert("meta.type".into(), kind.into());
        // The file kept the block of an unselected mode; it is selected now.
        for block in body_blocks(mode) {
            req.extra.remove(*block);
        }
    }
}

/// Replace the auth.
pub fn set_auth(req: &mut Request, auth: Auth, format: Format) {
    let changed = auth_mode(&req.auth) != auth_mode(&auth);
    req.auth = auth;
    if changed && format == Format::Bru {
        let mode = auth_mode(&req.auth);
        req.extra.insert("http.auth".into(), mode.into());
        req.extra.remove(&format!("auth:{mode}"));
    }
}

/// Read a `.http` request's `Authorization` header into `auth`.
///
/// Only the two spellings [`lower_auth`] can write back: `Bearer token` and the
/// JetBrains `Basic user password`. Anything else stays the header it is.
/// Returns where the header was, so it can go back to the same place.
pub fn lift_auth(req: &mut Request) -> Option<usize> {
    let at = req
        .headers
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case("authorization"))?;
    let (scheme, rest) = req.headers[at].1.trim().split_once(char::is_whitespace)?;
    let rest = rest.trim();
    let auth = if scheme.eq_ignore_ascii_case("bearer") {
        Auth::Bearer { token: rest.into() }
    } else if scheme.eq_ignore_ascii_case("basic") {
        let (user, password) = rest.split_once(char::is_whitespace)?;
        let password = password.trim();
        if password.contains(char::is_whitespace) {
            return None;
        }
        Auth::Basic {
            username: user.into(),
            password: password.into(),
        }
    } else {
        return None;
    };
    req.headers.remove(at);
    req.auth = auth;
    Some(at)
}

/// Write `auth` as what a `.http` file has for it: a header, or a query parameter.
pub fn lower_auth(req: &mut Request, at: Option<usize>) {
    let header = match std::mem::take(&mut req.auth) {
        Auth::None | Auth::Inherit => return,
        Auth::Bearer { token } => ("Authorization".to_string(), format!("Bearer {token}")),
        Auth::Basic { username, password } => {
            // Two words is all the format has room for; the encoded form is always
            // legal, just not readable.
            let plain = |s: &str| !s.is_empty() && !s.contains(char::is_whitespace);
            let value = if plain(&username) && plain(&password) {
                format!("{username} {password}")
            } else {
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
            };
            ("Authorization".to_string(), format!("Basic {value}"))
        }
        Auth::ApiKey {
            key,
            value,
            placement: ApiKeyPlacement::Header,
        } => (key, value),
        Auth::ApiKey { key, value, .. } => {
            req.query.push((key, value));
            return;
        }
        // Not offered for `.http`; put it back rather than lose it.
        other @ Auth::OAuth2(_) => {
            req.auth = other;
            return;
        }
    };
    let at = at.unwrap_or(req.headers.len()).min(req.headers.len());
    req.headers.insert(at, header);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bru, httpfile};

    const BRU: &str = "meta {\n  name: a\n  type: http\n  seq: 1\n}\n\npost {\n  url: https://x.test\n  body: json\n  auth: none\n}\n\nauth:basic {\n  username: old\n  password: old\n}\n\nbody:json {\n  {}\n}\n\nbody:text {\n  old text\n}\n";

    #[test]
    fn a_changed_bru_body_and_auth_come_back_from_the_file() {
        let mut r = bru::parse(BRU).unwrap();
        r.headers
            .push(("Content-Type".into(), "application/json".into()));
        set_body(&mut r, Body::Text("new".into()), Format::Bru);
        let auth = Auth::Basic {
            username: "u".into(),
            password: "p".into(),
        };
        set_auth(&mut r, auth.clone(), Format::Bru);
        let text = bru::serialize(&r);
        assert_eq!(text.matches("body:text").count(), 1, "{text}");
        assert_eq!(text.matches("auth:basic").count(), 1, "{text}");
        let back = bru::parse(&text).unwrap();
        assert_eq!(back.body, Body::Text("new".into()));
        assert_eq!(back.auth, auth);
        assert!(back.headers.is_empty());
    }

    #[test]
    fn editing_without_changing_the_kind_leaves_the_rest_alone() {
        let mut r = bru::parse(BRU).unwrap();
        let extra = r.extra.clone();
        r.headers
            .push(("Content-Type".into(), "application/ld+json".into()));
        set_body(&mut r, Body::Json("[]".into()), Format::Bru);
        assert_eq!(r.extra, extra);
        assert_eq!(r.headers.len(), 1);
    }

    #[test]
    fn an_http_authorization_header_goes_there_and_back() {
        for value in ["Bearer {{token}}", "Basic user {{password}}"] {
            let src = format!("GET https://x.test/\nA: 1\nAuthorization: {value}\nB: 2\n");
            let before = httpfile::parse(&src).unwrap().remove(0);
            let mut r = before.clone();
            let at = lift_auth(&mut r);
            assert_ne!(r.auth, Auth::None);
            assert_eq!(r.headers.len(), 2);
            lower_auth(&mut r, at);
            assert_eq!(r, before);
        }
    }

    #[test]
    fn a_header_that_cannot_be_written_back_is_not_lifted() {
        for value in ["Basic dTpw", "Digest a b", "opaque", "Basic a b c"] {
            let src = format!("GET https://x.test/\nAuthorization: {value}\n");
            let mut r = httpfile::parse(&src).unwrap().remove(0);
            assert_eq!(lift_auth(&mut r), None);
            assert_eq!(r.headers[0].1, value);
        }
    }

    #[test]
    fn basic_with_a_space_is_encoded_and_an_api_key_can_be_a_parameter() {
        let mut r = Request {
            auth: Auth::Basic {
                username: "a b".into(),
                password: "c".into(),
            },
            ..Default::default()
        };
        lower_auth(&mut r, Some(9));
        assert_eq!(r.headers[0].1, "Basic YSBiOmM=");
        r.auth = Auth::ApiKey {
            key: "k".into(),
            value: "v".into(),
            placement: ApiKeyPlacement::Query,
        };
        lower_auth(&mut r, None);
        assert_eq!(r.query, [("k".to_string(), "v".to_string())]);
    }
}
