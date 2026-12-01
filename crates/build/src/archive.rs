//! Static-build export helpers: zip the build output (the Electron build shelled
//! out to `Compress-Archive -Path '<src>\*'`) and copy the output folder.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn cancelled_err() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Build cancelled.")
}

fn zip_time(md: &fs::Metadata) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let modified = md.modified().ok()?;
    let local: chrono::DateTime<chrono::Local> = modified.into();
    zip::DateTime::from_date_and_time(
        u16::try_from(local.year()).ok()?,
        local.month() as u8,
        local.day() as u8,
        local.hour() as u8,
        local.minute() as u8,
        local.second() as u8,
    )
    .ok()
}

/// Zip the *contents* of `source` (top-level entries at the archive root, like
/// `Compress-Archive -Path '<source>\*'`) into `zip_path`, replacing it.
/// Checks `cancel` between entries.
pub fn zip_dir_contents(source: &Path, zip_path: &Path, cancel: &AtomicBool) -> io::Result<u64> {
    if let Some(parent) = zip_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(zip_path)?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let base = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut count = 0u64;
    let walker = WalkDir::new(source).min_depth(1).follow_links(true).sort_by_file_name();
    for entry in walker {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled_err());
        }
        let entry = entry.map_err(io::Error::other)?;
        // never zip the archive into itself if it lives inside the source
        if entry.path() == zip_path {
            continue;
        }
        let rel = entry.path().strip_prefix(source).map_err(io::Error::other)?;
        let name = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        let md = entry.metadata().map_err(io::Error::other)?;
        let mut opts = base;
        if let Some(t) = zip_time(&md) {
            opts = opts.last_modified_time(t);
        }
        if md.is_dir() {
            zip.add_directory(format!("{name}/"), opts).map_err(io::Error::other)?;
        } else {
            opts = opts.large_file(md.len() >= u32::MAX as u64);
            zip.start_file(name, opts).map_err(io::Error::other)?;
            let mut f = File::open(entry.path())?;
            io::copy(&mut f, &mut zip)?;
            count += 1;
        }
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(count)
}

/// `fs.rmSync(dest, { recursive, force })` + `fs.cpSync(source, dest, { recursive: true })`.
pub fn replace_dir_copy(source: &Path, dest: &Path) -> io::Result<()> {
    // cpSync refuses this too (it would recurse into its own copy)
    if dest.starts_with(source) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Cannot copy {} to a subdirectory of self {}", source.display(), dest.display()),
        ));
    }
    match fs::remove_dir_all(dest) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            // a plain file in the way
            if dest.is_file() {
                fs::remove_file(dest)?;
            } else {
                return Err(e);
            }
        }
    }
    fs::create_dir_all(dest)?;
    for entry in WalkDir::new(source).min_depth(1).follow_links(true) {
        let entry = entry.map_err(io::Error::other)?;
        let rel = entry.path().strip_prefix(source).map_err(io::Error::other)?;
        let target = dest.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::io::Read;

    #[test]
    fn zips_contents_at_archive_root() {
        let t = TempDir::new("zip");
        t.write("dist/index.html", "<html></html>");
        t.write("dist/assets/app.js", "console.log(1)");
        t.mkdir("dist/empty");
        let zip_path = t.path().join("out").join("site.zip");
        let n = zip_dir_contents(&t.path().join("dist"), &zip_path, &AtomicBool::new(false)).unwrap();
        assert_eq!(n, 2);

        let mut archive = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len()).map(|i| archive.by_index(i).unwrap().name().to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["assets/", "assets/app.js", "empty/", "index.html"]);
        let mut s = String::new();
        archive.by_name("assets/app.js").unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "console.log(1)");
        assert_eq!(archive.by_name("index.html").unwrap().compression(), CompressionMethod::Deflated);

        // replaces an existing archive (Compress-Archive -Force)
        t.write("dist2/only.txt", "x");
        zip_dir_contents(&t.path().join("dist2"), &zip_path, &AtomicBool::new(false)).unwrap();
        let archive = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        assert_eq!(archive.len(), 1);
    }

    #[test]
    fn zip_honours_cancel() {
        let t = TempDir::new("zip-cancel");
        t.write("dist/a.txt", "a");
        let err = zip_dir_contents(&t.path().join("dist"), &t.path().join("a.zip"), &AtomicBool::new(true)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn copies_folder_replacing_destination() {
        let t = TempDir::new("copy");
        t.write("dist/index.html", "hi");
        t.write("dist/a/b/c.txt", "deep");
        t.write("export/App/stale.txt", "old");
        let dest = t.path().join("export").join("App");
        replace_dir_copy(&t.path().join("dist"), &dest).unwrap();
        assert!(!dest.join("stale.txt").exists());
        assert_eq!(fs::read_to_string(dest.join("index.html")).unwrap(), "hi");
        assert_eq!(fs::read_to_string(dest.join("a").join("b").join("c.txt")).unwrap(), "deep");
    }
}
