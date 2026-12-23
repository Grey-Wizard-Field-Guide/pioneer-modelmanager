//! What can be downloaded and how it is run: the pinned models, the pinned llama.cpp build, the hardware
//! profiles, and the optional speech model. The files under `catalog/` and `profiles/` are built into the program;
//! `--catalog DIR` reads the same layout from a folder instead (used by tests with a local mirror).

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The only licences a downloadable file may carry.
pub const ALLOWED_LICENCES: [&str; 3] = ["Apache-2.0", "MIT", "CC-BY-4.0"];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub role: String,
    pub maker: String,
    #[serde(default)]
    pub prepared_by: String,
    pub licence: String,
    pub licence_source: String,
    pub file: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Runner {
    pub build: String,
    pub name: String,
    pub maker: String,
    pub licence: String,
    pub licence_source: String,
    pub url: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub folder: String,
    #[serde(default)]
    pub needs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Profile {
    pub name: String,
    pub summary: String,
    /// The smallest graphics device this profile runs on, in MiB; 0 for the processor alone.
    pub min_device_mib: u64,
    /// System libraries this profile needs besides the runner's own.
    #[serde(default)]
    pub needs: Vec<String>,
    pub models: Vec<String>,
    #[serde(default)]
    pub all: BTreeMap<String, String>,
    #[serde(default)]
    pub model: BTreeMap<String, BTreeMap<String, String>>,
}

/// A speech model: a folder of pinned files that another program reads. It is offered, accepted and removed
/// apart from the chat and embeddings models.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Speech {
    pub id: String,
    pub name: String,
    pub role: String,
    pub maker: String,
    #[serde(default)]
    pub prepared_by: String,
    pub licence: String,
    pub licence_source: String,
    pub folder: String,
    pub file: Vec<SpeechFile>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SpeechFile {
    pub file: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug)]
pub struct SpeechCatalog {
    pub speech: Vec<Speech>,
}

#[derive(Deserialize)]
struct SpeechToml {
    speech: Vec<Speech>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub runner: Runner,
    pub profiles: Vec<Profile>,
}

#[derive(Deserialize)]
struct ModelsFile {
    model: Vec<Model>,
}

const BUILTIN_MODELS: &str = include_str!("../catalog/models.toml");
const BUILTIN_RUNNER: &str = include_str!("../catalog/llama-cpp.toml");
const BUILTIN_SPEECH: &str = include_str!("../catalog/speech.toml");
const BUILTIN_PROFILES: [&str; 2] = [include_str!("../profiles/gpu-8gb.toml"), include_str!("../profiles/cpu.toml")];

impl Catalog {
    pub fn builtin() -> anyhow::Result<Catalog> {
        Catalog::parse(BUILTIN_MODELS, BUILTIN_RUNNER, &BUILTIN_PROFILES)
    }

    pub fn from_dir(dir: &Path) -> anyhow::Result<Catalog> {
        let read = |p: &Path| std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display()));
        let models = read(&dir.join("catalog/models.toml"))?;
        let runner = read(&dir.join("catalog/llama-cpp.toml"))?;
        let mut names: Vec<_> = std::fs::read_dir(dir.join("profiles"))
            .with_context(|| format!("{} has no profiles folder", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        names.sort();
        let profiles = names.iter().map(|p| read(p)).collect::<anyhow::Result<Vec<_>>>()?;
        let refs: Vec<&str> = profiles.iter().map(String::as_str).collect();
        Catalog::parse(&models, &runner, &refs)
    }

    pub fn parse(models: &str, runner: &str, profiles: &[&str]) -> anyhow::Result<Catalog> {
        let models = toml::from_str::<ModelsFile>(models).context("the model catalog is not valid")?.model;
        let runner = toml::from_str::<Runner>(runner).context("the llama.cpp catalog is not valid")?;
        let profiles = profiles
            .iter()
            .map(|p| toml::from_str::<Profile>(p).context("a profile is not valid"))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let c = Catalog { models, runner, profiles };
        c.check()?;
        Ok(c)
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }

    pub fn profile(&self, name: &str) -> anyhow::Result<&Profile> {
        self.profiles.iter().find(|p| p.name == name).with_context(|| {
            let names: Vec<_> = self.profiles.iter().map(|p| p.name.as_str()).collect();
            format!("there is no profile \"{name}\"; the profiles are {}", names.join(", "))
        })
    }

    /// Every rule a catalog must keep. A catalog that breaks one is refused whole: nothing is offered from it.
    fn check(&self) -> anyhow::Result<()> {
        let mut ids = BTreeSet::new();
        let mut files = BTreeSet::new();
        for m in &self.models {
            licence_allowed(&m.licence).with_context(|| format!("model {}", m.id))?;
            pinned(&m.sha256, m.size).with_context(|| format!("model {}", m.id))?;
            safe_name(&m.file).with_context(|| format!("model {}", m.id))?;
            safe_key(&m.id).with_context(|| format!("model {}", m.id))?;
            if !ids.insert(m.id.clone()) || !files.insert(m.file.clone()) {
                bail!("model {} appears twice in the catalog", m.id);
            }
        }
        let r = &self.runner;
        licence_allowed(&r.licence).context("the llama.cpp build")?;
        pinned(&r.sha256, r.size).context("the llama.cpp build")?;
        safe_name(&r.file).context("the llama.cpp build")?;
        safe_name(&r.folder).context("the llama.cpp build")?;
        safe_key(&r.build).context("the llama.cpp build")?;
        for p in &self.profiles {
            safe_key(&p.name).with_context(|| format!("profile {}", p.name))?;
            for id in &p.models {
                if self.model(id).is_none() {
                    bail!("profile {} names model {id}, which is not in the catalog", p.name);
                }
            }
            for (k, v) in p.all.iter().chain(p.model.values().flatten()) {
                safe_setting(k, v).with_context(|| format!("profile {}", p.name))?;
            }
            for id in p.model.keys() {
                if !p.models.contains(id) {
                    bail!("profile {} has settings for {id}, which it does not run", p.name);
                }
            }
        }
        Ok(())
    }
}

impl SpeechCatalog {
    pub fn builtin() -> anyhow::Result<SpeechCatalog> {
        SpeechCatalog::parse(BUILTIN_SPEECH)
    }

    /// `catalog/speech.toml` in a catalog folder. Only the speech commands read it, so a folder without one still
    /// serves every other command.
    pub fn from_dir(dir: &Path) -> anyhow::Result<SpeechCatalog> {
        let p = dir.join("catalog/speech.toml");
        let text = std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?;
        SpeechCatalog::parse(&text)
    }

    pub fn parse(text: &str) -> anyhow::Result<SpeechCatalog> {
        let speech = toml::from_str::<SpeechToml>(text).context("the speech catalog is not valid")?.speech;
        let c = SpeechCatalog { speech };
        c.check()?;
        Ok(c)
    }

    /// The same rules as the models: an allowed licence, every file pinned, plain names, nothing twice.
    fn check(&self) -> anyhow::Result<()> {
        let mut ids = BTreeSet::new();
        let mut folders = BTreeSet::new();
        for s in &self.speech {
            let what = || format!("speech model {}", s.id);
            licence_allowed(&s.licence).with_context(what)?;
            safe_key(&s.id).with_context(what)?;
            safe_name(&s.folder).with_context(what)?;
            if s.file.is_empty() {
                bail!("speech model {} has no files", s.id);
            }
            let mut files = BTreeSet::new();
            for f in &s.file {
                pinned(&f.sha256, f.size).with_context(|| format!("speech model {} file {}", s.id, f.file))?;
                safe_name(&f.file).with_context(what)?;
                if !files.insert(f.file.clone()) {
                    bail!("speech model {} names {} twice", s.id, f.file);
                }
            }
            if !ids.insert(s.id.clone()) || !folders.insert(s.folder.clone()) {
                bail!("speech model {} appears twice in the catalog", s.id);
            }
        }
        Ok(())
    }
}

pub fn licence_allowed(licence: &str) -> anyhow::Result<()> {
    if ALLOWED_LICENCES.contains(&licence) {
        Ok(())
    } else {
        let (last, rest) = ALLOWED_LICENCES.split_last().unwrap_or((&"", &[]));
        bail!("its licence is \"{licence}\"; only {} or {last} may be downloaded", rest.join(", "))
    }
}

fn pinned(sha256: &str, size: u64) -> anyhow::Result<()> {
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        bail!("its SHA-256 is not 64 lower-case hex characters");
    }
    if size == 0 {
        bail!("its size is not given");
    }
    Ok(())
}

/// A file or folder name inside the data folder: no path separators, no leading dot.
fn safe_name(name: &str) -> anyhow::Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if !ok {
        bail!("\"{name}\" is not a plain file name");
    }
    Ok(())
}

/// An id, a profile name or a preset key: lower case letters, digits, '.', '-'.
fn safe_key(key: &str) -> anyhow::Result<()> {
    let ok = !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b));
    if !ok {
        bail!("\"{key}\" is not a plain name");
    }
    Ok(())
}

/// A preset line: a plain key and a value with nothing that could open a new line or section.
fn safe_setting(key: &str, value: &str) -> anyhow::Result<()> {
    safe_key(key)?;
    if key == "model" {
        bail!("a profile may not set \"model\"; the program sets it from the catalog");
    }
    if value.is_empty() || value.bytes().any(|b| b.is_ascii_control() || b"[]=;#".contains(&b)) {
        bail!("the value of {key} is not a plain value");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models_with(licence: &str) -> String {
        BUILTIN_MODELS.replacen("licence = \"Apache-2.0\"", &format!("licence = \"{licence}\""), 1)
    }

    #[test]
    fn the_built_in_catalog_keeps_every_rule() {
        let c = Catalog::builtin().unwrap();
        assert_eq!(c.profiles.len(), 2);
        assert!(c.models.iter().all(|m| ALLOWED_LICENCES.contains(&m.licence.as_str())));
        assert!(ALLOWED_LICENCES.contains(&c.runner.licence.as_str()));
    }

    #[test]
    fn a_model_under_any_other_licence_is_refused_and_nothing_is_offered() {
        for bad in ["Qwen-Research", "CC-BY-NC-4.0", "CC-BY-SA-4.0", "GPL-3.0", "apache-2.0", "cc-by-4.0", "", "Apache-2.0 OR Proprietary"] {
            let err = Catalog::parse(&models_with(bad), BUILTIN_RUNNER, &BUILTIN_PROFILES).unwrap_err();
            assert!(format!("{err:#}").contains("only Apache-2.0, MIT or CC-BY-4.0"), "{bad}: {err:#}");
        }
        assert!(Catalog::parse(&models_with("MIT"), BUILTIN_RUNNER, &BUILTIN_PROFILES).is_ok());
        assert!(Catalog::parse(&models_with("CC-BY-4.0"), BUILTIN_RUNNER, &BUILTIN_PROFILES).is_ok());
    }

    #[test]
    fn the_built_in_speech_catalog_keeps_every_rule() {
        let c = SpeechCatalog::builtin().unwrap();
        assert_eq!(c.speech.len(), 1);
        let s = &c.speech[0];
        assert_eq!((s.id.as_str(), s.licence.as_str(), s.folder.as_str()), ("parakeet-tdt-0.6b-v3", "CC-BY-4.0", "parakeet-tdt-0.6b-v3"));
        let names: Vec<_> = s.file.iter().map(|f| f.file.as_str()).collect();
        assert_eq!(names, ["encoder-model.int8.onnx", "decoder_joint-model.int8.onnx", "vocab.txt"]);
        assert!(s.file.iter().all(|f| f.url.starts_with("https://") && f.url.ends_with(&format!("/{}", f.file))));
    }

    #[test]
    fn a_catalog_folder_without_speech_fails_only_the_speech_commands() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("catalog")).unwrap();
        std::fs::create_dir_all(d.path().join("profiles")).unwrap();
        std::fs::write(d.path().join("catalog/models.toml"), BUILTIN_MODELS).unwrap();
        std::fs::write(d.path().join("catalog/llama-cpp.toml"), BUILTIN_RUNNER).unwrap();
        for (i, p) in BUILTIN_PROFILES.iter().enumerate() {
            std::fs::write(d.path().join(format!("profiles/{i}.toml")), p).unwrap();
        }
        assert!(Catalog::from_dir(d.path()).is_ok());
        assert!(SpeechCatalog::from_dir(d.path()).unwrap_err().to_string().contains("speech.toml"));
        std::fs::write(d.path().join("catalog/speech.toml"), BUILTIN_SPEECH).unwrap();
        assert!(SpeechCatalog::from_dir(d.path()).is_ok());
    }

    #[test]
    fn a_speech_model_under_any_other_licence_is_refused() {
        for bad in ["CC-BY-NC-4.0", "CC-BY-SA-4.0", "GPL-3.0", "cc-by-4.0", ""] {
            let text = BUILTIN_SPEECH.replace("licence = \"CC-BY-4.0\"", &format!("licence = \"{bad}\""));
            let err = SpeechCatalog::parse(&text).unwrap_err();
            assert!(format!("{err:#}").contains("only Apache-2.0, MIT or CC-BY-4.0"), "{bad}: {err:#}");
        }
    }

    #[test]
    fn a_speech_file_must_be_pinned_and_plainly_named() {
        let sha = "e8d4ad9e39f32d3fa75d7b688bd125fb9e4e471f84ef633254d8407982c80642";
        for (from, to) in [
            (sha, "E8D4"),
            ("size = 636386400", "size = 0"),
            ("file = \"vocab.txt\"", "file = \"../vocab.txt\""),
            ("folder = \"parakeet-tdt-0.6b-v3\"", "folder = \"a/b\""),
            ("id = \"parakeet-tdt-0.6b-v3\"", "id = \"Parakeet\""),
            ("file = \"vocab.txt\"", "file = \"encoder-model.int8.onnx\""),
        ] {
            let text = BUILTIN_SPEECH.replacen(from, to, 1);
            assert_ne!(text, BUILTIN_SPEECH, "{from}");
            assert!(SpeechCatalog::parse(&text).is_err(), "{from} -> {to}");
        }
        let twice = format!("{BUILTIN_SPEECH}\n{}", &BUILTIN_SPEECH[BUILTIN_SPEECH.find("[[speech]]").unwrap()..]);
        assert!(SpeechCatalog::parse(&twice).unwrap_err().to_string().contains("twice"));
    }

    #[test]
    fn a_runner_under_any_other_licence_is_refused() {
        let r = BUILTIN_RUNNER.replace("licence = \"MIT\"", "licence = \"GPL-3.0\"");
        assert!(Catalog::parse(BUILTIN_MODELS, &r, &BUILTIN_PROFILES).is_err());
    }

    #[test]
    fn a_file_name_cannot_leave_the_data_folder() {
        for bad in ["../x.gguf", "a/b.gguf", ".hidden", ""] {
            let m = BUILTIN_MODELS.replacen("file = \"Qwen3.5-4B-Q4_K_M.gguf\"", &format!("file = \"{bad}\""), 1);
            assert!(Catalog::parse(&m, BUILTIN_RUNNER, &BUILTIN_PROFILES).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_profile_cannot_inject_preset_lines_or_choose_the_model_file() {
        for (k, v) in [("top-k", "20\n[evil]"), ("top-k", "1 ; x"), ("model", "/etc/passwd"), ("Top-K", "20")] {
            let p = BUILTIN_PROFILES[0].replace("top-k = \"20\"", &format!("{k} = {v:?}"));
            assert!(Catalog::parse(BUILTIN_MODELS, BUILTIN_RUNNER, &[&p, BUILTIN_PROFILES[1]]).is_err(), "{k}={v:?}");
        }
    }
}
