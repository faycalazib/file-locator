//! What was indexed, file by file: size and date at indexing time, number of
//! documents produced, or why the file was skipped. Comparing it with the
//! folders tells which files were added, changed or removed since the last
//! update, so only those are read again (incremental indexing, goal.md §4).

use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::crawler::FileEntry;
use crate::kind::FileKind;
use crate::error::Result;
use crate::fsutil::write_atomic;

/// Bumped when the schema or the extraction changes: the next update of each
/// site is then a full rebuild (files skipped before may now be readable).
/// 2: Excel rows keep their empty cells (aligned columns in the preview).
/// 3: RAR and 7z archives are read (they were "unsupported" before).
/// 4: `name_raw` field (file-name criterion).
/// 5: images and scanned PDF pages read by OCR.
/// 6: .doc, .ppt, RTF, ODT/ODP, EPUB, TAR/gzip/bzip2/JAR, protected PDFs.
/// 7: e-mail attachments, mbox, ost.
/// 8: Excel dates read as dates (BUG-041); only spreadsheets are read again.
/// 9: `.ppt` fast saves, only the live slides (BUG-045); only `.ppt` read again.
/// 10: Arabic in PDFs as letters, in reading order (BUG-070); PDFs read again,
///     and archives and mailboxes, which may hold some.
/// 11: every file is found by its name (BUG-082); only the files that gave
///     no document are read again (files never listed before are new to the
///     next update anyway). Archives already indexed are not unpacked again:
///     they get their own name document when they change.
const VERSION: u32 = 11;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub size: u64,
    /// Unix seconds.
    pub modified: u64,
    /// Documents indexed from the file (several for a ZIP or a PST).
    pub docs: u32,
    /// Why the file gave no document (`SkipReason` code), if it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    /// Read while OCR was on. When OCR is switched on later, images and PDFs
    /// read without it are read again.
    #[serde(default)]
    pub ocr: bool,
}

impl FileStamp {
    /// The file on disk is the one that was indexed.
    pub fn matches(&self, file: &FileEntry) -> bool {
        let needs_ocr = !self.ocr && matches!(file.kind, FileKind::Image | FileKind::Pdf) && crate::extract::ocr::enabled();
        self.size == file.size && self.modified == file.modified && !needs_ocr
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    version: u32,
    pub files: BTreeMap<String, FileStamp>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self { version: VERSION, files: BTreeMap::new() }
    }
}

impl Manifest {
    /// `None` when missing, unreadable or written by another version: the
    /// caller then rebuilds the whole index.
    pub fn load(path: &Path) -> Option<Self> {
        let mut manifest: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        // Steps that changed only some files: those are read again, not the whole site.
        if manifest.version == 7 {
            manifest.reread(|path| FileKind::from_path(path) == Some(FileKind::Excel));
            manifest.version = 8;
        }
        if manifest.version == 8 {
            manifest.reread(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ppt")));
            manifest.version = 9;
        }
        if manifest.version == 9 {
            manifest.reread(|path| {
                matches!(FileKind::from_path(path), Some(FileKind::Pdf | FileKind::Archive | FileKind::Email))
            });
            manifest.version = 10;
        }
        if manifest.version == 10 {
            manifest.reread_stamps(|_, stamp| stamp.docs == 0);
            manifest.version = 11;
        }
        (manifest.version == VERSION).then_some(manifest)
    }

    /// Files for which `which` is true no longer match their stamp: the next
    /// update reads them again (and replaces their documents).
    fn reread(&mut self, which: impl Fn(&Path) -> bool) {
        self.reread_stamps(|path, _| which(path));
    }

    fn reread_stamps(&mut self, which: impl Fn(&Path, &FileStamp) -> bool) {
        for (path, stamp) in &mut self.files {
            if which(Path::new(path), stamp) {
                stamp.modified = 0;
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        Ok(write_atomic(path, &serde_json::to_vec(self)?)?)
    }

    /// Indexed files equal to `dir` or inside it.
    pub fn under<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        self.files
            .range::<str, _>((Bound::Included(dir), Bound::Unbounded))
            .map(|(path, _)| path)
            .take_while(move |path| path.starts_with(dir))
            .filter(move |path| is_within(path, dir))
    }

    /// Bytes of the files whose content was read: not the ones only found by
    /// their name (video, audio, other, unreadable: BUG-082).
    pub fn indexed_bytes(&self) -> u64 {
        self.files
            .iter()
            .filter(|(path, s)| s.docs > 0 && s.skipped.is_none() && !FileKind::of_file(Path::new(path)).name_only())
            .map(|(_, s)| s.size)
            .sum()
    }

    pub fn doc_count(&self) -> u64 {
        self.files.values().map(|s| u64::from(s.docs)).sum()
    }

    /// Unreadable files, by reason.
    pub fn skipped(&self) -> BTreeMap<String, u64> {
        let mut skipped = BTreeMap::new();
        for reason in self.files.values().filter_map(|s| s.skipped.as_ref()) {
            *skipped.entry(reason.clone()).or_default() += 1;
        }
        skipped
    }
}

const SEPARATORS: [char; 2] = ['\\', '/'];

/// `path` is `dir` itself or inside it (`D:\a` contains `D:\a\b`, not `D:\ab`).
pub fn is_within(path: &str, dir: &str) -> bool {
    path == dir
        || (path.starts_with(dir) && (dir.ends_with(SEPARATORS) || path[dir.len()..].starts_with(SEPARATORS)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(docs: u32, skipped: Option<&str>) -> FileStamp {
        FileStamp { size: 10, modified: 1, docs, skipped: skipped.map(str::to_owned), ocr: false }
    }

    #[test]
    fn folder_contents_and_totals() {
        let mut m = Manifest::default();
        for (path, docs) in [(r"D:\a\x.txt", 1), (r"D:\a\sub\y.zip", 3), (r"D:\ab\z.txt", 1), (r"D:\b.txt", 0)] {
            m.files.insert(path.to_owned(), stamp(docs, (docs == 0).then_some("unreadable")));
        }
        // Found by its name only: not counted as read bytes (BUG-082).
        m.files.insert(r"D:\film.mp4".to_owned(), stamp(1, None));
        let inside: Vec<_> = m.under(r"D:\a").cloned().collect();
        assert_eq!(inside, [r"D:\a\sub\y.zip", r"D:\a\x.txt"]);
        assert_eq!(m.under(r"D:\a\x.txt").count(), 1);
        assert_eq!(m.doc_count(), 6);
        assert_eq!(m.indexed_bytes(), 30, "the film is not read");
        assert_eq!(m.skipped().get("unreadable"), Some(&1));
        assert!(is_within(r"D:\a\b", r"D:\"));
        assert!(!is_within(r"D:\ab", r"D:\a"));
    }

    #[test]
    fn old_versions_reread_only_what_changed() {
        let dir = crate::test_tmp();
        let path = dir.path().join("site.manifest.json");
        let mut old = Manifest { version: 7, files: BTreeMap::new() };
        old.files.insert(r"D:\a\ventes.xlsx".into(), stamp(1, None));
        old.files.insert(r"D:\a\notes.txt".into(), stamp(1, None));
        old.files.insert(r"D:\a\vieux.PPT".into(), stamp(1, None));
        old.files.insert(r"D:\a\neuf.pptx".into(), stamp(1, None));
        old.files.insert(r"D:\a\livre.pdf".into(), stamp(1, None));
        old.files.insert(r"D:\a\livres.zip".into(), stamp(1, None));
        old.save(&path).unwrap();

        let m = Manifest::load(&path).expect("kept, not rebuilt");
        assert_eq!(m.version, VERSION);
        assert_eq!(m.files[r"D:\a\ventes.xlsx"].modified, 0, "read again");
        assert_eq!(m.files[r"D:\a\notes.txt"].modified, 1, "untouched");
        assert_eq!(m.files[r"D:\a\vieux.PPT"].modified, 0, "7 → 9: .ppt read again too");
        assert_eq!(m.files[r"D:\a\neuf.pptx"].modified, 1, "untouched");
        assert_eq!(m.files[r"D:\a\livre.pdf"].modified, 0, "9 → 10: PDFs read again");
        assert_eq!(m.files[r"D:\a\livres.zip"].modified, 0, "9 → 10: and archives, which may hold PDFs");
        // 10 → 11 (BUG-082): what gave no document gets its name document.
        let mut v10 = Manifest { version: 10, files: BTreeMap::new() };
        v10.files.insert(r"D:\a\protege.pdf".into(), stamp(0, Some("encrypted")));
        v10.files.insert(r"D:\a\notes.txt".into(), stamp(1, None));
        v10.save(&path).unwrap();
        let m = Manifest::load(&path).expect("kept, not rebuilt");
        assert_eq!(m.files[r"D:\a\protege.pdf"].modified, 0, "read again");
        assert_eq!(m.files[r"D:\a\notes.txt"].modified, 1, "untouched");
        // Older versions: rebuilt.
        Manifest { version: 6, files: BTreeMap::new() }.save(&path).unwrap();
        assert!(Manifest::load(&path).is_none());
    }
}
