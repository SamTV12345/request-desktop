//! `docker-run-to-docker-compose-converter`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool, arg};
use anyhow::{Context, Result, bail};
use std::fmt::Write as _;

/// Split a shell-ish command line, honouring single and double quotes.
pub(crate) fn shell_split(input: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            // In double quotes a backslash only escapes what is special there.
            (Some('"'), '\\') if matches!(chars.peek(), Some('"' | '\\' | '$' | '`' | '\n')) => {
                if let Some(next) = chars.next().filter(|n| *n != '\n') {
                    cur.push(next);
                }
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            // A line continuation disappears, any other character is itself.
            (None, '\\') => match chars.next() {
                Some('\n') | None => {}
                Some('\r') => {
                    chars.next_if_eq(&'\n');
                }
                Some(next) => {
                    cur.push(next);
                    started = true;
                }
            },
            (None, c) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        bail!("unterminated quote");
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

/// ponytail: covers the docker run flags people actually paste. Anything else
/// is reported as "not translated" rather than silently dropped.
pub(crate) fn docker_run_to_compose(args: &Args) -> Result<String> {
    use serde_norway::{Mapping, Value};

    let raw = arg(
        args,
        tool("docker-run-to-docker-compose-converter"),
        "command",
    )
    .trim();
    if raw.is_empty() {
        bail!("no docker run command provided");
    }
    let mut tokens = shell_split(raw)?.into_iter().peekable();
    if tokens.peek().map(String::as_str) == Some("docker") {
        tokens.next();
    }
    match tokens.next().as_deref() {
        Some("run") | Some("create") => {}
        _ => bail!("expected a `docker run ...` command"),
    }

    // key -> yaml list key
    let list_flags: &[(&str, &str)] = &[
        ("-p", "ports"),
        ("--publish", "ports"),
        ("-v", "volumes"),
        ("--volume", "volumes"),
        ("-e", "environment"),
        ("--env", "environment"),
        ("--expose", "expose"),
        ("--cap-add", "cap_add"),
        ("--cap-drop", "cap_drop"),
        ("--device", "devices"),
        ("--dns", "dns"),
        ("--add-host", "extra_hosts"),
        ("-l", "labels"),
        ("--label", "labels"),
        ("--sysctl", "sysctls"),
        ("--tmpfs", "tmpfs"),
        ("--security-opt", "security_opt"),
        ("--group-add", "group_add"),
        ("--env-file", "env_file"),
        ("--dns-search", "dns_search"),
        ("--volumes-from", "volumes_from"),
        ("--link", "links"),
    ];
    let scalar_flags: &[(&str, &str)] = &[
        ("--restart", "restart"),
        ("-w", "working_dir"),
        ("--workdir", "working_dir"),
        ("-u", "user"),
        ("--user", "user"),
        ("--entrypoint", "entrypoint"),
        ("-h", "hostname"),
        ("--hostname", "hostname"),
        ("--ipc", "ipc"),
        ("--pid", "pid"),
        ("--platform", "platform"),
        ("--shm-size", "shm_size"),
        ("--stop-signal", "stop_signal"),
        ("--domainname", "domainname"),
        ("--mac-address", "mac_address"),
        ("-m", "mem_limit"),
        ("--memory", "mem_limit"),
        ("--memory-reservation", "mem_reservation"),
        ("--memory-swap", "memswap_limit"),
        ("--cpus", "cpus"),
        ("-c", "cpu_shares"),
        ("--cpu-shares", "cpu_shares"),
        ("--cpuset-cpus", "cpuset"),
        ("--pids-limit", "pids_limit"),
        ("--stop-timeout", "stop_grace_period"),
        ("--userns", "userns_mode"),
        ("--runtime", "runtime"),
        ("--cgroup-parent", "cgroup_parent"),
        ("--pull", "pull_policy"),
    ];

    let mut lists: Vec<(&str, Vec<String>)> = Vec::new();
    let mut scalars: Vec<(&str, Value)> = Vec::new();
    let mut log_opts: Vec<(String, String)> = Vec::new();
    let mut log_driver: Option<String> = None;
    let mut name: Option<String> = None;
    let mut image: Option<String> = None;
    let mut command: Vec<String> = Vec::new();
    let mut untranslated: Vec<String> = Vec::new();
    let mut networks: Vec<String> = Vec::new();
    let mut aliases: Vec<String> = Vec::new();
    let mut health = Mapping::new();

    let push_list = |lists: &mut Vec<(&str, Vec<String>)>, key: &'static str, v: String| match lists
        .iter_mut()
        .find(|(k, _)| *k == key)
    {
        Some((_, vals)) => vals.push(v),
        None => lists.push((key, vec![v])),
    };

    while let Some(tok) = tokens.next() {
        if image.is_some() {
            command.push(tok);
            continue;
        }
        if !tok.starts_with('-') {
            image = Some(tok);
            continue;
        }
        // --flag=value / -pvalue
        let (flag, inline) = match tok.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (tok.clone(), None),
        };
        let mut take_value = |inline: Option<String>, flag: &str| -> Result<String> {
            match inline {
                Some(v) => Ok(v),
                None => tokens
                    .next()
                    .with_context(|| format!("{flag} expects a value")),
            }
        };

        if let Some((_, key)) = list_flags.iter().find(|(f, _)| *f == flag) {
            let v = take_value(inline, &flag)?;
            push_list(&mut lists, key, v);
            continue;
        }
        if let Some((_, key)) = scalar_flags.iter().find(|(f, _)| *f == flag) {
            let mut v = take_value(inline, &flag)?;
            if *key == "stop_grace_period" {
                // Docker counts seconds, compose wants the unit.
                v.push('s');
            }
            scalars.push((key, Value::String(v)));
            continue;
        }
        match flag.as_str() {
            "--network" | "--net" => networks.push(take_value(inline, &flag)?),
            "--network-alias" | "--net-alias" => aliases.push(take_value(inline, &flag)?),
            "--health-cmd" => {
                let v = take_value(inline, &flag)?;
                health.insert("test".into(), Value::String(v));
            }
            "--health-interval"
            | "--health-timeout"
            | "--health-start-period"
            | "--health-start-interval" => {
                let v = take_value(inline, &flag)?;
                let key = flag.trim_start_matches("--health-").replace('-', "_");
                health.insert(key.into(), Value::String(v));
            }
            "--health-retries" => {
                let v = take_value(inline, &flag)?;
                let v = v.parse::<u64>().map_or(Value::String(v), Value::from);
                health.insert("retries".into(), v);
            }
            "--no-healthcheck" => {
                health.insert("disable".into(), Value::Bool(true));
            }
            "--name" => name = Some(take_value(inline, "--name")?),
            "--log-driver" => log_driver = Some(take_value(inline, "--log-driver")?),
            "--log-opt" => {
                let v = take_value(inline, "--log-opt")?;
                let (k, val) = v.split_once('=').unwrap_or((v.as_str(), ""));
                log_opts.push((k.to_string(), val.to_string()));
            }
            "--privileged" => scalars.push(("privileged", Value::Bool(true))),
            "--read-only" => scalars.push(("read_only", Value::Bool(true))),
            "--init" => scalars.push(("init", Value::Bool(true))),
            "-d" | "--detach" => {} // compose has no equivalent, `up -d` does it
            "--rm"
            | "--sig-proxy"
            | "-P"
            | "--publish-all"
            | "-q"
            | "--quiet"
            | "--oom-kill-disable"
            | "--disable-content-trust"
            | "--use-api-socket" => untranslated.push(flag),
            "-i" | "--interactive" => scalars.push(("stdin_open", Value::Bool(true))),
            "-t" | "--tty" => scalars.push(("tty", Value::Bool(true))),
            // Switches run together: `-it`, `-dit`.
            f if f.len() > 2
                && !f.starts_with("--")
                && f[1..].chars().all(|c| matches!(c, 'd' | 'i' | 't')) =>
            {
                if f.contains('i') {
                    scalars.push(("stdin_open", Value::Bool(true)));
                }
                if f.contains('t') {
                    scalars.push(("tty", Value::Bool(true)));
                }
            }
            // bare `-pVALUE` style short flags
            f if f.len() > 2 && !f.starts_with("--") => {
                // The rest of the token as it was typed: `-eA=b` was already cut
                // at its `=`.
                let Some((short, v)) = tok.split_at_checked(2) else {
                    untranslated.push(tok);
                    continue;
                };
                let v = v.to_string();
                if let Some((_, key)) = list_flags.iter().find(|(fl, _)| *fl == short) {
                    push_list(&mut lists, key, v);
                } else if let Some((_, key)) = scalar_flags.iter().find(|(fl, _)| *fl == short) {
                    scalars.push((key, Value::String(v)));
                } else {
                    untranslated.push(tok.clone());
                }
            }
            // Every switch docker has is listed above, so this flag takes a
            // value, and the value goes with it. Left standing, `1.5` in
            // `--cpus 1.5 nginx` became the image.
            _ => {
                let v = take_value(inline, &flag)?;
                untranslated.push(format!("{flag} {v}"));
            }
        }
    }

    let image = image.context("no image found in the docker run command")?;
    let service = name.clone().unwrap_or_else(|| {
        image
            .rsplit('/')
            .next()
            .unwrap_or(&image)
            .split(':')
            .next()
            .unwrap_or(&image)
            .to_string()
    });

    let mut svc = Mapping::new();
    svc.insert("image".into(), Value::String(image));
    if let Some(n) = name {
        svc.insert("container_name".into(), Value::String(n));
    }
    // `host`, `none` and another container's network are a mode, not a network
    // compose could look up.
    let is_mode = |n: &str| matches!(n, "host" | "none" | "bridge") || n.starts_with("container:");
    let (modes, networks): (Vec<String>, Vec<String>) =
        networks.into_iter().partition(|n| is_mode(n));
    if let Some(mode) = modes.into_iter().next() {
        svc.insert("network_mode".into(), Value::String(mode));
    } else if !networks.is_empty() {
        let of = if aliases.is_empty() {
            Value::Sequence(networks.iter().cloned().map(Value::String).collect())
        } else {
            let mut own = Mapping::new();
            own.insert(
                "aliases".into(),
                Value::Sequence(aliases.into_iter().map(Value::String).collect()),
            );
            Value::Mapping(
                networks
                    .iter()
                    .map(|n| (n.as_str().into(), Value::Mapping(own.clone())))
                    .collect(),
            )
        };
        svc.insert("networks".into(), of);
    }
    // A volume that is a name and not a path has to be declared.
    let volumes: Vec<String> = lists
        .iter()
        .filter(|(key, _)| *key == "volumes")
        .flat_map(|(_, vals)| vals)
        .filter_map(|v| v.split_once(':').map(|(source, _)| source))
        .filter(|source| {
            source.len() > 1
                && !source.contains(['/', '\\', '$'])
                && !source.starts_with(['.', '~'])
        })
        .map(str::to_string)
        .collect();
    for (key, vals) in lists {
        svc.insert(
            key.into(),
            Value::Sequence(vals.into_iter().map(Value::String).collect()),
        );
    }
    for (key, v) in scalars {
        svc.insert(key.into(), v);
    }
    if log_driver.is_some() || !log_opts.is_empty() {
        let mut logging = Mapping::new();
        if let Some(d) = log_driver {
            logging.insert("driver".into(), Value::String(d));
        }
        if !log_opts.is_empty() {
            let mut opts = Mapping::new();
            for (k, v) in log_opts {
                opts.insert(k.into(), Value::String(v));
            }
            logging.insert("options".into(), Value::Mapping(opts));
        }
        svc.insert("logging".into(), Value::Mapping(logging));
    }
    if !health.is_empty() {
        svc.insert("healthcheck".into(), Value::Mapping(health));
    }
    if !command.is_empty() {
        svc.insert(
            "command".into(),
            Value::Sequence(command.into_iter().map(Value::String).collect()),
        );
    }

    let mut services = Mapping::new();
    services.insert(service.into(), Value::Mapping(svc));
    let mut root = Mapping::new();
    root.insert("services".into(), Value::Mapping(services));
    // Compose refuses a name nobody declared, and would put the project's name in
    // front of one it creates. `external` is the one `docker run` was using.
    for (key, names) in [("networks", networks), ("volumes", volumes)] {
        if names.is_empty() {
            continue;
        }
        let mut external = Mapping::new();
        external.insert("external".into(), Value::Bool(true));
        root.insert(
            key.into(),
            Value::Mapping(
                names
                    .into_iter()
                    .map(|n| (Value::String(n), Value::Mapping(external.clone())))
                    .collect(),
            ),
        );
    }

    let mut out = serde_norway::to_string(&Value::Mapping(root)).context("could not emit YAML")?;
    if !untranslated.is_empty() {
        let _ = write!(
            out,
            "\n# not translated to docker-compose: {}\n",
            untranslated.join(", ")
        );
    }
    Ok(out)
}

pub static TOOL: Tool = Tool {
    id: "docker-run-to-docker-compose-converter",
    name: "Docker run to docker-compose converter",
    description: "Turn a docker run command into its docker-compose equivalent.",
    category: Category::Development,
    keywords: &[
        "docker", "run", "compose", "yaml", "yml", "convert", "deamon",
    ],
    fields: &[Field {
        key: "command",
        label: "Your docker run command",
        kind: crate::FieldKind::TextArea,
        default: "docker run -p 80:80 -v /var/run/docker.sock:/tmp/docker.sock:ro --restart always --log-opt max-size=1g nginx",
        options: &[],
    }],
    kind: Kind::Pure,
    run: docker_run_to_compose,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    #[test]
    fn docker_run_conversion() {
        let out = run("docker-run-to-docker-compose-converter", &[(
            "command",
            "docker run -p 80:80 -v /var/run/docker.sock:/tmp/docker.sock:ro --restart always --log-opt max-size=1g nginx",
        )])
        .unwrap();
        assert!(out.contains("services:"), "{out}");
        assert!(out.contains("nginx:"), "{out}");
        assert!(out.contains("image: nginx"), "{out}");
        assert!(out.contains("80:80"), "{out}");
        assert!(
            out.contains("/var/run/docker.sock:/tmp/docker.sock:ro"),
            "{out}"
        );
        assert!(out.contains("restart: always"), "{out}");
        // serde_norway emits plain scalars where the shim quoted them
        // (`max-size: 1g`, `image: postgres:16`); both are valid YAML.
        assert!(out.contains("max-size: 1g"), "{out}");

        let out = run("docker-run-to-docker-compose-converter", &[(
            "command",
            "docker run -d --name db -e POSTGRES_PASSWORD=secret -p 5432:5432 postgres:16 postgres -c log_statement=all",
        )])
        .unwrap();
        assert!(out.contains("db:"), "{out}");
        assert!(out.contains("container_name: db"), "{out}");
        assert!(out.contains("POSTGRES_PASSWORD=secret"), "{out}");
        assert!(out.contains("image: postgres:16"), "{out}");
        assert!(out.contains("command:"), "{out}");

        assert!(
            run(
                "docker-run-to-docker-compose-converter",
                &[("command", "docker run")]
            )
            .is_err()
        );
        assert!(
            run(
                "docker-run-to-docker-compose-converter",
                &[("command", "kubectl get pods")]
            )
            .is_err()
        );
        assert!(
            run(
                "docker-run-to-docker-compose-converter",
                &[("command", "docker run -e 'unclosed nginx")]
            )
            .is_err()
        );
    }

    /// An option this tool does not know still takes its value with it.
    #[test]
    fn a_value_is_never_mistaken_for_the_image() {
        let to = |command: &str| {
            let command = format!("docker run {command}");
            let out = run(
                "docker-run-to-docker-compose-converter",
                &[("command", &command)],
            )
            .unwrap();
            let doc: serde_norway::Value = serde_norway::from_str(&out).unwrap();
            (doc, out)
        };
        let (doc, out) = to(
            "-dit --name db --cpus 1.5 --gpus all --network=back --network-alias pg \
             -v data:/var/lib -v ./x:/x -eA=b -p80:80 --health-cmd 'pg_isready -U x' \
             --health-retries 3 --stop-timeout 9 postgres:16 -c max=2",
        );
        let db = &doc["services"]["db"];
        assert_eq!(db["image"], "postgres:16", "{out}");
        assert_eq!(db["cpus"], "1.5");
        assert_eq!(db["command"][0], "-c");
        assert_eq!(db["environment"][0], "A=b");
        assert_eq!(db["ports"][0], "80:80");
        assert_eq!(db["tty"], true);
        assert_eq!(db["networks"]["back"]["aliases"][0], "pg");
        assert_eq!(db["healthcheck"]["test"], "pg_isready -U x");
        assert_eq!(db["healthcheck"]["retries"], 3);
        assert_eq!(db["stop_grace_period"], "9s");
        assert_eq!(doc["networks"]["back"]["external"], true);
        assert_eq!(doc["volumes"]["data"]["external"], true);
        assert!(doc["volumes"].get("./x").is_none());
        assert!(out.contains("# not translated to docker-compose: --gpus all"));

        let (doc, out) = to("--network host nginx");
        assert_eq!(doc["services"]["nginx"]["network_mode"], "host", "{out}");
        assert!(doc.get("networks").is_none());
    }

    #[test]
    fn shell_split_handles_escapes() {
        assert_eq!(shell_split("a \\\n b\\ c").unwrap(), ["a", "b c"]);
        assert_eq!(
            shell_split(r#""say \"hi\" \n""#).unwrap(),
            [r#"say "hi" \n"#]
        );
        assert_eq!(shell_split(r"'a\b'").unwrap(), [r"a\b"]);
    }

    #[test]
    fn shell_split_handles_quotes() {
        assert_eq!(shell_split("a  b\tc").unwrap(), ["a", "b", "c"]);
        assert_eq!(shell_split("-e 'A=b c'").unwrap(), ["-e", "A=b c"]);
        assert_eq!(shell_split("-e \"A=b c\"").unwrap(), ["-e", "A=b c"]);
        assert_eq!(shell_split("''").unwrap(), [""]);
        assert!(shell_split("'oops").is_err());
    }
}
