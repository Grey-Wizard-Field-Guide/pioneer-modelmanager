//! Running the models: the preset written from the profile, then llama.cpp's `llama-server` in router mode.

use crate::catalog::{Catalog, Profile};
use crate::fetch;
use crate::hw;
use crate::plan::{self, Layout};
use anyhow::{Context, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The exit code `serve` uses when the chosen profile cannot run on this machine (no usable graphics device):
/// a service manager should not restart it, and the menu offers the processor-only profile instead.
pub const EXIT_WRONG_HARDWARE: i32 = 3;

pub struct Options {
    pub profile: Option<String>,
    pub host: String,
    pub port: u16,
    pub api_key_file: Option<PathBuf>,
    pub listen_beyond_loopback: bool,
}

#[derive(Debug)]
pub struct WrongHardware(pub String);
impl std::fmt::Display for WrongHardware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for WrongHardware {}

/// The address rule: this machine only, unless asked for twice over and protected by a key.
pub fn check_listen(o: &Options) -> anyhow::Result<()> {
    if o.host == "127.0.0.1" {
        return Ok(());
    }
    if !o.listen_beyond_loopback {
        bail!("--host {} would let other machines reach the models; add --listen-beyond-loopback to mean it", o.host);
    }
    if o.api_key_file.is_none() {
        bail!("--host {} needs --api-key-file, so only those with the key can use the models", o.host);
    }
    Ok(())
}

/// A key file must be the owner's alone and not a link.
pub fn check_key_file(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    fetch::refuse_link(path)?;
    let m = std::fs::metadata(path).with_context(|| format!("there is no key file at {}", path.display()))?;
    if m.mode() & 0o077 != 0 {
        bail!("{} can be read by others; it must be readable by its owner only (chmod 600)", path.display());
    }
    let text = std::fs::read_to_string(path)?;
    if text.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with('#')) {
        bail!("{} holds no key", path.display());
    }
    Ok(())
}

/// The preset llama-server reads: the profile's settings, each model's file from the catalog.
pub fn preset_text(c: &Catalog, p: &Profile, files: &Path) -> anyhow::Result<String> {
    let mut s = String::from("version = 1\n\n[*]\n");
    for (k, v) in &p.all {
        s.push_str(&format!("{k} = {v}\n"));
    }
    for id in &p.models {
        let m = c.model(id).with_context(|| format!("model {id} is not in the catalog"))?;
        s.push_str(&format!("\n[{id}]\nmodel = {}\n", files.join(&m.file).display()));
        for (k, v) in p.model.get(id).into_iter().flatten() {
            s.push_str(&format!("{k} = {v}\n"));
        }
    }
    Ok(s)
}

/// Every file of the profile is on this machine and checked, and the person accepted this exact plan.
pub fn check_ready(c: &Catalog, p: &Profile, layout: &Layout) -> anyhow::Result<()> {
    let acc = plan::read_accepted(layout).context("nothing has been accepted yet; run `plan`, then `fetch --accept`")?;
    let files = plan::files_for(c, p, layout)?;
    for f in &files {
        if !f.present {
            bail!("{} is not downloaded and checked; run `fetch`", f.file);
        }
        if !acc.files.iter().any(|a| a.file == f.file && a.sha256 == f.sha256 && a.licence == f.licence) {
            bail!("{} was not part of what was accepted; show the plan again and ask", f.file);
        }
    }
    Ok(())
}

pub fn runner_dir(c: &Catalog, layout: &Layout) -> PathBuf {
    layout.runner_root().join(&c.runner.folder)
}

/// llama-server reads settings from the environment too (LLAMA_ARG_*, HF_TOKEN, its cache folder). It gets
/// only what it needs: its own libraries, an empty cache of its own (so it offers no other model it finds), and
/// nothing that could change where it listens or what it loads.
fn clean_env(cmd: &mut Command, dir: &Path, cache: &Path) {
    cmd.env_clear();
    for keep in ["HOME", "PATH", "LANG", "XDG_RUNTIME_DIR"] {
        if let Some(v) = std::env::var_os(keep) {
            cmd.env(keep, v);
        }
    }
    cmd.env("LD_LIBRARY_PATH", dir).env("LLAMA_CACHE", cache);
}

/// The graphics devices llama.cpp itself sees.
pub fn runner_devices(c: &Catalog, layout: &Layout) -> anyhow::Result<Vec<hw::Device>> {
    let dir = runner_dir(c, layout);
    let mut cmd = Command::new(dir.join("llama-server"));
    clean_env(&mut cmd, &dir, &layout.runner_root().join("cache"));
    let o = cmd
        .arg("--list-devices")
        .output()
        .with_context(|| format!("cannot run llama-server in {}", dir.display()))?;
    let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    if !o.status.success() {
        bail!("llama-server could not start: {}", text.lines().last().unwrap_or("").trim());
    }
    Ok(hw::parse_list_devices(&text))
}

pub fn profile_to_run<'a>(c: &'a Catalog, layout: &Layout, asked: Option<&str>) -> anyhow::Result<&'a Profile> {
    match asked {
        Some(name) => c.profile(name),
        None => {
            let acc = plan::read_accepted(layout).context("nothing has been accepted yet")?;
            c.profile(&acc.profile)
        }
    }
}

/// Stops other processes of the same user from reading this one's memory or environment through /proc or a
/// debugger (`prctl(PR_SET_DUMPABLE, 0)`). It covers the checks before llama-server takes over: a new program
/// starts dumpable again, and llama-server gets a cleared environment (`clean_env`).
pub fn not_dumpable() -> std::io::Result<()> {
    const PR_SET_DUMPABLE: std::ffi::c_int = 4;
    unsafe extern "C" {
        fn prctl(option: std::ffi::c_int, ...) -> std::ffi::c_int;
    }
    let zero: std::ffi::c_ulong = 0;
    // SAFETY: PR_SET_DUMPABLE takes one integer argument and touches no memory of ours.
    if unsafe { prctl(PR_SET_DUMPABLE, zero, zero, zero, zero) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// What to add when llama.cpp finds no card: the missing Vulkan loader, else the card's driver.
fn vulkan_hint(missing: &[hw::Need]) -> String {
    match missing.first() {
        Some(n) => format!("This machine needs {}: {}.", n.library, n.how.join("; ")),
        None => "The card's Vulkan driver may be missing: mesa-vulkan-drivers on Ubuntu, Debian and Fedora; \
                 vulkan-radeon (AMD) or vulkan-intel (Intel) on Arch; NVIDIA's own driver for NVIDIA cards."
            .into(),
    }
}

/// Checks everything, writes the preset, and replaces this process with llama-server.
pub fn serve(c: &Catalog, layout: &Layout, o: &Options) -> anyhow::Result<()> {
    not_dumpable().context("cannot make this process private to other programs (prctl)")?;
    check_listen(o)?;
    if let Some(k) = &o.api_key_file {
        check_key_file(k)?;
    }
    let p = profile_to_run(c, layout, o.profile.as_deref())?;
    check_ready(c, p, layout)?;
    // A system update can take a library away after the download.
    if let Some(n) = hw::missing_libraries(&c.runner.needs).first() {
        bail!("this machine needs {} first: {}. {}", n.library, n.what, n.how.join("; "));
    }
    if p.min_device_mib > 0 {
        let devices = runner_devices(c, layout)?;
        if !devices.iter().any(|d| d.mib >= p.min_device_mib) {
            return Err(WrongHardware(format!(
                "profile {} needs a graphics card with at least {} MiB, and llama.cpp found none it can use. \
                 {} Or run it with --profile cpu instead",
                p.name,
                p.min_device_mib,
                vulkan_hint(&hw::missing_libraries(&p.needs))
            ))
            .into());
        }
    }
    plan::write_private(&layout.preset(), &preset_text(c, p, &layout.files())?)?;
    let dir = runner_dir(c, layout);
    let cache = layout.runner_root().join("cache");
    fetch::refuse_link(&cache)?;
    std::fs::create_dir_all(&cache)?;
    let mut cmd = Command::new(dir.join("llama-server"));
    clean_env(&mut cmd, &dir, &cache);
    cmd.args(["--host", &o.host, "--port", &o.port.to_string(), "--models-max", "2", "--no-webui"])
        .arg("--models-preset")
        .arg(layout.preset());
    if let Some(k) = &o.api_key_file {
        cmd.arg("--api-key-file").arg(k);
    }
    if p.min_device_mib == 0 {
        cmd.args(["--device", "none"]);
    }
    use std::os::unix::process::CommandExt;
    let err = cmd.exec();
    Err(err).context("cannot start llama-server")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(host: &str, beyond: bool, key: bool) -> Options {
        Options {
            profile: None,
            host: host.into(),
            port: 8706,
            api_key_file: key.then(|| PathBuf::from("/k")),
            listen_beyond_loopback: beyond,
        }
    }

    #[test]
    fn it_listens_beyond_this_machine_only_when_asked_twice_and_keyed() {
        assert!(check_listen(&opts("127.0.0.1", false, false)).is_ok());
        assert!(check_listen(&opts("0.0.0.0", false, true)).is_err());
        assert!(check_listen(&opts("0.0.0.0", true, false)).is_err());
        assert!(check_listen(&opts("localhost", false, false)).is_err());
        assert!(check_listen(&opts("0.0.0.0", true, true)).is_ok());
    }

    #[test]
    fn serve_makes_its_process_not_dumpable() {
        const PR_GET_DUMPABLE: std::ffi::c_int = 3;
        unsafe extern "C" {
            fn prctl(option: std::ffi::c_int, ...) -> std::ffi::c_int;
        }
        not_dumpable().unwrap();
        let zero: std::ffi::c_ulong = 0;
        assert_eq!(unsafe { prctl(PR_GET_DUMPABLE, zero, zero, zero, zero) }, 0);
    }

    #[test]
    fn llama_server_gets_none_of_the_callers_llama_settings() {
        let mut cmd = Command::new("true");
        unsafe { std::env::set_var("LLAMA_ARG_HOST", "0.0.0.0") };
        clean_env(&mut cmd, Path::new("/r"), Path::new("/r/cache"));
        let envs: Vec<_> = cmd.get_envs().map(|(k, v)| (k.to_owned(), v.map(|v| v.to_owned()))).collect();
        assert!(envs.iter().all(|(k, _)| k != "LLAMA_ARG_HOST" && k != "HF_TOKEN"));
        assert!(envs.iter().any(|(k, v)| k == "LLAMA_CACHE" && v.as_deref() == Some(std::ffi::OsStr::new("/r/cache"))));
    }

    #[test]
    fn a_key_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let k = d.path().join("key");
        std::fs::write(&k, "secret\n").unwrap();
        std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(check_key_file(&k).is_err());
        std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(check_key_file(&k).is_ok());
        std::fs::write(&k, "\n").unwrap();
        assert!(check_key_file(&k).is_err());
    }

    #[test]
    fn the_preset_is_the_profile_with_the_catalog_files() {
        let c = Catalog::builtin().unwrap();
        let t = preset_text(&c, c.profile("gpu-8gb").unwrap(), Path::new("/d/files")).unwrap();
        assert!(t.starts_with("version = 1\n\n[*]\nflash-attn = on\njinja = true\nparallel = 1\n"));
        assert!(t.contains("\n[qwen3.5-4b]\nmodel = /d/files/Qwen3.5-4B-Q4_K_M.gguf\n"));
        for line in ["reasoning-budget = 0", "presence-penalty = 1.5", "top-k = 20", "top-p = 0.95", "ctx-size = 32768", "pooling = last"] {
            assert!(t.contains(line), "{line}");
        }
        let cpu = preset_text(&c, c.profile("cpu").unwrap(), Path::new("/d/files")).unwrap();
        assert!(cpu.contains("n-gpu-layers = 0") && !cpu.contains("n-gpu-layers = 99"));
    }
}
