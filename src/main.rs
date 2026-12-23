//! Pioneer Model Manager: runs suggested open models on a machine with llama.cpp's `llama-server`.
//!
//!   pioneer-modelmanager plan [--profile P] [--json]       what would be downloaded; downloads nothing
//!   pioneer-modelmanager licences                          the licence texts of every file it can download
//!   pioneer-modelmanager fetch --accept PLAN [--profile P] downloads exactly that plan, checked
//!   pioneer-modelmanager serve [--profile P] [--port N] [--api-key-file F]
//!                              [--host H --listen-beyond-loopback]
//!   pioneer-modelmanager warm [--port N] [--api-key-file F] loads both models, so the first call is not slow
//!   pioneer-modelmanager status [--port N] [--json]
//!   pioneer-modelmanager remove                            deletes what it downloaded and the acceptance
//!                                                          (not the speech model)
//!
//! The speech model for dictation is optional and accepted on its own; this program downloads it, another runs it:
//!   pioneer-modelmanager speech plan [--json]              what would be downloaded; downloads nothing
//!   pioneer-modelmanager speech fetch --accept PLAN        downloads exactly that plan, checked
//!   pioneer-modelmanager speech status [--json]            whether its folder is complete, and where it is
//!   pioneer-modelmanager speech remove                     deletes the speech model and its acceptance
//!
//! Every command takes --data DIR (default: $XDG_DATA_HOME/pioneer-modelmanager). --catalog DIR and
//! --allow-test-mirror are for tests: a catalog folder in place of the built-in one, and file:// or loopback
//! http:// addresses in it.

mod catalog;
mod fetch;
mod hw;
mod plan;
mod serve;
mod speech;

use anyhow::{Context, bail};
use catalog::{Catalog, SpeechCatalog};
use plan::Layout;
use std::path::PathBuf;

const DEFAULT_PORT: u16 = 8706;

struct Args {
    command: String,
    /// The second word of `speech plan`, `speech fetch` and the like.
    sub: Option<String>,
    profile: Option<String>,
    accept: Option<String>,
    json: bool,
    port: u16,
    host: String,
    api_key_file: Option<PathBuf>,
    listen_beyond_loopback: bool,
    data: Option<PathBuf>,
    catalog: Option<PathBuf>,
    test_mirror: bool,
}

fn parse(mut it: impl Iterator<Item = String>) -> anyhow::Result<Args> {
    let command = it.next().unwrap_or_else(|| "help".into());
    let sub = if command == "speech" { it.next() } else { None };
    let mut a = Args {
        command,
        sub,
        profile: None,
        accept: None,
        json: false,
        port: DEFAULT_PORT,
        host: "127.0.0.1".into(),
        api_key_file: None,
        listen_beyond_loopback: false,
        data: None,
        catalog: None,
        test_mirror: false,
    };
    while let Some(flag) = it.next() {
        let mut value = || it.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--profile" => a.profile = Some(value()?),
            "--accept" => a.accept = Some(value()?),
            "--json" => a.json = true,
            "--port" => a.port = value()?.parse().context("--port is a number")?,
            "--host" => a.host = value()?,
            "--api-key-file" => a.api_key_file = Some(PathBuf::from(value()?)),
            "--listen-beyond-loopback" => a.listen_beyond_loopback = true,
            "--data" => a.data = Some(PathBuf::from(value()?)),
            "--catalog" => a.catalog = Some(PathBuf::from(value()?)),
            "--allow-test-mirror" => a.test_mirror = true,
            other => bail!("unknown option {other}; run `pioneer-modelmanager help`"),
        }
    }
    Ok(a)
}

fn data_dir(a: &Args) -> anyhow::Result<PathBuf> {
    if let Some(d) = &a.data {
        return Ok(std::path::absolute(d)?);
    }
    if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|x| !x.is_empty()) {
        return Ok(PathBuf::from(x).join("pioneer-modelmanager"));
    }
    let home = std::env::var_os("HOME").context("HOME is not set; give --data")?;
    Ok(PathBuf::from(home).join(".local/share/pioneer-modelmanager"))
}

fn now() -> String {
    std::process::Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn gb(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes.div_ceil(1_000_000))
    }
}

fn print_plan(p: &plan::Plan, a: &Args) {
    println!("Profile: {} ({})", p.profile, p.profile_summary);
    match &p.device {
        Some(d) => println!("Graphics card: {} ({} MiB)", d.name, d.mib),
        None => println!("No graphics card used: the models run on the processor, and summaries will be slow."),
    }
    println!();
    for f in &p.files {
        let by = if f.prepared_by.is_empty() { f.maker.clone() } else { format!("{}, prepared by {}", f.maker, f.prepared_by) };
        let state = if f.present { "  (already here)" } else { "" };
        println!("  {:<22} {:>8}  {:<10}  {} · from {}{state}", f.name, gb(f.size), f.licence, by, f.source);
    }
    println!();
    println!("To download: {}", gb(p.download_bytes));
    if let Some(free) = p.free_bytes {
        println!("Free disk space: {}", gb(free));
    }
    for n in &p.needs {
        println!();
        println!("This machine needs {} first: {}.", n.library, n.what);
        for h in &n.how {
            println!("  {h}");
        }
    }
    println!();
    if p.ready {
        println!("To accept these licences and download: {}", fetch_hint(&p.id, a));
    } else {
        println!("Nothing can be downloaded until the above is done.");
    }
}

/// The `fetch` line to copy: the same plan only comes back with the same options, so every option given to `plan`
/// that changes it (profile, data folder, catalog, test mirror) is repeated.
fn fetch_hint(id: &str, a: &Args) -> String {
    format!("pioneer-modelmanager fetch --accept {id}{}", repeated(a, true))
}

/// The `speech fetch` line to copy, with the options that change the speech plan (data folder, catalog, test mirror).
fn speech_fetch_hint(id: &str, a: &Args) -> String {
    format!("pioneer-modelmanager speech fetch --accept {id}{}", repeated(a, false))
}

fn repeated(a: &Args, with_profile: bool) -> String {
    fn word(s: &str) -> String {
        if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:=@".contains(c)) {
            s.to_string()
        } else {
            format!("'{}'", s.replace('\'', "'\\''"))
        }
    }
    let mut line = String::new();
    if let Some(p) = a.profile.as_ref().filter(|_| with_profile) {
        line += &format!(" --profile {}", word(p));
    }
    if let Some(d) = &a.data {
        line += &format!(" --data {}", word(&d.to_string_lossy()));
    }
    if let Some(c) = &a.catalog {
        line += &format!(" --catalog {}", word(&c.to_string_lossy()));
    }
    if a.test_mirror {
        line += " --allow-test-mirror";
    }
    line
}

const LICENCE_TEXTS: [(&str, &str); 4] = [
    ("Qwen3.5 4B and Qwen3 Embedding 0.6B (Apache-2.0), as Qwen publishes it", include_str!("../licence-texts/Qwen3.5-4B-Apache-2.0.txt")),
    ("llama.cpp (MIT), as the ggml authors publish it", include_str!("../licence-texts/llama.cpp-MIT.txt")),
    (
        "Parakeet TDT 0.6B v3 (CC-BY-4.0), by NVIDIA; ONNX conversion by istupakov",
        include_str!("../licence-texts/Parakeet-TDT-0.6B-v3-CC-BY-4.0.txt"),
    ),
    ("Pioneer Model Manager (Apache-2.0)", include_str!("../LICENSE")),
];

fn run(a: Args) -> anyhow::Result<()> {
    let catalog = || -> anyhow::Result<Catalog> {
        match &a.catalog {
            Some(dir) => Catalog::from_dir(dir),
            None => Catalog::builtin(),
        }
    };
    let sources = if a.test_mirror { fetch::Sources::TestMirror } else { fetch::Sources::HttpsOnly };
    let layout = Layout { root: data_dir(&a)? };
    match a.command.as_str() {
        "plan" => {
            let p = plan::make(&catalog()?, a.profile.as_deref(), &layout)?;
            if a.json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                print_plan(&p, &a);
            }
        }
        "licences" => {
            for (title, text) in LICENCE_TEXTS {
                println!("==== {title}\n\n{}\n", text.trim_end());
            }
        }
        "fetch" => {
            let accept = a.accept.as_deref().context("fetch needs --accept PLAN, the id `plan` shows")?;
            let acc = plan::fetch(&catalog()?, a.profile.as_deref(), accept, &layout, sources, &now(), &mut |line| {
                println!("{line}");
            })?;
            println!("accepted {} ({} files)", acc.plan, acc.files.len());
        }
        "serve" => {
            let o = serve::Options {
                profile: a.profile.clone(),
                host: a.host.clone(),
                port: a.port,
                api_key_file: a.api_key_file.clone(),
                listen_beyond_loopback: a.listen_beyond_loopback,
            };
            serve::serve(&catalog()?, &layout, &o)?;
        }
        "warm" => warm(&catalog()?, &layout, &a)?,
        "status" => status(&catalog()?, &layout, &a)?,
        "remove" => remove(&catalog()?, &layout)?,
        "speech" => {
            let c = match &a.catalog {
                Some(dir) => SpeechCatalog::from_dir(dir)?,
                None => SpeechCatalog::builtin()?,
            };
            speech_command(&c, &layout, sources, &a)?;
        }
        "help" | "--help" | "-h" => {
            println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
        }
        "--version" | "version" => println!("pioneer-modelmanager {}", env!("CARGO_PKG_VERSION")),
        other => bail!("unknown command {other}; run `pioneer-modelmanager help`"),
    }
    Ok(())
}

/// One call through curl to the local server, with the key when there is one. Returns the HTTP status.
fn call(port: u16, path: &str, body: Option<&str>, key_file: Option<&PathBuf>, secs: u64) -> anyhow::Result<u16> {
    let mut cmd = std::process::Command::new("curl");
    cmd.args(["-s", "-o", "/dev/null", "-w", "%{http_code}", "--max-time", &secs.to_string()]);
    if let Some(k) = key_file {
        serve::check_key_file(k)?;
        let key = std::fs::read_to_string(k)?.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("").to_string();
        // The key goes in on curl's standard input as a header file, never on a command line.
        cmd.args(["-H", "@-"]);
        cmd.stdin(std::process::Stdio::piped());
        if let Some(b) = body {
            cmd.args(["-H", "Content-Type: application/json", "--data-binary", b]);
        }
        cmd.arg(format!("http://127.0.0.1:{port}{path}"));
        cmd.stdout(std::process::Stdio::piped());
        let mut child = cmd.spawn()?;
        use std::io::Write;
        child.stdin.take().context("curl's input")?.write_all(format!("Authorization: Bearer {key}\n").as_bytes())?;
        let out = child.wait_with_output()?;
        return Ok(String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0));
    }
    if let Some(b) = body {
        cmd.args(["-H", "Content-Type: application/json", "--data-binary", b]);
    }
    cmd.arg(format!("http://127.0.0.1:{port}{path}"));
    let out = cmd.output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0))
}

/// Sends one tiny request to each model, which makes the router load it.
fn warm(c: &Catalog, layout: &Layout, a: &Args) -> anyhow::Result<()> {
    let p = serve::profile_to_run(c, layout, a.profile.as_deref())?;
    for id in &p.models {
        let m = c.model(id).context("model")?;
        let (path, body) = if m.role == "embeddings" {
            ("/v1/embeddings", format!(r#"{{"model":"{id}","input":"warm"}}"#))
        } else {
            ("/v1/chat/completions", format!(r#"{{"model":"{id}","messages":[{{"role":"user","content":"hi"}}],"max_tokens":1}}"#))
        };
        let code = call(a.port, path, Some(&body), a.api_key_file.as_ref(), 600)?;
        if code != 200 {
            bail!("{id} did not load (HTTP {code})");
        }
        println!("loaded {id}");
    }
    Ok(())
}

fn status(c: &Catalog, layout: &Layout, a: &Args) -> anyhow::Result<()> {
    let acc = plan::read_accepted(layout);
    let profile = a.profile.clone().or_else(|| acc.as_ref().map(|x| x.profile.clone()));
    let files = match profile.as_deref() {
        Some(name) => plan::files_for(c, c.profile(name)?, layout)?,
        None => vec![],
    };
    let health = call(a.port, "/health", None, None, 3).unwrap_or(0);
    let v = serde_json::json!({
        "profile": profile,
        "accepted": acc.as_ref().map(|x| &x.plan),
        "accepted_at": acc.as_ref().map(|x| &x.accepted_at),
        "files": files.iter().map(|f| serde_json::json!({"file": f.file, "licence": f.licence, "size": f.size, "checked": f.present})).collect::<Vec<_>>(),
        "runner_unpacked": serve::runner_dir(c, layout).join("llama-server").exists(),
        "answering": health == 200,
        "port": a.port,
    });
    if a.json {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!("Profile: {}", profile.as_deref().unwrap_or("none accepted"));
        for f in &files {
            println!("  {:<36} {}", f.file, if f.present { "checked" } else { "not downloaded" });
        }
        println!("Server on 127.0.0.1:{}: {}", a.port, if health == 200 { "answering" } else { "not answering" });
    }
    Ok(())
}

fn speech_command(c: &SpeechCatalog, layout: &Layout, sources: fetch::Sources, a: &Args) -> anyhow::Result<()> {
    match a.sub.as_deref().unwrap_or("") {
        "plan" => {
            let p = speech::make(c, layout)?;
            if a.json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                print_speech_plan(&p, a);
            }
        }
        "fetch" => {
            let accept = a.accept.as_deref().context("speech fetch needs --accept PLAN, the id `speech plan` shows")?;
            let acc = speech::fetch(c, accept, layout, sources, &now(), &mut |line| println!("{line}"))?;
            println!("accepted {} ({} files)", acc.plan, acc.files.len());
        }
        "status" => speech_status(c, layout, a)?,
        "remove" => {
            speech::remove(layout)?;
            println!("removed");
        }
        other => bail!("unknown speech command \"{other}\"; the speech commands are plan, fetch, status, remove"),
    }
    Ok(())
}

fn print_speech_plan(p: &speech::SpeechPlan, a: &Args) {
    for m in &p.models {
        let by = if m.prepared_by.is_empty() { m.maker.clone() } else { format!("{}, prepared by {}", m.maker, m.prepared_by) };
        println!("{} ({}): {} · {}", m.name, m.role, m.licence, by);
        println!("Into: {}", m.path.display());
        for f in &m.files {
            let state = if f.present { "  (already here)" } else { "" };
            println!("  {:<32} {:>8}  from {}{state}", f.file, gb(f.size), f.source);
        }
        println!();
    }
    println!("To download: {}", gb(p.download_bytes));
    if let Some(free) = p.free_bytes {
        println!("Free disk space: {}", gb(free));
    }
    println!();
    if p.ready {
        println!("To accept this licence and download: {}", speech_fetch_hint(&p.id, a));
    } else {
        println!("Nothing can be downloaded until there is more free disk space.");
    }
}

fn speech_status(c: &SpeechCatalog, layout: &Layout, a: &Args) -> anyhow::Result<()> {
    let acc = speech::read_accepted(layout);
    let current = speech::plan_id(c);
    let models: Vec<_> = c
        .speech
        .iter()
        .map(|s| {
            let dir = speech::folder(layout, s);
            let files: Vec<_> = s.file.iter().map(|f| (f, fetch::is_checked(&dir.join(&f.file), &f.sha256))).collect();
            (s, dir, files)
        })
        .collect();
    let accepted = acc.as_ref().is_some_and(|x| x.plan == current);
    let ready = accepted && models.iter().all(|(_, _, files)| files.iter().all(|(_, ok)| *ok));
    let v = serde_json::json!({
        "plan": current,
        "accepted": acc.as_ref().map(|x| &x.plan),
        "accepted_at": acc.as_ref().map(|x| &x.accepted_at),
        "ready": ready,
        "models": models.iter().map(|(s, dir, files)| serde_json::json!({
            "id": s.id,
            "licence": s.licence,
            "path": dir,
            "complete": files.iter().all(|(_, ok)| *ok),
            "files": files.iter().map(|(f, ok)| serde_json::json!({"file": f.file, "size": f.size, "checked": ok})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    if a.json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    for (s, dir, files) in &models {
        let complete = files.iter().all(|(_, ok)| *ok);
        println!("{}: {}", s.name, if complete { "complete and checked" } else { "not complete" });
        println!("Folder: {}", dir.display());
        for (f, ok) in files {
            println!("  {:<32} {}", f.file, if *ok { "checked" } else { "not downloaded" });
        }
    }
    match &acc {
        Some(x) if x.plan == current => println!("Accepted: {} at {}", x.plan, x.accepted_at),
        Some(x) => println!("Accepted: {}, which is not the current plan {current}; show the plan again and ask", x.plan),
        None => println!("Accepted: not yet"),
    }
    Ok(())
}

/// Deletes exactly what this program put in the data folder, by name. The speech model is a separate acceptance
/// and stays: `speech remove` deletes it.
fn remove(c: &Catalog, layout: &Layout) -> anyhow::Result<()> {
    let files = layout.files();
    for name in c.models.iter().map(|m| m.file.as_str()).chain([c.runner.file.as_str()]) {
        let f = files.join(name);
        fetch::remove_with_marker(&f);
        let _ = std::fs::remove_file(files.join(format!("{name}.part")));
    }
    let _ = std::fs::remove_dir(&files);
    let runner = layout.runner_root().join(&c.runner.folder);
    if runner.exists() {
        fetch::refuse_link(&runner)?;
        std::fs::remove_dir_all(&runner)?;
    }
    let _ = std::fs::remove_dir_all(layout.runner_root().join(format!("{}.unpacking", c.runner.folder)));
    let _ = std::fs::remove_dir(layout.runner_root());
    for f in [layout.accepted(), layout.preset()] {
        let _ = std::fs::remove_file(f);
    }
    println!("removed");
    Ok(())
}

fn main() {
    let result = parse(std::env::args().skip(1)).and_then(run);
    if let Err(e) = result {
        eprintln!("pioneer-modelmanager: {e:#}");
        let code = if e.downcast_ref::<serve::WrongHardware>().is_some() { serve::EXIT_WRONG_HARDWARE } else { 1 };
        std::process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Args {
        parse(list.iter().map(|s| s.to_string())).unwrap()
    }

    #[test]
    fn the_fetch_line_repeats_what_changes_the_plan() {
        assert_eq!(fetch_hint("abc", &args(&["plan"])), "pioneer-modelmanager fetch --accept abc");
        assert_eq!(
            fetch_hint("abc", &args(&["plan", "--profile", "cpu", "--data", "/srv/my models"])),
            "pioneer-modelmanager fetch --accept abc --profile cpu --data '/srv/my models'"
        );
        assert_eq!(
            fetch_hint("abc", &args(&["plan", "--catalog", "/t/cat", "--allow-test-mirror"])),
            "pioneer-modelmanager fetch --accept abc --catalog /t/cat --allow-test-mirror"
        );
        assert_eq!(fetch_hint("abc", &args(&["plan", "--data", "it's"])), "pioneer-modelmanager fetch --accept abc --data 'it'\\''s'");
    }

    #[test]
    fn the_speech_fetch_line_repeats_what_changes_the_speech_plan() {
        let a = args(&["speech", "plan", "--profile", "cpu", "--data", "/d", "--catalog", "/t/cat", "--allow-test-mirror"]);
        assert_eq!(a.sub.as_deref(), Some("plan"));
        assert_eq!(speech_fetch_hint("abc", &a), "pioneer-modelmanager speech fetch --accept abc --data /d --catalog /t/cat --allow-test-mirror");
    }

    #[test]
    fn the_licences_name_who_made_the_speech_model() {
        let (title, text) = LICENCE_TEXTS.iter().find(|(t, _)| t.contains("CC-BY-4.0")).unwrap();
        assert!(title.contains("NVIDIA") && title.contains("istupakov"));
        assert!(text.contains("nvidia/parakeet-tdt-0.6b-v3") && text.contains("istupakov/parakeet-tdt-0.6b-v3-onnx"));
        assert!(text.contains("Attribution 4.0 International"));
    }
}
