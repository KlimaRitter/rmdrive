//! Who is opening a file in the folder.
//!
//! Desktop search indexers (KDE Baloo, GNOME LocalSearch/Tracker) and
//! thumbnail makers (Dolphin/KIO, GNOME, Tumbler) open every document they
//! find, on their own, in the background.  For rM Drive each open means a
//! download and a full render, and a failed render means a notification.
//! So opens from those programs only get documents that are already at hand.

/// True if the process is a desktop indexer or thumbnail maker, not
/// something the user opened a document with.
pub fn is_background(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
    let background = classify(comm.trim(), &cmdline);
    if background {
        log::debug!("Open from background process {pid} ({})", comm.trim());
    } else {
        // So an unknown program that opens documents on its own shows up
        // in the log (journalctl --user -u rmdrive)
        log::info!("Open from process {pid} ({})", comm.trim());
    }
    background
}

/// Names of indexers and thumbnail makers, by their process name (which
/// the kernel cuts to 15 characters) or command line.
fn classify(comm: &str, cmdline: &str) -> bool {
    let comm = comm.to_lowercase();
    let cmdline = cmdline.to_lowercase();
    const NAME_STARTS: &[&str] = &[
        "baloo",       // KDE file indexer and its content extractor
        "tracker",     // GNOME Tracker 3 (tracker-extract-3, tracker-miner-f)
        "localsearch", // GNOME LocalSearch, Tracker's newer name
        "tumbler",     // Xfce thumbnails
        "updatedb",
        "plocate",
        "mlocate",
        "gvfsd-metadata",
    ];
    if NAME_STARTS.iter().any(|n| comm.starts_with(n)) {
        return true;
    }
    // evince-thumbnailer, papers-thumbnailer, ffmpegthumbnailer,
    // gnome-desktop-thumbnailer, gdk-pixbuf-thumbnailer, ... (cut to
    // "evince-thumbnai" and so on)
    if comm.contains("thumbnai") {
        return true;
    }
    // KDE runs thumbnail makers in a generic "kioworker" (KF6) or
    // "kioslave5" (KF5) process; the command line names the thumbnail
    // plugin.  The same processes also copy files for Dolphin, so only
    // the thumbnail ones count.
    if (comm.starts_with("kioworker") || comm.starts_with("kioslave")) && cmdline.contains("thumbnail") {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn indexers_and_thumbnailers_are_background() {
        assert!(classify("baloo_file", "/usr/bin/baloo_file"));
        assert!(classify("baloo_file_extr", "/usr/lib/baloo_file_extractor"));
        assert!(classify("tracker-extract", "/usr/libexec/tracker-extract-3"));
        assert!(classify("localsearch-ext", "/usr/libexec/localsearch-extractor-3"));
        assert!(classify("evince-thumbnai", "evince-thumbnailer -s 256 file:///x.pdf /tmp/x.png"));
        assert!(classify("ffmpegthumbnail", "ffmpegthumbnailer -i x"));
        assert!(classify("tumblerd", "/usr/lib/tumbler-1/tumblerd"));
        assert!(classify(
            "kioworker",
            "/usr/lib/kf6/kioworker /usr/lib/qt6/plugins/kf6/kio/thumbnail.so thumbnail local:/run/user/1000/x"
        ));
    }

    #[test]
    fn programs_people_use_are_not() {
        assert!(!classify("okular", "okular /home/u/reMarkable/x.pdf"));
        assert!(!classify("evince", "evince x.pdf"));
        assert!(!classify("dolphin", "dolphin"));
        assert!(!classify("nautilus", "nautilus --gapplication-service"));
        assert!(!classify("cp", "cp a b"));
        assert!(!classify(
            "kioworker",
            "/usr/lib/kf6/kioworker /usr/lib/qt6/plugins/kf6/kio/kio_file.so file local:/run/user/1000/x"
        ));
        assert!(!classify("", ""));
    }
}
