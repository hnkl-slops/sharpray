//! Automatic loader & first-run downloader for Cisco's official OpenH264 v2.6.0 binary.
//!
//! "OpenH264 Video Codec provided by Cisco Systems, Inc."

use std::fs;
use std::io::Read;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Context;
use bzip2_rs::DecoderReader;
use shiguredo_openh264::Openh264Library;
use tracing::{info, warn};

static LOADED_LIBRARY: OnceLock<Openh264Library> = OnceLock::new();

/// Loads `Openh264Library` (`v2.6.0`) from `OPENH264_PATH`, local cache, or downloads
/// the official prebuilt binary from `ciscobinary.openh264.org` on first use.
pub fn load_or_download_openh264() -> anyhow::Result<Openh264Library> {
    if let Some(lib) = LOADED_LIBRARY.get() {
        return Ok(lib.clone());
    }

    // 1. Explicit env override (`OPENH264_PATH`)
    if let Ok(explicit) = std::env::var("OPENH264_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.exists() {
            let lib = Openh264Library::load(&p)
                .with_context(|| format!("failed to load OPENH264_PATH at {}", p.display()))?;
            let _ = LOADED_LIBRARY.set(lib.clone());
            return Ok(lib);
        }
    }

    // 2. Adjacent to executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(local_library_filename());
            if candidate.exists() {
                if let Ok(lib) = Openh264Library::load(&candidate) {
                    let _ = LOADED_LIBRARY.set(lib.clone());
                    return Ok(lib);
                }
            }
        }
    }

    // 3. Cached official Cisco binary
    let cache_path = default_cache_dir().join(local_library_filename());
    if cache_path.exists() {
        match Openh264Library::load(&cache_path) {
            Ok(lib) => {
                let _ = LOADED_LIBRARY.set(lib.clone());
                return Ok(lib);
            }
            Err(err) => {
                warn!(
                    "Cached OpenH264 at {} invalid ({err}), re-downloading",
                    cache_path.display()
                );
                let _ = fs::remove_file(&cache_path);
            }
        }
    }

    // 4. Download & decompress from Cisco's official binary distribution server
    download_cisco_binary(&cache_path)?;
    let lib = Openh264Library::load(&cache_path).with_context(|| {
        format!(
            "failed to load downloaded Cisco OpenH264 library from {}",
            cache_path.display()
        )
    })?;
    info!(
        "Loaded Cisco OpenH264 {} from {}",
        lib.runtime_version(),
        cache_path.display()
    );
    let _ = LOADED_LIBRARY.set(lib.clone());
    Ok(lib)
}

fn local_library_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "openh264-2.6.0.dll"
    } else if cfg!(target_os = "macos") {
        "libopenh264-2.6.0.dylib"
    } else {
        "libopenh264-2.6.0.so"
    }
}

fn default_cache_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local_app_data)
                .join("Sharpray")
                .join("openh264-2.6.0");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("sharpray")
                .join("openh264-2.6.0");
        }
    } else {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
            return PathBuf::from(xdg).join("sharpray").join("openh264-2.6.0");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".cache")
                .join("sharpray")
                .join("openh264-2.6.0");
        }
    }
    std::env::temp_dir().join("sharpray-openh264-2.6.0")
}

fn cisco_candidate_urls() -> Vec<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        vec![
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-mac-arm64.dylib.bz2",
            "https://ciscobinary.openh264.org/libopenh264-2.6.0-mac-arm64.dylib.bz2",
        ]
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        vec![
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-mac-x64.dylib.bz2",
            "https://ciscobinary.openh264.org/libopenh264-2.6.0-mac-x64.dylib.bz2",
        ]
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        vec![
            "http://ciscobinary.openh264.org/openh264-2.6.0-win-arm64.dll.bz2",
            "http://ciscobinary.openh264.org/openh264-2.6.0-win64.dll.bz2",
        ]
    } else if cfg!(target_os = "windows") {
        vec![
            "http://ciscobinary.openh264.org/openh264-2.6.0-win64.dll.bz2",
            "https://ciscobinary.openh264.org/openh264-2.6.0-win64.dll.bz2",
        ]
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        vec![
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-linux-arm64.8.so.bz2",
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-linux-arm64.7.so.bz2",
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-linux-arm64.6.so.bz2",
        ]
    } else {
        vec![
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-linux64.8.so.bz2",
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-linux64.7.so.bz2",
            "http://ciscobinary.openh264.org/libopenh264-2.6.0-linux64.6.so.bz2",
        ]
    }
}

fn download_cisco_binary(dest: &Path) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .new_agent();

    let mut last_err = None;
    for url in cisco_candidate_urls() {
        info!("Downloading Cisco OpenH264 v2.6.0 binary from {url} ...");
        match fetch_and_decompress_bz2(&agent, url) {
            Ok(bytes) if bytes.len() > 64 * 1024 => {
                let tmp_path = dest.with_extension(format!("tmp.{}", std::process::id()));
                fs::write(&tmp_path, &bytes)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755));
                }
                fs::rename(&tmp_path, dest)?;
                return Ok(());
            }
            Ok(bytes) => {
                last_err = Some(anyhow::anyhow!(
                    "decompressed payload too small ({} bytes) from {url}",
                    bytes.len()
                ));
            }
            Err(err) => {
                warn!("Download attempt from {url} failed: {err}");
                last_err = Some(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no Cisco OpenH264 URL configured")))
}

fn fetch_and_decompress_bz2(agent: &ureq::Agent, url: &str) -> anyhow::Result<Vec<u8>> {
    let mut resp = agent.get(url).call()?;
    let limit = NonZeroU64::new(32 * 1024 * 1024).unwrap();
    let bounded = resp.body_mut().as_reader().take(limit.get());
    let mut bz2 = DecoderReader::new(bounded);
    let mut out = Vec::with_capacity(1024 * 1024);
    bz2.read_to_end(&mut out)?;
    Ok(out)
}
