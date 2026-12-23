//! `basic-auth-generator`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool};
use anyhow::{Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub(crate) fn run_basic_auth(a: &Args) -> Result<String> {
    // RFC 7617: the first colon ends the name, so such a header would log in as
    // somebody else with a different password.
    if s(a, "username", "").contains(':') {
        bail!("a username cannot contain a colon in basic authentication");
    }
    let credentials = format!("{}:{}", s(a, "username", ""), s(a, "password", ""));
    Ok(format!(
        "Authorization: Basic {}",
        STANDARD.encode(credentials)
    ))
}

pub static TOOL: Tool = Tool {
    id: "basic-auth-generator",
    name: "Basic auth generator",
    description: "Build a base64 basic authentication header from a user and password.",
    category: Category::Crypto,
    keywords: &["basic", "auth", "authorization", "header", "base64", "http"],
    fields: &[
        Field::text("username", "Username"),
        Field::text("password", "Password"),
    ],
    kind: Kind::Pure,
    run: run_basic_auth,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    #[test]
    fn a_colon_in_the_name_is_refused() {
        assert!(run_basic_auth(&args(&[("username", "a:b")])).is_err());
        let out = run_basic_auth(&args(&[("username", "a"), ("password", "b:c")])).unwrap();
        assert_eq!(out, "Authorization: Basic YTpiOmM=");
    }
}
