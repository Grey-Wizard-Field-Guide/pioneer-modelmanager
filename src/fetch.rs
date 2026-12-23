//! Downloads that are checked before they are used.
//!
//! A file is written as `<name>.part`, resumed when the server supports it and started again when it does not,
//! never longer than its pinned size, checked against its pinned SHA-256, and only then renamed into place.
//! A mismatch deletes the part. Addresses must be `https://` (redirects too); `file://` and loopback `http://`
//! are allowed only with `--allow-test-mirror`.

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sources {
    HttpsOnly,
    TestMirror,
}

pub fn check_address(url: &str, sources: Sources) -> anyhow::Result<()> {
    if url.starts_with("https://") {
        return Ok(());
    }
    if sources == Sources::TestMirror && (url.starts_with("file:///") || url.starts_with("http://127.0.0.1:")) {
        return Ok(());
    }
    bail!("{url} is not an https:// address")
}

pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Refuses a path that is a symbolic link, so a download can never be aimed elsewhere.
pub fn refuse_link(path: &Path) -> anyhow::Result<()> {
    if let Ok(m) = std::fs::symlink_metadata(path) {
        if m.file_type().is_symlink() {
            bail!("{} is a symbolic link; it is left alone and nothing is written through it", path.display());
        }
    }
    Ok(())
}

/// The marker beside a checked file: its SHA-256, size and modification time, so `status` need not hash
/// gigabytes each time. A file whose size or time changed is checked again.
fn marker(path: &Path) -> PathBuf {
    let mut m = path.as_os_str().to_owned();
    m.push(".checked");
    PathBuf::from(m)
}

fn stamp(path: &Path) -> anyhow::Result<String> {
    let m = std::fs::metadata(path)?;
    let t = m.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    Ok(format!("{} {}.{}", m.len(), t.as_secs(), t.subsec_nanos()))
}

/// Whether `path` holds exactly the pinned file, trusting a marker only while size and time still match.
pub fn is_checked(path: &Path, sha256: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(marker(path)) else { return false };
    let Ok(now) = stamp(path) else { return false };
    text.trim() == format!("{sha256} {now}")
}

fn write_marker(path: &Path, sha256: &str) -> anyhow::Result<()> {
    std::fs::write(marker(path), format!("{sha256} {}\n", stamp(path)?))?;
    Ok(())
}

pub fn remove_with_marker(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(marker(path));
}

/// Downloads `url` to `dest`, checked. `progress` gets (bytes so far, size) about once a second.
pub fn download(
    url: &str,
    dest: &Path,
    size: u64,
    sha256: &str,
    sources: Sources,
    progress: &mut dyn FnMut(u64, u64),
) -> anyhow::Result<()> {
    check_address(url, sources)?;
    refuse_link(dest)?;
    if dest.exists() && is_checked(dest, sha256) {
        return Ok(());
    }
    if dest.exists() {
        if sha256_file(dest)? == sha256 {
            return write_marker(dest, sha256);
        }
        remove_with_marker(dest);
    }
    let part = PathBuf::from(format!("{}.part", dest.display()));
    refuse_link(&part)?;
    if std::fs::metadata(&part).map(|m| m.len() > size).unwrap_or(false) {
        std::fs::remove_file(&part)?;
    }
    if let Some(src) = url.strip_prefix("file://") {
        std::fs::copy(src, &part).with_context(|| format!("cannot read {src}"))?;
    } else {
        let resumed = curl(url, &part, size, sources, true, progress)?;
        if !resumed {
            // The server sent the whole file instead of the rest of it: start again from nothing.
            std::fs::remove_file(&part).ok();
            if !curl(url, &part, size, sources, false, progress)? {
                bail!("the download from {url} failed");
            }
        }
    }
    let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if got != size {
        std::fs::remove_file(&part).ok();
        bail!("the download from {url} is {got} bytes, not the pinned {size}; it was deleted");
    }
    progress(size, size);
    if sha256_file(&part)? != sha256 {
        std::fs::remove_file(&part).ok();
        bail!("the download from {url} does not match its pinned SHA-256; it was deleted");
    }
    std::fs::rename(&part, dest)?;
    write_marker(dest, sha256)
}

/// One curl run. Returns false when a resume was refused (the server ignored the range), so the caller starts
/// again; errors on any other failure.
fn curl(url: &str, part: &Path, size: u64, sources: Sources, resume: bool, progress: &mut dyn FnMut(u64, u64)) -> anyhow::Result<bool> {
    let proto = if sources == Sources::TestMirror { "=https,http" } else { "=https" };
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--retry", "3", "--proto", proto, "--proto-redir", proto, "--max-filesize"])
        .arg(size.to_string())
        .arg("-o")
        .arg(part);
    if resume && part.exists() {
        cmd.args(["-C", "-"]);
    }
    cmd.arg(url);
    let mut child = cmd.spawn().context("curl is needed to download")?;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        progress(std::fs::metadata(part).map(|m| m.len()).unwrap_or(0), size);
        std::thread::sleep(Duration::from_secs(1));
    };
    match status.code() {
        Some(0) => Ok(true),
        // 33: the server does not support ranges, so the part cannot be resumed.
        Some(33) if resume => Ok(false),
        Some(c) => bail!("the download from {url} failed (curl exit {c})"),
        None => bail!("the download from {url} was stopped"),
    }
}

/// Unpacks the llama.cpp archive into `into/<folder>`, refusing any member that would land outside it.
pub fn unpack_runner(archive: &Path, into: &Path, folder: &str) -> anyhow::Result<PathBuf> {
    let list = Command::new("tar").arg("-tvzf").arg(archive).output().context("tar is needed to unpack llama.cpp")?;
    if !list.status.success() {
        bail!("{} is not a readable archive", archive.display());
    }
    for line in String::from_utf8_lossy(&list.stdout).lines() {
        member_is_safe(line, folder)?;
    }
    let target = into.join(folder);
    let staging = into.join(format!("{folder}.unpacking"));
    refuse_link(&target)?;
    refuse_link(&staging)?;
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let ok = Command::new("tar")
        .args(["--no-same-owner", "--no-same-permissions", "-xzf"])
        .arg(archive)
        .arg("-C")
        .arg(&staging)
        .status()?
        .success();
    if !ok {
        let _ = std::fs::remove_dir_all(&staging);
        bail!("{} could not be unpacked", archive.display());
    }
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(staging.join(folder), &target)?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(target)
}

/// One line of `tar -tv`: the member sits under `folder/`, has no `..`, and a link points only within it.
fn member_is_safe(line: &str, folder: &str) -> anyhow::Result<()> {
    let kind = line.chars().next().unwrap_or('?');
    let rest: Vec<&str> = line.split_whitespace().collect();
    // permissions owner size date time name [-> target]
    let (name, target) = match rest.iter().position(|w| *w == "->") {
        Some(i) => (rest.get(i - 1).copied().unwrap_or(""), rest.get(i + 1).copied()),
        None => (rest.last().copied().unwrap_or(""), None),
    };
    let bad = |why: &str| -> anyhow::Result<()> { bail!("the llama.cpp archive holds {name}, {why}; nothing was unpacked") };
    if !matches!(kind, '-' | 'd' | 'l') {
        return bad("which is not a plain file, folder or link");
    }
    if !(name == folder || name == format!("{folder}/") || name.starts_with(&format!("{folder}/"))) {
        return bad("outside its folder");
    }
    if name.split('/').any(|p| p == "..") {
        return bad("with a '..' in its path");
    }
    if let Some(t) = target {
        if t.starts_with('/') || t.contains('/') || t == ".." {
            return bad("a link pointing out of its folder");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: u64, _: u64) {}

    #[test]
    fn only_https_unless_a_test_mirror_is_asked_for() {
        assert!(check_address("https://huggingface.co/x", Sources::HttpsOnly).is_ok());
        for bad in ["http://huggingface.co/x", "file:///etc/passwd", "ftp://x", "http://127.0.0.1:9/x"] {
            assert!(check_address(bad, Sources::HttpsOnly).is_err(), "{bad}");
        }
        assert!(check_address("file:///tmp/x", Sources::TestMirror).is_ok());
        assert!(check_address("http://127.0.0.1:9/x", Sources::TestMirror).is_ok());
        assert!(check_address("http://10.0.0.1/x", Sources::TestMirror).is_err());
    }

    #[test]
    fn a_checked_download_lands_and_a_wrong_one_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        std::fs::write(&src, b"hello model").unwrap();
        let sha = sha256_file(&src).unwrap();
        let url = format!("file://{}", src.display());
        let dest = d.path().join("m.gguf");
        download(&url, &dest, 11, &sha, Sources::TestMirror, &mut none).unwrap();
        assert!(is_checked(&dest, &sha));

        let wrong = d.path().join("wrong.gguf");
        let err = download(&url, &wrong, 11, &"0".repeat(64), Sources::TestMirror, &mut none).unwrap_err();
        assert!(err.to_string().contains("does not match"));
        assert!(!wrong.exists() && !d.path().join("wrong.gguf.part").exists());

        let short = d.path().join("short.gguf");
        assert!(download(&url, &short, 12, &sha, Sources::TestMirror, &mut none).is_err());
        assert!(!short.exists() && !d.path().join("short.gguf.part").exists());
    }

    #[test]
    fn a_changed_file_is_checked_again() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        std::fs::write(&src, b"abc").unwrap();
        let sha = sha256_file(&src).unwrap();
        let dest = d.path().join("m.gguf");
        download(&format!("file://{}", src.display()), &dest, 3, &sha, Sources::TestMirror, &mut none).unwrap();
        std::fs::write(&dest, b"abd").unwrap();
        assert!(!is_checked(&dest, &sha));
    }

    #[test]
    fn a_link_is_never_written_through() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        std::fs::write(&src, b"abc").unwrap();
        let sha = sha256_file(&src).unwrap();
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, d.path().join("m.gguf.part")).unwrap();
        let r = download(&format!("file://{}", src.display()), &d.path().join("m.gguf"), 3, &sha, Sources::TestMirror, &mut none);
        assert!(r.unwrap_err().to_string().contains("symbolic link"));
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }

    #[test]
    fn an_oversized_part_is_thrown_away_not_resumed() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        std::fs::write(&src, b"abc").unwrap();
        let sha = sha256_file(&src).unwrap();
        std::fs::write(d.path().join("m.gguf.part"), b"far too long").unwrap();
        download(&format!("file://{}", src.display()), &d.path().join("m.gguf"), 3, &sha, Sources::TestMirror, &mut none).unwrap();
        assert_eq!(std::fs::read(d.path().join("m.gguf")).unwrap(), b"abc");
    }

    #[test]
    fn archive_members_stay_in_their_folder() {
        let ok = "-rwxr-xr-x 0/0 100 2026-12-20 10:00 llama-b1/llama-server";
        let link = "lrwxrwxrwx 0/0 0 2026-12-20 10:00 llama-b1/libggml.so -> libggml.so.1";
        assert!(member_is_safe(ok, "llama-b1").is_ok());
        assert!(member_is_safe(link, "llama-b1").is_ok());
        for bad in [
            "-rw-r--r-- 0/0 1 2026-12-20 10:00 etc/passwd",
            "-rw-r--r-- 0/0 1 2026-12-20 10:00 llama-b1/../../x",
            "lrwxrwxrwx 0/0 0 2026-12-20 10:00 llama-b1/x -> /etc/passwd",
            "lrwxrwxrwx 0/0 0 2026-12-20 10:00 llama-b1/x -> ../../y",
            "crw-r--r-- 0/0 1,3 2026-12-20 10:00 llama-b1/null",
        ] {
            assert!(member_is_safe(bad, "llama-b1").is_err(), "{bad}");
        }
    }
}
