//! pdfcraft-JPN Read Out Loud: `read_aloud_text`, `read_aloud_voices` and `read_aloud_save`.

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

/// `text` as the hex of its UTF-16 code units: the codes of a Type 0 font whose `/ToUnicode` is
/// the name `/Identity-H` read as that text.
fn utf16(text: &str) -> String {
    text.encode_utf16().map(|u| format!("{u:04X}")).collect()
}

/// A two-page Japanese PDF with ruby drawn as real text (as word processors write it):
/// page 1 horizontal, 東京 with とうきょう above it in half the size, then a full-size line of
/// kana; page 2 vertical (縦書き), 漢字を読む with かんじ in a small column to its right, then a
/// second column to the left. No font is embedded.
fn ruby_pdf() -> Vec<u8> {
    let page1 = format!(
        "BT /H 20 Tf 1 0 0 1 50 200 Tm <{}> Tj ET BT /H 10 Tf 1 0 0 1 45 223 Tm <{}> Tj ET BT /H 20 Tf 1 0 0 1 50 150 Tm <{}> Tj ET",
        utf16("東京で会う"),
        utf16("とうきょう"),
        utf16("ひらがなの行")
    );
    let page2 = format!(
        "BT /V 20 Tf 1 0 0 1 200 260 Tm <{}> Tj ET BT /V 10 Tf 1 0 0 1 216 260 Tm <{}> Tj ET BT /V 20 Tf 1 0 0 1 170 260 Tm <{}> Tj ET",
        utf16("漢字を読む"),
        utf16("かんじ"),
        utf16("次の行")
    );
    let cid = "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /TestJa /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 /DW2 [880 -1000] /CIDToGIDMap /Identity >>";
    let objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources 5 0 R /Contents 6 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources 5 0 R /Contents 7 0 R >>".into(),
        "<< /Font << /H 8 0 R /V 9 0 R >> >>".into(),
        format!("<< /Length {} >>\nstream\n{page1}\nendstream", page1.len() + 1),
        format!("<< /Length {} >>\nstream\n{page2}\nendstream", page2.len() + 1),
        "<< /Type /Font /Subtype /Type0 /BaseFont /TestJa /Encoding /Identity-H /DescendantFonts [10 0 R] /ToUnicode /Identity-H >>".into(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /TestJa /Encoding /Identity-V /DescendantFonts [10 0 R] /ToUnicode /Identity-V >>".into(),
        cid.into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

fn open(test: &str) -> (Automation, u64, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("pdfcraft-read-aloud-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ruby.pdf"), ruby_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "ruby.pdf" }))["doc"].as_u64().unwrap();
    (a, doc, dir)
}

fn said(v: &Value, page: u64) -> String {
    v["passages"].as_array().unwrap().iter().filter(|p| p["page"] == page).map(|p| p["text"].as_str().unwrap()).collect()
}

/// Ruby is not read twice, horizontal or vertical; vertical columns follow the text layer's
/// reading order (right to left); kana that is not ruby is read; a rectangle reads only what it
/// holds.
#[test]
fn read_aloud_text_leaves_out_ruby_and_follows_the_reading_order() {
    let (mut a, doc, _dir) = open("text");
    // The text layer itself has the ruby: it would be read twice without leaving it out.
    let raw: String = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1] }))["pages"][0]["text"].as_str().unwrap().to_string();
    assert!(raw.contains("とうきょう"), "{raw}");
    let read = ok(&mut a, "read_aloud_text", json!({ "doc": doc }));
    assert_eq!(said(&read, 1).replace(' ', ""), "東京で会うひらがなの行", "{read}");
    assert_eq!(said(&read, 2).replace(' ', ""), "漢字を読む次の行", "{read}");
    assert_eq!(read["ruby_left_out"], 8, "とうきょう and かんじ: {read}");
    assert_eq!(read["characters"], said(&read, 1).chars().count() + said(&read, 2).chars().count());
    // One page.
    let one = ok(&mut a, "read_aloud_text", json!({ "doc": doc, "pages": [2] }));
    assert!(one["passages"].as_array().unwrap().iter().all(|p| p["page"] == 2));
    // A rectangle round 東京 and its ruby (points from the top-left: y 300 - 235 .. 300 - 195).
    let rect = ok(&mut a, "read_aloud_text", json!({ "doc": doc, "pages": [1], "rect": [40, 65, 92, 105] }));
    assert_eq!(said(&rect, 1), "東京", "{rect}");
    // Bad pages are refused, saying why.
    match a.call("read_aloud_text", &json!({ "doc": doc, "pages": [9] })) {
        Err(ToolError::InvalidArgs(m)) => assert!(m.contains('9'), "{m}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Voices are listed where reading aloud runs; elsewhere the tool says it is not supported.
#[test]
fn read_aloud_voices_say_where_they_are() {
    let (mut a, _, _dir) = open("voices");
    let v = ok(&mut a, "read_aloud_voices", json!({}));
    assert_eq!(v["supported"], cfg!(windows));
    if !cfg!(windows) {
        assert_eq!(v["voices"], json!([]));
        assert!(v["note"].as_str().unwrap().contains("needs Windows"));
    }
    for voice in v["voices"].as_array().unwrap() {
        assert!(voice["id"].is_string() && voice["language"].is_string(), "{voice}");
    }
}

/// The speech is written as one WAV file (on Windows with a voice); the original is untouched;
/// bad arguments are refused before anything is written.
#[test]
fn read_aloud_save_writes_a_wav_file() {
    let (mut a, doc, dir) = open("save");
    let before = std::fs::read(dir.join("ruby.pdf")).unwrap();
    for (args, what) in [
        (json!({ "doc": doc, "path": "speech.mp3" }), ".wav"),
        (json!({ "doc": doc, "path": "speech.wav", "rate": 9 }), "rate"),
        (json!({ "doc": doc, "path": "speech.wav", "volume": -1 }), "volume"),
    ] {
        match a.call("read_aloud_save", &args) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains(what), "{m}"),
            other => panic!("{args}: expected a refusal, got {other:?}"),
        }
    }
    assert!(!dir.join("speech.wav").exists());
    let voices = ok(&mut a, "read_aloud_voices", json!({}))["voices"].as_array().cloned().unwrap_or_default();
    let result = a.call("read_aloud_save", &json!({ "doc": doc, "path": "speech.wav", "pages": [1], "rate": 2 }));
    if !cfg!(windows) {
        match result {
            Err(ToolError::Failed(m)) => assert!(m.contains("needs Windows"), "{m}"),
            other => panic!("expected a failure off Windows, got {other:?}"),
        }
        return;
    }
    if voices.is_empty() {
        eprintln!("skipping: no Windows speech voice installed");
        return;
    }
    // The page is Japanese: with no Japanese voice it is refused, not saved as silence.
    if !voices.iter().any(|v| v["language"].as_str().is_some_and(|l| l.starts_with("ja"))) {
        match result {
            Err(ToolError::Failed(m)) => assert!(m.contains("Japanese speech voice"), "{m}"),
            other => panic!("expected a failure with no Japanese voice, got {other:?}"),
        }
        assert!(!dir.join("speech.wav").exists());
        return;
    }
    let saved = match result {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("expected JSON, got {other:?}"),
        },
        Err(e) => panic!("read_aloud_save: {e}"),
    };
    let wav = std::fs::read(dir.join("speech.wav")).unwrap();
    assert_eq!((&wav[0..4], &wav[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
    assert_eq!(saved["bytes"], wav.len());
    assert_eq!(saved["ruby_left_out"], 5);
    assert!(saved["seconds"].as_f64().unwrap() > 0.2, "{saved}");
    assert_eq!(std::fs::read(dir.join("ruby.pdf")).unwrap(), before, "the original is never changed");
}
