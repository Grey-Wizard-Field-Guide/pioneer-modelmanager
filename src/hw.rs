//! What this machine has: graphics devices, the system libraries llama.cpp needs, free disk space.

use serde::Serialize;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Device {
    pub name: String,
    pub mib: u64,
}

/// Graphics devices found before llama.cpp is on the machine: NVIDIA through `nvidia-smi`, others through the
/// kernel's own report of dedicated memory. A guess the plan states as one; `serve` checks again with llama.cpp.
pub fn devices_before_download() -> Vec<Device> {
    let mut out = Vec::new();
    if let Ok(o) = Command::new("nvidia-smi").args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"]).output() {
        if o.status.success() {
            out.extend(parse_nvidia_smi(&String::from_utf8_lossy(&o.stdout)));
        }
    }
    if out.is_empty() {
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for e in entries.flatten() {
                let dev = e.path().join("device");
                if let Ok(t) = std::fs::read_to_string(dev.join("mem_info_vram_total")) {
                    if let Ok(bytes) = t.trim().parse::<u64>() {
                        let name = std::fs::read_to_string(dev.join("product_name"))
                            .map(|s| s.trim().to_string())
                            .unwrap_or_else(|_| "graphics card".into());
                        out.push(Device { name, mib: bytes / (1024 * 1024) });
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.mib.cmp(&a.mib));
    out
}

pub fn parse_nvidia_smi(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|l| {
            let (name, mib) = l.rsplit_once(',')?;
            Some(Device { name: name.trim().to_string(), mib: mib.trim().parse().ok()? })
        })
        .collect()
}

/// The devices llama.cpp itself can use, from `llama-server --list-devices`. Software renderers (llvmpipe,
/// lavapipe) are left out: they are the processor under another name.
pub fn parse_list_devices(text: &str) -> Vec<Device> {
    let mut out: Vec<Device> = text
        .lines()
        .filter_map(|l| {
            let (_, rest) = l.trim().split_once(": ")?;
            let (name, mem) = rest.rsplit_once(" (")?;
            let mib = mem.split_whitespace().next()?.parse().ok()?;
            let lower = name.to_lowercase();
            if lower.contains("llvmpipe") || lower.contains("lavapipe") || lower.contains("software") {
                return None;
            }
            Some(Device { name: name.trim().to_string(), mib })
        })
        .collect();
    out.sort_by(|a, b| b.mib.cmp(&a.mib));
    out
}

/// A system library the runner needs that this machine lacks, and how to add it.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Need {
    pub library: String,
    pub what: String,
    pub how: Vec<String>,
}

pub fn missing_libraries(needs: &[String]) -> Vec<Need> {
    let cache = Command::new("ldconfig")
        .arg("-p")
        .output()
        .or_else(|_| Command::new("/sbin/ldconfig").arg("-p").output())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let missing: Vec<&str> = needs.iter().map(String::as_str).filter(|lib| !library_present(lib, &cache)).collect();
    needs_for(&missing)
}

/// One entry per thing to add: libraries that come in the same package are named together.
fn needs_for(missing: &[&str]) -> Vec<Need> {
    let mut out: Vec<Need> = Vec::new();
    for n in missing.iter().map(|lib| need(lib)) {
        match out.iter_mut().find(|o| !n.how.is_empty() && o.how == n.how) {
            Some(o) => o.library = format!("{} and {}", o.library, n.library),
            None => out.push(n),
        }
    }
    out
}

fn library_present(lib: &str, ldconfig: &str) -> bool {
    // A 32-bit copy (`libc6` alone) does not help: llama-server is a 64-bit program.
    if ldconfig.lines().any(|l| l.trim_start().starts_with(&format!("{lib} (")) && l.contains("x86-64")) {
        return true;
    }
    ["/usr/lib", "/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/lib/x86_64-linux-gnu", "/usr/local/lib"]
        .iter()
        .any(|d| Path::new(d).join(lib).exists())
}

fn need(lib: &str) -> Need {
    match lib {
        "libgomp.so.1" => Need {
            library: lib.into(),
            what: "GCC's OpenMP runtime, which llama.cpp uses to run on several processor cores".into(),
            how: vec![
                "Ubuntu, Debian: sudo apt install libgomp1".into(),
                "Fedora: sudo dnf install libgomp".into(),
                "Arch: sudo pacman -S gcc-libs".into(),
            ],
        },
        "libssl.so.3" | "libcrypto.so.3" => Need {
            library: lib.into(),
            what: "OpenSSL 3, which llama.cpp's server is built with".into(),
            how: vec![
                "Ubuntu, Debian: sudo apt install libssl3".into(),
                "Fedora: sudo dnf install openssl3-libs".into(),
                "Arch: sudo pacman -S openssl-3".into(),
            ],
        },
        "libvulkan.so.1" => Need {
            library: lib.into(),
            what: "the Vulkan loader, which llama.cpp uses to run on the graphics card, along with the card's own \
                   Vulkan driver"
                .into(),
            how: vec![
                "Ubuntu, Debian: sudo apt install libvulkan1 mesa-vulkan-drivers".into(),
                "Fedora: sudo dnf install vulkan-loader mesa-vulkan-drivers".into(),
                "Arch: sudo pacman -S vulkan-icd-loader, and vulkan-radeon (AMD) or vulkan-intel (Intel)".into(),
                "NVIDIA cards: NVIDIA's own driver in place of the mesa, radeon or intel package".into(),
            ],
        },
        other => Need { library: other.into(), what: "a system library llama.cpp needs".into(), how: vec![] },
    }
}

/// Free bytes where `dir` (or its nearest existing parent) lives.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let mut d = dir;
    while !d.exists() {
        d = d.parent()?;
    }
    let o = Command::new("df").args(["-B1", "--output=avail"]).arg(d).output().ok()?;
    String::from_utf8_lossy(&o.stdout).lines().nth(1)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nvidia_smi() {
        let d = parse_nvidia_smi("NVIDIA GeForce RTX 3080, 12288\n");
        assert_eq!(d, vec![Device { name: "NVIDIA GeForce RTX 3080".into(), mib: 12288 }]);
    }

    #[test]
    fn reads_llama_cpp_devices_and_leaves_out_software_renderers() {
        let text = "Available devices:\n  Vulkan0: NVIDIA GeForce RTX 3080 (12288 MiB, 4734 MiB free)\n  \
                    Vulkan1: llvmpipe (LLVM 19.1.7, 256 bits) (32000 MiB, 32000 MiB free)\n";
        assert_eq!(parse_list_devices(text), vec![Device { name: "NVIDIA GeForce RTX 3080".into(), mib: 12288 }]);
        assert!(parse_list_devices("Available devices:\n  (none)\n").is_empty());
    }

    #[test]
    fn a_library_is_found_in_the_loader_cache() {
        let cache = "\tlibgomp.so.1 (libc6,x86-64) => /usr/lib/libgomp.so.1\n";
        assert!(library_present("libgomp.so.1", cache));
        assert!(!library_present("libnot-here-at-all.so.9", cache));
        assert!(!library_present("libnot-here-at-all.so.9", "\tlibnot-here-at-all.so.9 (libc6) => /usr/lib32/libnot-here-at-all.so.9\n"));
    }

    #[test]
    fn both_openssl_libraries_are_one_thing_to_add_and_every_known_library_names_each_system() {
        let n = needs_for(&["libgomp.so.1", "libssl.so.3", "libcrypto.so.3", "libvulkan.so.1"]);
        let names: Vec<_> = n.iter().map(|n| n.library.as_str()).collect();
        assert_eq!(names, ["libgomp.so.1", "libssl.so.3 and libcrypto.so.3", "libvulkan.so.1"]);
        for n in &n {
            for system in ["Ubuntu, Debian: sudo apt", "Fedora: sudo dnf", "Arch: sudo pacman"] {
                assert!(n.how.iter().any(|h| h.starts_with(system)), "{}: {system}", n.library);
            }
        }
        assert!(n[1].how.iter().any(|h| h.ends_with("openssl-3")));
        assert_eq!(needs_for(&["libcrypto.so.3"])[0].library, "libcrypto.so.3");
        assert_eq!(needs_for(&["liba.so.1", "libb.so.1"]).len(), 2, "unknown libraries stay apart");
    }
}
