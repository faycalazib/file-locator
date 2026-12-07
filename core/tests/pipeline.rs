//! Regression tests of the user test sessions: BUG-068 (indexing progress, sites independent), BUG-071 (Arabic
//! words with ل attached), BUG-073 (live scan), BUG-077 (phrases in file names). Own binary: one test blocks the shared rayon pool.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::time::Duration;

use prospector_core::{Engine, IndexPhase};

fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn files(root: &Path, n: usize) {
    for i in 0..n {
        std::fs::write(root.join(format!("note-{i:03}.txt")), format!("note numéro {i}")).unwrap();
    }
}

#[test]
fn the_bar_moves_at_least_every_percent() {
    let root = temp_dir();
    files(root.path(), 250);
    let data = temp_dir();
    let engine = Engine::open(data.path()).unwrap();
    let site = engine.add_site("Notes", vec![root.path().to_string_lossy().into_owned()]).unwrap();
    let reads = Mutex::new(Vec::new());
    engine
        .index_site(&site.id, &[], &AtomicBool::new(false), &|p| {
            if p.phase == IndexPhase::Reading && p.done > 0 {
                reads.lock().unwrap().push(p.done);
            }
        })
        .unwrap();
    let reads = reads.into_inner().unwrap();
    // 250 files: a report every 2 files (every 64 before: 3 reports, the
    // bar stuck at 77 % until the end).
    assert!(reads.len() >= 100, "{} reports: {reads:?}", reads.len());
    assert_eq!(reads.iter().max(), Some(&250));
}

#[test]
fn a_busy_shared_pool_does_not_hold_an_indexing() {
    let root = temp_dir();
    files(root.path(), 20);
    let data = temp_dir();
    let engine = Arc::new(Engine::open(data.path()).unwrap());
    let site = engine.add_site("Notes", vec![root.path().to_string_lossy().into_owned()]).unwrap();

    // Every worker of the shared pool busy, like with a 2 GB archive of
    // scanned books in another site.
    let workers = rayon::current_num_threads();
    let started = Arc::new(Barrier::new(workers + 1));
    let (release, wait) = mpsc::channel::<()>();
    let wait = Arc::new(Mutex::new(wait));
    for _ in 0..workers {
        let (started, wait) = (started.clone(), wait.clone());
        rayon::spawn(move || {
            started.wait();
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(60));
        });
    }
    started.wait();

    let (done, finished) = mpsc::channel();
    let id = site.id.clone();
    let indexer = engine.clone();
    std::thread::spawn(move || {
        let record = indexer.index_site(&id, &[], &AtomicBool::new(false), &|_| {}).unwrap();
        let _ = done.send(record.doc_count);
    });
    let result = finished.recv_timeout(Duration::from_secs(30));
    for _ in 0..workers {
        let _ = release.send(());
    }
    assert_eq!(result, Ok(20), "the indexing waited for the shared pool");
}

/// BUG-071: in the index too, an Arabic word finds its form with ل attached.
#[test]
fn an_arabic_word_finds_its_form_with_lam_in_the_index() {
    let root = temp_dir();
    std::fs::write(root.path().join("dalil.txt"), "دليل شامل لتصميم المنتجات والإعلانات الاحترافية بالذكاء الاصطناعي").unwrap();
    std::fs::write(root.path().join("lieba.txt"), "لعبة جديدة للأطفال في المدرسة مع أصدقائهم كل يوم").unwrap();
    let data = temp_dir();
    let engine = Engine::open(data.path()).unwrap();
    let site = engine.add_site("Ar", vec![root.path().to_string_lossy().into_owned()]).unwrap();
    engine.index_site(&site.id, &[], &AtomicBool::new(false), &|_| {}).unwrap();
    let found = |query: &str| -> Vec<String> {
        let req = prospector_core::SearchRequest { query: query.into(), fuzzy: false, ..Default::default() };
        let mut names: Vec<String> = engine
            .search(std::slice::from_ref(&site.id), &req)
            .unwrap()
            .hits
            .into_iter()
            .map(|h| Path::new(&h.path).file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(found("تصميم"), ["dalil.txt"]);
    assert_eq!(found("تصميم NEAR الاصطناعي"), ["dalil.txt"]);
    assert_eq!(found("لعبة"), ["lieba.txt"]);
}

/// BUG-073: the live scan reads files while the walk goes on, and its
/// progress tells both counts (read, found so far).
#[test]
fn the_live_scan_reads_while_walking_and_counts_both() {
    let root = temp_dir();
    files(root.path(), 300);
    let target = prospector_core::ScanTarget { site_id: "scan".into(), roots: vec![root.path().to_path_buf()] };
    let req = prospector_core::SearchRequest { query: "note".into(), fuzzy: false, ..Default::default() };
    let hits = Mutex::new(0);
    let progress = Mutex::new(Vec::new());
    let summary = prospector_core::live_scan(
        &[target],
        &[],
        &req,
        &AtomicBool::new(false),
        &|_| *hits.lock().unwrap() += 1,
        &|read, found| progress.lock().unwrap().push((read, found)),
    )
    .unwrap();
    assert_eq!(*hits.lock().unwrap(), 300);
    assert_eq!(summary.files_scanned, 300);
    let progress = progress.into_inner().unwrap();
    assert_eq!(progress.last(), Some(&(300, 300)), "the last report: everything found and read");
    assert!(progress.iter().all(|(read, found)| read <= found), "never more read than found: {progress:?}");
}

/// BUG-077: a phrase ("2004.m20", split in two by the tokenizer) is also
/// looked for in file names, like a single word, inside an archive too.
#[test]
fn a_phrase_finds_a_file_by_its_name() {
    use std::io::Write;
    let root = temp_dir();
    std::fs::write(root.path().join("2004.m20.i406.n016.txt"), "Portrait d'un personnage.").unwrap();
    std::fs::write(root.path().join("notes.txt"), "Le rapport annuel est prêt.").unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(root.path().join("avatars.zip")).unwrap());
    zip.start_file("2005.k31.i407.n017.txt", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"Un autre portrait.").unwrap();
    zip.finish().unwrap();
    let data = temp_dir();
    let engine = Engine::open(data.path()).unwrap();
    let site = engine.add_site("Avatars", vec![root.path().to_string_lossy().into_owned()]).unwrap();
    engine.index_site(&site.id, &[], &AtomicBool::new(false), &|_| {}).unwrap();
    let found = |query: &str| -> Vec<String> {
        let req = prospector_core::SearchRequest { query: query.into(), fuzzy: false, ..Default::default() };
        let mut names: Vec<String> = engine
            .search(std::slice::from_ref(&site.id), &req)
            .unwrap()
            .hits
            .into_iter()
            .map(|h| h.path.rsplit(['\\', '/', '›']).next().unwrap().trim().to_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(found("2004.m20"), ["2004.m20.i406.n016.txt"]);
    assert_eq!(found("2005.k31"), ["2005.k31.i407.n017.txt"], "inside a ZIP");
    assert_eq!(found("\"rapport annuel\""), ["notes.txt"], "a phrase of the text still found");
}

/// BUG-082: a word inside a name joined by "_" ("Supermonkey"), or inside a
/// word of the name ("monkey"), finds the file, like in the Explorer; the
/// whole word still does; an archive's entries do not answer to its name.
#[test]
fn a_word_inside_a_file_name_finds_the_file() {
    use std::io::Write;
    let root = temp_dir();
    std::fs::write(root.path().join("Bloons_Supermonkey_2_v1.8.3_notes.txt"), "Liste des niveaux.").unwrap();
    std::fs::write(root.path().join("facture_2024-117.txt"), "Montant dû : 120 €, payer avant le save_point.").unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(root.path().join("monkey_pack.zip")).unwrap());
    zip.start_file("readme.txt", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"Rien a voir.").unwrap();
    zip.finish().unwrap();
    let data = temp_dir();
    let engine = Engine::open(data.path()).unwrap();
    let site = engine.add_site("Jeux", vec![root.path().to_string_lossy().into_owned()]).unwrap();
    engine.index_site(&site.id, &[], &AtomicBool::new(false), &|_| {}).unwrap();
    let found = |query: &str| -> Vec<String> {
        let req = prospector_core::SearchRequest { query: query.into(), fuzzy: false, ..Default::default() };
        let mut names: Vec<String> = engine
            .search(std::slice::from_ref(&site.id), &req)
            .unwrap()
            .hits
            .into_iter()
            .map(|h| h.path.rsplit(['\\', '/', '›']).next().unwrap().trim().to_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(found("Supermonkey"), ["Bloons_Supermonkey_2_v1.8.3_notes.txt"]);
    // Inside a word; the ZIP itself (its own name, BUG-082), not its entry.
    assert_eq!(found("monkey"), ["Bloons_Supermonkey_2_v1.8.3_notes.txt", "monkey_pack.zip"]);
    assert_eq!(found("facture_2024"), ["facture_2024-117.txt"], "the whole word");
    assert_eq!(found("facture"), ["facture_2024-117.txt"]);
    assert_eq!(found("save"), ["facture_2024-117.txt"], "a piece of a word of the text");
    assert!(found("Supermonkey -bloons").is_empty(), "an excluded piece excludes");
}

/// BUG-082: every file is found by its name, even when Prospector reads no
/// text in it (APK, video, audio); videos and audio have their own family.
#[test]
fn files_without_text_are_found_by_their_name() {
    use std::io::Write;
    let root = temp_dir();
    std::fs::write(root.path().join("Bloons_Supermonkey_2_v1.8.3_arm64-v8a.apks"), b"PK\x03\x04 not read").unwrap();
    std::fs::write(root.path().join("Vacances monkey island.mp4"), b"\x00\x00\x00\x18ftypmp42").unwrap();
    std::fs::write(root.path().join("monkey song.mp3"), b"ID3").unwrap();
    std::fs::write(root.path().join("notes.txt"), "Rien sur les singes.").unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(root.path().join("photos_monkey.zip")).unwrap());
    zip.start_file("readme.txt", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"Rien a voir.").unwrap();
    zip.finish().unwrap();
    let data = temp_dir();
    let engine = Engine::open(data.path()).unwrap();
    let site = engine.add_site("Jeux", vec![root.path().to_string_lossy().into_owned()]).unwrap();
    let record = engine.index_site(&site.id, &[], &AtomicBool::new(false), &|_| {}).unwrap();
    assert_eq!(record.doc_count, 6, "5 files, the ZIP's entry and the ZIP itself");
    let search = |query: &str, kinds: &[&str]| -> Vec<(String, String)> {
        let req = prospector_core::SearchRequest {
            query: query.into(),
            kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
            ..Default::default()
        };
        let mut hits: Vec<(String, String)> = engine
            .search(std::slice::from_ref(&site.id), &req)
            .unwrap()
            .hits
            .into_iter()
            .map(|h| (h.path.rsplit(['\\', '/']).next().unwrap().to_owned(), h.kind))
            .collect();
        hits.sort();
        hits
    };
    let pair = |name: &str, kind: &str| (name.to_owned(), kind.to_owned());
    assert_eq!(search("supermonkey", &[]), [pair("Bloons_Supermonkey_2_v1.8.3_arm64-v8a.apks", "misc")]);
    assert_eq!(
        search("monkey", &[]),
        [
            pair("Bloons_Supermonkey_2_v1.8.3_arm64-v8a.apks", "misc"),
            pair("Vacances monkey island.mp4", "video"),
            pair("monkey song.mp3", "audio"),
            pair("photos_monkey.zip", "archive"),
        ]
    );
    assert_eq!(search("monkey", &["video", "audio"]), [pair("Vacances monkey island.mp4", "video"), pair("monkey song.mp3", "audio")]);
    // The file-name criterion alone sees them too.
    let req = prospector_core::SearchRequest { name_pattern: "*.apks".into(), ..Default::default() };
    assert_eq!(engine.search(std::slice::from_ref(&site.id), &req).unwrap().hits.len(), 1);
    // The preview of a file without text: empty, not an error.
    let apks = root.path().join("Bloons_Supermonkey_2_v1.8.3_arm64-v8a.apks").to_string_lossy().into_owned();
    assert!(engine.preview(&site.id, &apks, &req).unwrap().lines.iter().all(|l| l.text.is_empty()));

    // Live scan: the same.
    let live = |query: &str| -> Vec<String> {
        let target = prospector_core::ScanTarget { site_id: "scan".into(), roots: vec![root.path().to_path_buf()] };
        let req = prospector_core::SearchRequest { query: query.into(), ..Default::default() };
        let hits = Mutex::new(Vec::new());
        prospector_core::live_scan(&[target], &[], &req, &AtomicBool::new(false), &|h| {
            hits.lock().unwrap().push(h.path.rsplit(['\\', '/']).next().unwrap().to_owned())
        }, &|_, _| {})
        .unwrap();
        let mut hits = hits.into_inner().unwrap();
        hits.sort();
        hits
    };
    assert_eq!(live("supermonkey"), ["Bloons_Supermonkey_2_v1.8.3_arm64-v8a.apks"]);
    assert_eq!(live("island"), ["Vacances monkey island.mp4"]);
}
