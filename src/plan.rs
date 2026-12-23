//! The plan: everything a profile would download, stated before any byte moves, and the acceptance that binds
//! a download to exactly that plan.

use crate::catalog::{Catalog, Profile, licence_allowed};
use crate::fetch;
use crate::hw::{self, Device, Need};
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Where everything lives, under one data folder.
#[derive(Clone, Debug)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn files(&self) -> PathBuf {
        self.root.join("files")
    }
    pub fn runner_root(&self) -> PathBuf {
        self.root.join("runner")
    }
    pub fn accepted(&self) -> PathBuf {
        self.root.join("accepted.toml")
    }
    pub fn preset(&self) -> PathBuf {
        self.root.join("preset.ini")
    }
    /// The speech models and their own acceptance, apart from everything above.
    pub fn speech(&self) -> PathBuf {
        self.root.join("speech")
    }
    pub fn speech_accepted(&self) -> PathBuf {
        self.speech().join("accepted.toml")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlanFile {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub maker: String,
    pub prepared_by: String,
    pub licence: String,
    pub licence_source: String,
    pub file: String,
    pub source: String,
    pub size: u64,
    pub sha256: String,
    /// Already on this machine and checked: nothing to download for it.
    pub present: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub id: String,
    pub profile: String,
    pub profile_summary: String,
    pub device: Option<Device>,
    pub files: Vec<PlanFile>,
    pub download_bytes: u64,
    pub free_bytes: Option<u64>,
    pub needs: Vec<Need>,
    pub licences: Vec<String>,
    /// True when nothing stops a download: the libraries are there and so is the space.
    pub ready: bool,
}

/// The profile for this machine: the largest graphics device that meets a profile's minimum, else the
/// processor-only profile (minimum 0).
pub fn choose_profile<'a>(c: &'a Catalog, devices: &[Device]) -> anyhow::Result<(&'a Profile, Option<Device>)> {
    let mut gpu: Vec<&Profile> = c.profiles.iter().filter(|p| p.min_device_mib > 0).collect();
    gpu.sort_by(|a, b| b.min_device_mib.cmp(&a.min_device_mib));
    for p in gpu {
        if let Some(d) = devices.iter().find(|d| d.mib >= p.min_device_mib) {
            return Ok((p, Some(d.clone())));
        }
    }
    let cpu = c.profiles.iter().find(|p| p.min_device_mib == 0).context("the catalog has no processor-only profile")?;
    Ok((cpu, None))
}

pub fn files_for(c: &Catalog, p: &Profile, layout: &Layout) -> anyhow::Result<Vec<PlanFile>> {
    let host = |url: &str| url.split("//").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string();
    let r = &c.runner;
    let mut out = vec![PlanFile {
        kind: "runner".into(),
        id: format!("llama.cpp-{}", r.build),
        name: r.name.clone(),
        maker: r.maker.clone(),
        prepared_by: String::new(),
        licence: r.licence.clone(),
        licence_source: r.licence_source.clone(),
        file: r.file.clone(),
        source: host(&r.url),
        size: r.size,
        sha256: r.sha256.clone(),
        present: fetch::is_checked(&layout.files().join(&r.file), &r.sha256),
    }];
    for id in &p.models {
        let m = c.model(id).with_context(|| format!("model {id} is not in the catalog"))?;
        licence_allowed(&m.licence).with_context(|| format!("model {id}"))?;
        out.push(PlanFile {
            kind: m.role.clone(),
            id: m.id.clone(),
            name: m.name.clone(),
            maker: m.maker.clone(),
            prepared_by: m.prepared_by.clone(),
            licence: m.licence.clone(),
            licence_source: m.licence_source.clone(),
            file: m.file.clone(),
            source: host(&m.url),
            size: m.size,
            sha256: m.sha256.clone(),
            present: fetch::is_checked(&layout.files().join(&m.file), &m.sha256),
        });
    }
    Ok(out)
}

/// The plan's id: a digest of the profile and every file's name, address, SHA-256 and licence. Accepting it
/// accepts exactly these files; any change to any of them is a different plan, asked again.
pub fn plan_id(c: &Catalog, p: &Profile) -> String {
    let mut h = Sha256::new();
    h.update(p.name.as_bytes());
    let r = &c.runner;
    for (file, url, sha, licence) in std::iter::once((&r.file, &r.url, &r.sha256, &r.licence)).chain(
        p.models.iter().filter_map(|id| c.model(id)).map(|m| (&m.file, &m.url, &m.sha256, &m.licence)),
    ) {
        for part in [file, url, sha, licence] {
            h.update(b"\0");
            h.update(part.as_bytes());
        }
    }
    hex::encode(h.finalize())[..16].to_string()
}

/// The system libraries a profile runs on: the runner's own, then the profile's.
fn needed_libraries(c: &Catalog, p: &Profile) -> Vec<String> {
    c.runner.needs.iter().chain(&p.needs).cloned().collect()
}

pub fn make(c: &Catalog, profile: Option<&str>, layout: &Layout) -> anyhow::Result<Plan> {
    let (p, device) = match profile {
        Some(name) => (c.profile(name)?, None),
        None => choose_profile(c, &hw::devices_before_download())?,
    };
    let files = files_for(c, p, layout)?;
    let download_bytes = files.iter().filter(|f| !f.present).map(|f| f.size).sum();
    let free_bytes = hw::free_bytes(&layout.root);
    let needs = hw::missing_libraries(&needed_libraries(c, p));
    let mut licences: Vec<String> = files.iter().map(|f| f.licence.clone()).collect();
    licences.sort();
    licences.dedup();
    // The runner archive is unpacked beside itself, so it needs its own size twice.
    let room = download_bytes + c.runner.size;
    let ready = needs.is_empty() && free_bytes.is_none_or(|f| f > room);
    Ok(Plan {
        id: plan_id(c, p),
        profile: p.name.clone(),
        profile_summary: p.summary.clone(),
        device,
        files,
        download_bytes,
        free_bytes,
        needs,
        licences,
        ready,
    })
}

/// The record of what the person accepted: the plan id, when, and every file with its licence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Accepted {
    pub plan: String,
    pub profile: String,
    pub accepted_at: String,
    pub files: Vec<AcceptedFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AcceptedFile {
    pub file: String,
    pub sha256: String,
    pub licence: String,
}

pub fn read_accepted(layout: &Layout) -> Option<Accepted> {
    toml::from_str(&std::fs::read_to_string(layout.accepted()).ok()?).ok()
}

/// Downloads the plan the person accepted, by its id. Refuses when the id is not the current plan's, so an
/// acceptance can never cover a file the person was not shown.
pub fn fetch(
    c: &Catalog,
    profile: Option<&str>,
    accept: &str,
    layout: &Layout,
    sources: fetch::Sources,
    now: &str,
    report: &mut dyn FnMut(&str),
) -> anyhow::Result<Accepted> {
    let plan = make(c, profile, layout)?;
    if accept != plan.id {
        bail!("the accepted plan {accept} is not the current plan {}; show the plan again and ask", plan.id);
    }
    if !plan.needs.is_empty() {
        let libs: Vec<_> = plan.needs.iter().map(|n| n.library.as_str()).collect();
        bail!("this machine needs {} first; nothing was downloaded", libs.join(", "));
    }
    if !plan.ready {
        bail!("there is not enough free disk space; nothing was downloaded");
    }
    for d in [&layout.root, &layout.files(), &layout.runner_root()] {
        fetch::refuse_link(d)?;
        std::fs::create_dir_all(d)?;
    }
    let urls: Vec<(&PlanFile, &str)> = plan
        .files
        .iter()
        .map(|f| {
            let url = if f.kind == "runner" { c.runner.url.as_str() } else { c.model(&f.id).map(|m| m.url.as_str()).unwrap_or("") };
            (f, url)
        })
        .collect();
    for (f, url) in urls {
        let dest = layout.files().join(&f.file);
        report(&format!("file {} {}", f.file, f.size));
        let mut last = 0u64;
        fetch::download(url, &dest, f.size, &f.sha256, sources, &mut |got, size| {
            if got != last {
                last = got;
                report(&format!("progress {} {got} {size}", f.file));
            }
        })?;
        report(&format!("checked {}", f.file));
    }
    let r = &c.runner;
    if !layout.runner_root().join(&r.folder).join("llama-server").exists() {
        fetch::unpack_runner(&layout.files().join(&r.file), &layout.runner_root(), &r.folder)?;
        report(&format!("unpacked {}", r.folder));
    }
    let acc = Accepted {
        plan: plan.id.clone(),
        profile: plan.profile.clone(),
        accepted_at: now.into(),
        files: plan.files.iter().map(|f| AcceptedFile { file: f.file.clone(), sha256: f.sha256.clone(), licence: f.licence.clone() }).collect(),
    };
    write_private(&layout.accepted(), &toml::to_string(&acc)?)?;
    Ok(acc)
}

/// Writes a file only its owner can read, through a temporary file and a rename; never through a link.
pub fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    fetch::refuse_link(path)?;
    let tmp = PathBuf::from(format!("{}.new", path.display()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat() -> Catalog {
        Catalog::builtin().unwrap()
    }

    #[test]
    fn an_8_gb_card_gets_the_gpu_profile_and_anything_smaller_the_processor() {
        let c = cat();
        let card = |mib| vec![Device { name: "card".into(), mib }];
        assert_eq!(choose_profile(&c, &card(12288)).unwrap().0.name, "gpu-8gb");
        assert_eq!(choose_profile(&c, &card(8192)).unwrap().0.name, "gpu-8gb");
        assert_eq!(choose_profile(&c, &card(4096)).unwrap().0.name, "cpu");
        assert_eq!(choose_profile(&c, &[]).unwrap().0.name, "cpu");
    }

    #[test]
    fn the_plan_names_every_file_with_its_size_and_licence_and_downloads_nothing() {
        let d = tempfile::tempdir().unwrap();
        let layout = Layout { root: d.path().join("data") };
        let plan = make(&cat(), Some("gpu-8gb"), &layout).unwrap();
        assert_eq!(plan.files.len(), 3);
        assert!(plan.files.iter().all(|f| f.size > 0 && ["Apache-2.0", "MIT"].contains(&f.licence.as_str())));
        assert_eq!(plan.download_bytes, plan.files.iter().map(|f| f.size).sum::<u64>());
        assert!(!layout.root.exists(), "making a plan writes nothing");
    }

    #[test]
    fn only_the_graphics_card_profile_needs_the_vulkan_loader() {
        let c = cat();
        let gpu = needed_libraries(&c, c.profile("gpu-8gb").unwrap());
        let cpu = needed_libraries(&c, c.profile("cpu").unwrap());
        assert_eq!(cpu, ["libgomp.so.1", "libssl.so.3", "libcrypto.so.3"]);
        assert_eq!(gpu[..3], cpu[..]);
        assert_eq!(gpu[3..], ["libvulkan.so.1"]);
    }

    #[test]
    fn the_plan_id_changes_with_any_file() {
        let c = cat();
        let p = c.profile("gpu-8gb").unwrap().clone();
        let a = plan_id(&c, &p);
        let mut c2 = c.clone();
        c2.models[0].sha256 = "1".repeat(64);
        assert_ne!(a, plan_id(&c2, &p));
        let mut c3 = c.clone();
        c3.runner.url.push('x');
        assert_ne!(a, plan_id(&c3, &p));
        assert_ne!(a, plan_id(&c, c.profile("cpu").unwrap()));
    }

    #[test]
    fn a_stale_acceptance_downloads_nothing() {
        let d = tempfile::tempdir().unwrap();
        let layout = Layout { root: d.path().join("data") };
        let err = fetch(&cat(), Some("cpu"), "0000000000000000", &layout, fetch::Sources::HttpsOnly, "now", &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("not the current plan"));
        assert!(!layout.root.exists());
    }
}
