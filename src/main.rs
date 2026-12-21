//! One request per process. Only confirmed form submissions may change packages.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const PAGE_SIZE: usize = 48;
const BREW_SITE: &str = "https://brew.sh/";

#[derive(Default, Deserialize)]
struct Request {
    api_version: u32,
    #[serde(rename = "type")]
    kind: String,
    command: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    view_id: String,
    #[serde(default)]
    action_id: String,
    #[serde(default)]
    values: Value,
}

struct Brew(PathBuf);
#[derive(Clone, Debug)]
struct Package {
    kind: String,
    name: String,
    version: String,
    description: String,
    outdated: bool,
}

fn executable(path: &Path) -> bool {
    path.is_file()
        && path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

fn find_brew() -> Option<Brew> {
    [
        PathBuf::from("/opt/homebrew/bin/brew"),
        PathBuf::from("/usr/local/bin/brew"),
    ]
    .into_iter()
    .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default()).map(|p| p.join("brew")))
    .find(|p| p.is_absolute() && executable(p))
    .map(Brew)
}

fn read_output(file: &mut File, tail: bool) -> Result<String, String> {
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    let limit = if tail { 24 * 1024 } else { 32 * 1024 * 1024 };
    if !tail && length > limit {
        return Err("Homebrew output is too large. Narrow the search and try again.".into());
    }
    file.seek(SeekFrom::Start(if tail {
        length.saturating_sub(limit)
    } else {
        0
    }))
    .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).replace('\u{1b}', ""))
}

impl Brew {
    fn run(&self, args: &[&str], timeout: Duration, mutation: bool) -> Result<String, String> {
        // Files avoid pipe deadlocks and keep large build logs out of memory.
        let mut stdout = tempfile::tempfile().map_err(|e| e.to_string())?;
        let mut stderr = tempfile::tempfile().map_err(|e| e.to_string())?;
        let mut child = Command::new(&self.0)
            .args(args)
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .env("HOMEBREW_NO_ENV_HINTS", "1")
            .env("HOMEBREW_NO_COLOR", "1")
            .env("HOMEBREW_NO_INSTALL_UPGRADE", "1")
            .env("NONINTERACTIVE", "1")
            .env("TERM", "dumb")
            .stdin(Stdio::null())
            .stdout(stdout.try_clone().map_err(|e| e.to_string())?)
            .stderr(stderr.try_clone().map_err(|e| e.to_string())?)
            .spawn()
            .map_err(|e| format!("Couldn't start Homebrew: {e}"))?;
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < timeout => thread::sleep(Duration::from_millis(40)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    // Turan terminates the request's entire process group on exit.
                    return Err("Homebrew timed out. The operation may be partially complete. Refresh installed packages before retrying; long builds or administrator prompts may need Terminal.".into());
                }
            }
        };
        let out = read_output(&mut stdout, mutation)?;
        let err = read_output(&mut stderr, true)?;
        if !status.success() {
            return Err(format!("Homebrew exited with {status}.\n\n{err}\n{out}"));
        }
        Ok(if mutation {
            format!("{out}\n{err}").trim().to_owned()
        } else {
            out
        })
    }

    fn read(&self, args: &[&str]) -> Result<String, String> {
        self.run(args, Duration::from_secs(30), false)
    }

    fn installed(&self) -> Result<Vec<Package>, String> {
        parse_inventory(&self.read(&["info", "--json=v2", "--installed"])?)
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name.split('/').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.+@".contains(&c))
        })
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn parse_inventory(input: &str) -> Result<Vec<Package>, String> {
    let value: Value =
        serde_json::from_str(input).map_err(|e| format!("Invalid Homebrew inventory: {e}"))?;
    let mut packages = Vec::new();
    for (key, kind) in [("formulae", "formula"), ("casks", "cask")] {
        let entries = value[key]
            .as_array()
            .ok_or("Homebrew returned an incomplete inventory.")?;
        for entry in entries {
            let name = if kind == "formula" {
                text(entry, "full_name")
            } else {
                let full = text(entry, "full_token");
                if full.is_empty() {
                    text(entry, "token")
                } else {
                    full
                }
            };
            if !valid_name(name) {
                return Err("Homebrew returned an invalid package name.".into());
            }
            let version = if kind == "formula" {
                entry["installed"]
                    .as_array()
                    .map(|kegs| {
                        kegs.iter()
                            .map(|k| text(k, "version"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default()
            } else {
                match &entry["installed"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    _ => String::new(),
                }
            };
            packages.push(Package {
                kind: kind.into(),
                name: name.into(),
                version,
                description: text(entry, "desc").chars().take(600).collect(),
                outdated: entry["outdated"].as_bool().unwrap_or(false),
            });
        }
    }
    packages.sort_by(|a, b| (&a.name, &a.kind).cmp(&(&b.name, &b.kind)));
    Ok(packages)
}

fn view_item(id: &str, title: &str, subtitle: &str, route: &str) -> Value {
    json!({"id":id,"title":title,"subtitle":subtitle,"action":{"type":"view","view_id":route}})
}

fn detail(title: &str, markdown: &str, actions: Vec<Value>) -> Value {
    json!({"type":"detail","title":title,"markdown":markdown,"actions":actions})
}

fn missing_brew() -> Value {
    detail(
        "Homebrew is not installed",
        "Install Homebrew from brew.sh to manage packages here. Once installation is complete, reopen Homebrew Packages.",
        vec![
            json!({"id":"website","title":"Open brew.sh","action":{"type":"open_url","url":BREW_SITE}}),
            view_item(
                "retry",
                "Check again",
                "Look for an existing Homebrew installation",
                "root",
            ),
        ],
    )
}

fn search_screen(query: &str, scope: &str, items: Vec<Value>, message: &str) -> Value {
    json!({"type":"search","title":"Homebrew Packages","query":query,
        "placeholder":"Search packages…","action_id":"search","submit_label":"Search",
        "fields":[{"id":"scope","label":"Show","type":"select","default":scope,"choices":[
            {"label":"Installed","value":"installed"},
            {"label":"Find formulae","value":"formula"},
            {"label":"Find casks","value":"cask"}]}],"items":items,"markdown":message})
}

fn installed_screen(brew: &Brew, query: &str, page: usize) -> Result<Value, String> {
    let inventory = brew.installed()?;
    let needle = query.trim().to_lowercase();
    let packages: Vec<_> = inventory
        .iter()
        .filter(|p| {
            p.name.to_lowercase().contains(&needle)
                || p.description.to_lowercase().contains(&needle)
        })
        .collect();
    let mut items = packages
        .iter()
        .skip(page.saturating_mul(PAGE_SIZE))
        .take(PAGE_SIZE)
        .map(|p| {
            view_item(
                &format!("{}:{}", p.kind, p.name),
                &p.name,
                &format!(
                    "{} · {}{}",
                    p.kind,
                    p.version,
                    if p.outdated {
                        " · Update available"
                    } else {
                        ""
                    }
                ),
                &format!("package:{}:{}", p.kind, p.name),
            )
        })
        .collect::<Vec<_>>();
    if page > 0 {
        items.insert(
            0,
            view_item(
                "previous",
                "Previous packages",
                "Return to the previous page",
                &format!("installed:{}", page - 1),
            ),
        );
    }
    if packages.len() > page.saturating_add(1).saturating_mul(PAGE_SIZE) {
        items.push(view_item(
            "next",
            "Next packages",
            "Continue browsing installed packages",
            &format!("installed:{}", page + 1),
        ));
    }
    let message = if packages.is_empty() {
        if query.trim().is_empty() {
            "No installed packages. Choose Find formulae or Find casks to install a package.".into()
        } else {
            "No installed packages match. Choose Find formulae or Find casks to search Homebrew."
                .into()
        }
    } else {
        format!(
            "{} installed packages · Page {}. Search to filter; select a package to manage it.",
            packages.len(),
            page + 1
        )
    };
    Ok(search_screen(query, "installed", items, &message))
}

fn catalog_screen(brew: &Brew, query: &str, kind: &str) -> Result<Value, String> {
    if !valid_name(query.trim()) {
        return Ok(search_screen(
            query,
            kind,
            vec![],
            "Enter a package name, for example git or visual-studio-code.",
        ));
    }
    let output = match brew.read(&["search", &format!("--{kind}"), query.trim()]) {
        Ok(output) => output,
        // brew search uses exit status 1 for an ordinary empty result as well.
        Err(error) if error.contains("No formulae or casks found for") => String::new(),
        Err(error) => return Err(error),
    };
    let mut names: Vec<_> = output
        .split_whitespace()
        .filter(|s| valid_name(s))
        .collect();
    names.sort_unstable();
    names.dedup();
    let total = names.len();
    let items = names
        .into_iter()
        .take(PAGE_SIZE)
        .map(|name| view_item(name, name, kind, &format!("package:{kind}:{name}")))
        .collect();
    let message = match total {
        0 => "No packages found. Try another name.".into(),
        1..=PAGE_SIZE => format!("{total} matches. Select a package to review it."),
        _ => format!(
            "Showing the first {PAGE_SIZE} of {total} matches. Refine your search to see more."
        ),
    };
    Ok(search_screen(query, kind, items, &message))
}

fn package_route(route: &str) -> Result<(&str, &str, &str), String> {
    let parts: Vec<_> = route.split(':').collect();
    if parts.len() != 3 || !matches!(parts[1], "formula" | "cask") || !valid_name(parts[2]) {
        return Err("Invalid package route.".into());
    }
    Ok((parts[0], parts[1], parts[2]))
}

fn package_screen(brew: &Brew, kind: &str, name: &str) -> Result<Value, String> {
    let inventory = brew.installed()?;
    let info: Value =
        serde_json::from_str(&brew.read(&["info", "--json=v2", &format!("--{kind}"), name])?)
            .map_err(|e| format!("Invalid package details: {e}"))?;
    let key = if kind == "formula" {
        "formulae"
    } else {
        "casks"
    };
    let entry = info[key]
        .as_array()
        .and_then(|a| a.first())
        .ok_or("Package not found.")?;
    let installed = inventory.iter().find(|p| p.kind == kind && p.name == name);
    let version = if kind == "formula" {
        text(&entry["versions"], "stable")
    } else {
        text(entry, "version")
    };
    let mut actions = Vec::new();
    if installed.is_some() {
        actions.push(view_item(
            "upgrade",
            "Upgrade package",
            "Upgrade this package and required dependencies",
            &format!("upgrade:{kind}:{name}"),
        ));
        actions.push(view_item(
            "uninstall",
            "Uninstall package",
            "Review removal before continuing",
            &format!("uninstall:{kind}:{name}"),
        ));
    } else {
        actions.push(view_item(
            "install",
            "Install package",
            "Review installation before continuing",
            &format!("install:{kind}:{name}"),
        ));
    }
    actions.push(view_item(
        "refresh",
        "Refresh installed packages",
        "Reload the Homebrew inventory",
        "root",
    ));
    let state = installed
        .map(|p| {
            format!(
                "Installed: {}{}",
                p.version,
                if p.outdated {
                    " · Update available"
                } else {
                    ""
                }
            )
        })
        .unwrap_or_else(|| "Not installed".into());
    Ok(detail(
        name,
        &format!(
            "{}\n\n{kind} · Latest: {version}\n\n{state}",
            text(entry, "desc").chars().take(2000).collect::<String>()
        ),
        actions,
    ))
}

fn confirmation(operation: &str, kind: &str, name: &str) -> Value {
    let label = match operation {
        "install" => "Install",
        "upgrade" => "Upgrade",
        _ => "Uninstall",
    };
    json!({"type":"form","title":format!("{label} {name}"),
        "fields":[{"id":"confirm","label":format!("{label} this {kind} and let Homebrew resolve dependencies"),"type":"boolean","default":false}],
        "action_id":format!("{operation}:{kind}:{name}"),"submit_label":format!("{label} package")})
}

fn dispatch(req: &Request, brew: Option<&Brew>) -> Result<Value, String> {
    if req.api_version != 1 || req.command != "packages" {
        return Err("Unsupported plugin request.".into());
    }
    let Some(brew) = brew else {
        return Ok(if req.kind == "query" {
            json!({"items":[view_item("setup", "Homebrew is not installed", "Open setup instructions", "root")]})
        } else {
            missing_brew()
        });
    };
    match req.kind.as_str() {
        "query" => Ok(
            json!({"items":[view_item("open", "Homebrew Packages", "Browse, install, upgrade and uninstall packages", "root")]}),
        ),
        "view" => {
            if req.view_id == "root" {
                return installed_screen(brew, &req.query, 0);
            }
            if let Some(page) = req.view_id.strip_prefix("installed:") {
                return installed_screen(
                    brew,
                    &req.query,
                    page.parse().map_err(|_| "Invalid page.")?,
                );
            }
            let (operation, kind, name) = package_route(&req.view_id)?;
            match operation {
                "package" => package_screen(brew, kind, name),
                "install" | "upgrade" | "uninstall" => Ok(confirmation(operation, kind, name)),
                _ => Err("Unknown package operation.".into()),
            }
        }
        "submit" if req.action_id == "search" => {
            let query = req
                .values
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or(&req.query);
            match text(&req.values, "scope") {
                "installed" => installed_screen(brew, query, 0),
                kind @ ("formula" | "cask") => catalog_screen(brew, query, kind),
                _ => Err("Choose a package category.".into()),
            }
        }
        "submit" => {
            if req.action_id != req.view_id {
                return Err("Package confirmation does not match this screen.".into());
            }
            let (operation, kind, name) = package_route(&req.action_id)?;
            if !matches!(operation, "install" | "upgrade" | "uninstall") {
                return Err("Unknown package operation.".into());
            }
            if req.values.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("Select the confirmation switch before continuing.".into());
            }
            // Never accept options or shell fragments from a route or search string.
            let output = brew.run(
                &[operation, &format!("--{kind}"), name],
                Duration::from_secs(100),
                true,
            );
            let (title, message) = match output {
                Ok(log) => (
                    "Package operation completed",
                    format!("{operation} {name} completed.\n\n{log}"),
                ),
                Err(error) => (
                    "Package operation needs attention",
                    format!(
                        "{error}\n\nChanges already made by Homebrew are not rolled back. Refresh packages before retrying. If Homebrew needs administrator access or a longer build, complete this operation in Terminal."
                    ),
                ),
            };
            Ok(detail(
                title,
                &message,
                vec![view_item(
                    "refresh",
                    "Refresh installed packages",
                    "Check the current package state",
                    "root",
                )],
            ))
        }
        _ => Err("Unsupported plugin request type.".into()),
    }
}

fn main() {
    let result = (|| -> Result<Value, String> {
        let mut input = String::new();
        io::stdin()
            .take(128 * 1024)
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
        let req: Request = serde_json::from_str(&input).map_err(|e| e.to_string())?;
        dispatch(&req, find_brew().as_ref())
    })();
    match result {
        Ok(value) => {
            let _ = writeln!(io::stdout(), "{value}");
        }
        Err(error) => {
            // Stay below Turan's 8 KiB stderr limit even for multibyte text.
            eprintln!("{}", error.chars().take(1500).collect::<String>());
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn request(kind: &str, route: &str) -> Request {
        Request {
            api_version: 1,
            command: "packages".into(),
            kind: kind.into(),
            view_id: route.into(),
            ..Default::default()
        }
    }

    fn fake_brew(fail: bool) -> (tempfile::TempDir, Brew) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("brew");
        let script = format!(
            r##"#!/bin/sh
printf '%s\n' "$*" >> '{}'
case "$1" in
  info) printf '%s\n' '{{"formulae":[{{"full_name":"git","desc":"Fast version control","versions":{{"stable":"2.50"}},"installed":[{{"version":"2.49"}}],"outdated":true}}],"casks":[{{"token":"firefox","version":"140","installed":"139","desc":"Web browser"}}]}}' ;;
  search) printf '%s\n' 'git' 'git-lfs' ;;
  install|upgrade|uninstall) {} ;;
esac
"##,
            dir.path().join("calls").display(),
            if fail {
                "echo 'dependency in use' >&2; exit 1"
            } else {
                "echo 'Success'"
            }
        );
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        (dir, Brew(path))
    }

    #[test]
    fn missing_brew_links_to_manual_installation() {
        let response = dispatch(&request("view", "root"), None).unwrap();
        assert_eq!(response["type"], "detail");
        assert_eq!(response["actions"][0]["action"]["url"], BREW_SITE);
    }

    #[test]
    fn installed_formulae_casks_filter_and_paginate() {
        let (_dir, brew) = fake_brew(false);
        let response = installed_screen(&brew, "", 0).unwrap();
        assert_eq!(response["items"].as_array().unwrap().len(), 2);
        assert_eq!(response["items"][0]["title"], "firefox");
        assert!(
            response["items"][1]["subtitle"]
                .as_str()
                .unwrap()
                .contains("Update available")
        );
        assert_eq!(
            installed_screen(&brew, "VERSION", 0).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            installed_screen(&brew, "no-match", 0).unwrap()["items"],
            json!([])
        );
        let entries = (0..110)
            .map(|i| json!({"full_name":format!("package-{i:03}"),"installed":[{"version":"1"}]}))
            .collect::<Vec<_>>();
        let input = json!({"formulae":entries,"casks":[]});
        let many = parse_inventory(&input.to_string()).unwrap();
        assert_eq!(many.len(), 110);
        let script = format!("#!/bin/sh\ncat <<'INVENTORY'\n{input}\nINVENTORY\n");
        fs::write(&brew.0, script).unwrap();
        let first = installed_screen(&brew, "", 0).unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), 49);
        assert_eq!(first["items"][48]["action"]["view_id"], "installed:1");
        let last = installed_screen(&brew, "", 2).unwrap();
        assert_eq!(last["items"].as_array().unwrap().len(), 15);
        assert_eq!(last["items"][0]["action"]["view_id"], "installed:1");
        assert_eq!(
            installed_screen(&brew, "", 1).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            50
        );
    }

    #[test]
    fn search_and_details_do_not_change_packages() {
        let (dir, brew) = fake_brew(false);
        let mut req = request("submit", "root");
        req.action_id = "search".into();
        req.values = json!({"scope":"formula","text":"git"});
        let response = dispatch(&req, Some(&brew)).unwrap();
        assert_eq!(response["items"][1]["title"], "git-lfs");
        let details = dispatch(&request("view", "package:formula:git"), Some(&brew)).unwrap();
        assert_eq!(
            details["actions"][0]["action"]["view_id"],
            "upgrade:formula:git"
        );
        let install = dispatch(&request("view", "package:formula:git-lfs"), Some(&brew)).unwrap();
        assert_eq!(
            install["actions"][0]["action"]["view_id"],
            "install:formula:git-lfs"
        );
        dispatch(&request("view", "uninstall:formula:git"), Some(&brew)).unwrap();
        let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
        assert!(
            calls
                .lines()
                .all(|line| line.starts_with("search ") || line.starts_with("info "))
        );
    }

    #[test]
    fn mutations_require_matching_route_and_explicit_confirmation() {
        let (dir, brew) = fake_brew(false);
        for operation in ["install", "upgrade", "uninstall"] {
            let route = format!("{operation}:formula:git");
            let mut req = request("submit", &route);
            req.action_id = route.clone();
            assert!(dispatch(&req, Some(&brew)).is_err());
            req.values = json!({"confirm":true});
            req.view_id = "root".into();
            assert!(dispatch(&req, Some(&brew)).is_err());
            req.view_id = route;
            let response = dispatch(&req, Some(&brew)).unwrap();
            assert_eq!(response["title"], "Package operation completed");
        }
        let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            [
                "install --formula git",
                "upgrade --formula git",
                "uninstall --formula git"
            ]
        );
    }

    #[test]
    fn untrusted_names_and_routes_cannot_become_command_options() {
        for name in [
            "",
            "--all",
            "../git",
            "foo/../git",
            "git;touch x",
            "$(id)",
            "git\n--force",
            "foo//bar",
            "/git",
        ] {
            assert!(!valid_name(name), "{name}");
            assert!(package_route(&format!("install:formula:{name}")).is_err());
        }
        for name in [
            "git",
            "python@3.13",
            "gcc@14",
            "owner/tap/tool",
            "gtk+3",
            "visual-studio-code",
        ] {
            assert!(valid_name(name), "{name}");
        }
    }

    #[test]
    fn failure_and_timeout_do_not_report_success() {
        let (_dir, brew) = fake_brew(true);
        let mut req = request("submit", "uninstall:cask:firefox");
        req.action_id = req.view_id.clone();
        req.values = json!({"confirm":true});
        let response = dispatch(&req, Some(&brew)).unwrap();
        assert_eq!(response["title"], "Package operation needs attention");
        assert!(
            response["markdown"]
                .as_str()
                .unwrap()
                .contains("dependency in use")
        );
        fs::write(&brew.0, "#!/bin/sh\nexec sleep 10\n").unwrap();
        let error = brew
            .run(
                &["install", "--formula", "git"],
                Duration::from_millis(60),
                true,
            )
            .unwrap_err();
        assert!(error.contains("partially complete"));
    }

    #[test]
    fn malformed_inventory_is_an_error() {
        assert!(parse_inventory("not JSON").is_err());
        assert!(parse_inventory("{}").is_err());
        assert!(parse_inventory(r#"{"formulae":[{"full_name":"--all"}],"casks":[]}"#).is_err());
        let parsed = parse_inventory(
            r#"{"formulae":[],"casks":[{"full_token":"owner/tap/app","installed":["1","2"]}]}"#,
        )
        .unwrap();
        assert_eq!(parsed[0].version, "1, 2");
    }

    #[test]
    fn no_search_matches_are_empty_but_other_failures_are_errors() {
        let (_dir, brew) = fake_brew(false);
        fs::write(
            &brew.0,
            "#!/bin/sh\necho 'Error: No formulae or casks found for test' >&2\nexit 1\n",
        )
        .unwrap();
        let response = catalog_screen(&brew, "test", "formula").unwrap();
        assert_eq!(response["items"], json!([]));
        assert!(
            response["markdown"]
                .as_str()
                .unwrap()
                .contains("No packages found")
        );
        fs::write(
            &brew.0,
            "#!/bin/sh\necho 'Network unavailable' >&2\nexit 1\n",
        )
        .unwrap();
        assert!(
            catalog_screen(&brew, "test", "cask")
                .unwrap_err()
                .contains("Network unavailable")
        );
    }
}
