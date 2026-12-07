//! File families, mirrored by `FileKind` in the UI (`ui/src/lib/types.ts`).

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Pdf,
    Word,
    Excel,
    Powerpoint,
    Text,
    Code,
    Archive,
    Email,
    /// Photos, scans, screenshots: their text is read by OCR (lot 5.2).
    Image,
    /// Films and clips: found by their name only (BUG-082).
    Video,
    /// Music, recordings: found by their name only (BUG-082).
    Audio,
    /// Any other file (APK, program, disk image…): found by its name only
    /// (BUG-082). Code `misc`, not `other`: in the UI messages an object
    /// with an `other` key is a plural form.
    Other,
}

/// Families found by their name only: on disk, never inside an archive.
const VIDEO_EXT: &[&str] = &[
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "flv", "f4v", "webm", "mpg", "mpeg", "m2ts", "mts", "3gp", "3g2", "vob", "ogv",
    "rm", "rmvb", "asf", "divx",
];

const AUDIO_EXT: &[&str] = &[
    "mp3", "wav", "flac", "aac", "m4a", "m4b", "ogg", "oga", "opus", "wma", "aif", "aiff", "alac", "ape", "wv", "amr",
    "mid", "midi",
];

const TEXT_EXT: &[&str] = &[
    "txt", "md", "markdown", "rst", "log", "csv", "tsv", "json", "jsonl", "xml", "yaml", "yml", "toml", "ini", "cfg",
    "conf", "properties", "env", "html", "htm", "srt", "vtt", "tex", "adoc", "org", "epub",
];

const CODE_EXT: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "pyw", "java", "kt", "kts", "go", "c", "h", "cc", "cpp", "cxx",
    "hpp", "hh", "cs", "fs", "vb", "php", "rb", "swift", "scala", "sh", "bash", "zsh", "fish", "bat", "cmd", "ps1",
    "psm1", "sql", "css", "scss", "sass", "less", "vue", "svelte", "astro", "lua", "dart", "r", "pl", "pm", "ex", "exs",
    "erl", "hs", "clj", "groovy", "gradle", "m", "mm", "zig", "nim", "jl", "sol", "proto", "graphql", "dockerfile",
    "makefile", "cmake",
];

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Pdf => "pdf",
            FileKind::Word => "word",
            FileKind::Excel => "excel",
            FileKind::Powerpoint => "powerpoint",
            FileKind::Text => "text",
            FileKind::Code => "code",
            FileKind::Archive => "archive",
            FileKind::Email => "email",
            FileKind::Image => "image",
            FileKind::Video => "video",
            FileKind::Audio => "audio",
            FileKind::Other => "misc",
        }
    }

    /// Family of a file on disk: a readable family ([`FileKind::from_path`]),
    /// else video, audio, or other. Every file is indexed, at least by its
    /// name (BUG-082); the entries of an archive keep `from_path` (an archive
    /// is not unpacked for names nobody reads).
    pub fn of_file(path: &Path) -> FileKind {
        if let Some(kind) = FileKind::from_path(path) {
            return kind;
        }
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        if VIDEO_EXT.contains(&ext.as_str()) {
            FileKind::Video
        } else if AUDIO_EXT.contains(&ext.as_str()) {
            FileKind::Audio
        } else {
            FileKind::Other
        }
    }

    /// Families whose files are found by their name only (no text).
    pub fn name_only(self) -> bool {
        matches!(self, FileKind::Video | FileKind::Audio | FileKind::Other)
    }

    pub fn from_code(s: &str) -> Option<FileKind> {
        Some(match s {
            "pdf" => FileKind::Pdf,
            "word" => FileKind::Word,
            "excel" => FileKind::Excel,
            "powerpoint" => FileKind::Powerpoint,
            "text" => FileKind::Text,
            "code" => FileKind::Code,
            "archive" => FileKind::Archive,
            "email" => FileKind::Email,
            "image" => FileKind::Image,
            "video" => FileKind::Video,
            "audio" => FileKind::Audio,
            "misc" => FileKind::Other,
            _ => return None,
        })
    }

    /// Family of a file from its extension (or its name, for `Dockerfile`…).
    pub fn from_path(path: &Path) -> Option<FileKind> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .or_else(|| path.file_name().and_then(|n| n.to_str()).map(str::to_ascii_lowercase))?;
        let ext = ext.as_str();
        Some(match ext {
            "pdf" => FileKind::Pdf,
            "docx" | "docm" | "doc" | "odt" | "rtf" => FileKind::Word,
            "xlsx" | "xlsm" | "xls" | "ods" => FileKind::Excel,
            "pptx" | "pptm" | "ppt" | "odp" => FileKind::Powerpoint,
            "zip" | "jar" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "tbz" => FileKind::Archive,
            "eml" | "msg" | "pst" | "ost" | "mbox" => FileKind::Email,
            "png" | "jpg" | "jpeg" | "jfif" | "tif" | "tiff" | "bmp" | "gif" | "webp" => FileKind::Image,
            e if CODE_EXT.contains(&e) => FileKind::Code,
            e if TEXT_EXT.contains(&e) => FileKind::Text,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_on_disk_has_a_family() {
        let of = |name: &str| FileKind::of_file(Path::new(name));
        assert_eq!(of("Bloons_Supermonkey_2_v1.8.3_arm64-v8a.apks"), FileKind::Other);
        assert_eq!(of("Vacances.MP4"), FileKind::Video);
        assert_eq!(of("chanson.flac"), FileKind::Audio);
        assert_eq!(of("rapport.pdf"), FileKind::Pdf);
        assert_eq!(of("app.ts"), FileKind::Code, "a readable family first");
        assert_eq!(of("LISEZMOI"), FileKind::Other);
        // Inside an archive, only the readable families.
        assert_eq!(FileKind::from_path(Path::new("film.mp4")), None);
        assert!(FileKind::Video.name_only() && !FileKind::Image.name_only());
        assert_eq!(FileKind::from_code(FileKind::Other.as_str()), Some(FileKind::Other));
    }
}
