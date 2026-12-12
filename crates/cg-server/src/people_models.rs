//! The models a tracked camera can cut its people with besides the one built
//! in (assets/models/README.md): not in the server, fetched the first time a
//! camera asks for one, from where their authors publish them, and kept only
//! when their SHA-256 is the one known here (`<data>/models`).

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};

/// A model fetched on demand.
#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    pub file: &'static str,
    /// Where it is published (tried in turn).
    pub urls: &'static [&'static str],
    pub sha256: &'static str,
    pub bytes: u64,
    /// Its licence, shown beside the choice.
    pub licence: &'static str,
}

/// MODNet, photographic portrait matting, by ZHKKKe (Apache-2.0): no
/// picture of the set needed.
pub const FINE: Model = Model {
    file: "modnet_photographic_portrait_matting.onnx",
    urls: &[
        "https://drive.usercontent.google.com/download?id=1IxxExwrUe4_yQnlEx389tmQI8luX7z5m&export=download&confirm=t",
        "https://huggingface.co/DavG25/modnet-pretrained-models/resolve/main/models/modnet_photographic_portrait_matting.onnx",
    ],
    sha256: "07c308cf0fc7e6e8b2065a12ed7fc07e1de8febb7dc7839d7b7f15dd66584df9",
    bytes: 25_888_640,
    licence: "Apache-2.0",
};

/// Background Matting V2, MobileNetV2 HD, by the University of Washington
/// (MIT): the picture and the empty set.
pub const PLATE: Model = Model {
    file: "bgmv2_mobilenetv2_hd.onnx",
    urls: &[
        "https://github.com/PeterL1n/BackgroundMattingV2/releases/download/v1.0.0/onnx_mobilenetv2_hd.onnx",
        "https://huggingface.co/onnx-community/BackgroundMattingV2-hd/resolve/main/onnx/model.onnx",
    ],
    sha256: "6d6c3fbecbc330d070c3d89c7542ef476f849e7d5e7e8c914f85ba5730d744dd",
    bytes: 20_007_646,
    licence: "MIT",
};

/// Where a model is: on the disk, coming, or not to be had.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Fetch {
    /// Coming: how much of it, 0 to 1.
    Coming { done: f32 },
    Ready,
    Failed { error: String },
}

fn states() -> &'static Mutex<HashMap<&'static str, Fetch>> {
    static S: OnceLock<Mutex<HashMap<&'static str, Fetch>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn set(m: &'static Model, f: Fetch) {
    states()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(m.file, f);
}

/// Where the model is kept.
pub fn path(data: &Path, m: &Model) -> PathBuf {
    data.join("models").join(m.file)
}

/// The model's file when it is there, else it is fetched (once, meanwhile:
/// its state says how far).
pub fn get(data: &Path, m: &'static Model) -> Result<PathBuf, Fetch> {
    let file = path(data, m);
    let mut st = states().lock().unwrap_or_else(|p| p.into_inner());
    match st.get(m.file) {
        Some(Fetch::Ready) => return Ok(file),
        Some(f @ Fetch::Coming { .. }) => return Err(f.clone()),
        // Failed: tried again, at most every minute.
        Some(f @ Fetch::Failed { .. }) if !retry(m) => return Err(f.clone()),
        _ => {}
    }
    // Kept from before: looked at once (a file cut short is fetched again).
    if file.metadata().is_ok_and(|md| md.len() == m.bytes) && sha256_of(&file).is_ok_and(|h| h == m.sha256) {
        st.insert(m.file, Fetch::Ready);
        return Ok(file);
    }
    st.insert(m.file, Fetch::Coming { done: 0.0 });
    drop(st);
    let data = data.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("cg-model-fetch".into())
        .spawn(move || {
            let r = fetch(&data, m);
            if let Err(e) = &r {
                tracing::warn!("model {}: {e}", m.file);
                failed_at(m, true);
            }
            set(
                m,
                r.map_or_else(|error| Fetch::Failed { error }, |_| Fetch::Ready),
            );
        });
    if let Err(e) = spawned {
        let f = Fetch::Failed {
            error: e.to_string(),
        };
        set(m, f.clone());
        return Err(f);
    }
    Err(Fetch::Coming { done: 0.0 })
}

/// When the model last failed: tried again a minute after.
fn failed_at(m: &'static Model, now: bool) -> Option<std::time::Instant> {
    static AT: OnceLock<Mutex<HashMap<&'static str, std::time::Instant>>> = OnceLock::new();
    let mut at = AT
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if now {
        at.insert(m.file, std::time::Instant::now());
    }
    at.get(m.file).copied()
}

fn retry(m: &'static Model) -> bool {
    failed_at(m, false).is_none_or(|t| t.elapsed() > Duration::from_secs(60))
}

fn sha256_of(file: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(file)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(600)))
        .max_redirects(8)
        .http_status_as_error(false)
        .user_agent(concat!("strata-graphics/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Fetched from the first place that gives it, checked, then put in place.
fn fetch(data: &Path, m: &'static Model) -> Result<(), String> {
    let dir = data.join("models");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut why = String::from("nowhere to fetch it from");
    for url in m.urls {
        match fetch_from(url, &dir, m) {
            Ok(()) => return Ok(()),
            Err(e) => why = format!("{url}: {e}"),
        }
    }
    Err(why)
}

fn fetch_from(url: &str, dir: &Path, m: &'static Model) -> Result<(), String> {
    let mut res = agent().get(url).call().map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(res.status().to_string());
    }
    let part = dir.join(format!("{}.part", m.file));
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut body = res.body_mut().with_config().limit(m.bytes + 1).reader();
    let mut h = Sha256::new();
    let (mut got, mut buf) = (0u64, vec![0u8; 1 << 16]);
    loop {
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        std::io::Write::write_all(&mut out, &buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        set(
            m,
            Fetch::Coming {
                done: (got as f32 / m.bytes as f32).min(1.0),
            },
        );
    }
    drop(out);
    let sum = hex(&h.finalize());
    if sum != m.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("not the published file (SHA-256 {sum})"));
    }
    std::fs::rename(&part, dir.join(m.file)).map_err(|e| e.to_string())
}

/// The models' states, for the page.
pub fn status(m: &'static Model) -> Option<Fetch> {
    states()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(m.file)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_another_print_is_not_taken() {
        let dir = std::env::temp_dir().join(format!("cg-models-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("models")).unwrap();
        static FAKE: Model = Model {
            file: "fake.onnx",
            urls: &[],
            sha256: "0000",
            bytes: 4,
            licence: "MIT",
        };
        std::fs::write(dir.join("models").join("fake.onnx"), b"abcd").unwrap();
        // Not the known print: fetched again, from nowhere here.
        let r = get(&dir, &FAKE);
        assert!(matches!(r, Err(Fetch::Coming { .. })), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_print_is_the_sha256_of_the_file() {
        let f = std::env::temp_dir().join(format!("cg-sha-{}", std::process::id()));
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(
            sha256_of(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(&f);
    }
}
