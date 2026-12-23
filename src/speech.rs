//! The optional speech models: a plan, an acceptance and a folder of their own, under `<data>/speech/`. Nothing
//! here touches the chat and embeddings plan, its acceptance or its files. The program does not run these models;
//! another program reads the folder.

use crate::catalog::{Speech, SpeechCatalog, licence_allowed};
use crate::fetch;
use crate::hw;
use crate::plan::{AcceptedFile, Layout, write_private};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize)]
pub struct SpeechPlan {
    pub id: String,
    pub models: Vec<PlanModel>,
    pub download_bytes: u64,
    pub free_bytes: Option<u64>,
    pub licences: Vec<String>,
    /// True when there is room for what is still to download.
    pub ready: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanModel {
    pub id: String,
    pub name: String,
    pub role: String,
    pub maker: String,
    pub prepared_by: String,
    pub licence: String,
    pub licence_source: String,
    /// The folder the files land in, which the program that runs the model reads.
    pub path: PathBuf,
    pub files: Vec<PlanFile>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanFile {
    pub file: String,
    pub source: String,
    pub size: u64,
    pub sha256: String,
    /// Already on this machine and checked: nothing to download for it.
    pub present: bool,
}

/// The record of what the person accepted for speech: the plan id, when, and every file with its licence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Accepted {
    pub plan: String,
    pub accepted_at: String,
    pub files: Vec<AcceptedFile>,
}

pub fn folder(layout: &Layout, s: &Speech) -> PathBuf {
    layout.speech().join(&s.folder)
}

fn host(url: &str) -> String {
    url.split("//").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string()
}

/// The speech plan's id: a digest of every model's id and every file's name, address, SHA-256 and licence.
/// Accepting it accepts exactly these files; any change to any of them is a different plan, asked again.
pub fn plan_id(c: &SpeechCatalog) -> String {
    let mut h = Sha256::new();
    for s in &c.speech {
        h.update(b"\x01");
        h.update(s.id.as_bytes());
        for f in &s.file {
            for part in [&f.file, &f.url, &f.sha256, &s.licence] {
                h.update(b"\0");
                h.update(part.as_bytes());
            }
        }
    }
    hex::encode(h.finalize())[..16].to_string()
}

pub fn make(c: &SpeechCatalog, layout: &Layout) -> anyhow::Result<SpeechPlan> {
    let mut models = vec![];
    for s in &c.speech {
        licence_allowed(&s.licence)?;
        let dir = folder(layout, s);
        let files = s
            .file
            .iter()
            .map(|f| PlanFile {
                file: f.file.clone(),
                source: host(&f.url),
                size: f.size,
                sha256: f.sha256.clone(),
                present: fetch::is_checked(&dir.join(&f.file), &f.sha256),
            })
            .collect();
        models.push(PlanModel {
            id: s.id.clone(),
            name: s.name.clone(),
            role: s.role.clone(),
            maker: s.maker.clone(),
            prepared_by: s.prepared_by.clone(),
            licence: s.licence.clone(),
            licence_source: s.licence_source.clone(),
            path: dir,
            files,
        });
    }
    let download_bytes = models.iter().flat_map(|m| &m.files).filter(|f| !f.present).map(|f| f.size).sum();
    let free_bytes = hw::free_bytes(&layout.root);
    let mut licences: Vec<String> = models.iter().map(|m| m.licence.clone()).collect();
    licences.sort();
    licences.dedup();
    Ok(SpeechPlan {
        id: plan_id(c),
        models,
        download_bytes,
        free_bytes,
        licences,
        ready: free_bytes.is_none_or(|f| f > download_bytes),
    })
}

pub fn read_accepted(layout: &Layout) -> Option<Accepted> {
    toml::from_str(&std::fs::read_to_string(layout.speech_accepted()).ok()?).ok()
}

/// Downloads the speech plan the person accepted, by its id. Refuses when the id is not the current plan's.
/// The acceptance is written only once every file is in place and checked.
pub fn fetch(
    c: &SpeechCatalog,
    accept: &str,
    layout: &Layout,
    sources: fetch::Sources,
    now: &str,
    report: &mut dyn FnMut(&str),
) -> anyhow::Result<Accepted> {
    let plan = make(c, layout)?;
    if accept != plan.id {
        bail!("the accepted speech plan {accept} is not the current plan {}; show the plan again and ask", plan.id);
    }
    if !plan.ready {
        bail!("there is not enough free disk space; nothing was downloaded");
    }
    for d in [&layout.root, &layout.speech()] {
        fetch::refuse_link(d)?;
        std::fs::create_dir_all(d)?;
    }
    let mut files = vec![];
    for s in &c.speech {
        let dir = folder(layout, s);
        fetch::refuse_link(&dir)?;
        std::fs::create_dir_all(&dir)?;
        for f in &s.file {
            let name = format!("{}/{}", s.folder, f.file);
            report(&format!("file {name} {}", f.size));
            let mut last = 0u64;
            fetch::download(&f.url, &dir.join(&f.file), f.size, &f.sha256, sources, &mut |got, size| {
                if got != last {
                    last = got;
                    report(&format!("progress {name} {got} {size}"));
                }
            })?;
            report(&format!("checked {name}"));
            files.push(AcceptedFile { file: name, sha256: f.sha256.clone(), licence: s.licence.clone() });
        }
    }
    let acc = Accepted { plan: plan.id, accepted_at: now.into(), files };
    write_private(&layout.speech_accepted(), &toml::to_string(&acc)?)?;
    Ok(acc)
}

/// Deletes `<data>/speech/`: the speech files and their acceptance, and nothing else.
pub fn remove(layout: &Layout) -> anyhow::Result<()> {
    let dir = layout.speech();
    fetch::refuse_link(&dir)?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat() -> SpeechCatalog {
        SpeechCatalog::builtin().unwrap()
    }

    /// A catalog folder whose speech files are small local files, with their real SHA-256.
    fn mirror(root: &std::path::Path) -> SpeechCatalog {
        let src = root.join("mirror");
        std::fs::create_dir_all(src.join("catalog")).unwrap();
        let mut text = String::new();
        text += "[[speech]]\nid = \"parakeet-tdt-0.6b-v3\"\nname = \"Parakeet TDT 0.6B v3\"\nrole = \"dictation\"\n";
        text += "maker = \"NVIDIA\"\nprepared_by = \"istupakov\"\nlicence = \"CC-BY-4.0\"\n";
        text += "licence_source = \"https://example.org/README.md\"\nfolder = \"parakeet-tdt-0.6b-v3\"\n";
        for (name, body) in [("encoder-model.int8.onnx", "enc"), ("decoder_joint-model.int8.onnx", "dec"), ("vocab.txt", "a\nb\n")] {
            let p = src.join(name);
            std::fs::write(&p, body).unwrap();
            let sha = fetch::sha256_file(&p).unwrap();
            text += &format!("\n[[speech.file]]\nfile = \"{name}\"\nurl = \"file://{}\"\nsize = {}\nsha256 = \"{sha}\"\n", p.display(), body.len());
        }
        std::fs::write(src.join("catalog/speech.toml"), text).unwrap();
        SpeechCatalog::from_dir(&src).unwrap()
    }

    #[test]
    fn the_plan_names_every_file_and_downloads_nothing() {
        let d = tempfile::tempdir().unwrap();
        let layout = Layout { root: d.path().join("data") };
        let plan = make(&cat(), &layout).unwrap();
        assert_eq!(plan.models.len(), 1);
        assert_eq!(plan.models[0].files.len(), 3);
        assert_eq!(plan.download_bytes, 636386400 + 23543873 + 93939);
        assert_eq!(plan.licences, ["CC-BY-4.0"]);
        assert_eq!(plan.models[0].path, layout.root.join("speech/parakeet-tdt-0.6b-v3"));
        assert!(!layout.root.exists(), "making a plan writes nothing");
    }

    #[test]
    fn the_plan_id_changes_with_any_file() {
        let c = cat();
        let a = plan_id(&c);
        for i in 0..c.speech[0].file.len() {
            let mut c2 = c.clone();
            c2.speech[0].file[i].sha256 = "1".repeat(64);
            assert_ne!(a, plan_id(&c2), "file {i}");
        }
        let mut c3 = c.clone();
        c3.speech[0].file[2].url.push('x');
        assert_ne!(a, plan_id(&c3));
        let mut c4 = c.clone();
        c4.speech[0].id = "other".into();
        assert_ne!(a, plan_id(&c4));
    }

    #[test]
    fn a_wrong_acceptance_downloads_nothing() {
        let d = tempfile::tempdir().unwrap();
        let c = mirror(d.path());
        let layout = Layout { root: d.path().join("data") };
        let err = fetch(&c, "0000000000000000", &layout, fetch::Sources::TestMirror, "now", &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("not the current plan"));
        assert!(!layout.root.exists());
    }

    #[test]
    fn an_accepted_fetch_lands_the_files_and_then_the_acceptance() {
        let d = tempfile::tempdir().unwrap();
        let c = mirror(d.path());
        let layout = Layout { root: d.path().join("data") };
        let id = make(&c, &layout).unwrap().id;
        let acc = fetch(&c, &id, &layout, fetch::Sources::TestMirror, "now", &mut |_| {}).unwrap();
        assert_eq!(acc.files.len(), 3);
        let dir = layout.speech().join("parakeet-tdt-0.6b-v3");
        assert_eq!(std::fs::read_to_string(dir.join("vocab.txt")).unwrap(), "a\nb\n");
        assert!(dir.join("encoder-model.int8.onnx").exists() && dir.join("decoder_joint-model.int8.onnx").exists());
        assert_eq!(read_accepted(&layout).unwrap(), acc);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(layout.speech_accepted()).unwrap().permissions().mode() & 0o777, 0o600);
        let again = make(&c, &layout).unwrap();
        assert!(again.models[0].files.iter().all(|f| f.present) && again.download_bytes == 0);
        assert!(!layout.accepted().exists(), "the chat and embeddings acceptance is not touched");
    }

    #[test]
    fn the_https_rule_holds_for_speech_files() {
        let d = tempfile::tempdir().unwrap();
        let c = mirror(d.path());
        let layout = Layout { root: d.path().join("data") };
        let id = make(&c, &layout).unwrap().id;
        let err = fetch(&c, &id, &layout, fetch::Sources::HttpsOnly, "now", &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("not an https:// address"));
        assert!(!layout.speech_accepted().exists());
    }

    #[test]
    fn remove_deletes_only_the_speech_folder() {
        let d = tempfile::tempdir().unwrap();
        let c = mirror(d.path());
        let layout = Layout { root: d.path().join("data") };
        let id = make(&c, &layout).unwrap().id;
        fetch(&c, &id, &layout, fetch::Sources::TestMirror, "now", &mut |_| {}).unwrap();
        std::fs::create_dir_all(layout.files()).unwrap();
        std::fs::write(layout.files().join("Qwen3.5-4B-Q4_K_M.gguf"), b"keep").unwrap();
        std::fs::write(layout.accepted(), b"keep").unwrap();
        remove(&layout).unwrap();
        assert!(!layout.speech().exists());
        assert!(layout.files().join("Qwen3.5-4B-Q4_K_M.gguf").exists() && layout.accepted().exists());
        remove(&layout).unwrap();
    }
}
