//! DOCX files: convert them to PDF with LibreOffice, so they can be
//! uploaded to the reMarkable (which only accepts PDF and EPUB).
//!
//! LibreOffice is an optional dependency: without it, rM Drive works as
//! before and only refuses `.docx` files with a message.  Like zenity and
//! kdialog, it is looked up on the PATH when it is needed.

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::service::which;

/// How long a conversion may take before rM Drive gives up on it.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("LibreOffice (soffice) is not installed")]
    NotInstalled,
    #[error("temporary directory error: {0}")]
    Temp(String),
    #[error("could not run LibreOffice: {0}")]
    Spawn(String),
    #[error("LibreOffice failed: {0}")]
    Failed(String),
    #[error("LibreOffice did not produce a PDF")]
    NoOutput,
    #[error("conversion timed out after {0} s")]
    Timeout(u64),
}

impl ConvertError {
    /// Whether the reason is simply that LibreOffice is missing.
    pub fn is_not_installed(&self) -> bool {
        matches!(self, ConvertError::NotInstalled)
    }
}

/// The path LibreOffice is run at, if it is installed.
pub fn soffice() -> Option<PathBuf> {
    which("soffice").or_else(|| which("libreoffice"))
}

/// Whether DOCX files can be converted on this machine.
pub fn available() -> bool {
    soffice().is_some()
}

/// Whether these bytes are a zip with Word files inside, so a DOCX
/// (as opposed to a reMarkable document zip or an EPUB, which are zips too).
pub fn looks_like_docx(data: &[u8]) -> bool {
    if !data.starts_with(b"PK") {
        return false;
    }
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(data)) else {
        return false;
    };
    (0..zip.len()).any(|i| zip.by_index(i).map(|f| f.name().starts_with("word/")).unwrap_or(false))
}

/// Convert a document of the given extension to PDF, with LibreOffice.
///
/// The extension matters: LibreOffice picks its import filter by it, so
/// `to_pdf("docx", …)` reads a Word file.  Returns the PDF as bytes.
pub async fn to_pdf(ext: &str, data: &[u8]) -> Result<Vec<u8>, ConvertError> {
    let Some(soffice) = soffice() else {
        return Err(ConvertError::NotInstalled);
    };

    // One directory per conversion: input, output and a private LibreOffice
    // profile.  Concurrent conversions would otherwise wait for each other's
    // profile lock, and a running LibreOffice desktop session would too.
    let dir = TempDir(std::env::temp_dir().join(format!("rmdrive-convert-{}", uuid::Uuid::new_v4())));
    if let Err(e) = std::fs::create_dir_all(&dir.0) {
        return Err(ConvertError::Temp(e.to_string()));
    }
    // Only we may read the document while it is converted.
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)) {
        return Err(ConvertError::Temp(e.to_string()));
    }
    let input = dir.0.join(format!("document.{ext}"));
    let profile = dir.0.join("profile");
    let output = dir.0.join("document.pdf");
    if let Err(e) = std::fs::write(&input, data) {
        return Err(ConvertError::Temp(e.to_string()));
    }

    let run = Command::new(soffice)
        .arg("--headless")
        .arg("--norestore")
        .arg("--nolockcheck")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&dir.0)
        .arg(&input)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let out = match tokio::time::timeout(TIMEOUT, run).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(ConvertError::Spawn(e.to_string())),
        Err(_) => return Err(ConvertError::Timeout(TIMEOUT.as_secs())),
    };
    if !out.status.success() {
        return Err(ConvertError::Failed(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    let pdf = std::fs::read(&output).map_err(|_| ConvertError::NoOutput)?;
    if !pdf.starts_with(b"%PDF") {
        return Err(ConvertError::Failed("not a PDF".into()));
    }
    Ok(pdf)
}

/// Removes the conversion's temporary directory when it goes out of scope,
/// also when the conversion fails on the way.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// A minimal, valid DOCX: one paragraph with the given text.
    fn make_docx(text: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("[Content_Types].xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="xml" ContentType="application/xml"/>
 <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
        )
        .unwrap();
        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(
            format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"#
            )
            .as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// A minimal reMarkable-style document zip: no `word/` files inside.
    fn make_rm_zip() -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("e19e3b26-2d7c-4f5c-b5e4-854bd41bd41b.content", opts).unwrap();
        zip.write_all(br#"{"fileType":"pdf","pageCount":1}"#).unwrap();
        zip.start_file("e19e3b26-2d7c-4f5c-b5e4-854bd41bd41b.pagedata", opts).unwrap();
        zip.write_all(&[]).unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn recognises_docx() {
        assert!(looks_like_docx(&make_docx("Hello rM Drive")));
    }

    #[test]
    fn ignores_non_docx_files() {
        assert!(!looks_like_docx(b"%PDF-1.7 the reMarkable renders this as a PDF"));
        assert!(!looks_like_docx(b""));
        assert!(!looks_like_docx(&make_rm_zip()));
    }

    #[tokio::test]
    async fn converts_docx_to_pdf() {
        if !available() {
            // Without LibreOffice there is nothing to test here; the CI
            // runners have it installed, and the tests above still check
            // the DOCX detection without it.
            eprintln!("soffice is not installed; skipping the conversion test");
            return;
        }
        let docx = make_docx("The rM Drive DOCX conversion test document.");
        let pdf = to_pdf("docx", &docx).await.expect("conversion failed");
        assert!(pdf.starts_with(b"%PDF"), "the output is not a PDF");
        assert!(pdf.len() > 1000, "the PDF is suspiciously small");
    }

    #[tokio::test]
    async fn rejects_a_broken_docx() {
        if !available() {
            eprintln!("soffice is not installed; skipping the conversion test");
            return;
        }
        // A zip that looks like a DOCX but has no document inside.
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(b"this is not XML at all").unwrap();
        let broken = zip.finish().unwrap().into_inner();
        assert!(looks_like_docx(&broken), "the test file is not detected as a DOCX");
        assert!(to_pdf("docx", &broken).await.is_err(), "a broken DOCX must not convert");
    }
}