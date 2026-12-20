/// Maps technical OS / HRESULT / I/O error strings into plain-language messages.
pub struct PlainError;

impl PlainError {
    pub fn for_message(message: &str) -> String {
        let lower = message.to_lowercase();
        if lower.contains("access is denied") || lower.contains("0x80070005") || lower.contains("permission denied") {
            return "Windows didn't allow access to this file or folder.".to_string();
        }
        if lower.contains("being used by another process")
            || lower.contains("0x80070020")
            || lower.contains("sharing violation")
        {
            return "This file is open in another app. Close it and try again.".to_string();
        }
        if lower.contains("not enough space")
            || lower.contains("disk full")
            || lower.contains("0x80070070")
        {
            return "There isn't enough free space on this drive.".to_string();
        }
        if lower.contains("cannot find the file")
            || lower.contains("not found")
            || lower.contains("0x80070002")
        {
            return "That file is no longer there.".to_string();
        }
        if lower.contains("0xc00d5212") || lower.contains("0x88982f50") || lower.contains("0x88982f44") {
            return "Windows needs a codec extension to read this file format.".to_string();
        }
        if lower.contains("password") || lower.contains("encrypted") {
            return "This file is password-protected and cannot be opened.".to_string();
        }
        if Self::looks_technical(message) {
            return "Something went wrong while processing this file.".to_string();
        }
        message.to_string()
    }

    pub fn looks_technical(message: &str) -> bool {
        let lower = message.to_lowercase();
        lower.contains("0x800")
            || lower.contains("0xc00")
            || lower.contains("hresult")
            || lower.contains("exception")
            || lower.contains("stack trace")
            || lower.contains("com error")
            || lower.contains("panicked at")
    }
}
