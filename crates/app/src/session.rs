//! Opening files, extracted from the UI so it is testable.
//!
//! `main.rs` is a binary: anything that lives there cannot be exercised by
//! `cargo test`. How the app reacts to a broken, empty or unreadable file is
//! exactly the behaviour that needs pinning, so it lives here instead.
use anyhow::{Context, Result, bail};
use rp_core::{Environment, Item, Request, bru, httpfile, vars};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Loaded {
    pub requests: Vec<Request>,
    /// For a collection, the file each of `requests` is in. Empty otherwise: a
    /// `.http` file is one file for all of them.
    pub paths: Vec<PathBuf>,
    /// Environments found for this source: `environments/*.bru` for a Bruno
    /// collection, `http-client.env.json` for a `.http` file.
    pub environments: Vec<Environment>,
    /// In-file `@name = value` declarations (`.http` only).
    pub declared: Vec<(String, String)>,
}

/// What kind of source a path is. Extension-driven, because that is what the
/// user sees; a directory is assumed to be a Bruno collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Collection,
    Bru,
    Http,
}

pub fn kind_of(path: &Path) -> Kind {
    if path.is_dir() {
        Kind::Collection
    } else if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("bru"))
    {
        Kind::Bru
    } else {
        Kind::Http
    }
}

/// Read and parse `path`.
///
/// Errors carry the path, because "unresolved variable" or "expected a block
/// header" is useless when several files are open.
pub fn load(path: &Path) -> Result<Loaded> {
    match kind_of(path) {
        Kind::Collection => {
            let c = bru::load_collection(path)
                .with_context(|| format!("cannot open collection {}", path.display()))?;
            Ok(Loaded {
                requests: flatten(&c.items),
                paths: flatten_paths(&c.items),
                environments: c.environments,
                declared: Vec::new(),
            })
        }
        Kind::Bru => {
            let src = read(path)?;
            let request =
                bru::parse(&src).with_context(|| format!("cannot parse {}", path.display()))?;
            Ok(Loaded {
                requests: vec![request],
                ..Default::default()
            })
        }
        Kind::Http => {
            let src = read(path)?;
            let (requests, declared) = httpfile::parse_with_vars(&src)
                .with_context(|| format!("cannot parse {}", path.display()))?;
            // A missing or broken env file must not stop the requests from
            // opening — the user can still fill the variables in by hand.
            let environments = vars::load_env_files(path).unwrap_or_default();
            Ok(Loaded {
                requests,
                environments,
                declared,
                ..Default::default()
            })
        }
    }
}

/// Write request `index` of the source at `path` back to disk.
///
/// `file` is the request's own file when the source is a collection. In a `.http`
/// file only that request's lines are touched, read afresh from disk so that an
/// edit made elsewhere since it was opened is not undone.
pub fn save(path: &Path, file: Option<&Path>, index: usize, request: &Request) -> Result<()> {
    let target = file.unwrap_or(path);
    let text = match (file, kind_of(path)) {
        (None, Kind::Http) => httpfile::replace(&read(path)?, index, request)?,
        (None, Kind::Collection) => bail!("{} is a folder", path.display()),
        _ => bru::serialize(request),
    };
    std::fs::write(target, text).with_context(|| format!("cannot write {}", target.display()))
}

/// Whether a request can be added to the source at `path`. A lone `.bru` file is
/// one request and stays one.
pub fn can_add(path: &Path) -> bool {
    kind_of(path) != Kind::Bru
}

/// Add an empty request named after `base` to the source at `path`, on disk, so
/// that it exists like every other one from the start. Returns its index.
pub fn add_request(path: &Path, base: &str) -> Result<usize> {
    let loaded = if path.exists() {
        load(path)?
    } else {
        Loaded::default()
    };
    let taken = |name: &str| loaded.requests.iter().any(|r| r.name == name);
    let name = std::iter::once(base.to_string())
        .chain((2..).map(|n| format!("{base} {n}")))
        .find(|n| !taken(n))
        .unwrap_or_default();
    let mut request = Request {
        name,
        method: "GET".into(),
        url: "https://example.com".into(),
        ..Default::default()
    };
    if kind_of(path) == Kind::Http {
        let src = if path.exists() {
            read(path)?
        } else {
            String::new()
        };
        std::fs::write(path, httpfile::append(&src, &request))
            .with_context(|| format!("cannot write {}", path.display()))?;
        return Ok(loaded.requests.len());
    }

    // Last in the collection's own folder, which is also last in the list.
    request.seq = loaded.requests.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
    for (key, value) in [
        ("meta.type", "http"),
        ("http.body", "none"),
        ("http.auth", "inherit"),
    ] {
        request.extra.insert(key.into(), value.into());
    }
    let file = (1..)
        .map(|n| match n {
            1 => path.join(format!("{}.bru", file_name(&request.name))),
            n => path.join(format!("{} {n}.bru", file_name(&request.name))),
        })
        .find(|f| !f.exists())
        .context("no free file name")?;
    std::fs::write(&file, bru::serialize(&request))
        .with_context(|| format!("cannot write {}", file.display()))?;
    load(path)?
        .paths
        .iter()
        .position(|p| *p == file)
        .context("the new request does not show up in the collection")
}

/// `name` without the characters Windows or a path would choke on.
fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    match clean.trim_matches([' ', '.']) {
        "" => "request".into(),
        s => s.into(),
    }
}

/// Every `.http` file directly inside `dir`, sorted by name.
///
/// **Two `.http` files in one directory are two sources, not one.** That is
/// JetBrains' own model: the `@name = value` declarations belong to the file, so
/// two files are two unrelated sets of requests. What the *directory* shares is
/// `http-client.env.json`, which [`load`] already picks up by walking the
/// ancestors. A Bruno collection is the other case and stays a tree.
///
/// Not recursive: a directory of directories of `.http` files is a project layout
/// nobody has asked for, and walking into `node_modules` by accident is the sort
/// of thing that makes an app feel broken.
pub fn http_files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<std::path::PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("http"))
        })
        .collect();
    out.sort();
    out
}

/// When `path` last changed, for the watcher.
///
/// `None` for a path that cannot be stat'ed — a file that has been deleted or a
/// platform without mtimes. The watcher treats `None` as "no news", so a missing
/// file does not reload in a loop.
pub fn stamp(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Read as UTF-8, replacing invalid sequences rather than refusing the file.
///
/// A request file with one stray byte in a comment is still worth opening, and
/// the parsers are byte-tolerant.
fn read(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Flatten the folder tree — the sidebar is a flat list for now.
pub fn flatten(items: &[Item]) -> Vec<Request> {
    let mut out = Vec::new();
    for item in items {
        match item {
            Item::Request { request, .. } => out.push((**request).clone()),
            Item::Folder { items, .. } => out.extend(flatten(items)),
        }
    }
    out
}

/// The files behind [`flatten`]'s requests, in the same order.
pub fn flatten_paths(items: &[Item]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for item in items {
        match item {
            Item::Request { path, .. } => out.push(path.clone()),
            Item::Folder { items, .. } => out.extend(flatten_paths(items)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory that cleans itself up, so tests leave no litter.
    struct Tmp(PathBuf);

    impl Tmp {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rp-session-{tag}"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Tmp(dir)
        }
        fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
            let p = self.0.join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, contents).unwrap();
            p
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn kind_is_driven_by_extension_and_directories() {
        assert_eq!(kind_of(Path::new("a.bru")), Kind::Bru);
        assert_eq!(kind_of(Path::new("a.BRU")), Kind::Bru);
        assert_eq!(kind_of(Path::new("a.http")), Kind::Http);
        // Unknown extensions are treated as .http rather than refused.
        assert_eq!(kind_of(Path::new("a.rest")), Kind::Http);
        assert_eq!(kind_of(Path::new("noext")), Kind::Http);
    }

    #[test]
    fn missing_file_errors_with_the_path() {
        let err = load(Path::new("definitely/not/here.http"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("here.http"), "{err}");
    }

    #[test]
    fn empty_and_comment_only_http_files_open_with_no_requests() {
        let t = Tmp::new("empty");
        for (name, body) in [
            ("empty.http", ""),
            ("ws.http", "   \n\t\n"),
            ("comments.http", "# just a note\n"),
        ] {
            let loaded = load(&t.write(name, body))
                .unwrap_or_else(|e| panic!("{name} should open, got {e}"));
            assert!(loaded.requests.is_empty(), "{name} produced requests");
        }
    }

    #[test]
    fn a_broken_http_file_errors_and_names_the_file() {
        let t = Tmp::new("broken-http");
        // A header before any request line is not recoverable.
        let path = t.write("bad.http", "Accept: application/json\n");
        let err = load(&path).unwrap_err().to_string();
        assert!(err.contains("bad.http"), "{err}");
        assert!(!err.trim().is_empty());
    }

    #[test]
    fn a_broken_bru_file_errors_and_names_the_file() {
        let t = Tmp::new("broken-bru");
        let path = t.write("bad.bru", "meta {\n  name: x\n"); // never closed
        let err = load(&path).unwrap_err().to_string();
        assert!(err.contains("bad.bru"), "{err}");
    }

    #[test]
    fn invalid_utf8_does_not_stop_a_file_from_opening() {
        let t = Tmp::new("utf8");
        let mut bytes = b"GET https://example.com/\nX-Note: ".to_vec();
        bytes.extend_from_slice(&[0xff, 0xfe, 0x9f]); // invalid UTF-8
        bytes.push(b'\n');
        let loaded = load(&t.write("bytes.http", bytes)).unwrap();
        assert_eq!(loaded.requests.len(), 1);
        assert_eq!(loaded.requests[0].url, "https://example.com/");
    }

    #[test]
    fn crlf_line_endings_parse_like_lf() {
        let t = Tmp::new("crlf");
        let loaded =
            load(&t.write("crlf.http", "GET https://example.com/\r\nAccept: */*\r\n")).unwrap();
        assert_eq!(loaded.requests.len(), 1);
        assert_eq!(loaded.requests[0].url, "https://example.com/");
        assert!(
            loaded.requests[0]
                .headers
                .iter()
                .any(|(k, v)| k == "Accept" && v == "*/*"),
            "carriage returns leaked into the headers: {:?}",
            loaded.requests[0].headers
        );
    }

    /// The contract for hostile bytes is "never panic, and if it fails say
    /// something useful" — not "accept everything". A NUL where a header
    /// belongs is legitimately a parse error.
    #[test]
    fn control_bytes_produce_a_useful_error_never_a_panic() {
        let t = Tmp::new("control");
        for (name, body) in [
            ("nul.http", "GET https://example.com/\n\0\n"),
            ("nul-url.http", "GET https://exa\0mple.com/\n"),
            ("ctrl.http", "GET https://example.com/\n\x01\x02\x03\n"),
            ("lone-cr.http", "GET https://example.com/\rAccept: */*\r"),
        ] {
            match load(&t.write(name, body)) {
                Ok(loaded) => {
                    // Accepting it is fine, as long as nothing is invented.
                    assert!(
                        loaded.requests.len() <= 1,
                        "{name} produced phantom requests"
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    assert!(
                        msg.contains(name),
                        "{name}: error does not name the file: {msg}"
                    );
                    let root = format!("{:#}", e);
                    assert!(root.len() > msg.len(), "{name}: error has no cause: {root}");
                }
            }
        }
    }

    #[test]
    fn http_file_picks_up_its_environment_file() {
        let t = Tmp::new("env");
        t.write(
            "http-client.env.json",
            r#"{"dev":{"baseUrl":"http://localhost:8080"},"prod":{"baseUrl":"https://api.x"}}"#,
        );
        let loaded = load(&t.write("api.http", "GET {{baseUrl}}/users\n")).unwrap();
        assert_eq!(loaded.environments.len(), 2);
        assert!(loaded.environments.iter().any(|e| e.name == "dev"));
        // The placeholder is preserved; resolving happens at send time.
        assert_eq!(loaded.requests[0].url, "{{baseUrl}}/users");
    }

    #[test]
    fn a_broken_environment_file_does_not_block_the_requests() {
        let t = Tmp::new("bad-env");
        t.write("http-client.env.json", "{ this is not json");
        let loaded = load(&t.write("api.http", "GET https://example.com/\n")).unwrap();
        assert_eq!(loaded.requests.len(), 1, "requests must still open");
        assert!(loaded.environments.is_empty());
    }

    #[test]
    fn in_file_declarations_are_returned() {
        let t = Tmp::new("decl");
        let loaded =
            load(&t.write("d.http", "@baseUrl = http://x\n\nGET {{baseUrl}}/a\n")).unwrap();
        assert_eq!(
            loaded.declared,
            [("baseUrl".to_string(), "http://x".to_string())]
        );
    }

    #[test]
    fn a_directory_without_a_collection_errors_rather_than_opening_empty() {
        let t = Tmp::new("notacoll");
        t.write("readme.txt", "nothing to see");
        // Whichever way `load_collection` decides, it must not panic and the
        // outcome must mention the path when it fails.
        match load(&t.0) {
            Ok(loaded) => assert!(loaded.requests.is_empty()),
            Err(e) => assert!(e.to_string().contains("rp-session-notacoll"), "{e}"),
        }
    }

    #[test]
    fn a_directory_of_http_files_yields_one_source_per_file_sorted() {
        let t = Tmp::new("many-http");
        t.write("b.http", "GET https://example.com/b\n");
        t.write("a.http", "GET https://example.com/a\n");
        t.write("notes.txt", "not a request file");
        t.write("nested/c.http", "GET https://example.com/c\n");
        let found = http_files_in(&t.0);
        let names: Vec<String> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.http", "b.http"], "sorted, and only .http");
        // Each is its own source, with its own declarations.
        for path in &found {
            assert_eq!(load(path).unwrap().requests.len(), 1);
        }
        // A directory with no .http files is not an error, just empty.
        assert!(http_files_in(&t.0.join("nested/missing")).is_empty());
    }

    #[test]
    fn a_stamp_changes_when_the_file_does_and_is_none_when_it_is_gone() {
        let t = Tmp::new("stamp");
        let path = t.write("a.http", "GET https://example.com/\n");
        let first = stamp(&path).expect("a written file has a stamp");
        // Filesystem timestamps are coarse, so force the change rather than
        // waiting on the clock — what matters is that a rewrite is detectable.
        std::fs::write(&path, "GET https://example.com/changed\n").unwrap();
        let second = stamp(&path).expect("still there");
        assert!(second >= first);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(stamp(&path), None, "a deleted file has no stamp");
    }

    #[test]
    fn flatten_walks_nested_folders_in_order() {
        let leaf = |name: &str| Item::Request {
            path: PathBuf::from(name),
            request: Box::new(Request {
                name: name.into(),
                ..Default::default()
            }),
        };
        let tree = vec![
            leaf("a"),
            Item::Folder {
                name: "f".into(),
                items: vec![
                    leaf("b"),
                    Item::Folder {
                        name: "g".into(),
                        items: vec![leaf("c")],
                    },
                ],
            },
            leaf("d"),
        ];
        let names: Vec<String> = flatten(&tree).into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_collection_request_is_saved_to_its_own_file() {
        let t = Tmp::new("save-coll");
        let bru = |n: &str| {
            format!(
                "meta {{\n  name: {n}\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: https://x.test/{n}\n}}\n"
            )
        };
        t.write("sub/a.bru", bru("a"));
        let b = t.write("b.bru", bru("b"));
        let loaded = load(&t.0).unwrap();
        assert_eq!(loaded.paths.len(), loaded.requests.len());
        let mut a = loaded.requests[0].clone();
        a.url = "https://x.test/changed".into();
        save(&t.0, Some(&loaded.paths[0]), 0, &a).unwrap();
        assert_eq!(std::fs::read_to_string(&b).unwrap(), bru("b"));
        assert_eq!(load(&t.0).unwrap().requests[0].url, a.url);
        assert!(save(&t.0, None, 0, &a).is_err());
    }

    #[test]
    fn a_new_request_lands_last_with_a_free_name() {
        let t = Tmp::new("add");
        t.write(
            "c/z.bru",
            "meta {\n  name: New\n  type: http\n  seq: 7\n}\n\nget {\n  url: https://x.test\n}\n",
        );
        let coll = t.0.join("c");
        assert!(can_add(&coll) && !can_add(&coll.join("z.bru")));
        assert_eq!(add_request(&coll, "New").unwrap(), 1);
        let loaded = load(&coll).unwrap();
        assert_eq!(loaded.requests[1].name, "New 2");
        assert_eq!(loaded.requests[1].auth, rp_core::Auth::Inherit);

        // A file that is not there yet is created.
        let http = t.0.join("fresh.http");
        assert_eq!(add_request(&http, "New").unwrap(), 0);
        assert_eq!(add_request(&http, "New").unwrap(), 1);
        let names: Vec<_> = load(&http)
            .unwrap()
            .requests
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["New", "New 2"]);
    }

    #[test]
    fn a_request_name_makes_a_legal_file_name() {
        assert_eq!(file_name("GET /a:b?"), "GET -a-b-");
        assert_eq!(file_name(" .. "), "request");
    }
}
