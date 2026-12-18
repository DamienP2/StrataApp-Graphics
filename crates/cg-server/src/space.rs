//! The media space (`[[storage]] media` of strata-app.toml): the folder the
//! Core gives Graphics for its media (`STRATA_STORAGE_MEDIA`: pictures,
//! videos, sounds, fonts, the files imported into projects), and the limit
//! set in Strata Core › Storage (`storage.media.limit` of the runtime, read
//! with the rights). Graphics keeps it: an upload that would go past the
//! limit, or a file bigger than « Largest file » (Graphics' own setting,
//! shown with the space), is refused.
//!
//! The media of an older place are moved into the folder once, at start:
//! `<data>/assets` (before the Core gave one), and the folder the Core gave
//! last time when the space was moved to another disk. Templates name their
//! media by address (`/assets/…`), never by folder: nothing else changes.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};

/// The id of the space in strata-app.toml.
pub const SPACE: &str = "media";
const GB: u64 = 1024 * 1024 * 1024;

/// The limit of the space in bytes (0: none), as the Core last said.
static LIMIT: AtomicU64 = AtomicU64::new(0);

/// The folder of the media: the Core's, else `<data>/assets` (a run by
/// hand, an older Core).
pub fn media_dir(data_dir: &Path) -> PathBuf {
    std::env::var("STRATA_STORAGE_MEDIA")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("assets"))
}

/// The limit given by the Core's runtime (`storage.media.limit`).
pub fn set_from_runtime(rt: &Value) {
    let limit = rt["storage"][SPACE]["limit"].as_u64().unwrap_or(0);
    if LIMIT.swap(limit, Ordering::Relaxed) != limit {
        tracing::info!(limit, "media space limit");
    }
}

pub fn limit() -> u64 {
    LIMIT.load(Ordering::Relaxed)
}

/// What the media take, by kind of file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub images: u64,
    pub videos: u64,
    pub sounds: u64,
    pub fonts: u64,
    /// The other files: animations and files imported into the projects.
    pub projects: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.images + self.videos + self.sounds + self.fonts + self.projects
    }
}

fn walk(dir: &Path, u: &mut Usage) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            walk(&e.path(), u);
        } else if t.is_file() {
            let n = e.metadata().map(|m| m.len()).unwrap_or(0);
            let name = e.file_name();
            match crate::media::kind_of(&name.to_string_lossy()) {
                "image" => u.images += n,
                "video" => u.videos += n,
                "audio" => u.sounds += n,
                "font" => u.fonts += n,
                _ => u.projects += n,
            }
        }
    }
}

/// The last measure of a folder (kept 10 s; forgotten after a write).
static MEASURE: Mutex<Option<(PathBuf, Instant, Usage)>> = Mutex::new(None);

/// What the media of `dir` take (blocking: walks the folder).
pub fn usage(dir: &Path) -> Usage {
    if let Some((d, at, u)) = &*MEASURE.lock().unwrap_or_else(|e| e.into_inner()) {
        if d == dir && at.elapsed() < Duration::from_secs(10) {
            return *u;
        }
    }
    let mut u = Usage::default();
    walk(dir, &mut u);
    *MEASURE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((dir.to_path_buf(), Instant::now(), u));
    u
}

/// A file was written or removed: measured again at the next need.
pub fn forget() {
    *MEASURE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Sizes as people read them: « 3,2 Go », « 512 Mo ».
fn size_text(n: u64, fr: bool) -> String {
    let (v, unit) = if n >= GB {
        (n as f64 / GB as f64, if fr { "Go" } else { "GB" })
    } else {
        (n as f64 / (1024.0 * 1024.0), if fr { "Mo" } else { "MB" })
    };
    let s = if v < 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    };
    let s = if fr { s.replace('.', ",") } else { s };
    format!("{s} {unit}")
}

/// Whether `incoming` more bytes fit in the space (`used` already there),
/// and a file of `file` bytes under the largest allowed (`max_file`, bytes;
/// 0: any): the message to show, else.
pub fn room_for(
    file: u64,
    incoming: u64,
    used: u64,
    limit: u64,
    max_file: u64,
    fr: bool,
) -> Result<(), (StatusCode, String)> {
    if max_file > 0 && file > max_file {
        let max = size_text(max_file, fr);
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            if fr {
                format!("Fichier trop gros\u{a0}: {max} au plus (réglage de l’espace Médias dans Strata Core).")
            } else {
                format!(
                    "File too large: {max} at most (setting of the Media space in Strata Core)."
                )
            },
        ));
    }
    if limit > 0 && used.saturating_add(incoming) > limit {
        let (used, limit) = (size_text(used, fr), size_text(limit, fr));
        return Err((
            StatusCode::INSUFFICIENT_STORAGE,
            if fr {
                format!("L’espace Médias est plein ({used} sur {limit})\u{a0}: supprimez des médias, ou augmentez sa limite dans Strata Core.")
            } else {
                format!("The Media space is full ({used} of {limit}): remove media, or raise its limit in Strata Core.")
            },
        ));
    }
    Ok(())
}

/// The largest file allowed, in bytes (Graphics' setting).
pub fn max_file(cfg: &crate::config::ServerConfig) -> u64 {
    (cfg.media.max_file_gb.max(1) as u64).saturating_mul(GB)
}

/// What the space holds now, when it has a limit (0 without: not measured).
pub async fn used(s: &crate::state::Shared) -> u64 {
    if limit() == 0 {
        return 0;
    }
    let dir = s.assets_dir();
    tokio::task::spawn_blocking(move || usage(&dir).total())
        .await
        .unwrap_or(0)
}

/// Checks a file of `file` bytes, and `incoming` bytes in all, against the
/// space of `s`.
pub async fn check(
    s: &crate::state::Shared,
    file: u64,
    incoming: u64,
    fr: bool,
) -> Result<(), (StatusCode, String)> {
    let used = used(s).await;
    room_for(
        file,
        incoming,
        used,
        limit(),
        max_file(&s.config.load()),
        fr,
    )
}

/// The person reads French (the Core's language by default).
pub fn french(me: &crate::auth::User) -> bool {
    me.lang.is_empty() || me.lang.starts_with("fr")
}

/// The size of a request's body, when it says it.
pub fn length(h: &HeaderMap) -> Option<u64> {
    h.get(axum::http::header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The detail of the space for the Core (`usage` of the space): bytes by
/// kind of file, in the language of the person (`X-Strata-Lang`).
pub fn parts(u: &Usage, fr: bool) -> Value {
    let names: [(&str, &str, u64); 5] = [
        ("Images", "Images", u.images),
        ("Videos", "Vidéos", u.videos),
        ("Sounds", "Sons", u.sounds),
        ("Fonts", "Polices", u.fonts),
        ("Projects", "Projets", u.projects),
    ];
    let parts: Vec<Value> = names
        .iter()
        .filter(|(_, _, n)| *n > 0)
        .map(|(en, fr_name, n)| json!({ "name": if fr { fr_name } else { en }, "bytes": n }))
        .collect();
    json!({ "parts": parts })
}

// ---------------------------------------------------------------- moving ----

/// The folder the Core gave last time.
fn note(data_dir: &Path) -> PathBuf {
    data_dir.join("media-dir.txt")
}

/// Moves the media of the older places into `to` (see the top), then notes
/// `to`. A file already in `to` is never replaced: the old one stays where it
/// was (and is said).
pub fn migrate(data_dir: &Path, to: &Path) {
    // The last place first: its files are the newest.
    let mut from = Vec::new();
    if let Ok(t) = std::fs::read_to_string(note(data_dir)) {
        if !t.trim().is_empty() {
            from.push(PathBuf::from(t.trim()));
        }
    }
    if !from.contains(&data_dir.join("assets")) {
        from.push(data_dir.join("assets"));
    }
    for f in from {
        if f == to || !f.is_dir() || to.starts_with(&f) {
            continue;
        }
        let (moved, kept) = move_into(&f, to);
        if moved > 0 || kept > 0 {
            tracing::info!(from = %f.display(), to = %to.display(), moved, kept, "media moved to the space of the Core");
        }
        // Emptied: gone (a folder with files left keeps them).
        let _ = remove_empty(&f);
    }
    if let Err(e) = std::fs::write(note(data_dir), to.display().to_string()) {
        tracing::warn!("{}: {e}", note(data_dir).display());
    }
}

/// Moves each entry of `from` into `to`: (moved, kept where they were).
fn move_into(from: &Path, to: &Path) -> (usize, usize) {
    let (mut moved, mut kept) = (0, 0);
    if let Err(e) = std::fs::create_dir_all(to) {
        tracing::warn!("{}: {e}", to.display());
        return (0, 1);
    }
    let Ok(rd) = std::fs::read_dir(from) else {
        return (0, 0);
    };
    for e in rd.flatten() {
        let name = e.file_name();
        // An upload that never ended.
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if dst.exists() {
            if is_dir && dst.is_dir() {
                let (m, k) = move_into(&src, &dst);
                moved += m;
                kept += k;
                let _ = remove_empty(&src);
            } else {
                tracing::warn!(file = %src.display(), "already in the media space: kept where it is");
                kept += 1;
            }
            continue;
        }
        match move_one(&src, &dst, is_dir) {
            Ok(()) => moved += 1,
            Err(err) => {
                tracing::warn!(file = %src.display(), "not moved: {err}");
                kept += 1;
            }
        }
    }
    (moved, kept)
}

/// A rename on the same disk; else a copy (beside, then renamed) and only
/// then the old one removed.
fn move_one(src: &Path, dst: &Path, is_dir: bool) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let tmp = dst.with_file_name(format!(
        ".{}.moving",
        dst.file_name().unwrap_or_default().to_string_lossy()
    ));
    let copied = if is_dir {
        copy_dir(src, &tmp)
    } else {
        std::fs::copy(src, &tmp).map(|_| ())
    };
    if let Err(e) = copied.and_then(|_| std::fs::rename(&tmp, dst)) {
        let _ = if is_dir {
            std::fs::remove_dir_all(&tmp)
        } else {
            std::fs::remove_file(&tmp)
        };
        return Err(e);
    }
    if is_dir {
        std::fs::remove_dir_all(src)
    } else {
        std::fs::remove_file(src)
    }
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let t = e.file_type()?;
        if t.is_dir() {
            copy_dir(&e.path(), &dst.join(e.file_name()))?;
        } else if t.is_file() {
            std::fs::copy(e.path(), dst.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// Removes a folder with nothing left but empty folders.
fn remove_empty(dir: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)?.flatten() {
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let _ = remove_empty(&e.path());
        }
    }
    std::fs::remove_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("strata-space-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn media_move_once_and_nothing_is_replaced() {
        let data = tmp("move");
        let old = data.join("assets");
        std::fs::create_dir_all(old.join("projects/p1")).unwrap();
        std::fs::create_dir_all(old.join("fonts")).unwrap();
        std::fs::write(old.join("logo.png"), b"old logo").unwrap();
        std::fs::write(old.join("same.png"), b"old").unwrap();
        std::fs::write(old.join("projects/p1/a.mp4"), b"video").unwrap();
        std::fs::write(old.join("fonts/f.ttf"), b"font").unwrap();
        std::fs::write(old.join(".half.png.part"), b"x").unwrap();
        let to = data.join("space");
        std::fs::create_dir_all(to.join("projects/p1")).unwrap();
        std::fs::write(to.join("same.png"), b"new").unwrap();
        migrate(&data, &to);
        assert_eq!(std::fs::read(to.join("logo.png")).unwrap(), b"old logo");
        assert_eq!(
            std::fs::read(to.join("projects/p1/a.mp4")).unwrap(),
            b"video"
        );
        assert_eq!(std::fs::read(to.join("fonts/f.ttf")).unwrap(), b"font");
        // Never replaced: the old one stays in the old place.
        assert_eq!(std::fs::read(to.join("same.png")).unwrap(), b"new");
        assert_eq!(std::fs::read(old.join("same.png")).unwrap(), b"old");
        assert!(!old.join("logo.png").exists() && !old.join("projects").exists());
        assert_eq!(
            std::fs::read_to_string(note(&data)).unwrap(),
            to.display().to_string()
        );
        // The space moved to another folder: its media follow (the newest win).
        let next = data.join("next");
        migrate(&data, &next);
        assert_eq!(std::fs::read(next.join("logo.png")).unwrap(), b"old logo");
        assert_eq!(std::fs::read(next.join("same.png")).unwrap(), b"new");
        assert!(!to.exists(), "the emptied folder is gone");
        let u = usage(&next);
        assert_eq!((u.images, u.videos, u.fonts), (8 + 3, 5, 4));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn room() {
        assert!(room_for(10, 10, 0, 0, 0, true).is_ok());
        let e = room_for(3 * GB, 3 * GB, 0, 0, 2 * GB, true).unwrap_err();
        assert_eq!(e.0, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(e.1.contains("2,0 Go"), "{}", e.1);
        let e = room_for(1, GB + 1, 4 * GB, 5 * GB, 0, false).unwrap_err();
        assert_eq!(e.0, StatusCode::INSUFFICIENT_STORAGE);
        assert!(e.1.contains("4.0 GB of 5.0 GB"), "{}", e.1);
        assert!(room_for(GB, GB, 3 * GB, 5 * GB, 0, false).is_ok());
    }

    #[test]
    fn parts_in_the_person_s_language() {
        let u = Usage {
            images: 1,
            videos: 0,
            sounds: 0,
            fonts: 2,
            projects: 3,
        };
        assert_eq!(
            parts(&u, true)["parts"],
            json!([{"name": "Images", "bytes": 1}, {"name": "Polices", "bytes": 2}, {"name": "Projets", "bytes": 3}])
        );
        assert_eq!(parts(&u, false)["parts"][2]["name"], "Projects");
    }
}
